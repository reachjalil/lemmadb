//! Public relations keep their original catalog keys. A qualified key separates
//! the two SQL identifiers with a byte that neither identifier may contain.
use super::ast::Name;
use super::catalog::{SCHEMA_NAME, entry, row_named};
use super::run::Work;
use crate::{Answer, Error};

pub(super) const SEP: char = '\u{1f}';

pub fn key(schema: &str) -> String {
    format!("{:64}{schema}", "namespace:")
}

pub fn usage_key(schema: &str, role: &str) -> String {
    format!("{:64}{}:{schema}{role}", "schema-usage:", schema.len())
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

    pub(super) fn schema_access(&self, schema: &str, who: &str) -> bool {
        let (db, xid) = (self.turn.view(), self.transaction.xid);
        let allowed = |role: &str| row_named(db, xid, &usage_key(schema, role)).is_some();
        if allowed("public") || allowed(who) {
            return true;
        }
        let Ok(links) = super::roles::memberships(db, xid) else { return false };
        super::roles::reachable(links.iter().map(|(_, link)| link), who, "USAGE").into_iter().any(allowed)
    }

    pub fn schema_usage(&mut self, schemas: &[Name], roles: &[Name], grant: bool) -> Result<Answer, Error> {
        self.guard_objects()?;
        for name in schemas {
            let schema = &name.text;
            if matches!(schema.as_str(), "public" | "pg_catalog" | "information_schema") {
                return Err(Error::unsupported("changing built-in schema permissions"));
            }
            if !self.has_schema(schema) {
                return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")));
            }
            for role in roles {
                let who = &role.text;
                let (db, xid) = (self.turn.view(), self.transaction.xid);
                if who != "public" && super::roles::find(db, xid, who).is_none() {
                    return Err(Error::new("42704", format!("role \"{who}\" does not exist")));
                }
                let key = usage_key(schema, who);
                match (row_named(db, xid, &key), grant) {
                    (Some((id, _)), false) => self.drop_entry(id)?,
                    (None, true) => {
                        self.add_entry(entry("schema-usage", &key, &self::key(schema), 0, Some(who.clone())))?
                    }
                    _ => {}
                }
            }
        }
        self.tagged(if grant { "GRANT" } else { "REVOKE" })
    }

    pub fn create_schema(&mut self, name: &Name, if_not_exists: bool) -> Result<Answer, Error> {
        self.guard_objects()?;
        let schema = &name.text;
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
            return Ok(name.clone());
        }
        if matches!(schema.as_str(), "pg_catalog" | "information_schema" | "pg_temp") {
            return Err(Error::unsupported(format!("a table in {schema}")).at(name.at));
        }
        self.guard_objects()?;
        if !self.has_schema(&schema) {
            return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")).at(name.at));
        }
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
