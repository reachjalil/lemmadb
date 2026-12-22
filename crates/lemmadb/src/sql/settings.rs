//! SET and SHOW: what programs want to know or to change when they connect.
//!
//! LemmaDB has one time zone, one encoding and so on. So a setting takes only the values that it really
//! follows, and anything else is an error instead of a surprise later.

use super::ast::{Isolation, Statement};
use super::bind::SERVER_VERSION;
use super::types::Type;
use crate::{Answer, Column, Error, Value};
use std::collections::BTreeMap;

/// The name of a setting, its value at first, and the others that it takes. `*` is any, and `!` is none: it
/// can't be set. Behind a `=` is how PostgreSQL shows a value.
const SETTINGS: [(&str, &str, &str); 24] = [
    ("application_name", "", "*"),
    ("bytea_output", "hex", ""),
    ("client_encoding", "UTF8", "utf-8=UTF8|unicode=UTF8"),
    ("client_min_messages", "notice", "debug5|debug4|debug3|debug2|debug1|log|warning|error"),
    ("DateStyle", "ISO, MDY", "iso=ISO, MDY|ISO, DMY|ISO, YMD"),
    ("default_transaction_isolation", "read committed", "repeatable read|read uncommitted"),
    ("default_transaction_read_only", "off", "false=off"),
    ("extra_float_digits", "1", "2|3"),
    ("idle_in_transaction_session_timeout", "0", ""),
    ("in_hot_standby", "off", "!"),
    ("integer_datetimes", "on", "!"),
    ("IntervalStyle", "postgres", ""),
    ("is_superuser", "off", "!"),
    ("lock_timeout", "0", ""),
    ("max_identifier_length", "63", "!"),
    (
        "search_path",
        "\"$user\", public",
        "$user, public=\"$user\", public|public|public, pg_catalog|pg_catalog, public",
    ),
    ("server_encoding", "UTF8", "!"),
    ("server_version", SERVER_VERSION, "!"),
    ("server_version_num", "180000", "!"),
    ("standard_conforming_strings", "on", "true=on"),
    ("statement_timeout", "0", ""),
    ("synchronous_commit", "on", "off|local|remote_write|remote_apply"),
    ("TimeZone", "UTC", "GMT|Etc/UTC"),
    ("transaction_read_only", "off", "false=off"),
];

const ISOLATION: &str = "transaction_isolation";
const DEFAULT_ISOLATION: &str = "default_transaction_isolation";

/// The settings of a session that aren't what they are for everybody at first
#[derive(Clone, Default)]
pub struct Settings {
    now: BTreeMap<&'static str, String>,
    /// Those that the client asked for as it connected, which RESET goes back to
    start: BTreeMap<&'static str, String>,
}

type Entry = &'static (&'static str, &'static str, &'static str);

fn entry(name: &str) -> Result<Entry, Error> {
    let found = SETTINGS.iter().find(|(other, ..)| other.eq_ignore_ascii_case(name));
    found.ok_or_else(|| Error::new("42704", format!("unrecognized configuration parameter \"{name}\"")))
}

/// The value as PostgreSQL shows it, if the setting takes it
fn accepted((name, first, others): Entry, value: &str) -> Result<String, Error> {
    if *others == "!" {
        return Err(Error::new("55P02", format!("parameter \"{name}\" cannot be changed")));
    }
    let same = |one: &&str| one.split('=').next().is_some_and(|one| one.eq_ignore_ascii_case(value.trim()));
    let shown = |one: &str| one.rsplit('=').next().unwrap_or(one).to_string();
    if *others == "*" {
        return Ok(value.to_string());
    }
    if let Some(found) = [*first].into_iter().chain(others.split('|')).filter(|one| !one.is_empty()).find(same) {
        return Ok(shown(found));
    }
    if *name == DEFAULT_ISOLATION && value.eq_ignore_ascii_case("serializable") {
        return Err(Error::unsupported("the isolation level SERIALIZABLE"));
    }
    let error = Error::new("22023", format!("invalid value for parameter \"{name}\": \"{value}\""));
    Err(error.hint(if *name == DEFAULT_ISOLATION {
        "Available values: serializable, repeatable read, read committed, read uncommitted.".to_string()
    } else {
        let mut all: Vec<String> = [*first].into_iter().chain(others.split('|')).map(shown).collect();
        all.retain(|one| !one.is_empty());
        all.dedup();
        format!("LemmaDB only takes: {}.", all.join("; "))
    }))
}

/// The level that `SET transaction_isolation` asks for, or `None` if it is another setting
pub fn isolation(name: &str, value: Option<&str>) -> Result<Option<Isolation>, Error> {
    if !name.eq_ignore_ascii_case(ISOLATION) {
        return Ok(None);
    }
    let value = accepted(entry(DEFAULT_ISOLATION)?, value.unwrap_or("read committed"))?;
    Ok(Some(level(&value)))
}

fn level(value: &str) -> Isolation {
    if value == "repeatable read" { Isolation::RepeatableRead } else { Isolation::ReadCommitted }
}

/// The columns of the answer to a SHOW, and `None` for any other statement
pub fn columns(statement: &Statement) -> Option<Result<Vec<Column>, Error>> {
    let Statement::Show(name) = statement else { return None };
    let names = match &name.text[..] {
        "all" => vec!["name", "setting", "description"],
        ISOLATION => vec![ISOLATION],
        name => match entry(name) {
            Ok((name, ..)) => vec![*name],
            Err(error) => return Some(Err(error)),
        },
    };
    Some(Ok(names.into_iter().map(|name| Column { name: name.to_string(), kind: Type::Text }).collect()))
}

impl Settings {
    fn get(&self, (name, first, _): Entry) -> &str {
        self.now.get(name).map_or(first, |value| value)
    }

    /// Changes a setting, or takes it back to what it was at the start. RESET ALL does so with each.
    pub fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), Error> {
        if (name, value) == ("all", None) {
            self.now = self.start.clone();
            return Ok(());
        }
        let entry = entry(name)?;
        let value = value.map(|value| accepted(entry, value)).transpose()?;
        match value.or_else(|| self.start.get(entry.0).cloned()) {
            Some(value) => self.now.insert(entry.0, value),
            None => self.now.remove(entry.0),
        };
        Ok(())
    }

    /// Makes the settings of now those of the start.
    pub fn keep(&mut self) {
        self.start = self.now.clone();
    }

    /// The level that a transaction begins with if it doesn't say one
    pub fn isolation(&self) -> Isolation {
        self.now.get(DEFAULT_ISOLATION).map_or(Isolation::ReadCommitted, |value| level(value))
    }

    /// SHOW, in a transaction of this level
    pub fn show(&self, name: &str, isolation: Isolation) -> Result<Answer, Error> {
        let text = |text: &str| Value::Text(text.into());
        let columns = columns(&Statement::Show(super::ast::Name { text: name.to_string(), at: 0 })).transpose()?;
        let rows = match name {
            "all" => SETTINGS.iter().map(|it| vec![text(it.0), text(self.get(it)), text("")]).collect(),
            ISOLATION => vec![vec![text(&isolation.to_string())]],
            _ => vec![vec![text(self.get(entry(name)?))]],
        };
        Ok(Answer { tag: "SHOW".to_string(), columns, rows, notices: Vec::new() })
    }

    /// Leaves out the notices that `client_min_messages` doesn't want.
    pub fn filter(&self, notices: &mut Vec<Error>) {
        match self.now.get("client_min_messages").map(String::as_str) {
            Some("error") => notices.clear(),
            Some("warning") => notices.retain(|notice| notice.severity() == "WARNING"),
            _ => {}
        }
    }
}
