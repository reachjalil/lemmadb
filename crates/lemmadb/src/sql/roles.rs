//! Database-local NOLOGIN roles and table privileges. Server authentication stays with the login.
use super::ast::{MembershipOptions, Name, Statement};
use super::catalog::{SCHEMA, Table, entry, misfit, row_named, statement, text_at};
use super::run::{Row, Work};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Db;
use std::collections::HashSet;
use std::sync::Arc;

fn key(role: &str) -> String {
    format!("{:64}{role}", "role:")
}

fn role_tag(inherit: bool) -> &'static str {
    if inherit { "role" } else { "role-noinherit" }
}

pub fn find(db: &Db, xid: u64, role: &str) -> Option<u64> {
    row_named(db, xid, &key(role))
        .filter(|(_, row)| matches!(text_at(row, 0), "role" | "role-noinherit"))
        .map(|(id, _)| id)
}

pub fn definition(row: &[Value]) -> Result<(Name, bool), Error> {
    if let Some(Statement::CreateRole(name, inherit)) = statement(row)?
        && text_at(row, 0) == role_tag(inherit)
        && text_at(row, 1) == key(&name.text)
        && text_at(row, 2) == text_at(row, 1)
        && Statement::CreateRole(name.clone(), inherit).to_string() == text_at(row, 4)
    {
        return Ok((name, inherit));
    }
    Err(misfit("invalid role definition"))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permission {
    pub role: String,
    pub right: &'static str,
}

impl Permission {
    pub fn sql(&self, table: Name) -> Statement {
        Statement::TableGrant(vec![table], vec![Name::new(&self.role, 0)], vec![self.right], true)
    }

    pub fn row(&self, table: &str) -> Row {
        // Keep the original SELECT entry readable by earlier releases.
        let (tag, prefix) = if self.right == "SELECT" { ("reader", "read:") } else { ("table-grant", self.right) };
        let key = format!("{prefix:64}{}:{table}{}", table.len(), self.role);
        entry(tag, &key, table, 0, Some(self.sql(Name::new(table, 0)).to_string()))
    }
}

pub fn permission(row: &[Value]) -> Result<Permission, Error> {
    if let Some(Statement::TableGrant(tables, roles, rights, true)) = statement(row)?
        && let ([table], [role], [right]) = (&tables[..], &roles[..], &rights[..])
    {
        let grant = Permission { role: role.text.clone(), right };
        if lemmadb_core::lemma_row::compare_rows(row, &grant.row(&table.text)) == 1 {
            return Ok(grant);
        }
    }
    Err(misfit("invalid table grant"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Membership {
    pub group: String,
    pub member: String,
    pub inherit: bool,
    pub set: bool,
}

impl Membership {
    fn row(&self) -> Row {
        let key = format!("{:64}{}:{}{}", "membership:", self.group.len(), self.group, self.member);
        let options = MembershipOptions { inherit: Some(self.inherit), set: Some(self.set) };
        let sql =
            Statement::Membership(vec![Name::new(&self.group, 0)], vec![Name::new(&self.member, 0)], options, true);
        entry("membership", &key, &key, 0, Some(sql.to_string()))
    }
}

pub fn membership(row: &[Value]) -> Result<Membership, Error> {
    if let Some(Statement::Membership(groups, members, options, true)) = statement(row)?
        && let ([group], [member], Some(inherit), Some(set)) = (&groups[..], &members[..], options.inherit, options.set)
    {
        let link = Membership { group: group.text.clone(), member: member.text.clone(), inherit, set };
        if lemmadb_core::lemma_row::compare_rows(row, &link.row()) == 1 {
            return Ok(link);
        }
    }
    Err(misfit("invalid role membership"))
}

fn memberships(db: &Db, xid: u64) -> Result<Vec<(u64, Membership)>, Error> {
    db.scan(xid, SCHEMA)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, row)| text_at(row, 0) == "membership")
        .map(|(id, row)| Ok((id, membership(&row)?)))
        .collect()
}

/// Every hop must carry the requested option. A second path can still grant access.
pub fn reachable<'a>(
    links: impl Clone + Iterator<Item = &'a Membership>,
    who: &'a str,
    kind: &str,
) -> HashSet<&'a str> {
    let mut seen = HashSet::from([who]);
    let mut todo = vec![who];
    while let Some(member) = todo.pop() {
        for link in links.clone().filter(|link| link.member == member) {
            let follow = match kind {
                "MEMBER" => true,
                "USAGE" => link.inherit,
                "SET" => link.set,
                _ => false,
            };
            if follow && seen.insert(&link.group) {
                todo.push(&link.group);
            }
        }
    }
    seen
}

pub fn denied(table: &str) -> Error {
    Error::new("42501", format!("permission denied for table {table}"))
}

impl Work<'_> {
    pub fn create_role(&mut self, name: &Name, inherit: bool) -> Result<Answer, Error> {
        self.guard_objects()?;
        let role = &name.text;
        if role.starts_with("pg_") || matches!(role.as_str(), "public" | "none") {
            return Err(Error::new("42939", format!("role name \"{role}\" is reserved")));
        }
        if role == "postgres"
            || *role == self.context.login.user
            || find(self.turn.view(), self.transaction.xid, role).is_some()
        {
            return Err(Error::new("42710", format!("role \"{role}\" already exists")));
        }
        let key = key(role);
        let sql = Statement::CreateRole(name.clone(), inherit).to_string();
        self.add_entry(entry(role_tag(inherit), &key, &key, 0, Some(sql)))?;
        self.tagged("CREATE ROLE")
    }

    pub fn drop_roles(&mut self, names: &[Name], skip: bool) -> Result<Answer, Error> {
        self.guard_objects()?;
        let xid = self.transaction.xid;
        for name in names {
            let role = &name.text;
            if *role == self.context.login.user || role == "postgres" {
                return Err(Error::new("55006", "current user cannot be dropped"));
            }
            let Some(id) = find(self.turn.view(), xid, role) else {
                let msg = format!("role \"{role}\" does not exist");
                if !skip {
                    return Err(Error::new("42704", msg));
                }
                self.skipped(Error::new("00000", msg));
                continue;
            };
            for (entry_id, row) in self.turn.view().scan(xid, SCHEMA).unwrap_or_default() {
                if text_at(&row, 0) == "membership" {
                    let link = membership(&row)?;
                    if link.group == *role || link.member == *role {
                        self.drop_entry(entry_id)?;
                    }
                }
                if matches!(text_at(&row, 0), "reader" | "table-grant") && permission(&row)?.role == *role {
                    let msg = format!("role \"{role}\" cannot be dropped because some objects depend on it");
                    return Err(Error::new("2BP01", msg).detail(format!("privileges for table {}", text_at(&row, 2))));
                }
            }
            self.drop_entry(id)?;
        }
        self.tagged("DROP ROLE")
    }

    pub fn select_role(&mut self, role: &str, local: bool) -> Result<Answer, Error> {
        if find(self.turn.view(), self.transaction.xid, role).is_none() {
            return Err(Error::new("22023", format!("role \"{role}\" does not exist")));
        }
        Arc::make_mut(&mut self.context.settings.borrow_mut()).select_role(role, local);
        self.tagged("SET")
    }

    fn role_inherits(&self, role: &str) -> Result<bool, Error> {
        let (_, row) = row_named(self.turn.view(), self.transaction.xid, &key(role))
            .ok_or_else(|| Error::new("42704", format!("role \"{role}\" does not exist")))?;
        Ok(definition(&row)?.1)
    }

    pub fn grant_roles(
        &mut self,
        groups: &[Name],
        members: &[Name],
        options: MembershipOptions,
        grant: bool,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        let mut links = memberships(self.turn.view(), self.transaction.xid)?;
        for group in groups {
            let group = &group.text;
            self.role_inherits(group)?;
            for member in members {
                let member = &member.text;
                let default = self.role_inherits(member)?;
                if grant && reachable(links.iter().map(|(_, link)| link), group, "MEMBER").contains(member.as_str()) {
                    return Err(Error::new("0LP01", format!("role \"{group}\" is a member of role \"{member}\"")));
                }
                let at = links.iter().position(|(_, link)| link.group == *group && link.member == *member);
                let old = at.map(|i| &links[i].1);
                let next = Membership {
                    group: group.clone(),
                    member: member.clone(),
                    inherit: options.inherit.unwrap_or_else(|| old.map_or(default, |link| link.inherit)),
                    set: options.set.unwrap_or_else(|| old.is_none_or(|link| link.set)),
                };
                if grant && old == Some(&next) || !grant && old.is_none() {
                    let (code, word) = if grant { ("00000", "already") } else { ("01000", "not") };
                    self.notices.push(Error::new(
                        code,
                        format!(
                            "role \"{member}\" has {word} been granted membership in role \"{group}\" by role \"{}\"",
                            self.context.login.user
                        ),
                    ));
                    continue;
                }
                if let Some(i) = at {
                    self.drop_entry(links.swap_remove(i).0)?;
                }
                if grant || options.inherit.is_some() || options.set.is_some() {
                    let row = next.row();
                    let name = text_at(&row, 1).to_string();
                    self.add_entry(row)?;
                    let id = row_named(self.turn.view(), self.transaction.xid, &name)
                        .ok_or_else(|| misfit("missing role membership"))?
                        .0;
                    links.push((id, next));
                }
            }
        }
        self.tagged(if grant { "GRANT ROLE" } else { "REVOKE ROLE" })
    }

    pub fn grant_tables(
        &mut self,
        tables: &[Name],
        roles: &[Name],
        rights: &[&'static str],
        grant: bool,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        for role in roles {
            self.role_inherits(&role.text)?;
        }
        for name in tables {
            let (mut table, entries) =
                self.close(self.sought(name))?.ok_or_else(|| super::define::no_relation(&name.text))?;
            if table.view.is_some() || table.sequence.is_some() || table.name != name.text {
                return Err(Error::unsupported("grants on objects other than tables"));
            }
            let grants = &mut Arc::make_mut(&mut table).grants;
            for role in roles {
                for right in rights {
                    let permission = Permission { role: role.text.clone(), right };
                    if grant && !grants.contains(&permission) {
                        grants.push(permission);
                    } else if !grant {
                        grants.retain(|other| *other != permission);
                    }
                }
            }
            grants.sort();
            self.write_definition(entries, &table)?;
        }
        self.tagged(if grant { "GRANT" } else { "REVOKE" })
    }

    pub fn allows(&self, who: &str, table: &Table, wanted: impl Fn(&str) -> bool) -> Result<bool, Error> {
        let mut grants = table.grants.iter().filter(|grant| wanted(grant.right)).peekable();
        if grants.peek().is_none() {
            return Ok(false);
        }
        if grants.clone().any(|grant| grant.role == who) {
            return Ok(true);
        }
        let links = memberships(self.turn.view(), self.transaction.xid)?;
        let roles = reachable(links.iter().map(|(_, link)| link), who, "USAGE");
        Ok(grants.any(|grant| roles.contains(grant.role.as_str())))
    }

    pub fn require(&self, table: &Table, right: &str) -> Result<(), Error> {
        if let Some(role) = self.context.settings.borrow().selected_role()
            && !self.allows(role, table, |grant| grant == right)?
        {
            return Err(denied(&table.name));
        }
        Ok(())
    }

    pub fn check_read(&self, table: &Table) -> Result<(), Error> {
        self.require(table, "SELECT")
    }
}
