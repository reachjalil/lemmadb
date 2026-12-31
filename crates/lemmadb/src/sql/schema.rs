//! Public relations keep their original catalog keys. A qualified key separates
//! the two SQL identifiers with a byte that neither identifier may contain.
use super::ast::{Name, SchemaRights};
use super::catalog::{SCHEMA_NAME, entry, row_named};
use super::run::Work;
use crate::{Answer, Error};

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
        self.schema_right(schema, who, "schema-usage")
    }

    pub(super) fn schema_right(&self, schema: &str, who: &str, kind: &str) -> bool {
        if schema == "public" && kind == "schema-usage" {
            return true;
        }
        let (db, xid) = (self.turn.view(), self.transaction.xid);
        let owner = self.schema_owner(schema);
        let allowed = |role: &str| {
            owner.as_deref() == Some(role) || row_named(db, xid, &metadata_key(kind, schema, role)).is_some()
        };
        if allowed("public") || allowed(who) {
            return true;
        }
        let Ok(links) = super::roles::memberships(db, xid) else { return false };
        super::roles::reachable(links.iter().map(|(_, link)| link), who, "USAGE").into_iter().any(allowed)
    }

    pub(super) fn require_create(&self, schema: &str) -> Result<(), Error> {
        if let Some(who) = self.context.settings.borrow().selected_role()
            && !self.schema_right(schema, who, "schema-create")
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
        grant: bool,
    ) -> Result<Answer, Error> {
        self.guard_objects()?;
        let kinds: &[&str] = match rights {
            SchemaRights::All => &["schema-usage", "schema-create"],
            SchemaRights::Usage => &["schema-usage"],
            SchemaRights::Create => &["schema-create"],
        };
        for name in schemas {
            let schema = &name.text;
            if matches!(schema.as_str(), "pg_catalog" | "information_schema") {
                return Err(Error::unsupported("changing system schema permissions"));
            }
            if schema != "public" && !self.has_schema(schema) {
                return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")));
            }
            self.require_schema_owner(schema)?;
            for role in roles {
                let who = &role.text;
                if who != "public" && super::roles::find(self.turn.view(), self.transaction.xid, who).is_none() {
                    return Err(Error::new("42704", format!("role \"{who}\" does not exist")));
                }
                for &kind in kinds {
                    if schema == "public" && kind == "schema-usage" {
                        if !grant && who == "public" {
                            return Err(Error::unsupported("revoking PUBLIC access to the public schema"));
                        }
                        continue;
                    }
                    if self.schema_owner(schema).as_ref() == Some(who) {
                        if !grant {
                            return Err(Error::unsupported("revoking the schema owner's own privileges"));
                        }
                        continue;
                    }
                    let record = metadata_key(kind, schema, who);
                    match (row_named(self.turn.view(), self.transaction.xid, &record), grant) {
                        (Some((id, _)), false) => self.drop_entry(id)?,
                        (None, true) => self.add_entry(entry(kind, &record, &key(schema), 0, Some(who.clone())))?,
                        _ => {}
                    }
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
            for (id, row) in super::catalog::rows_of(self.turn.view(), self.transaction.xid, &key(schema)) {
                if super::catalog::text_at(&row, 0) == "schema-owner"
                    || new.as_deref() == Some(super::catalog::text_at(&row, 4))
                        && super::catalog::text_at(&row, 0) != "namespace"
                {
                    self.drop_entry(id)?;
                }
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
        let settings = self.context.settings.borrow();
        let role = settings.selected_role();
        let mut path = Vec::new();
        for mut schema in settings.path() {
            if schema == "$user" {
                schema = role.unwrap_or(&self.context.login.user).to_string()
            }
            if (matches!(schema.as_str(), "public" | "pg_catalog" | "information_schema")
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
