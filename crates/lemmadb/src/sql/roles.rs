//! Database-local roles and relation privileges. Server authentication stays with the login.
use super::ast::{COLUMN_RIGHTS, MembershipOptions, Name, Privilege, SEQUENCE_RIGHTS, Statement, TABLE_RIGHTS};
use super::catalog::{SCHEMA, Table, entry, misfit, row_named, statement, text_at};
use super::run::{Row, Work};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Db;
use std::collections::HashSet;
use std::sync::Arc;

fn key(role: &str) -> String {
    format!("{:64}{role}", "role:")
}

fn role_tag(inherit: bool, login: bool) -> &'static str {
    match (inherit, login) {
        (true, false) => "role",
        (false, false) => "role-noinherit",
        (true, true) => "login-role",
        (false, true) => "login-noinherit",
    }
}

pub fn can_login(db: &Db, xid: u64, name: &str) -> Result<Option<bool>, Error> {
    row_named(db, xid, &key(name)).map(|(_, row)| definition(&row).map(|(_, _, login)| login)).transpose()
}

pub fn find(db: &Db, xid: u64, role: &str) -> Option<u64> {
    row_named(db, xid, &key(role))
        .filter(|(_, row)| matches!(text_at(row, 0), "role" | "role-noinherit" | "login-role" | "login-noinherit"))
        .map(|(id, _)| id)
}

pub fn definition(row: &[Value]) -> Result<(Name, bool, bool), Error> {
    if let Some(Statement::CreateRole(name, inherit, login)) = statement(row)?
        && text_at(row, 0) == role_tag(inherit, login)
        && text_at(row, 1) == key(&name.text)
        && text_at(row, 2) == text_at(row, 1)
        && Statement::CreateRole(name.clone(), inherit, login).to_string() == text_at(row, 4)
    {
        return Ok((name, inherit, login));
    }
    Err(misfit("invalid role definition"))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permission {
    pub role: String,
    pub right: &'static str,
    pub column: Option<String>,
    pub sequence: bool,
}

impl Permission {
    // PUBLIC applies to current and future roles, independent of membership or INHERIT.
    fn applies_to(&self, who: &str) -> bool {
        self.role == "public" || self.role == who
    }

    pub fn sql(&self, table: Name) -> Statement {
        let right = Privilege { right: self.right, column: self.column.as_ref().map(|col| Name::new(col, 0)) };
        Statement::TableGrant(vec![table], vec![Name::new(&self.role, 0)], vec![right], self.sequence, true)
    }

    pub fn row(&self, table: &str) -> Row {
        // Preserve the original keys for table grants. Older readers must reject the new scopes.
        let (tag, prefix) = match (&self.column, self.sequence, self.right) {
            (Some(_), _, right) => ("column-grant", right),
            (_, true, right) => ("sequence-grant", right),
            (_, _, "SELECT") => ("reader", "read:"),
            (_, _, right) => ("table-grant", right),
        };
        let key = match &self.column {
            Some(col) => {
                format!("{:64}{}:{table}{}:{col}{}", format!("column:{prefix}"), table.len(), col.len(), self.role)
            }
            None => format!("{prefix:64}{}:{table}{}", table.len(), self.role),
        };
        entry(tag, &key, table, 0, Some(self.sql(Name::new(table, 0)).to_string()))
    }
}

pub fn permission(row: &[Value]) -> Result<Permission, Error> {
    if let Some(Statement::TableGrant(tables, roles, rights, sequence, true)) = statement(row)?
        && let ([table], [role], [item]) = (&tables[..], &roles[..], &rights[..])
        && if sequence {
            SEQUENCE_RIGHTS.contains(&item.right) && item.column.is_none()
        } else {
            TABLE_RIGHTS.contains(&item.right)
        }
        && (item.column.is_none() || COLUMN_RIGHTS.contains(&item.right))
    {
        let grant = Permission {
            role: role.text.clone(),
            right: item.right,
            column: item.column.as_ref().map(|c| c.text.clone()),
            sequence,
        };
        if lemmadb_core::lemma_row::compare_rows(row, &grant.row(&table.text)) == 1 {
            return Ok(grant);
        }
    }
    Err(misfit("invalid relation grant"))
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
    pub fn create_role(&mut self, name: &Name, inherit: bool, login: bool) -> Result<Answer, Error> {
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
        self.put_role(name, inherit, login)?;
        self.tagged("CREATE ROLE")
    }

    pub fn alter_role(&mut self, name: &Name, inherit: Option<bool>, login: Option<bool>) -> Result<Answer, Error> {
        self.guard_objects()?;
        let (id, row) = row_named(self.turn.view(), self.transaction.xid, &key(&name.text))
            .ok_or_else(|| Error::new("42704", format!("role \"{}\" does not exist", name.text)))?;
        let (_, was, allowed) = definition(&row)?;
        self.drop_entry(id)?;
        self.put_role(name, inherit.unwrap_or(was), login.unwrap_or(allowed))?;
        self.tagged("ALTER ROLE")
    }

    fn put_role(&mut self, name: &Name, inherit: bool, login: bool) -> Result<(), Error> {
        let key = key(&name.text);
        let sql = Statement::CreateRole(name.clone(), inherit, login).to_string();
        self.add_entry(entry(role_tag(inherit, login), &key, &key, 0, Some(sql)))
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
                if matches!(text_at(&row, 0), "reader" | "table-grant" | "column-grant" | "sequence-grant")
                    && let grant = permission(&row)?
                    && grant.role == *role
                {
                    let msg = format!("role \"{role}\" cannot be dropped because some objects depend on it");
                    let relation = text_at(&row, 2);
                    let object = match grant.column {
                        Some(col) => format!("column {col} of table {relation}"),
                        None if grant.sequence => format!("sequence {relation}"),
                        None => format!("table {relation}"),
                    };
                    return Err(Error::new("2BP01", msg).detail(format!("privileges for {object}")));
                }
            }
            self.drop_entry(id)?;
        }
        self.tagged("DROP ROLE")
    }

    pub fn select_role(&mut self, role: &str, local: bool) -> Result<Answer, Error> {
        let restricted = self.context.settings.borrow().restricted;
        if !(restricted && role == "postgres") && find(self.turn.view(), self.transaction.xid, role).is_none() {
            return Err(Error::new("22023", format!("role \"{role}\" does not exist")));
        }
        let login = &self.context.login.user;
        if restricted {
            let links = memberships(self.turn.view(), self.transaction.xid)?;
            if !reachable(links.iter().map(|(_, link)| link), login, "SET").contains(role) {
                return Err(Error::new("42501", format!("permission denied to set role \"{role}\"")));
            }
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
        rights: &[Privilege],
        sequence: bool,
        grant: bool,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        for role in roles {
            if role.text != "public" {
                self.role_inherits(&role.text)?;
            }
        }
        for name in tables {
            let sought = self.sought(name).to_string();
            // An implicit serial counter needs a catalog entry of its own before it can have grants.
            self.unfold_named(&sought, "")?;
            let (mut table, entries) = self.close(&sought)?.ok_or_else(|| super::define::no_relation(&name.text))?;
            if table.view.is_some() || table.name != name.text {
                return Err(Error::unsupported("grants on views or indexes"));
            }
            if sequence && table.sequence.is_none() {
                return Err(super::sequence::not_sequence(&name.text));
            }
            let table = Arc::make_mut(&mut table);
            for item in rights {
                // GRANT ALL ON a_sequence may omit the SEQUENCE keyword.
                if item.right == "ALL" {
                    let all: &[&str] = if table.sequence.is_some() { &SEQUENCE_RIGHTS } else { &TABLE_RIGHTS };
                    for right in all {
                        table.change_permission(&Privilege { right, column: None }, roles, grant)?;
                    }
                } else {
                    table.change_permission(item, roles, grant)?;
                }
            }
            table.grants.sort();
            self.write_definition(entries, table)?;
        }
        self.tagged(if grant { "GRANT" } else { "REVOKE" })
    }

    pub fn allows(&self, who: &str, table: &Table, wanted: impl Fn(&Permission) -> bool) -> Result<bool, Error> {
        let mut grants = table.grants.iter().filter(|grant| wanted(grant)).peekable();
        if grants.peek().is_none() {
            return Ok(false);
        }
        if grants.clone().any(|grant| grant.applies_to(who)) {
            return Ok(true);
        }
        let links = memberships(self.turn.view(), self.transaction.xid)?;
        let roles = reachable(links.iter().map(|(_, link)| link), who, "USAGE");
        Ok(grants.any(|grant| roles.contains(grant.role.as_str())))
    }

    pub fn permitted(&self, table: &Table, wanted: impl Fn(&Permission) -> bool) -> Result<bool, Error> {
        let settings = self.context.settings.borrow();
        let Some(role) = settings.selected_role() else { return Ok(true) };
        self.allows(role, table, wanted)
    }

    pub fn require(&self, table: &Table, right: &str) -> Result<(), Error> {
        if !self.describing && !self.permitted(table, |grant| grant.right == right && grant.column.is_none())? {
            return Err(denied(&table.name));
        }
        Ok(())
    }

    /// None means the entire table. Resolve inherited rights once for all columns.
    fn allowed_columns<'t>(&self, table: &'t Table, right: &str) -> Result<Option<HashSet<&'t str>>, Error> {
        if self.describing {
            return Ok(None);
        }
        let settings = self.context.settings.borrow();
        let Some(who) = settings.selected_role() else { return Ok(None) };
        let mut columns = HashSet::new();
        let grants = table.grants.iter().filter(|grant| grant.right == right);
        if grants.clone().any(|grant| grant.applies_to(who) && grant.column.is_none()) {
            return Ok(None);
        }
        let links = if grants.clone().any(|grant| !grant.applies_to(who)) {
            memberships(self.turn.view(), self.transaction.xid)?
        } else {
            Vec::new()
        };
        let roles = reachable(links.iter().map(|(_, link)| link), who, "USAGE");
        for grant in grants.filter(|grant| grant.applies_to(who) || roles.contains(grant.role.as_str())) {
            let Some(column) = grant.column.as_deref() else { return Ok(None) };
            columns.insert(column);
        }
        Ok(Some(columns))
    }

    /// With no named target (COUNT(*) or DEFAULT VALUES) any column grant suffices.
    pub fn require_columns(&self, table: &Table, right: &str, columns: &[usize]) -> Result<(), Error> {
        if let Some(allowed) = self.allowed_columns(table, right)?
            && (allowed.is_empty() || columns.iter().any(|&at| !allowed.contains(table.columns[at].name.text.as_str())))
        {
            return Err(denied(&table.name));
        }
        Ok(())
    }

    /// Mark original columns before queries give them aliases or reorder a join.
    pub fn protect(&self, table: &Table, source: &mut super::bind::Source) -> Result<(), Error> {
        let Some(allowed) = self.allowed_columns(table, "SELECT")? else { return Ok(()) };
        let name = std::rc::Rc::<str>::from(table.name.as_str());
        for (column, field) in table.columns.iter().zip(&mut source.columns) {
            if !allowed.contains(column.name.text.as_str()) {
                field.denied = Some(name.clone());
            }
        }
        Ok(())
    }
}

impl Table {
    fn change_permission(&mut self, item: &Privilege, roles: &[Name], grant: bool) -> Result<(), Error> {
        let right = item.right;
        let sequence = self.sequence.is_some();
        let column = item.column.as_ref().map(|name| name.text.clone());
        if sequence && (!SEQUENCE_RIGHTS.contains(&right) || column.is_some()) {
            return Err(Error::new("0LP01", format!("invalid privilege type {right} for sequence")));
        }
        if !sequence && right == "USAGE" {
            return Err(Error::new("0LP01", "invalid privilege type USAGE for table"));
        }
        if let Some(col) = &column {
            if !COLUMN_RIGHTS.contains(&right) {
                return Err(Error::new("0LP01", format!("invalid privilege type {right} for column")));
            }
            if self.column(col).is_none() {
                return Err(Error::new(
                    "42703",
                    format!("column \"{col}\" of relation \"{}\" does not exist", self.name),
                ));
            }
        }
        for role in roles {
            let permission = Permission { role: role.text.clone(), right, column: column.clone(), sequence };
            if grant {
                if !self.grants.contains(&permission) {
                    self.grants.push(permission);
                }
            } else {
                // Revoking a whole-table privilege also removes its column grants.
                self.grants.retain(|other| {
                    other.role != role.text || other.right != right || column.is_some() && other.column != column
                });
            }
        }
        Ok(())
    }
}
