//! SET and SHOW: what programs want to know or to change when they connect.
//!
//! LemmaDB has one encoding, one way to write a date and so on. So a setting takes only the values that it really
//! follows, and anything else is an error instead of a surprise later.

use super::ast::{Isolation, Mode, Name, Statement};
use super::bind::{Context, Login, OWN_NAME, SERVER_VERSION};
use super::lex::{LONGEST, clip, is_in_name, starts_name};
use super::select::column;
use super::types::interval::Look;
use super::types::{DateOrder, Style, Type, Zone, parse_bool};
use crate::{Answer, Column, Error, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// The name of a setting, its value at first, and the others that it takes. `*` is any, `own` is any for a name that only
/// the client knows, `ms` is a time, `bool` is on or off, `encoding` is an encoding, `path` is a list of schemas, `zone`
/// is a time zone, `user` is who is connected, and `!` is none: it can't be set. Behind a `=` is how PostgreSQL shows a
/// value.
type Entry<'a> = (&'a str, &'a str, &'a str);

const SETTINGS: [Entry; 40] = [
    ("application_name", "", "*"),
    ("bytea_output", "hex", "escape"),
    ("check_function_bodies", "on", "bool"),
    ("client_encoding", "UTF8", "encoding"),
    ("client_min_messages", "notice", "debug5|debug4|debug3|debug=debug2|debug2|debug1|log|info|warning|error"),
    ("DateStyle", "ISO, MDY", "ISO, DMY|ISO, YMD|SQL, MDY|SQL, DMY|SQL, YMD"),
    ("default_table_access_method", "heap", ""),
    ("default_tablespace", "", "=|pg_default"),
    ("default_transaction_isolation", "read committed", "repeatable read|read uncommitted|serializable"),
    (DEFAULT_READ_ONLY, "off", "bool"),
    ("extra_float_digits", "1", "2|3"),
    ("idle_in_transaction_session_timeout", "0", "ms"),
    ("idle_session_timeout", "0", "ms"),
    ("in_hot_standby", "off", "!"),
    ("integer_datetimes", "on", "!"),
    ("IntervalStyle", "postgres", "postgres_verbose|sql_standard|iso_8601"),
    ("is_superuser", "off", "!"),
    ("jit", "on", "bool"),
    ("lc_monetary", "C", ""),
    ("lock_timeout", "0", "ms"),
    ("max_identifier_length", "63", "!"),
    ("max_index_keys", "32", "!"),
    ("plan_cache_mode", "auto", "force_generic_plan|force_custom_plan"),
    (ROLE, "none", "user"),
    ("row_security", "on", "bool"),
    (PATH, "\"$user\", public", "path"),
    ("server_encoding", "UTF8", "!"),
    ("server_version", SERVER_VERSION, "!"),
    ("server_version_num", "190000", "!"),
    (USER, OWN_NAME, "user"),
    ("standard_conforming_strings", "on", "bool"),
    ("statement_timeout", "0", "ms"),
    ("synchronize_seqscans", "on", "bool"),
    ("synchronous_commit", "on", "off|local|remote_write|remote_apply"),
    ("TimeZone", "UTC", "zone"),
    ("work_mem", "4MB", "kB"),
    ISOLATION,
    READ_ONLY,
    (TRANSACTION, "0", "ms"),
    ("xmloption", "content", "document"),
];

/// What the protocol tells a client at the start, and again whenever it changes. PostgreSQL has one more, which is
/// about passwords.
const REPORTED: [&str; 14] = [
    "application_name",
    "client_encoding",
    "DateStyle",
    DEFAULT_READ_ONLY,
    "in_hot_standby",
    "integer_datetimes",
    "IntervalStyle",
    "is_superuser",
    "search_path",
    "server_encoding",
    "server_version",
    USER,
    "standard_conforming_strings",
    "TimeZone",
];

/// What is about the user. As in PostgreSQL, a list of all settings doesn't have it.
const HIDDEN: [&str; 3] = [USER, ROLE, "is_superuser"];

const USER: &str = "session_authorization";
const ROLE: &str = "role";
const TRANSACTION: &str = "transaction_timeout";
const PATH: &str = "search_path";

/// These two belong to the transaction, and not to the session as the others do.
const ISOLATION: Entry = ("transaction_isolation", "read committed", "repeatable read|read uncommitted|serializable");
const READ_ONLY: Entry = ("transaction_read_only", "off", "bool");
const DEFAULT_ISOLATION: &str = "default_transaction_isolation";
const DEFAULT_READ_ONLY: &str = "default_transaction_read_only";

/// The settings of a session that aren't what they are for everybody at first
#[derive(Clone, Default)]
pub struct Settings {
    /// The session itself has catalog privileges, even after RESET ROLE.
    pub(super) restricted: bool,
    now: BTreeMap<String, String>,
    /// Those that the client asked for as it connected, which RESET goes back to
    start: BTreeMap<String, String>,
    /// What each SET LOCAL goes back to when the transaction ends
    after: BTreeMap<String, Option<String>>,
    /// The names that only the client knows, such as `shop.customer`. As in PostgreSQL, each stays known for the session.
    own: BTreeSet<String>,
    /// What those of now say about dates and times
    style: Style,
    /// Whether the transaction may only read
    pub read_only: bool,
}

impl PartialEq for Settings {
    fn eq(&self, other: &Settings) -> bool {
        (&self.now, &self.start, self.restricted) == (&other.now, &other.start, other.restricted)
    }
}

/// The most bytes that a session keeps for settings which only the client knows. A SET in a transaction copies them all.
const MOST_OWN: usize = 1 << 20;

/// Refuses a name that only the client knows if it isn't two or more names of SQL with dots in between.
fn check_own(name: &str) -> Result<(), Error> {
    let is_name = |part: &str| part.bytes().next().is_some_and(starts_name) && part.bytes().all(is_in_name);
    if name.split('.').all(is_name) {
        return Ok(());
    }
    let error = Error::new("42602", format!("invalid configuration parameter name \"{name}\""));
    Err(error.detail("Custom parameter names must be two or more simple identifiers separated by dots."))
}

/// The new value of a setting, if it takes that. `None` takes it back to what it was at the start.
fn changed(entry: Entry, value: Option<&str>) -> Result<Option<String>, Error> {
    let (name, _, others) = entry;
    match value {
        _ if others == "!" => Err(Error::new("55P02", format!("parameter \"{name}\" cannot be changed"))),
        Some(value) => accepted(entry, value).map(Some),
        // A transaction doesn't go back to how another one began.
        None if [ISOLATION, READ_ONLY].contains(&entry) => {
            Err(Error::new("0A000", format!("parameter \"{name}\" cannot be reset")))
        }
        None => Ok(None),
    }
}

/// The value as PostgreSQL shows it, if the setting takes it
fn accepted((name, first, others): Entry, value: &str) -> Result<String, Error> {
    match others {
        "*" => Ok(value.bytes().map(plain).collect()),
        "kB" => {
            let kb = memory(value)?;
            let (unit, size) = MEMORY.iter().find(|(_, size)| kb % size == 0).expect("whole kB");
            Ok(format!("{}{unit}", kb / size))
        }
        "ms" => time(name, value),
        "bool" => {
            let wrong = || Error::new("22023", format!("parameter \"{name}\" requires a Boolean value"));
            let enabled = parse_bool(value).ok_or_else(wrong)?;
            if name == "standard_conforming_strings" && !enabled {
                return Err(Error::new("0A000", "non-standard string literals are not supported"));
            }
            Ok(if enabled { "on" } else { "off" }.to_string())
        }
        "user" | "own" => Ok(value.to_string()),
        "encoding" => encoding(value),
        "zone" => Zone::setting(value).map(|(name, _)| name),
        "path" => {
            let other = || Error::new("22023", "invalid value for parameter \"search_path\"");
            schemas(value).map(|_| value.to_string()).ok_or_else(other)
        }
        _ => one_of(name, &[first].into_iter().chain(others.split('|')).collect::<Vec<_>>(), value),
    }
}

/// The same for a setting that only takes these values. Each can stand as `what somebody writes=what PostgreSQL shows`.
fn one_of(name: &str, all: &[&str], value: &str) -> Result<String, Error> {
    let same = |one: &str| one.split('=').next().is_some_and(|one| one.eq_ignore_ascii_case(value.trim()));
    let shown = |one: &str| one.rsplit('=').next().unwrap_or(one).to_string();
    if let Some(found) = all.iter().find(|one| !one.is_empty() && same(one)) {
        return Ok(shown(found));
    }
    let is_level = name.ends_with(ISOLATION.0);
    let error = Error::new("22023", format!("invalid value for parameter \"{name}\": \"{value}\""));
    let mut all: Vec<String> = all.iter().map(|one| shown(one)).collect();
    all.retain(|one| !one.is_empty());
    all.dedup();
    Err(match name {
        "default_tablespace" => error.detail(format!("Tablespace \"{value}\" does not exist.")),
        "default_table_access_method" => error.detail(format!("Table access method \"{value}\" does not exist.")),
        "IntervalStyle" | "plan_cache_mode" | "xmloption" => {
            error.hint(format!("Available values: {}.", all.join(", ")))
        }
        _ if is_level => {
            error.hint("Available values: serializable, repeatable read, read committed, read uncommitted.")
        }
        _ => error.hint(format!("LemmaDB only takes: {}.", all.join("; "))),
    })
}

/// The schemas that are there, in the order of a search_path, which has names as SQL does. `None` if it has another one.
fn schemas(path: &str) -> Option<Vec<String>> {
    let mut found = Vec::new();
    let mut rest = path.trim();
    while !rest.is_empty() {
        let name = if let Some(after) = rest.strip_prefix('"') {
            let mut name = String::new();
            rest = after;
            loop {
                let (before, next) = rest.split_once('"')?;
                name.push_str(before);
                rest = next.trim_start();
                let Some(more) = next.strip_prefix('"') else { break };
                name.push('"');
                rest = more;
            }
            name
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let name = rest[..end].trim();
            if name.is_empty() || name.contains(['"', ' ']) {
                return None;
            }
            rest = &rest[end..];
            name.to_ascii_lowercase()
        };
        if name.contains(super::schema::SEP) {
            return None;
        }
        if !name.is_empty() && !found.contains(&name) {
            found.push(name);
        }
        if rest.is_empty() {
            break;
        }
        rest = rest.strip_prefix(',')?.trim_start();
        if rest.is_empty() {
            return None;
        }
    }
    Some(found)
}

/// A byte of the program's name as PostgreSQL keeps it, since the name goes to terminals and to clients with any
/// encoding.
fn plain(byte: u8) -> String {
    if matches!(byte, b' '..=b'~') { char::from(byte).to_string() } else { format!("\\x{byte:02x}") }
}

/// The name of an encoding as PostgreSQL looks at it, where only letters and digits count
pub fn plain_encoding(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase()
}

/// Drivers write it as `UTF8`, `utf-8`, `UNICODE` or `'utf-8'`.
///
/// `psql` asks for SQL_ASCII in a terminal with the locale C. It means that nobody converts anything, so a text is
/// in UTF-8 on its way in and out with that too.
fn encoding(value: &str) -> Result<String, Error> {
    match &plain_encoding(value)[..] {
        // PostgreSQL gives this old name back to whoever uses it.
        "unicode" if value == "UNICODE" => Ok(value.to_string()),
        "utf8" | "unicode" => Ok("UTF8".to_string()),
        "sqlascii" => Ok("SQL_ASCII".to_string()),
        _ => Err(Error::unsupported(format!("client_encoding \"{value}\"")).hint("Use UTF8.")),
    }
}

/// Memory units in kB, largest first for SHOW.
const MEMORY: [(&str, i64); 4] = [("TB", 1 << 30), ("GB", 1 << 20), ("MB", 1024), ("kB", 1)];

fn memory(value: &str) -> Result<i64, Error> {
    let wrong = || Error::new("22023", format!("invalid value for parameter \"work_mem\": \"{value}\""));
    let text = value.trim();
    let unit =
        text.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')).trim_start();
    let number = text[..text.len() - unit.len()].trim_end();
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    let amount = if digits.starts_with('0') && digits.len() > 1 && digits.bytes().all(|b| b.is_ascii_digit()) {
        let n = i64::from_str_radix(digits, 8).map_err(|_| wrong())? as f64;
        if number.starts_with('-') { -n } else { n }
    } else {
        number.parse::<f64>().map_err(|_| wrong())?
    };
    // PostgreSQL rounds a fraction to the next smaller unit before rounding to kB.
    let kb = match unit {
        "" => amount,
        "B" => amount / 1024.0,
        _ => {
            let (_, size) = MEMORY.iter().find(|(name, _)| *name == unit).ok_or_else(|| {
                wrong().hint("Valid units for this parameter are \"B\", \"kB\", \"MB\", \"GB\", and \"TB\".")
            })?;
            (amount * 1024.0).round_ties_even() * *size as f64 / 1024.0
        }
    }
    .round_ties_even();
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&kb) {
        return Err(wrong().hint("Value exceeds integer range."));
    }
    if kb < 64.0 {
        let message =
            format!("{} kB is outside the valid range for parameter \"work_mem\" (64 kB .. 2147483647 kB)", kb as i32);
        return Err(Error::new("22023", message));
    }
    Ok(kb as i64)
}

/// The units of a time, and how many microseconds each has
const UNITS: [(&str, f64); 6] = [("d", 864e8), ("h", 36e8), ("min", 6e7), ("s", 1e6), ("ms", 1e3), ("us", 1.0)];

/// A time such as `1500`, `5s` or `1.5 min`, with the largest unit that has no fraction. Without one it is in ms.
fn time(name: &str, value: &str) -> Result<String, Error> {
    let wrong = || Error::new("22023", format!("invalid value for parameter \"{name}\": \"{value}\""));
    let text = value.trim();
    let (number, unit) = text.split_at(text.find(|it: char| it.is_ascii_alphabetic()).unwrap_or(text.len()));
    let number: f64 = number.trim_end().parse().map_err(|_| wrong())?;
    let unit = if unit.is_empty() { "ms" } else { unit };
    let (_, size) = UNITS.iter().find(|it| it.0 == unit).ok_or_else(|| {
        wrong().hint("Valid units for this parameter are \"us\", \"ms\", \"s\", \"min\", \"h\", and \"d\".")
    })?;
    let ms = (number * size / 1e3).round_ties_even();
    if ms.abs() > f64::from(i32::MAX) {
        return Err(wrong().hint("Value exceeds integer range."));
    }
    if ms < 0.0 {
        let range = format!("is outside the valid range for parameter \"{name}\" (0 ms .. {} ms)", i32::MAX);
        return Err(Error::new("22023", format!("{ms} ms {range}")));
    }
    if ms > 0.0 && cfg!(target_os = "unknown") {
        return Err(Error::unsupported("a time limit where there is no clock"));
    }
    if ms > 0.0 && name == TRANSACTION {
        return Err(Error::unsupported("a time limit for a transaction"));
    }
    let fits = |(_, size): &&(&str, f64)| ms * 1e3 % size == 0.0;
    let (unit, size) = UNITS.iter().find(fits).expect("a whole number of ms");
    Ok(if ms == 0.0 { "0".to_string() } else { format!("{}{unit}", ms * 1e3 / size) })
}

/// A time as a setting keeps it, or `None` for 0, which is no limit
fn limit(text: &str) -> Option<Duration> {
    let (number, unit) = text.split_at(text.find(|it: char| it.is_ascii_alphabetic())?);
    let (_, size) = UNITS.iter().find(|it| it.0 == unit)?;
    Some(Duration::from_micros((number.parse::<f64>().ok()? * size) as u64))
}

/// The values of a SET as one text. In a search_path each of them is a name.
pub fn joined(name: &str, values: &[String]) -> Result<String, Error> {
    let is_path = name.eq_ignore_ascii_case(PATH);
    if values.len() > 1 && !is_path && !name.eq_ignore_ascii_case("DateStyle") {
        return Err(Error::new("22023", format!("SET {name} takes only one argument")));
    }
    let shown = |value: &String| if is_path { Name::new(value, 0).to_string() } else { value.clone() };
    Ok(values.iter().map(shown).collect::<Vec<_>>().join(", "))
}

/// What a setting says about the transaction, or `None` if it belongs to the session
pub fn mode(name: &str, value: Option<&str>) -> Result<Option<Mode>, Error> {
    let Some(entry) = [ISOLATION, READ_ONLY].into_iter().find(|it| it.0.eq_ignore_ascii_case(name)) else {
        return Ok(None);
    };
    let mode = |it: String| if entry == ISOLATION { Mode::Isolation(level(&it)) } else { Mode::ReadOnly(it == "on") };
    Ok(changed(entry, value)?.map(mode))
}

fn level(value: &str) -> Isolation {
    match value {
        "repeatable read" => Isolation::RepeatableRead,
        "serializable" => Isolation::Serializable,
        "read uncommitted" => Isolation::ReadUncommitted,
        _ => Isolation::ReadCommitted,
    }
}

impl Settings {
    /// Those of a client that says who it is
    pub fn of(login: &Login) -> Settings {
        let start = BTreeMap::from([(USER.to_string(), login.user.clone())]);
        Settings { now: start.clone(), start, ..Settings::default() }
    }

    /// What is known of the setting with this name
    fn entry(&self, name: &str) -> Result<Entry<'_>, Error> {
        let own = self.own.iter().map(|name| (&name[..], "", "own"));
        let found = SETTINGS.iter().copied().chain(own).find(|(other, ..)| other.eq_ignore_ascii_case(name));
        found.ok_or_else(|| Error::new("42704", format!("unrecognized configuration parameter \"{name}\"")))
    }

    fn get<'a>(&'a self, (name, first, _): Entry<'a>) -> &'a str {
        self.now.get(name).map_or(first, |value| value)
    }

    pub(super) fn selected_role(&self) -> Option<&str> {
        let login = self.start.get(USER)?;
        match self.now.get(ROLE) {
            Some(role) if role != "none" && role != login => Some(role),
            _ if self.restricted => Some(login),
            _ => None,
        }
    }

    pub(super) fn select_role(&mut self, role: &str, local: bool) {
        self.put(ROLE, Some(role.into()), local);
    }

    /// Takes each setting back to what it was at the start. In PostgreSQL, RESET ALL leaves the role alone.
    pub fn reset(&mut self, with_role: bool) {
        for name in self.now.keys().filter(|name| with_role || *name != ROLE).cloned().collect::<Vec<_>>() {
            self.put(&name, None, false);
        }
        self.settle();
    }

    /// Changes a setting, or takes it back to what it was at the start. A `SET LOCAL` does that only until the
    /// transaction ends.
    pub fn set(&mut self, name: &str, value: Option<&str>, is_local: bool) -> Result<(), Error> {
        if name.contains('.') {
            self.know(name, value)?;
        }
        let (entry, own) = (self.entry(name)?, self.get(self.entry(USER)?));
        // Setting the order alone keeps the format, and conversely.
        let combined;
        let value = if entry.0 == "DateStyle"
            && let Some(s) = value
        {
            let (format, order) = self.get(entry).split_once(", ").unwrap_or(("ISO", "MDY"));
            combined = match s.trim().to_ascii_uppercase().as_str() {
                f @ ("ISO" | "SQL") => format!("{f}, {order}"),
                o @ ("MDY" | "DMY" | "YMD") => format!("{format}, {o}"),
                _ => s.to_string(),
            };
            Some(combined.as_str())
        } else {
            value
        };
        // A different role needs a catalog lookup in the transaction that runs SET ROLE.
        let is_none = |role: &str| entry.0 == ROLE && role == "none";
        if let Some(role) = value.filter(|role| entry.2 == "user" && *role != own && !is_none(role)) {
            return Err(Error::new("22023", format!("role \"{role}\" does not exist")));
        }
        let (name, value) = (entry.0.to_string(), changed(entry, value)?);
        if name == USER {
            self.put(ROLE, None, is_local);
        }
        self.put(&name, value, is_local);
        self.settle();
        Ok(())
    }

    /// Takes a name that only the client knows, if there is room for it and for this value.
    fn know(&mut self, name: &str, value: Option<&str>) -> Result<(), Error> {
        let others = self.now.iter().filter(|(other, _)| !other.eq_ignore_ascii_case(name)).map(|(_, value)| value);
        let size = self.own.iter().chain(others).map(String::len).sum::<usize>();
        if size + name.len() + value.map_or(0, str::len) > MOST_OWN {
            return Err(Error::new("54000", "a session can't keep more than 1 MiB in settings of its own in LemmaDB"));
        }
        if self.entry(name).is_err() {
            check_own(name)?;
            self.own.insert(name.to_string());
        }
        Ok(())
    }

    /// Keeps a value that has been looked at, where none is that of the start.
    fn put(&mut self, name: &str, value: Option<String>, is_local: bool) {
        let old = match value.or_else(|| self.start.get(name).cloned()) {
            Some(value) => self.now.insert(name.to_string(), value),
            None => self.now.remove(name),
        };
        if is_local {
            self.after.entry(name.to_string()).or_insert(old);
        } else {
            self.after.remove(name);
        }
    }

    pub fn has_local(&self) -> bool {
        !self.after.is_empty()
    }

    /// Ends what each SET LOCAL has set.
    pub fn end_local(&mut self) {
        for (name, old) in std::mem::take(&mut self.after) {
            match old {
                Some(old) => self.now.insert(name, old),
                None => self.now.remove(&name),
            };
        }
        self.settle();
    }

    /// The settings of before, for a ROLLBACK. The names that have come since then stay known.
    pub fn back_to(&self, before: &Arc<Settings>) -> Arc<Settings> {
        let mut back = before.clone();
        if self.own.len() > back.own.len() {
            Arc::make_mut(&mut back).own = self.own.clone();
        }
        back
    }

    /// Works out once what each date and each time would ask for.
    fn settle(&mut self) {
        let order = match self.now.get("DateStyle").map(String::as_str) {
            Some("ISO, DMY" | "SQL, DMY") => DateOrder::Dmy,
            Some("ISO, YMD" | "SQL, YMD") => DateOrder::Ymd,
            _ => DateOrder::Mdy,
        };
        let zone = self.now.get("TimeZone").and_then(|name| Zone::setting(name).ok());
        let look = match self.now.get("IntervalStyle").map(String::as_str) {
            Some("postgres_verbose") => Look::Verbose,
            Some("sql_standard") => Look::Sql,
            Some("iso_8601") => Look::Iso,
            _ => Look::Postgres,
        };
        let zone = zone.map_or(Zone::default(), |(_, zone)| zone);
        let sql_date = self.now.get("DateStyle").is_some_and(|s| s.starts_with("SQL,"));
        let escape_bytes = self.now.get("bytea_output").is_some_and(|s| s == "escape");
        self.style = Style { order, zone, look, sql_date, escape_bytes, ..Style::default() };
    }

    /// How dates and times are read and printed. When the transaction began is for the caller to say.
    pub fn style(&self) -> Style {
        self.style
    }

    /// What to tell a client that knows only these settings, or nothing yet
    pub fn news(&self, known: Option<&Settings>) -> Vec<(&'static str, &str)> {
        let reported = SETTINGS.into_iter().filter(|it| REPORTED.contains(&it.0));
        let news = reported.filter(|it| known.is_none_or(|known| known.get(*it) != self.get(*it)));
        news.map(|it| (it.0, self.get(it))).collect()
    }

    /// Makes the settings of now those of the start.
    pub fn keep(&mut self) {
        self.start = self.now.clone();
    }

    /// The schemas where a name without one is looked for. The first of them gets new tables.
    pub fn path(&self) -> Vec<String> {
        self.now
            .get(PATH)
            .map_or_else(|| vec!["$user".into(), "public".into()], |path| schemas(path).unwrap_or_default())
    }

    /// Whether a name without a schema can be that of a table
    pub fn is_open(&self) -> bool {
        !self.now.contains_key(PATH) || self.path().iter().any(|n| n == "public")
    }

    /// Space for optional subquery answers, in bytes.
    pub fn work_mem(&self) -> usize {
        let kb = self.now.get("work_mem").map_or(4096, |s| memory(s).expect("a checked memory size"));
        (kb as usize).saturating_mul(1024)
    }

    /// A time limit, or `None` for 0
    pub fn time(&self, name: &str) -> Option<Duration> {
        self.now.get(name).and_then(|text| limit(text))
    }

    /// The level that a transaction begins with if it doesn't say one
    pub fn isolation(&self) -> Isolation {
        self.now.get(DEFAULT_ISOLATION).map_or(Isolation::ReadCommitted, |value| level(value))
    }

    /// Whether a transaction may only read if it doesn't say so itself
    pub fn default_read_only(&self) -> bool {
        self.now.get(DEFAULT_READ_ONLY).is_some_and(|value| value == "on")
    }

    /// Takes what SET SESSION CHARACTERISTICS says about the transactions to come.
    pub fn set_default(&mut self, mode: Mode) -> Result<(), Error> {
        match mode {
            Mode::Isolation(level) => self.set(DEFAULT_ISOLATION, Some(&level.to_string()), false),
            Mode::ReadOnly(yes) => self.set(DEFAULT_READ_ONLY, Some(if yes { "on" } else { "off" }), false),
            Mode::Deferrable(_) => Ok(()),
        }
    }

    /// Refuses a statement or a function that writes if the transaction may only read.
    pub fn check_writes(&self, what: &str) -> Result<(), Error> {
        let message = || format!("cannot execute {what} in a read-only transaction");
        if self.read_only { Err(Error::new("25006", message())) } else { Ok(()) }
    }

    /// What a setting is in a transaction of this level
    fn value(&self, it: Entry, isolation: Isolation) -> String {
        match it {
            _ if it == ISOLATION => isolation.to_string(),
            _ if it == READ_ONLY => if self.read_only { "on" } else { "off" }.to_string(),
            _ => self.get(it).to_string(),
        }
    }

    /// The columns of the answer to a SHOW, and `None` for any other statement
    pub fn columns(&self, statement: &Statement) -> Option<Result<Vec<Column>, Error>> {
        let Statement::Show(name) = statement else { return None };
        let names = match &name.text[..] {
            "all" => vec!["name", "setting", "description"],
            name => match self.entry(name) {
                Ok((name, ..)) => vec![name],
                Err(error) => return Some(Err(error)),
            },
        };
        Some(Ok(names.into_iter().map(|name| column(clip(name, LONGEST), Type::Text)).collect()))
    }

    /// The rows of `pg_settings`, in a transaction of this level: the name, the value, its unit and who can change it, and
    /// then the values that the program and the session began with
    pub fn rows(&self, isolation: Isolation) -> impl Iterator<Item = Vec<Value>> {
        let text = |text: &str| Value::Text(text.into());
        SETTINGS.iter().filter(|it| !HIDDEN.contains(&it.0)).map(move |it| {
            let (name, first, others) = *it;
            // The value itself has no unit there, and is always in this one.
            let (unit, bare): (Value, fn(&str) -> String) = match others {
                "ms" => (text(others), |time| limit(time).unwrap_or_default().as_millis().to_string()),
                "kB" => (text(others), |size| memory(size).unwrap_or_default().to_string()),
                _ => (Value::Null, str::to_string),
            };
            let start = self.start.get(name).map_or(first, |value| value);
            let who = if others == "!" { "internal" } else { "user" };
            let [now, first, start] = [&self.value(*it, isolation)[..], first, start].map(|value| text(&bare(value)));
            vec![text(name), now, unit, text(who), first, start]
        })
    }

    /// SHOW, in a transaction of this level
    pub fn show(&self, name: &str, isolation: Isolation) -> Result<Answer, Error> {
        let text = |text: &str| Value::Text(text.into());
        let value = |it: Entry| text(&self.value(it, isolation));
        let columns = self.columns(&Statement::Show(Name::new(name, 0))).transpose()?;
        let rows = if name == "all" {
            // As in PostgreSQL, without what is about the user
            let all = SETTINGS.iter().filter(|it| !HIDDEN.contains(&it.0));
            all.map(|it| vec![text(it.0), value(*it), text("")]).collect()
        } else {
            vec![vec![value(self.entry(name)?)]]
        };
        Ok(Answer { tag: "SHOW".to_string(), columns, rows, notices: Vec::new(), style: self.style })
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

/// The functions that read and change settings
impl Context {
    /// `current_setting`, which can give nothing for a name that nobody knows
    pub fn setting(&self, name: &str, may_miss: bool) -> Result<Option<String>, Error> {
        let settings = self.settings.borrow();
        match settings.entry(name) {
            Err(_) if may_miss => Ok(None),
            it => Ok(Some(settings.value(it?, self.isolation))),
        }
    }

    /// `set_config`, where no value means the one from the start
    pub fn set_config(&self, name: &str, value: Option<&str>, is_local: bool) -> Result<Option<String>, Error> {
        match mode(name, value)? {
            Some(Mode::Isolation(level)) if level != self.isolation => return Err(too_late(LEVEL)),
            Some(Mode::ReadOnly(false)) if self.settings.borrow().read_only => return Err(too_late(READ_WRITE)),
            Some(Mode::ReadOnly(yes)) => Arc::make_mut(&mut self.settings.borrow_mut()).read_only = yes,
            Some(_) => {}
            None => Arc::make_mut(&mut self.settings.borrow_mut()).set(name, value, is_local)?,
        }
        let Style { now, came, .. } = self.style.get();
        self.style.set(Style { now, came, ..self.settings.borrow().style() });
        self.setting(name, false)
    }
}

/// What can come too late
pub const LEVEL: &str = "SET TRANSACTION ISOLATION LEVEL must be called";
pub const READ_WRITE: &str = "transaction read-write mode must be set";
pub const DEFERRABLE: &str = "SET TRANSACTION [NOT] DEFERRABLE must be called";

/// The error for something about the transaction that comes when it has seen something
pub fn too_late(what: &str) -> Error {
    Error::new("25001", format!("{what} before any query"))
}
