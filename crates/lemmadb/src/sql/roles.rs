//! Database-local roles and relation privileges. Server authentication stays with the login.
use super::ast::Password;
use super::ast::{
    COLUMN_RIGHTS, GrantAction, Grantor, MembershipOptions, Name, Privilege, SEQUENCE_RIGHTS, Statement, TABLE_RIGHTS,
};
use super::catalog::{SCHEMA, Table, entry, misfit, row_named, statement, text_at};
use super::run::{Row, Work};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Db;
use std::collections::HashSet;
use std::sync::Arc;

fn key(role: &str) -> String {
    format!("{:64}{role}", "role:")
}

fn password_key(role: &str) -> String {
    format!("{:64}{role}", "password:")
}

pub fn verifier(db: &Db, xid: u64, role: &str) -> Result<Option<String>, Error> {
    let Some((_, row)) = row_named(db, xid, &password_key(role)) else { return Ok(None) };
    check_password(db, xid, &row)?;
    Ok(Some(text_at(&row, 4).to_owned()))
}

pub fn check_password(db: &Db, xid: u64, row: &Row) -> Result<(), Error> {
    let name = text_at(row, 1);
    let role = name.get(64..).ok_or_else(|| misfit("invalid password record"))?;
    if text_at(row, 0) != "role-password"
        || name != password_key(role)
        || text_at(row, 2) != name
        || find(db, xid, role).is_none()
        || !crate::wire::scram::valid(text_at(row, 4))
    {
        return Err(misfit("invalid password record"));
    }
    Ok(())
}

impl Work<'_> {
    fn clear_password(&mut self, role: &str) -> Result<(), Error> {
        if let Some((id, _)) = row_named(self.turn.view(), self.transaction.xid, &password_key(role)) {
            self.drop_entry(id)?;
        }
        Ok(())
    }

    fn set_password(&mut self, role: &Name, password: &Password) -> Result<(), Error> {
        let key = password_key(&role.text);
        let verifier = match password.0.as_deref() {
            None => None,
            Some("") => {
                self.notices.push(Error::new("00000", "empty string is not a valid password, clearing password"));
                None
            }
            Some(value) => Some(crate::wire::scram::encode(value)?),
        };
        self.clear_password(&role.text)?;
        self.add_entry(entry("role-password", &key, &key, 0, verifier))
    }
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
    if let Some(Statement::CreateRole(name, inherit, login, None)) = statement(row)?
        && text_at(row, 0) == role_tag(inherit, login)
        && text_at(row, 1) == key(&name.text)
        && text_at(row, 2) == text_at(row, 1)
        && Statement::CreateRole(name.clone(), inherit, login, None).to_string() == text_at(row, 4)
    {
        return Ok((name, inherit, login));
    }
    Err(misfit("invalid role definition"))
}

pub(super) struct GrantSource {
    pub role: Option<String>,
    pub explicit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permission {
    pub role: String,
    pub right: &'static str,
    pub column: Option<String>,
    pub sequence: bool,
    pub grantor: Option<String>,
    pub option: bool,
}

impl Permission {
    // PUBLIC applies to current and future roles, independent of membership or INHERIT.
    fn applies_to(&self, who: &str) -> bool {
        self.role == "public" || self.role == who
    }

    pub fn sql(&self, table: Name) -> Statement {
        let right = Privilege { right: self.right, column: self.column.as_ref().map(|col| Name::new(col, 0)) };
        Statement::TableGrant(
            vec![table],
            vec![Name::new(&self.role, 0)],
            vec![right],
            self.sequence,
            Grantor::Implicit,
            GrantAction::Grant { option: self.option },
        )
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
        let (tag, key) = if self.option || self.grantor.is_some() {
            let by = self.grantor.as_deref().unwrap_or_default();
            ("delegated-grant", format!("{:64}{}:{by}{key}", "delegate:", by.len()))
        } else {
            (tag, key)
        };
        entry(tag, &key, table, 0, Some(self.sql(super::schema::stored(table)).to_string()))
    }
}

pub fn permission(row: &[Value]) -> Result<Permission, Error> {
    if let Some(Statement::TableGrant(
        tables,
        roles,
        rights,
        sequence,
        Grantor::Implicit,
        GrantAction::Grant { option },
    )) = statement(row)?
        && let ([table], [role], [item]) = (&tables[..], &roles[..], &rights[..])
        && if sequence {
            SEQUENCE_RIGHTS.contains(&item.right) && item.column.is_none()
        } else {
            TABLE_RIGHTS.contains(&item.right)
        }
        && (item.column.is_none() || COLUMN_RIGHTS.contains(&item.right))
    {
        let grantor = if text_at(row, 0) == "delegated-grant" {
            let bad = || misfit("invalid grantor");
            let (width, rest) = text_at(row, 1).get(64..).and_then(|s| s.split_once(':')).ok_or_else(bad)?;
            let name = rest.get(..width.parse::<usize>().map_err(|_| bad())?).ok_or_else(bad)?;
            (!name.is_empty()).then(|| name.to_string())
        } else {
            None
        };
        let grant = Permission {
            grantor,
            option,
            role: role.text.clone(),
            right: item.right,
            column: item.column.as_ref().map(|c| c.text.clone()),
            sequence,
        };
        if lemmadb_core::lemma_row::compare_rows(row, &grant.row(&super::schema::physical(table))) == 1 {
            return Ok(grant);
        }
    }
    Err(misfit("invalid relation grant"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Membership {
    pub grantor: Option<String>,
    pub admin: bool,
    pub group: String,
    pub member: String,
    pub inherit: bool,
    pub set: bool,
}

impl Membership {
    fn row(&self) -> Row {
        let key = format!("{:64}{}:{}{}", "membership:", self.group.len(), self.group, self.member);
        let (tag, key) = if self.admin || self.grantor.is_some() {
            let by = self.grantor.as_deref().unwrap_or_default();
            ("admin-membership", format!("{:64}{}:{by}{key}", "admin:", by.len()))
        } else {
            ("membership", key)
        };
        let options = MembershipOptions {
            admin: self.admin.then_some(true),
            cascade: false,
            inherit: Some(self.inherit),
            set: Some(self.set),
        };
        let sql = Statement::Membership(
            vec![Name::new(&self.group, 0)],
            vec![Name::new(&self.member, 0)],
            options,
            Grantor::Implicit,
            true,
        );
        entry(tag, &key, &key, 0, Some(sql.to_string()))
    }
}

pub fn membership(row: &[Value]) -> Result<Membership, Error> {
    if let Some(Statement::Membership(groups, members, options, Grantor::Implicit, true)) = statement(row)?
        && let ([group], [member], Some(inherit), Some(set)) = (&groups[..], &members[..], options.inherit, options.set)
    {
        let grantor = if text_at(row, 0) == "admin-membership" {
            let bad = || misfit("invalid membership grantor");
            let (size, rest) = text_at(row, 1).get(64..).and_then(|s| s.split_once(':')).ok_or_else(bad)?;
            let name = rest.get(..size.parse::<usize>().map_err(|_| bad())?).ok_or_else(bad)?;
            (!name.is_empty()).then(|| name.to_owned())
        } else {
            None
        };
        let link = Membership {
            grantor,
            admin: options.admin.unwrap_or(false),
            group: group.text.clone(),
            member: member.text.clone(),
            inherit,
            set,
        };
        if lemmadb_core::lemma_row::compare_rows(row, &link.row()) == 1 {
            return Ok(link);
        }
    }
    Err(misfit("invalid role membership"))
}

pub(super) fn memberships(db: &Db, xid: u64) -> Result<Vec<(u64, Membership)>, Error> {
    db.scan(xid, SCHEMA)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, row)| matches!(text_at(row, 0), "membership" | "admin-membership"))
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

/// PostgreSQL records the closest role with ADMIN as grantor. Granting follows
/// inherited privileges, while pg_has_role also considers non-inheriting members.
pub(super) fn administrator<'a>(
    links: impl Clone + Iterator<Item = &'a Membership>,
    who: &str,
    group: &str,
    kind: &str,
) -> Option<String> {
    let mut seen = HashSet::from([who]);
    let mut pending = std::collections::VecDeque::from([who]);
    while let Some(role) = pending.pop_front() {
        for link in links.clone().filter(|l| l.member == role) {
            if link.group == group && link.admin {
                return Some(role.to_owned());
            }
            if (kind == "MEMBER" || link.inherit) && seen.insert(&link.group) {
                pending.push_back(&link.group);
            }
        }
    }
    None
}

fn back_to_grantor(links: &[(u64, Membership)], group: &str, by: &str, member: &str) -> bool {
    let mut seen = HashSet::new();
    let mut pending = vec![by];
    while let Some(role) = pending.pop() {
        if role == member {
            return true;
        }
        if seen.insert(role) {
            for (_, link) in links.iter().filter(|(_, l)| l.group == group && l.member == role && l.admin) {
                if let Some(parent) = link.grantor.as_deref() {
                    pending.push(parent);
                }
            }
        }
    }
    false
}

fn denied_relation(table: &Table) -> Error {
    if table.view.is_some() {
        let kind = if table.materialized { "materialized view" } else { "view" };
        Error::new("42501", format!("permission denied for {kind} {}", super::schema::bare(&table.name)))
    } else {
        denied(&table.name)
    }
}

pub fn denied(table: &str) -> Error {
    Error::new("42501", format!("permission denied for table {}", super::schema::bare(table)))
}

impl Work<'_> {
    pub fn create_role(
        &mut self,
        name: &Name,
        inherit: bool,
        login: bool,
        password: Option<&Password>,
    ) -> Result<Answer, Error> {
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
        if let Some(password) = password {
            self.set_password(name, password)?;
        }
        self.tagged("CREATE ROLE")
    }

    pub fn alter_role(
        &mut self,
        name: &Name,
        inherit: Option<bool>,
        login: Option<bool>,
        password: Option<&Password>,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        let (id, row) = row_named(self.turn.view(), self.transaction.xid, &key(&name.text))
            .ok_or_else(|| Error::new("42704", format!("role \"{}\" does not exist", name.text)))?;
        let (_, was, allowed) = definition(&row)?;
        self.drop_entry(id)?;
        self.put_role(name, inherit.unwrap_or(was), login.unwrap_or(allowed))?;
        if let Some(password) = password {
            self.set_password(name, password)?;
        }
        self.tagged("ALTER ROLE")
    }

    fn put_role(&mut self, name: &Name, inherit: bool, login: bool) -> Result<(), Error> {
        let key = key(&name.text);
        let sql = Statement::CreateRole(name.clone(), inherit, login, None).to_string();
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
                let schema_dependency = match text_at(&row, 0) {
                    "schema-owner" | "schema-create" | "schema-usage" => text_at(&row, 4) == role,
                    "schema-grant" => {
                        let g = super::schema::read_grant(&row)?;
                        g.role == *role || g.grantor.as_ref() == Some(role)
                    }
                    _ => false,
                };
                if schema_dependency {
                    let schema = &text_at(&row, 2)[64..];
                    return Err(Error::new(
                        "2BP01",
                        format!("role \"{role}\" cannot be dropped because some objects depend on it"),
                    )
                    .detail(format!(
                        "{} schema {schema}",
                        if text_at(&row, 0) == "schema-owner" { "owner of" } else { "privileges for" }
                    )));
                }
                if super::routines::is_function(text_at(&row, 0))
                    && let function = super::routines::definition(&row)?
                    && function.owner.as_ref() == Some(role)
                {
                    let object = self.function_display(&function)?;
                    return Err(Error::new(
                        "2BP01",
                        format!("role \"{role}\" cannot be dropped because some objects depend on it"),
                    )
                    .detail(format!("owner of function {object}")));
                }
                if text_at(&row, 0) == "relation-owner" && text_at(&row, 4) == role {
                    let name = text_at(&row, 2);
                    let kind =
                        row_named(self.turn.view(), xid, name).map_or("table", |(_, r)| super::catalog::sort_of(&r));
                    return Err(Error::new(
                        "2BP01",
                        format!("role \"{role}\" cannot be dropped because some objects depend on it"),
                    )
                    .detail(format!("owner of {kind} {}", self.described(name))));
                }
                if matches!(text_at(&row, 0), "membership" | "admin-membership") {
                    let link = membership(&row)?;
                    if link.grantor.as_ref() == Some(role) && link.member != *role {
                        return Err(Error::new(
                            "2BP01",
                            format!("role \"{role}\" cannot be dropped because some objects depend on it"),
                        )
                        .detail(format!("privileges for membership of role {} in role {}", link.member, link.group)));
                    }
                    if link.group == *role || link.member == *role {
                        self.drop_entry(entry_id)?;
                    }
                }
                if matches!(
                    text_at(&row, 0),
                    "reader" | "table-grant" | "delegated-grant" | "column-grant" | "sequence-grant"
                ) && let grant = permission(&row)?
                    && (grant.role == *role || grant.grantor.as_ref() == Some(role))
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
            self.clear_password(role)?;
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

    /// Propagate a lost ADMIN option only if no independent grant still supplies it.
    fn revoke_dependents(
        &mut self,
        links: &mut Vec<(u64, Membership)>,
        group: &str,
        member: &str,
        cascade: bool,
    ) -> Result<(), Error> {
        let mut pending = vec![member.to_owned()];
        while let Some(grantor) = pending.pop() {
            if links.iter().any(|(_, l)| l.group == group && l.member == grantor && l.admin) {
                continue;
            }
            while let Some(at) =
                links.iter().position(|(_, l)| l.group == group && l.grantor.as_ref() == Some(&grantor))
            {
                if !cascade {
                    return Err(
                        Error::new("2BP01", "dependent privileges exist").hint("Use CASCADE to revoke them too.")
                    );
                }
                let (id, link) = links.remove(at);
                self.drop_entry(id)?;
                if link.admin {
                    pending.push(link.member);
                }
            }
        }
        Ok(())
    }

    // The owner has no role row. Check the caller before mapping an explicit
    // owner name to that representation, including after SET ROLE.
    pub(super) fn grant_source(&self, by: &Grantor, membership: Option<bool>) -> Result<GrantSource, Error> {
        let settings = self.context.settings.borrow();
        let caller = settings.selected_role();
        let login = &self.context.login.user;
        let name = match by {
            Grantor::Implicit => return Ok(GrantSource { role: caller.map(str::to_owned), explicit: false }),
            Grantor::Named(name) => name.text.as_str(),
            Grantor::CurrentUser | Grantor::CurrentRole => caller.unwrap_or(login),
            Grantor::SessionUser => login,
        };
        let owner = name == "postgres" || !settings.restricted && name == login;
        if !owner {
            self.role_inherits(name)?;
        }
        if let Some(who) = caller
            && who != name
        {
            let links = memberships(self.turn.view(), self.transaction.xid)?;
            if owner || !reachable(links.iter().map(|(_, l)| l), who, "USAGE").contains(name) {
                return Err(match membership {
                    Some(true) => {
                        Error::new("42501", format!("permission denied to grant privileges as role \"{name}\"")).detail(
                            format!("Only roles with privileges of role \"{name}\" may grant privileges as this role."),
                        )
                    }
                    Some(false) => Error::new(
                        "42501",
                        format!("permission denied to revoke privileges granted by role \"{name}\""),
                    )
                    .detail(format!(
                        "Only roles with privileges of role \"{name}\" may revoke privileges granted by this role."
                    )),
                    None => Error::new("42501", format!("must inherit privileges of role \"{name}\"")),
                });
            }
        }
        Ok(GrantSource { role: (!owner).then(|| name.to_owned()), explicit: true })
    }

    pub fn grant_roles(
        &mut self,
        groups: &[Name],
        members: &[Name],
        options: MembershipOptions,
        by: &Grantor,
        grant: bool,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        let mut links = memberships(self.turn.view(), self.transaction.xid)?;
        let caller = self.context.settings.borrow().selected_role().map(str::to_owned);
        for group in groups {
            let group = &group.text;
            self.role_inherits(group)?;
            let implicit = if let Some(caller) = &caller {
                let verb = if grant { "grant" } else { "revoke" };
                Some(administrator(links.iter().map(|(_, l)| l), caller, group, "USAGE").ok_or_else(|| {
                    Error::new("42501", format!("permission denied to {verb} role \"{group}\""))
                        .detail(format!("Only roles with the ADMIN option on role \"{group}\" may {verb} this role."))
                })?)
            } else {
                None
            };
            let source = self.grant_source(by, Some(grant))?;
            let grantor = if source.explicit {
                if grant
                    && let Some(role) = &source.role
                    && !links.iter().any(|(_, link)| link.group == *group && link.member == *role && link.admin)
                {
                    return Err(Error::new(
                        "42501",
                        format!("permission denied to grant privileges as role \"{role}\""),
                    )
                    .detail(format!("The grantor must have the ADMIN option on role \"{group}\".")));
                }
                source.role
            } else {
                implicit
            };
            for member in members {
                let member = &member.text;
                let default = self.role_inherits(member)?;
                if grant && reachable(links.iter().map(|(_, link)| link), group, "MEMBER").contains(member.as_str()) {
                    return Err(Error::new("0LP01", format!("role \"{group}\" is a member of role \"{member}\"")));
                }
                if options.admin == Some(true)
                    && let Some(by) = &grantor
                    && back_to_grantor(&links, group, by, member)
                {
                    return Err(Error::new("0LP01", "ADMIN option cannot be granted back to your own grantor"));
                }
                let at = links
                    .iter()
                    .position(|(_, link)| link.group == *group && link.member == *member && link.grantor == grantor);
                let old = at.map(|i| &links[i].1);
                let had_admin = old.is_some_and(|l| l.admin);
                let next = Membership {
                    grantor: grantor.clone(),
                    admin: options.admin.unwrap_or(had_admin),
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
                            grantor.as_ref().unwrap_or(&self.context.login.user)
                        ),
                    ));
                    continue;
                }
                if let Some(i) = at {
                    self.drop_entry(links.swap_remove(i).0)?;
                }
                let keep = grant || options.admin.is_some() || options.inherit.is_some() || options.set.is_some();
                if !grant && had_admin && (!keep || !next.admin) {
                    self.revoke_dependents(&mut links, group, member, options.cascade)?;
                }
                if keep {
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
        by: &Grantor,
        action: GrantAction,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        let source = self.grant_source(by, None)?;
        for role in roles {
            if role.text != "public" {
                self.role_inherits(&role.text)?;
            }
        }
        for name in tables {
            let resolved = self.sought(name);
            let sought = resolved.as_str();
            // An implicit serial counter needs a catalog entry of its own before it can have grants.
            self.unfold_named(sought, "")?;
            let (mut table, entries) = self.close(sought)?.ok_or_else(|| super::define::no_relation(&name.text))?;
            if table.view.is_some() || table.name != sought {
                return Err(Error::unsupported("grants on views or indexes"));
            }
            if sequence && table.sequence.is_none() {
                return Err(super::sequence::not_sequence(&name.text));
            }
            let table = Arc::make_mut(&mut table);
            let before = table.grants.clone();
            for item in rights {
                // GRANT ALL ON a_sequence may omit the SEQUENCE keyword.
                if item.right == "ALL" {
                    let all: &[&str] = if table.sequence.is_some() { &SEQUENCE_RIGHTS } else { &TABLE_RIGHTS };
                    for right in all {
                        self.change_permission(
                            table,
                            &before,
                            &Privilege { right, column: None },
                            roles,
                            action,
                            &source,
                        )?;
                    }
                } else {
                    self.change_permission(table, &before, item, roles, action, &source)?;
                }
            }
            table.grants.sort();
            self.write_definition(entries, table)?;
        }
        self.tagged(if matches!(action, GrantAction::Grant { .. }) { "GRANT" } else { "REVOKE" })
    }

    pub(super) fn owns_relation(&self, table: &Table, who: &str) -> Result<bool, Error> {
        if table.temp_owner.as_deref() == Some(who) {
            return Ok(true);
        }
        self.has_owner(table.owner.as_deref(), who)
    }

    pub(super) fn has_owner(&self, owner: Option<&str>, who: &str) -> Result<bool, Error> {
        let Some(owner) = owner else { return Ok(false) };
        if owner == who {
            return Ok(true);
        }
        let links = memberships(self.turn.view(), self.transaction.xid)?;
        Ok(reachable(links.iter().map(|(_, l)| l), who, "USAGE").contains(owner))
    }

    pub(super) fn require_owner(&self, table: &Table) -> Result<(), Error> {
        if let Some(who) = self.context.settings.borrow().selected_role()
            && !self.owns_relation(table, who)?
        {
            let kind = if table.sequence.is_some() {
                "sequence"
            } else if table.view.is_some() {
                "view"
            } else {
                "table"
            };
            return Err(Error::new("42501", format!("must be owner of {kind} {}", super::schema::bare(&table.name))));
        }
        Ok(())
    }

    pub fn allows(&self, who: &str, table: &Table, wanted: impl Fn(&Permission) -> bool) -> Result<bool, Error> {
        if self.owns_relation(table, who)? {
            return Ok(true);
        }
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
            return Err(denied_relation(table));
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
        if self.owns_relation(table, who)? {
            return Ok(None);
        }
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
            return Err(denied_relation(table));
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
    fn validate_privilege(&self, item: &Privilege) -> Result<(), Error> {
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
        Ok(())
    }
}

impl Work<'_> {
    fn change_permission(
        &mut self,
        table: &mut Table,
        before: &[Permission],
        item: &Privilege,
        roles: &[Name],
        action: GrantAction,
        source: &GrantSource,
    ) -> Result<(), Error> {
        table.validate_privilege(item)?;
        let column = item.column.as_ref().map(|name| name.text.clone());
        let right = item.right;
        let option = matches!(action, GrantAction::Grant { option: true });
        let owner = match source.role.as_deref() {
            None => true,
            Some(who) if source.explicit => table.owner.as_deref() == Some(who),
            Some(who) => self.owns_relation(table, who)?,
        };
        let grantor = if let Some(who) = source.role.as_deref().filter(|_| !owner) {
            let links = memberships(self.turn.view(), self.transaction.xid)?;
            let groups = reachable(links.iter().map(|(_, link)| link), who, "USAGE");
            let mut available = before.iter().filter(|g| {
                (g.applies_to(who) || groups.contains(g.role.as_str())) && (g.column.is_none() || g.column == column)
            });
            let best = available
                .clone()
                .filter(|g| g.option && g.right == right && (!source.explicit || g.role == who))
                .min_by_key(|g| (g.role != who, g.column != column));
            let Some(by) = best else {
                let object = match &column {
                    Some(c) => format!(r#"column "{c}" of relation "{}""#, table.name),
                    None => format!("{} {}", if table.sequence.is_some() { "sequence" } else { "table" }, table.name),
                };
                if available.next().is_none() {
                    return Err(Error::new("42501", format!("permission denied for {object}")));
                }
                let revoke = matches!(action, GrantAction::Revoke { .. });
                let (code, verb) = if revoke { ("01006", "could be revoked") } else { ("01007", "were granted") };
                let object = if column.is_some() { object } else { format!("\"{}\"", table.name) };
                self.notices.push(Error::new(code, format!("no privileges {verb} for {object}")));
                if revoke && column.is_none() && table.sequence.is_none() && COLUMN_RIGHTS.contains(&right) {
                    let system = ["tableoid", "cmax", "xmax", "cmin", "xmin", "ctid"];
                    for name in system.into_iter().chain(table.columns.iter().map(|c| c.name.text.as_str())) {
                        let warning =
                            format!("no privileges {verb} for column \"{name}\" of relation \"{}\"", table.name);
                        self.notices.push(Error::new(code, warning));
                    }
                }
                return Ok(());
            };
            if option && by.column != column {
                return Err(circular());
            }
            Some(by.role.clone())
        } else {
            None
        };
        for role in roles {
            let next = Permission {
                grantor: grantor.clone(),
                role: role.text.clone(),
                right,
                column: column.clone(),
                sequence: table.sequence.is_some(),
                option,
            };
            match action {
                GrantAction::Grant { .. } => Permission::grant(&mut table.grants, next)?,
                GrantAction::Revoke { option_only, cascade } => {
                    Permission::revoke(&mut table.grants, &next, option_only, cascade)?
                }
            }
        }
        Ok(())
    }
}

fn circular() -> Error {
    Error::new("0LP01", "grant options cannot be granted back to your own grantor")
}

impl Permission {
    /// A revoke follows the edges that lost their last source of grant authority.
    pub(super) fn revoke(grants: &mut Vec<Self>, target: &Permission, only: bool, cascade: bool) -> Result<(), Error> {
        let mut lost = Vec::new();
        grants.retain_mut(|g| {
            if g.grantor != target.grantor
                || g.role != target.role
                || g.right != target.right
                || target.column.is_some() && g.column != target.column
            {
                return true;
            }
            if g.option {
                lost.push((g.role.clone(), g.column.clone()));
            }
            g.option = false;
            only
        });
        while let Some((who, column)) = lost.pop() {
            if grants.iter().any(|g| g.role == who && g.option && g.right == target.right && g.column == column) {
                continue;
            }
            let dependent =
                |g: &Permission| g.grantor.as_ref() == Some(&who) && g.right == target.right && g.column == column;
            if !cascade && grants.iter().any(dependent) {
                return Err(Error::new("2BP01", "dependent privileges exist").hint("Use CASCADE to revoke them too."));
            }
            grants.retain(|g| {
                if !dependent(g) {
                    return true;
                }
                if g.option {
                    lost.push((g.role.clone(), g.column.clone()));
                }
                false
            });
        }
        Ok(())
    }

    pub(super) fn grant(grants: &mut Vec<Self>, next: Permission) -> Result<(), Error> {
        if next.option {
            if next.role == "public" {
                return Err(Error::new("0LP01", "grant options can only be granted to roles"));
            }
            let mut seen = HashSet::new();
            let mut todo: Vec<_> = next.grantor.iter().collect();
            while let Some(who) = todo.pop() {
                if who == &next.role {
                    return Err(circular());
                }
                if seen.insert(who) {
                    todo.extend(
                        grants
                            .iter()
                            .filter(|g| g.role == *who && g.right == next.right && g.column == next.column && g.option)
                            .filter_map(|g| g.grantor.as_ref()),
                    );
                }
            }
        }
        if let Some(existing) = grants.iter_mut().find(|g| {
            g.role == next.role && g.grantor == next.grantor && g.right == next.right && g.column == next.column
        }) {
            existing.option |= next.option;
        } else {
            grants.push(next);
        }
        Ok(())
    }
}
