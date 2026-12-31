//! Public relations keep their original catalog keys. A qualified key separates
//! the two SQL identifiers with a byte that neither identifier may contain.
use super::ast::{Counting, From, GrantAction, Grantor, Name, Part, SchemaRights, Statement};
use super::catalog::{SCHEMA, SCHEMA_NAME, Table, entry, row_named};
use super::catalog::{misfit, rows_of, statement, text_at};
use super::roles::Permission;
use super::run::{Row, Work, failure, size_in_log};
use crate::Value;
use crate::{Answer, Error};
use lemmadb_core::lemma_core::Outcome;

pub(super) const SEP: char = '\u{1f}';

pub fn key(schema: &str) -> String {
    format!("{:64}{schema}", "namespace:")
}

pub fn metadata_key(kind: &str, schema: &str, role: &str) -> String {
    if kind == "schema-owner" {
        format!("{:64}{schema}", "schema-owner:")
    } else {
        format!("{:64}{}:{schema}{role}", format!("{kind}:"), schema.len())
    }
}

pub fn of(name: &str) -> &str {
    name.split_once(SEP).map_or("public", |n| n.0)
}
pub fn bare(name: &str) -> &str {
    name.split_once(SEP).map_or(name, |n| n.1)
}
pub fn join(schema: &str, name: &str) -> String {
    if schema == "public" { name.to_string() } else { format!("{schema}{SEP}{name}") }
}
pub fn physical(name: &Name) -> String {
    join(name.schema.as_deref().unwrap_or("public"), &name.text)
}
pub fn qualified(name: &str) -> Name {
    Name::new(bare(name), 0).of(Name::new(of(name), 0))
}
pub fn stored(name: &str) -> Name {
    if name.contains(SEP) { qualified(name) } else { Name::new(name, 0) }
}

fn grant_sql(schema: &str, grant: &Permission) -> Statement {
    Statement::SchemaGrant(
        vec![Name::new(schema, 0)],
        vec![Name::new(&grant.role, 0)],
        if grant.right == "CREATE" { SchemaRights::Create } else { SchemaRights::Usage },
        grant.grantor.as_ref().map_or(Grantor::Implicit, |by| Grantor::Named(Name::new(by, 0))),
        GrantAction::Grant { option: grant.option },
    )
}

fn grant_row(schema: &str, grant: &Permission) -> Row {
    if grant.grantor.is_none() && !grant.option {
        let kind = if grant.right == "CREATE" { "schema-create" } else { "schema-usage" };
        return entry(kind, &metadata_key(kind, schema, &grant.role), &key(schema), 0, Some(grant.role.clone()));
    }
    let sql = grant_sql(schema, grant).to_string();
    entry("schema-grant", &format!("{:64}{sql}", "schema-grant:"), &key(schema), 0, Some(sql))
}

pub(super) fn read_grant(row: &[Value]) -> Result<Permission, Error> {
    let bad = || misfit("invalid schema grant");
    let schema = text_at(row, 2).get(64..).ok_or_else(bad)?;
    let (role, right, grantor, option) = match text_at(row, 0) {
        kind @ ("schema-usage" | "schema-create") => {
            (text_at(row, 4).to_string(), if kind == "schema-create" { "CREATE" } else { "USAGE" }, None, false)
        }
        "schema-grant" => {
            let Some(Statement::SchemaGrant(_, roles, rights, by, GrantAction::Grant { option })) = statement(row)?
            else {
                return Err(bad());
            };
            let right = match rights {
                SchemaRights::Usage => "USAGE",
                SchemaRights::Create => "CREATE",
                _ => return Err(bad()),
            };
            let by = match by {
                Grantor::Implicit => None,
                Grantor::Named(by) => Some(by.text),
                _ => return Err(bad()),
            };
            (roles.into_iter().next().ok_or_else(bad)?.text, right, by, option)
        }
        _ => return Err(bad()),
    };
    let grant = Permission { role, right, grantor, option, column: None, sequence: false };
    let expected = grant_row(schema, &grant);
    if [0, 1, 2, 4].iter().any(|&at| text_at(&expected, at) != text_at(row, at))
        || super::catalog::number_at(row, 3) != 0
        || grant.role == "public" && option
    {
        return Err(bad());
    }
    Ok(grant)
}

pub(super) fn restore_grants(
    schema: &str,
    mut pending: Vec<Permission>,
    objects: &mut Vec<String>,
) -> Result<(), Error> {
    pending.sort();
    let mut options = std::collections::BTreeSet::new();
    while !pending.is_empty() {
        let next = pending
            .iter()
            .position(|g| g.grantor.as_ref().is_none_or(|by| options.contains(&(by.clone(), g.right))))
            .ok_or_else(|| misfit("missing grant option on schema"))?;
        let grant = pending.remove(next);
        objects.push(grant_sql(schema, &grant).to_string());
        if grant.option {
            options.insert((grant.role, grant.right));
        }
    }
    Ok(())
}

impl Work<'_> {
    pub(super) fn has_schema(&self, schema: &str) -> bool {
        row_named(self.turn.view(), self.transaction.xid, &key(schema)).is_some()
    }

    pub(super) fn creator(&self) -> Option<String> {
        self.context.settings.borrow().selected_role().map(str::to_owned)
    }

    fn schema_owner(&self, schema: &str) -> Option<String> {
        let (_, row) = row_named(self.turn.view(), self.transaction.xid, &metadata_key("schema-owner", schema, ""))?;
        Some(super::catalog::text_at(&row, 4).to_string())
    }

    pub(super) fn owns_schema(&self, schema: &str, who: &str) -> bool {
        let Some(owner) = self.schema_owner(schema) else { return false };
        if owner == who {
            return true;
        }
        let Ok(links) = super::roles::memberships(self.turn.view(), self.transaction.xid) else { return false };
        super::roles::reachable(links.iter().map(|(_, link)| link), who, "USAGE").contains(owner.as_str())
    }

    pub(super) fn require_schema_owner(&self, schema: &str) -> Result<(), Error> {
        if let Some(who) = self.context.settings.borrow().selected_role()
            && !self.owns_schema(schema, who)
        {
            return Err(Error::new("42501", format!("must be owner of schema {schema}")));
        }
        Ok(())
    }

    pub(super) fn schema_access(&self, schema: &str, who: &str) -> bool {
        self.schema_privilege(schema, who, "USAGE", false)
    }

    pub(super) fn schema_privilege(&self, schema: &str, who: &str, right: &str, option: bool) -> bool {
        if schema == "public" && right == "USAGE" && !option || self.owns_schema(schema, who) {
            return true;
        }
        let (db, xid) = (self.turn.view(), self.transaction.xid);
        let Ok(links) = super::roles::memberships(db, xid) else { return false };
        let groups = super::roles::reachable(links.iter().map(|(_, link)| link), who, "USAGE");
        rows_of(db, xid, &key(schema)).into_iter().any(|(_, row)| {
            matches!(text_at(&row, 0), "schema-grant" | "schema-usage" | "schema-create")
                && read_grant(&row).is_ok_and(|g| {
                    g.right == right
                        && (!option || g.option)
                        && (g.role == "public" || g.role == who || groups.contains(g.role.as_str()))
                })
        })
    }

    pub(super) fn require_create(&self, schema: &str) -> Result<(), Error> {
        if let Some(who) = self.context.settings.borrow().selected_role()
            && !self.schema_privilege(schema, who, "CREATE", false)
        {
            return Err(Error::new("42501", format!("permission denied for schema {schema}")));
        }
        Ok(())
    }

    pub fn schema_grant(
        &mut self,
        schemas: &[Name],
        roles: &[Name],
        rights: SchemaRights,
        by: &Grantor,
        action: GrantAction,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        let source = self.grant_source(by, None)?;
        let grant = matches!(action, GrantAction::Grant { .. });
        let option = matches!(action, GrantAction::Grant { option: true });
        let rights: &[&str] = match rights {
            SchemaRights::Usage => &["USAGE"],
            SchemaRights::Create => &["CREATE"],
            SchemaRights::All => &["USAGE", "CREATE"],
        };
        for name in schemas {
            let schema = &name.text;
            if matches!(schema.as_str(), "pg_catalog" | "information_schema") {
                return Err(Error::unsupported("changing system schema permissions").at(name.at));
            }
            if schema != "public" && !self.has_schema(schema) {
                return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")));
            }
            let owner = self.schema_owner(schema);
            let is_owner = source.role.as_deref().is_none_or(|who| {
                if source.explicit { owner.as_deref() == Some(who) } else { self.owns_schema(schema, who) }
            });
            let mut original = Vec::new();
            for (id, row) in rows_of(self.turn.view(), self.transaction.xid, &key(schema)) {
                if matches!(text_at(&row, 0), "schema-grant" | "schema-create" | "schema-usage") {
                    original.push((id, read_grant(&row)?));
                }
            }
            let mut grants: Vec<_> = original.iter().map(|(_, g)| g.clone()).collect();
            let links = super::roles::memberships(self.turn.view(), self.transaction.xid)?;
            let actor = source.role.as_deref().unwrap_or("postgres");
            let groups = super::roles::reachable(links.iter().map(|(_, l)| l), actor, "USAGE");
            let available = |g: &Permission| g.role == actor || !source.explicit && groups.contains(g.role.as_str());
            let mut skipped = 0;
            for &right in rights {
                let grantor = if is_owner {
                    None
                } else {
                    let best = original
                        .iter()
                        .map(|(_, g)| g)
                        .filter(|g| g.right == right && g.option && available(g))
                        .min_by_key(|g| g.role != actor);
                    let Some(found) = best else {
                        if schema != "public" && !original.iter().any(|(_, g)| g.role == "public" || available(g)) {
                            return Err(Error::new("42501", format!("permission denied for schema {schema}")));
                        }
                        skipped += 1;
                        continue;
                    };
                    Some(found.role.clone())
                };
                for role in roles {
                    let who = &role.text;
                    if who != "public" && super::roles::find(self.turn.view(), self.transaction.xid, who).is_none() {
                        return Err(Error::new("42704", format!("role \"{who}\" does not exist")));
                    }
                    if owner.as_ref() == Some(who) {
                        if !grant {
                            return Err(Error::unsupported("revoking the schema owner's own privileges"));
                        }
                        continue;
                    }
                    if schema == "public" && right == "USAGE" && who == "public" && !option {
                        if !grant {
                            return Err(Error::unsupported("revoking PUBLIC access to the public schema"));
                        }
                        continue;
                    }
                    let next = Permission {
                        role: who.clone(),
                        right,
                        grantor: grantor.clone(),
                        option,
                        column: None,
                        sequence: false,
                    };
                    match action {
                        GrantAction::Grant { .. } => Permission::grant(&mut grants, next)?,
                        GrantAction::Revoke { option_only, cascade } => {
                            Permission::revoke(&mut grants, &next, option_only, cascade)?
                        }
                    }
                }
            }
            if skipped > 0 {
                let (code, verb) = if grant { ("01007", "were granted") } else { ("01006", "could be revoked") };
                let count = if skipped == rights.len() { "no" } else { "not all" };
                self.notices.push(Error::new(code, format!("{count} privileges {verb} for \"{schema}\"")));
            }
            for (id, g) in &original {
                if !grants.contains(g) {
                    self.drop_entry(*id)?;
                }
            }
            for g in &grants {
                if !original.iter().any(|(_, old)| old == g) {
                    self.add_entry(grant_row(schema, g))?;
                }
            }
        }
        self.tagged(if grant { "GRANT" } else { "REVOKE" })
    }

    fn owner_role(&self, role: Option<&Name>) -> Result<Option<String>, Error> {
        let Some(role) = role else { return Ok(self.creator()) };
        let who = &role.text;
        if who == "postgres" || !self.context.settings.borrow().restricted && *who == self.context.login.user {
            Ok(None)
        } else if super::roles::find(self.turn.view(), self.transaction.xid, who).is_some() {
            Ok(Some(who.clone()))
        } else {
            Err(Error::new("42704", format!("role \"{who}\" does not exist")))
        }
    }

    fn put_schema_owner(&mut self, schema: &str, role: String) -> Result<(), Error> {
        let name = metadata_key("schema-owner", schema, "");
        self.add_entry(entry("schema-owner", &name, &key(schema), 0, Some(role)))
    }

    pub fn alter_schema_owner(&mut self, name: &Name, role: Option<&Name>) -> Result<Answer, Error> {
        self.guard_objects()?;
        let schema = &name.text;
        if schema == "public" {
            return Err(Error::unsupported("changing the owner of the public schema"));
        }
        if !self.has_schema(schema) {
            return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")));
        }
        self.require_schema_owner(schema)?;
        let new = self.owner_role(role)?;
        if self.schema_owner(schema) != new {
            if self.creator().is_some() {
                let target = new.as_deref().unwrap_or("postgres");
                return Err(Error::new("42501", format!("must be able to SET ROLE \"{target}\"")));
            }
            // The owner is implicit in grants. A former delegate who takes ownership
            // now grants as owner, and its old grants can overlap the owner's.
            let mut grants = Vec::new();
            for (id, row) in rows_of(self.turn.view(), self.transaction.xid, &key(schema)) {
                match text_at(&row, 0) {
                    "schema-owner" => self.drop_entry(id)?,
                    "schema-grant" | "schema-usage" | "schema-create" => {
                        let mut grant = read_grant(&row)?;
                        self.drop_entry(id)?;
                        if new.as_ref() == Some(&grant.role) {
                            continue;
                        }
                        if grant.grantor == new {
                            grant.grantor = None;
                        }
                        Permission::grant(&mut grants, grant)?;
                    }
                    _ => {}
                }
            }
            for grant in grants {
                self.add_entry(grant_row(schema, &grant))?;
            }
            if let Some(role) = new {
                self.put_schema_owner(schema, role)?;
            }
        }
        self.tagged("ALTER SCHEMA")
    }

    pub fn create_schema(&mut self, name: &Name, if_not_exists: bool, owner: Option<&Name>) -> Result<Answer, Error> {
        self.guard_objects()?;
        let schema = &name.text;
        let owner = self.owner_role(owner)?;
        if schema.starts_with("pg_") {
            return Err(Error::new("42939", format!("unacceptable schema name \"{schema}\""))
                .detail("The prefix \"pg_\" is reserved for system schemas."));
        }
        if schema == "public" || schema == "information_schema" || self.has_schema(schema) {
            let there = Error::new("42P06", format!("schema \"{schema}\" already exists"));
            if if_not_exists {
                self.skipped(there);
            } else if schema != "public" || !self.everything("public").is_empty() {
                return Err(there);
            }
        } else {
            let key = key(schema);
            self.add_entry(entry("namespace", &key, &key, 0, Some(schema.clone())))?;
            if let Some(role) = owner {
                self.put_schema_owner(schema, role)?;
            }
        }
        self.tagged("CREATE SCHEMA")
    }

    pub fn path_names(&self) -> Vec<String> {
        self.search_path(false)
    }

    /// Include pg_temp when explicitly requested for relation lookup or creation.
    pub(super) fn search_path(&self, include_temp: bool) -> Vec<String> {
        let settings = self.context.settings.borrow();
        let role = settings.selected_role();
        let mut path = Vec::new();
        for mut schema in settings.path() {
            if schema == "$user" {
                schema = role.unwrap_or(&self.context.login.user).to_string()
            }
            if (matches!(schema.as_str(), "public" | "pg_catalog" | "information_schema")
                || include_temp && schema == "pg_temp"
                || self.has_schema(&schema) && role.is_none_or(|who| self.schema_access(&schema, who)))
                && !path.contains(&schema)
            {
                path.push(schema);
            }
        }
        path
    }

    pub fn for_create(&mut self, name: &Name) -> Result<Name, Error> {
        let schema = match &name.schema {
            Some(explicit) => explicit.clone(),
            None => self
                .path_names()
                .into_iter()
                .next()
                .ok_or_else(|| Error::new("3F000", "no schema has been selected to create in").at(name.at))?,
        };
        if schema == "public" {
            if self.creator().is_some() {
                self.guard_objects()?;
                self.require_create(&schema)?;
            }
            return Ok(name.clone());
        }
        if matches!(schema.as_str(), "pg_catalog" | "information_schema" | "pg_temp") {
            return Err(Error::unsupported(format!("a table in {schema}")).at(name.at));
        }
        self.guard_objects()?;
        if !self.has_schema(&schema) {
            return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")).at(name.at));
        }
        self.require_create(&schema)?;
        Ok(Name::known(&join(&schema, &name.text)))
    }

    pub fn sought(&self, name: &Name) -> String {
        if name.schema.is_some() {
            return physical(name);
        }
        if name.text == SCHEMA_NAME {
            return name.text.clone();
        }
        let mut fallback = String::new();
        for schema in self.path_names() {
            let candidate = join(&schema, &name.text);
            if row_named(self.turn.view(), self.transaction.xid, &candidate).is_some()
                || self.implied(&candidate).is_some()
                || self.is_composite(&candidate)
            {
                return candidate;
            }
            if schema == "public" {
                fallback = candidate
            }
        }
        fallback
    }

    pub fn described(&self, name: &str) -> String {
        let short = Name::new(bare(name), 0);
        if self.path_names().iter().any(|schema| schema == of(name))
            && (self.sought(&short) == name || row_named(self.turn.view(), self.transaction.xid, name).is_none())
        {
            short.to_string()
        } else {
            qualified(name).to_string()
        }
    }
}

/// A schema can also occur in a table that stays put, for example in a foreign key.
struct Rename<'a> {
    old: &'a str,
    new: &'a str,
    changed: bool,
}

impl Rename<'_> {
    fn physical(&mut self, name: &mut String) {
        if of(name) == self.old {
            *name = join(self.new, bare(name));
            self.changed = true;
        }
    }

    fn qualified(&mut self, name: &mut Name) {
        if name.schema.as_deref() == Some(self.old) {
            name.schema = Some(self.new.to_owned());
            self.changed = true;
        }
    }

    fn references(&mut self, table: &mut Table) {
        if let Some((_, bounds)) = &mut table.bound {
            self.physical(&mut bounds.parent.text);
        }
        for (trigger, _) in &mut table.triggers {
            self.qualified(&mut trigger.function);
        }
        for key in &mut table.foreign {
            self.physical(&mut key.parent.text);
        }
        for index in &mut table.indexes {
            self.physical(&mut index.name);
            if let Some(parent) = &mut index.parent {
                self.physical(parent);
            }
        }
        if let Some(view) = &mut table.view {
            view.each(&mut |part| {
                if let Part::Source(source) = part
                    && let From::Table(name) = &mut source.from
                {
                    self.qualified(name);
                }
            });
        }
    }

    fn columns(&mut self, table: &mut Table) {
        for column in &mut table.columns {
            if let Some(name) = &mut column.domain {
                self.qualified(name);
            }
            if let Some(label) = &mut column.label
                && column.identity.is_some()
            {
                self.physical(&mut label.text);
            }
            for option in &mut column.options {
                if let Counting::Called(sequence) = option {
                    self.physical(&mut sequence.text);
                }
            }
            if let Some(default) = &mut column.default {
                super::sequence::each_name(default, &mut |text| {
                    if let Ok(mut name) = super::parse::relation_name(text, 0)
                        && name.schema.as_deref() == Some(self.old)
                    {
                        self.qualified(&mut name);
                        *text = name.to_string();
                    }
                });
            }
        }
    }

    fn table(&mut self, table: &mut Table) -> bool {
        self.changed = false;
        self.physical(&mut table.name);
        self.references(table);
        self.columns(table);
        if let Some(seq) = &mut table.sequence {
            self.physical(&mut seq.name);
            self.physical(&mut seq.table);
            if let Some((owner, _)) = &mut seq.owner {
                self.physical(&mut owner.text);
            }
        }
        self.changed
    }
}

impl Work<'_> {
    fn rename_relations(&mut self, old: &str, new: &str) -> Result<(), Error> {
        let names = self.close_each(|work| {
            let mut change = Rename { old, new, changed: false };
            let mut names = Vec::new();
            let db = work.turn.view();
            let xid = work.transaction.xid;
            for (_, row) in db.scan(xid, SCHEMA).ok_or_else(|| misfit("missing catalog"))? {
                if text_at(&row, 0) != "table" {
                    continue;
                }
                work.limits.check()?;
                let name = text_at(&row, 1);
                let table = work.kept().table(db, xid, name)?.ok_or_else(|| misfit("missing relation"))?;
                if of(name) == old || change.table(&mut Table::clone(&table)) {
                    names.push(name.to_owned());
                }
            }
            names.sort();
            Ok(names)
        })?;
        let mut change = Rename { old, new, changed: false };
        for name in names {
            let Some((before, entries)) = self.close(&name)? else { continue };
            let mut after = Table::clone(&before);
            if !change.table(&mut after) {
                continue;
            }
            self.write_definition(entries, &after)?;
        }
        Ok(())
    }

    /// Preserve each type's catalog row number. Expressions use it to find the enum labels.
    fn rename_types_and_functions(&mut self, old: &str, new: &str) -> Result<(), Error> {
        let xid = self.transaction.xid;
        for (id, row) in self.turn.view().scan(xid, SCHEMA).ok_or_else(|| misfit("missing catalog"))? {
            let kind = text_at(&row, 0);
            let row = if super::routines::is_function(kind) {
                let mut function = super::routines::definition(&row)?;
                if function.schema() != old {
                    continue;
                }
                function.name.schema = Some(new.to_owned());
                function.row()
            } else if kind == "composite" {
                let mut shape = super::composite::definition(&row)?;
                if shape.name.schema.as_deref() != Some(old) {
                    continue;
                }
                shape.name.schema = Some(new.to_owned());
                shape.row()
            } else if super::enums::is_enum(kind) {
                let mut labels = super::enums::definition(id, &row)?;
                if labels.name.schema.as_deref() != Some(old) {
                    continue;
                }
                labels.name.schema = Some(new.to_owned());
                labels.row()
            } else if super::domains::is_domain(kind) {
                let (mut name, domain) = super::domains::definition(&row)?;
                if name.schema.as_deref() != Some(old) {
                    continue;
                }
                name.schema = Some(new.to_owned());
                domain.row(&name)
            } else {
                continue;
            };
            let size = size_in_log(&row);
            match self.turn.update(xid, SCHEMA, id, row) {
                Outcome::Done => self.wrote_definition(size)?,
                Outcome::Blocked(_) | Outcome::Missing => return Err(failure(Outcome::Conflict)),
                other => return Err(failure(other)),
            }
        }
        Ok(())
    }

    fn rename_privileges(&mut self, old: &str, new: &str) -> Result<(), Error> {
        let target = key(new);
        let rows = rows_of(self.turn.view(), self.transaction.xid, &key(old));
        self.add_entry(entry("namespace", &target, &target, 0, Some(new.to_owned())))?;
        for (id, row) in rows {
            match text_at(&row, 0) {
                "namespace" => {}
                "schema-owner" => self.put_schema_owner(new, text_at(&row, 4).to_owned())?,
                "schema-grant" | "schema-usage" | "schema-create" => {
                    self.add_entry(grant_row(new, &read_grant(&row)?))?
                }
                _ => return Err(misfit("unknown schema entry")),
            }
            self.drop_entry(id)?;
        }
        Ok(())
    }

    pub fn rename_schema(&mut self, name: &Name, to: &Name) -> Result<Answer, Error> {
        self.guard_objects()?;
        let (old, new) = (name.text.as_str(), to.text.as_str());
        if matches!(old, "public" | "information_schema" | "pg_catalog" | "pg_temp") {
            return Err(Error::unsupported("renaming a system schema or public").at(name.at));
        }
        if !self.has_schema(old) {
            return Err(Error::new("3F000", format!("schema \"{old}\" does not exist")));
        }
        if self.has_schema(new) || matches!(new, "public" | "information_schema" | "pg_catalog") {
            return Err(Error::new("42P06", format!("schema \"{new}\" already exists")));
        }
        if new.starts_with("pg_") {
            return Err(Error::new("42939", format!("unacceptable schema name \"{new}\""))
                .detail("The prefix \"pg_\" is reserved for system schemas."));
        }
        self.require_schema_owner(old)?;
        // Renaming also requires CREATE on the database, which only its owner has here.
        if self.creator().is_some() {
            return Err(Error::new("42501", format!("permission denied for database {}", self.context.login.database)));
        }
        self.rename_relations(old, new)?;
        self.rename_types_and_functions(old, new)?;
        self.rename_privileges(old, new)?;
        self.tagged("ALTER SCHEMA")
    }
}
