//! A statement as SQL again. Reading the text gives an equal statement.

use super::ast::*;
use super::lex::{Class, class};
use super::parse::{AND, BARE, CAST, COLLATE, COMPARE, IS, MATCH, NOT, OR, OTHER, SERIALS, SIGN, is_special};
use super::types::{Math, Type};
use std::fmt::{Display, Formatter, Result};

impl Display for TypeMove {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Self::Rename(name) => write!(out, "RENAME TO {name}"),
            Self::SetSchema(schema) => write!(out, "SET SCHEMA {schema}"),
        }
    }
}

fn list<T: Display>(parts: &[T]) -> String {
    parts.iter().map(T::to_string).collect::<Vec<_>>().join(", ")
}

/// A clause with its key word, or nothing
fn clause<T: Display>(word: &str, part: &Option<T>) -> String {
    part.as_ref().map_or(String::new(), |part| format!(" {word} {part}"))
}

fn clause_of<T: Display>(word: &str, parts: &[T]) -> String {
    if parts.is_empty() { String::new() } else { format!(" {word} {}", list(parts)) }
}

/// A list in parentheses, or nothing
fn tuple<T: Display>(parts: &[T]) -> String {
    if parts.is_empty() { String::new() } else { format!(" ({})", list(parts)) }
}

fn when(flag: bool, word: &'static str) -> &'static str {
    if flag { word } else { "" }
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn value_or_default(value: &Option<Expr>) -> String {
    value.as_ref().map_or("DEFAULT".to_string(), Expr::to_string)
}

/// `VALUES (1, 'a'), (2, 'b')`
fn values<T>(rows: &[Vec<T>], one: fn(&T) -> String) -> String {
    let row = |row: &Vec<T>| format!("({})", list(&row.iter().map(one).collect::<Vec<_>>()));
    format!("VALUES {}", list(&rows.iter().map(row).collect::<Vec<_>>()))
}

/// Quotes stay away where PostgreSQL would leave them away too.
impl Display for Name {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        if let Some(schema) = &self.schema {
            write!(out, "{}.", Name::new(schema, 0))?;
        }
        let simple = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_';
        let plain = self.text.bytes().all(simple) && self.text.starts_with(|first: char| !first.is_ascii_digit());
        if plain && class(&self.text) == Class::Name {
            out.write_str(&self.text)
        } else {
            write!(out, "\"{}\"", self.text.replace('"', "\"\""))
        }
    }
}

/// Words that can be the name of a column and not of a function. `quote_ident` has quotes for them too.
const COLUMN_WORDS: &str = "between bigint bit boolean char character coalesce dec decimal exists extract float \
    greatest grouping inout int integer interval json json_array json_arrayagg json_exists json_object json_objectagg \
    json_query json_scalar json_serialize json_table json_value least merge_action national nchar none normalize nullif \
    numeric out overlay position precision real row setof smallint substring time timestamp treat trim values varchar \
    xmlattributes xmlconcat xmlelement xmlexists xmlforest xmlnamespaces xmlparse xmlpi xmlroot xmlserialize xmltable";

/// A name as `quote_ident` writes it
pub fn quoted_name(name: &str) -> String {
    match COLUMN_WORDS.split(' ').any(|word| word == name) {
        true => format!("\"{name}\""),
        false => Name::new(name, 0).to_string(),
    }
}

impl Display for Isolation {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        out.write_str(match self {
            Isolation::ReadUncommitted => "read uncommitted",
            Isolation::ReadCommitted => "read committed",
            Isolation::RepeatableRead => "repeatable read",
            Isolation::Serializable => "serializable",
        })
    }
}

impl Display for Mode {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Mode::Isolation(isolation) => write!(out, "ISOLATION LEVEL {isolation}"),
            Mode::ReadOnly(yes) => out.write_str(if *yes { "READ ONLY" } else { "READ WRITE" }),
            Mode::Deferrable(yes) => write!(out, "{}DEFERRABLE", when(!yes, "NOT ")),
        }
    }
}

impl Display for Grantor {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Self::Implicit => Ok(()),
            Self::CurrentUser => out.write_str(" GRANTED BY CURRENT_USER"),
            Self::CurrentRole => out.write_str(" GRANTED BY CURRENT_ROLE"),
            Self::SessionUser => out.write_str(" GRANTED BY SESSION_USER"),
            Self::Named(name) => write!(out, " GRANTED BY {name}"),
        }
    }
}

impl Display for Statement {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Statement::Begin(words, modes) => write!(out, "{words}{}{}", when(!modes.is_empty(), " "), list(modes)),
            Statement::SetConstraints(names, deferred) => {
                let names = if names.is_empty() { "ALL".into() } else { list(names) };
                write!(out, "SET CONSTRAINTS {names} {}", if *deferred { "DEFERRED" } else { "IMMEDIATE" })
            }
            Statement::SetModes(modes, is_session) => {
                write!(out, "SET {}TRANSACTION {}", when(*is_session, "SESSION CHARACTERISTICS AS "), list(modes))
            }
            Statement::Commit => out.write_str("COMMIT"),
            Statement::Rollback => out.write_str("ROLLBACK"),
            Statement::Savepoint(name) => write!(out, "SAVEPOINT {name}"),
            Statement::RollbackTo(name) => write!(out, "ROLLBACK TO SAVEPOINT {name}"),
            Statement::Release(name) => write!(out, "RELEASE SAVEPOINT {name}"),
            Statement::CreateRole(name, inherit, login, password) => {
                write!(
                    out,
                    "CREATE ROLE {name} {}LOGIN{}{}",
                    when(!login, "NO"),
                    when(!inherit, " NOINHERIT"),
                    when(password.is_some(), " PASSWORD NULL")
                )
            }
            Statement::AlterRole(name, inherit, login, password) => {
                write!(out, "ALTER ROLE {name}")?;
                if let Some(inherit) = inherit {
                    write!(out, " {}INHERIT", when(!inherit, "NO"))?;
                }
                if let Some(login) = login {
                    write!(out, " {}LOGIN", when(!login, "NO"))?;
                }
                out.write_str(when(password.is_some(), " PASSWORD NULL"))
            }
            Statement::DropRoles(names, skip) => write!(out, "DROP ROLE {}{}", when(*skip, "IF EXISTS "), list(names)),
            Statement::SchemaGrant(schemas, roles, rights, by, action) => {
                let right = match rights {
                    SchemaRights::Usage => "USAGE",
                    SchemaRights::Create => "CREATE",
                    SchemaRights::All => "ALL",
                };
                let (verb, to, option, cascade) = grant_words(action);
                write!(out, "{verb} {right} ON SCHEMA {} {to} {}{option}{by}{cascade}", list(schemas), list(roles))
            }
            Statement::TableGrant(tables, roles, rights, sequence, by, action) => {
                let (verb, to, option, cascade) = grant_words(action);
                let kind = if *sequence { "SEQUENCE" } else { "TABLE" };
                let rights = rights
                    .iter()
                    .map(|item| match &item.column {
                        Some(name) => format!("{} ({name})", item.right),
                        None => item.right.to_string(),
                    })
                    .collect::<Vec<_>>();
                write!(
                    out,
                    "{verb} {} ON {kind} {} {to} {}{option}{by}{cascade}",
                    rights.join(", "),
                    list(tables),
                    list(roles)
                )
            }
            Statement::Membership(roles, members, options, by, grant) => {
                if *grant {
                    write!(out, "GRANT {} TO {}", list(roles), list(members))?;
                    let mut sep = " WITH ";
                    for (what, value) in [("ADMIN", options.admin), ("INHERIT", options.inherit), ("SET", options.set)]
                    {
                        if let Some(value) = value {
                            write!(out, "{sep}{what} {}", if value { "TRUE" } else { "FALSE" })?;
                            sep = ", ";
                        }
                    }
                    by.fmt(out)
                } else {
                    let option = if options.admin.is_some() {
                        "ADMIN OPTION FOR "
                    } else if options.inherit.is_some() {
                        "INHERIT OPTION FOR "
                    } else if options.set.is_some() {
                        "SET OPTION FOR "
                    } else {
                        ""
                    };
                    write!(
                        out,
                        "REVOKE {option}{} FROM {}{by}{}",
                        list(roles),
                        list(members),
                        if options.cascade { " CASCADE" } else { "" }
                    )
                }
            }
            Statement::PublicUsage => out.write_str("GRANT USAGE ON SCHEMA public TO PUBLIC"),
            Statement::CreateTable(create) => create.fmt(out),
            Statement::CreatePartition(name, skip, bounds) => write!(
                out,
                "CREATE TABLE {}{name} PARTITION OF {} {bounds}",
                when(*skip, "IF NOT EXISTS "),
                bounds.parent
            ),
            Statement::CreateTemp(create, action) => {
                out.write_str(&create.to_string().replacen("CREATE TABLE", "CREATE TEMP TABLE", 1))?;
                out.write_str(match action {
                    OnCommit::Preserve => "",
                    OnCommit::Delete => " ON COMMIT DELETE ROWS",
                    OnCommit::Drop => " ON COMMIT DROP",
                })
            }
            Statement::CreateTableAs(create) => create.fmt(out),
            Statement::Reindex(index) => write!(out, "REINDEX INDEX {index}"),
            Statement::CreateIndex(create) => create.fmt(out),
            Statement::Trigger(table, trigger) => {
                let events = trigger
                    .events
                    .iter()
                    .map(|event| {
                        if *event == super::triggers::Event::Update && !trigger.columns.is_empty() {
                            format!("UPDATE OF {}", list(&trigger.columns))
                        } else {
                            event.name().to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" OR ");
                write!(out, "CREATE TRIGGER {} {} {events} ON {table}", trigger.name, trigger.timing())?;
                if trigger.transitions() {
                    write!(out, " REFERENCING")?;
                    if let Some(name) = &trigger.old_table {
                        write!(out, " OLD TABLE AS {name}")?;
                    }
                    if let Some(name) = &trigger.new_table {
                        write!(out, " NEW TABLE AS {name}")?;
                    }
                }
                write!(out, " FOR EACH {} EXECUTE FUNCTION {}()", trigger.level(), trigger.function)
            }
            Statement::ChangeTrigger(table, name, None) => write!(out, "DROP TRIGGER {name} ON {table}"),
            Statement::ChangeTrigger(table, name, Some(on)) => {
                write!(out, "ALTER TABLE {table} {} TRIGGER {name}", if *on { "ENABLE" } else { "DISABLE" })
            }
            Statement::Function(create, replace) => {
                let args = create
                    .params
                    .iter()
                    .map(|(name, kind)| match name {
                        Some(name) => format!("{name} {kind}"),
                        None => kind.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    out,
                    "CREATE {}FUNCTION {}({args}) RETURNS {} LANGUAGE {}{} AS {}",
                    when(*replace, "OR REPLACE "),
                    create.name,
                    if create.trigger { "trigger".to_string() } else { create.result.to_string() },
                    if create.pl { "plpgsql" } else { "sql" },
                    when(create.immutable, " IMMUTABLE"),
                    literal(&create.body)
                )
            }
            Statement::FunctionOwner(name, types, owner) => {
                write!(out, "ALTER FUNCTION {name}({}) OWNER TO {owner}", list(types))
            }
            Statement::DropFunction(name, types) => write!(out, "DROP FUNCTION {name}({})", list(types)),
            Statement::Notice(message) => {
                write!(out, "DO {}", literal(&format!("BEGIN RAISE NOTICE {}; END", literal(message))))
            }
            Statement::Domain(name, change) => match change {
                super::domains::Change::Create(domain) => {
                    write!(out, "CREATE DOMAIN {name} AS {}", domain.base)?;
                    if let Some(default) = &domain.default {
                        write!(out, " DEFAULT {default}")?;
                    }
                    if let Some(label) = &domain.required {
                        if label.text != super::define::free_name(&name.text, "", "not_null", |_| false) {
                            write!(out, " CONSTRAINT {label}")?;
                        }
                        out.write_str(" NOT NULL")?;
                    }
                    // A rename leaves existing constraint names in place.
                    let explicit = domain
                        .checks
                        .iter()
                        .enumerate()
                        .any(|(i, (label, _))| label.text != super::domains::check_name(&name.text, i));
                    for (label, test) in &domain.checks {
                        if explicit {
                            write!(out, " CONSTRAINT {label}")?;
                        }
                        write!(out, " CHECK ({test})")?;
                    }
                    Ok(())
                }
                super::domains::Change::Add(test) => write!(out, "ALTER DOMAIN {name} ADD CHECK ({test})"),
                super::domains::Change::Move(change) => write!(out, "ALTER DOMAIN {name} {change}"),
                super::domains::Change::Drop => write!(out, "DROP DOMAIN {name}"),
            },
            Statement::AlterComposite(name, action) => {
                write!(out, "ALTER TYPE {name} ")?;
                match action {
                    Attribute::Add(field, kind) => write!(out, "ADD ATTRIBUTE {field} {kind}"),
                    Attribute::Rename(field, new) => write!(out, "RENAME ATTRIBUTE {field} TO {new}"),
                    Attribute::Change(field, kind) => write!(out, "ALTER ATTRIBUTE {field} TYPE {kind}"),
                }
            }
            Statement::Composite(name, fields) => {
                let fields = fields.iter().map(|(field, kind)| format!("{field} {kind}")).collect::<Vec<_>>();
                write!(out, "CREATE TYPE {name} AS ({})", list(&fields))
            }
            Statement::Enum(name, action) => match action {
                EnumAction::Create(labels) => {
                    let labels = labels.iter().map(|label| literal(label)).collect::<Vec<_>>().join(", ");
                    write!(out, "CREATE TYPE {name} AS ENUM ({labels})")
                }
                EnumAction::Add(label, where_) => {
                    write!(out, "ALTER TYPE {name} ADD VALUE {}", literal(label))?;
                    if let Some((before, other)) = where_ {
                        write!(out, " {} {}", if *before { "BEFORE" } else { "AFTER" }, literal(other))?;
                    }
                    Ok(())
                }
                EnumAction::Rename(old, new) => {
                    write!(out, "ALTER TYPE {name} RENAME VALUE {} TO {}", literal(old), literal(new))
                }
                EnumAction::Move(change) => write!(out, "ALTER TYPE {name} {change}"),
                EnumAction::Drop(exists) => write!(out, "DROP TYPE {}{name}", when(*exists, "IF EXISTS ")),
            },
            Statement::CreateSequence(create) => {
                write!(out, "CREATE SEQUENCE {}{}", when(create.if_not_exists, "IF NOT EXISTS "), create.name)?;
                out.write_str(&told(&create.options))
            }
            Statement::Refresh { name, concurrently, no_data } => {
                let mode = when(*concurrently, "CONCURRENTLY ");
                let data = when(*no_data, " WITH NO DATA");
                write!(out, "REFRESH MATERIALIZED VIEW {mode}{name}{data}")
            }
            Statement::CreateView(create) => {
                let (or, columns) = (when(create.replaces, "OR REPLACE "), tuple(&create.columns));
                let materialized = when(create.materialized, "MATERIALIZED ");
                let temp = when(create.temporary, "TEMP ");
                let data = match create.check {
                    Some(CheckOption::Local) => " WITH LOCAL CHECK OPTION",
                    Some(CheckOption::Cascaded) => " WITH CASCADED CHECK OPTION",
                    None => when(create.no_data, " WITH NO DATA"),
                };
                write!(out, "CREATE {or}{temp}{materialized}VIEW {}{columns} AS {}{data}", create.name, create.select)
            }
            Statement::AttachPartition(name, bounds) => {
                write!(out, "ALTER TABLE {} ATTACH PARTITION {name} {bounds}", bounds.parent)
            }
            Statement::DetachPartition(parent, name) => write!(out, "ALTER TABLE {parent} DETACH PARTITION {name}"),
            Statement::AlterTable(alter) => alter.fmt(out),
            Statement::Drop(drop) => drop.fmt(out),
            Statement::CreateSchema(name, lenient, owner) => {
                write!(
                    out,
                    "CREATE SCHEMA {}{name}{}",
                    when(*lenient, "IF NOT EXISTS "),
                    clause("AUTHORIZATION", owner)
                )
            }
            Statement::RenameSchema(name, new) => write!(out, "ALTER SCHEMA {name} RENAME TO {new}"),
            Statement::AlterSchemaOwner(name, owner) => {
                let target = owner.as_ref().map_or_else(|| "CURRENT_USER".to_string(), Name::to_string);
                write!(out, "ALTER SCHEMA {name} OWNER TO {target}")
            }
            Statement::CreateExtension(lenient) => {
                write!(out, "CREATE EXTENSION {}plpgsql", when(*lenient, "IF NOT EXISTS "))
            }
            Statement::Lock(names, mode, nowait) => {
                let tables: Vec<_> =
                    names.iter().map(|(name, only)| format!("{}{name}", when(*only, "ONLY "))).collect();
                let mode = match mode {
                    TableLock::AccessShare => "ACCESS SHARE",
                    TableLock::RowShare => "ROW SHARE",
                    TableLock::RowExclusive => "ROW EXCLUSIVE",
                    TableLock::ShareUpdateExclusive => "SHARE UPDATE EXCLUSIVE",
                    TableLock::Share => "SHARE",
                    TableLock::ShareRowExclusive => "SHARE ROW EXCLUSIVE",
                    TableLock::Exclusive => "EXCLUSIVE",
                    TableLock::AccessExclusive => "ACCESS EXCLUSIVE",
                };
                write!(out, "LOCK TABLE {} IN {mode} MODE{}", list(&tables), when(*nowait, " NOWAIT"))
            }
            Statement::Truncate(names, restarts, cascades, only) => {
                let names: Vec<_> = names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| format!("{}{name}", when(only.contains(&i), "ONLY ")))
                    .collect();
                write!(
                    out,
                    "TRUNCATE {}{}{}",
                    list(&names),
                    when(*restarts, " RESTART IDENTITY"),
                    when(*cascades, " CASCADE")
                )
            }
            Statement::Merge(merge) => merge.fmt(out),
            Statement::Insert(insert) => insert.fmt(out),
            Statement::Update(update) => update.fmt(out),
            Statement::Delete(delete) => delete.fmt(out),
            Statement::Select(select) => select.fmt(out),
            Statement::Declare(declare) => {
                let scroll = match declare.scroll {
                    Some(true) => " SCROLL",
                    Some(false) => " NO SCROLL",
                    None => "",
                };
                let hold = when(declare.hold, " WITH HOLD");
                write!(out, "DECLARE {}{scroll} CURSOR{hold} FOR {}", declare.name, declare.select)
            }
            Statement::Fetch { name, direction, moving } => {
                out.write_str(if *moving { "MOVE " } else { "FETCH " })?;
                match direction {
                    Direction::Absolute(n) => write!(out, "ABSOLUTE {n}")?,
                    Direction::Relative(n) => write!(out, "RELATIVE {n}")?,
                    Direction::Forward(n) => write!(out, "FORWARD {n}")?,
                    Direction::Backward(n) => write!(out, "BACKWARD {n}")?,
                    Direction::All { backward } => out.write_str(if *backward { "BACKWARD ALL" } else { "ALL" })?,
                }
                write!(out, " FROM {name}")
            }
            Statement::Close(Some(name)) => write!(out, "CLOSE {name}"),
            Statement::Close(None) => out.write_str("CLOSE ALL"),
            Statement::Returning(name, change, select) => write!(out, "WITH {name} AS ({change}) {select}"),
            Statement::With(with, inner) => write!(out, "{with}{inner}"),
            Statement::Explain(inner) => write!(out, "EXPLAIN {inner}"),
            Statement::Prepare(name, kinds, inner) => {
                let kinds: Vec<_> = kinds.iter().map(|kind| kind.unwrap_or(Type::Unknown)).collect();
                write!(out, "PREPARE {name}{} AS {inner}", tuple(&kinds))
            }
            Statement::Execute(name, args) => write!(out, "EXECUTE {name}{}", tuple(args)),
            Statement::Vacuum(tables) if tables.is_empty() => out.write_str("VACUUM"),
            Statement::Vacuum(tables) => write!(out, "VACUUM {}", list(tables)),
            Statement::Set(name, values, is_local) => {
                write!(out, "SET {}{name} ", when(*is_local, "LOCAL "))?;
                let Some(values) = values else { return out.write_str("TO DEFAULT") };
                write!(out, "= {}", list(&values.iter().map(|value| literal(value)).collect::<Vec<_>>()))
            }
            Statement::Reset(None) => out.write_str("RESET ALL"),
            Statement::Reset(Some(name)) => write!(out, "RESET {name}"),
            Statement::Show(name) => write!(out, "SHOW {name}"),
            Statement::Deallocate(None) => out.write_str("DEALLOCATE ALL"),
            Statement::Deallocate(Some(name)) => write!(out, "DEALLOCATE {name}"),
            Statement::Listen(name) => write!(out, "LISTEN {name}"),
            Statement::Unlisten(None) => out.write_str("UNLISTEN *"),
            Statement::Unlisten(Some(name)) => write!(out, "UNLISTEN {name}"),
            Statement::Notify(name, None) => write!(out, "NOTIFY {name}"),
            Statement::Notify(name, Some(text)) => write!(out, "NOTIFY {name}, {}", literal(text)),
            Statement::DiscardAll => out.write_str("DISCARD ALL"),
            Statement::Nothing(text, _) => out.write_str(&text.to_uppercase()),
            Statement::Database(name, action) => {
                let if_exists = matches!(action, DatabaseAction::Drop { if_exists: true, .. });
                write!(out, "{}{} {name}", action.tag(), when(if_exists, " IF EXISTS"))?;
                match action {
                    DatabaseAction::Drop { is_forced, .. } => out.write_str(when(*is_forced, " WITH (FORCE)")),
                    DatabaseAction::RenameTo(new) => write!(out, " RENAME TO {new}"),
                    DatabaseAction::SetUtc => out.write_str(" SET timezone = 'UTC'"),
                    DatabaseAction::Create(options) => options.iter().try_for_each(|(option, value)| {
                        let value = value.as_ref().map_or("DEFAULT".to_string(), |value| literal(value));
                        write!(out, " {option} = {value}")
                    }),
                }
            }
        }
    }
}

impl Display for PartitionBy {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        out.write_str(match self {
            Self::List => "LIST",
            Self::Hash => "HASH",
            Self::Range => "RANGE",
        })
    }
}

impl Display for Bounds {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match &self.values {
            PartitionValues::Range(low, high) => write!(out, "FOR VALUES FROM ({low}) TO ({high})"),
            PartitionValues::List(values) => write!(out, "FOR VALUES IN ({})", list(values)),
            PartitionValues::Hash { modulus, remainder } => {
                write!(out, "FOR VALUES WITH (modulus {modulus}, remainder {remainder})")
            }
            PartitionValues::Default => out.write_str("DEFAULT"),
        }
    }
}

impl Display for CreateTable {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let mut parts: Vec<String> = self.columns.iter().map(ColumnDef::to_string).collect();
        parts.extend(self.constraints(false));
        write!(out, "CREATE TABLE {}{} ({})", when(self.if_not_exists, "IF NOT EXISTS "), self.name, list(&parts))?;
        if let Some((by, key)) = &self.partition {
            write!(out, " PARTITION BY {by} ({key})")?;
        }
        Ok(())
    }
}

impl Display for CreateTableAs {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let (exists, no_data) = (when(self.if_not_exists, "IF NOT EXISTS "), when(self.is_empty, " WITH NO DATA"));
        write!(out, "CREATE TABLE {exists}{}{} AS {}{no_data}", self.name, tuple(&self.columns), self.select)
    }
}

impl CreateTable {
    /// Its keys and checks. Those of a column stand behind it, and so they name none.
    fn constraints(&self, of_column: bool) -> impl Iterator<Item = String> {
        let named = |name: &Name| if name.text.is_empty() { String::new() } else { format!("CONSTRAINT {name} ") };
        let keys = self.keys.iter().map(move |key| {
            if key.exclusion {
                let parts = key.columns.iter().map(|name| format!("{name} WITH =")).collect::<Vec<_>>();
                return format!("{}EXCLUDE USING btree ({})", named(&key.name), parts.join(", "));
            }
            let kind = if key.primary {
                "PRIMARY KEY"
            } else if key.nulls_equal {
                "UNIQUE NULLS NOT DISTINCT"
            } else {
                "UNIQUE"
            };
            let of = match &key.index {
                Some(index) => format!(" USING INDEX {index}"),
                None if of_column => String::new(),
                None => format!(" ({})", list(&key.columns)),
            };
            format!("{}{kind}{of}", named(&key.name))
        });
        let checks = self.checks.iter().map(move |check| {
            format!("{}CHECK ({}){}", named(&check.name), check.expr, when(check.not_valid, " NOT VALID"))
        });
        let foreign = self.foreign.iter().map(move |key| {
            let columns = if of_column { String::new() } else { format!("FOREIGN KEY ({}) ", list(&key.columns)) };
            format!("{}{columns}{}", named(&key.name), key)
        });
        keys.chain(checks).chain(foreign)
    }
}

impl Display for ForeignKey {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "REFERENCES {}", self.parent)?;
        if !self.referenced.is_empty() {
            write!(out, "({})", list(&self.referenced))?;
        }
        if self.match_full {
            out.write_str(" MATCH FULL")?;
        }
        for (when, action) in [("UPDATE", self.on_update), ("DELETE", self.on_delete)] {
            let words = match action {
                ReferenceAction::NoAction => continue,
                ReferenceAction::Restrict => "RESTRICT",
                ReferenceAction::Cascade => "CASCADE",
                ReferenceAction::SetNull => "SET NULL",
                ReferenceAction::SetDefault => "SET DEFAULT",
            };
            write!(out, " ON {when} {words}")?;
            if when == "DELETE" {
                out.write_str(&tuple(&self.delete_columns))?;
            }
        }
        if let Some(deferred) = self.initially_deferred {
            out.write_str(if deferred { " DEFERRABLE INITIALLY DEFERRED" } else { " DEFERRABLE" })?;
        }
        if self.not_valid {
            out.write_str(" NOT VALID")?;
        }
        Ok(())
    }
}

impl Display for AlterTable {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let what = self.what.to_uppercase();
        write!(out, "ALTER {what} {}{} {}", when(self.if_exists, "IF EXISTS "), self.name, list(&self.actions))
    }
}

impl Display for Action {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let exists = |flag| when(flag, "IF EXISTS ");
        match self {
            Action::Add(part) => {
                let columns = part.columns.iter().map(ColumnDef::to_string);
                let parts = Vec::from_iter(columns.chain(part.constraints(!part.columns.is_empty())));
                write!(out, "ADD {}{}", when(part.if_not_exists, "COLUMN IF NOT EXISTS "), parts.join(" "))
            }
            Action::DropColumn(name, if_exists, cascades) => {
                write!(out, "DROP COLUMN {}{name}{}", exists(*if_exists), when(*cascades, " CASCADE"))
            }
            Action::DropConstraint(name, if_exists, cascades) => {
                write!(out, "DROP CONSTRAINT {}{name}{}", exists(*if_exists), when(*cascades, " CASCADE"))
            }
            Action::Default(name, None) => write!(out, "ALTER COLUMN {name} DROP DEFAULT"),
            Action::Default(name, Some(value)) => write!(out, "ALTER COLUMN {name} SET DEFAULT {value}"),
            Action::NotNull(name, true) => write!(out, "ALTER COLUMN {name} SET NOT NULL"),
            Action::NotNull(name, false) => write!(out, "ALTER COLUMN {name} DROP NOT NULL"),
            Action::Type(name, kind, using) => {
                write!(out, "ALTER COLUMN {name} SET DATA TYPE {kind}{}", clause("USING", using))
            }
            Action::Identify(name, identity, options) => {
                write!(out, "ALTER COLUMN {name} ADD{}", generated(*identity, options))
            }
            Action::DropIdentity(name, if_exists) => {
                write!(out, "ALTER COLUMN {name} DROP IDENTITY{}", when(*if_exists, " IF EXISTS"))
            }
            Action::Tell(name, identity, options) => {
                write!(out, "ALTER COLUMN {name}")?;
                identity.iter().try_for_each(|it| write!(out, " SET GENERATED {}", always(*it)))?;
                options.iter().try_for_each(|option| {
                    write!(out, " {}{option}", when(!matches!(option, Counting::Restart(_)), "SET "))
                })
            }
            Action::Owner(role) => {
                write!(out, "OWNER TO {}", role.as_ref().map_or("CURRENT_USER".to_string(), Name::to_string))
            }
            Action::Rename(new) => write!(out, "RENAME TO {new}"),
            Action::Count(options) => out.write_str(told(options).trim_start()),
            Action::RenameColumn(name, new) => write!(out, "RENAME COLUMN {name} TO {new}"),
            Action::ValidateConstraint(name) => write!(out, "VALIDATE CONSTRAINT {name}"),
            Action::AlterConstraint(name, timing) => {
                let words = match timing {
                    None => "NOT DEFERRABLE",
                    Some(false) => "DEFERRABLE",
                    Some(true) => "DEFERRABLE INITIALLY DEFERRED",
                };
                write!(out, "ALTER CONSTRAINT {name} {words}")
            }
            Action::RenameConstraint(name, new) => write!(out, "RENAME CONSTRAINT {name} TO {new}"),
        }
    }
}

impl Display for ColumnDef {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let serial = SERIALS.iter().find(|(_, kind)| self.identity == Some(Identity::Serial) && *kind == self.kind);
        match serial {
            Some((names, _)) => write!(out, "{} {}", self.name, names.split('|').next().unwrap_or_default())?,
            None if self.domain.is_some() => write!(out, "{} {}", self.name, self.domain.as_ref().unwrap())?,
            None => write!(out, "{} {}", self.name, self.kind)?,
        }
        if self.not_null && (serial.is_none() || self.label.is_some()) {
            write!(out, "{} NOT NULL", clause("CONSTRAINT", &self.label))?;
        }
        if let Some(expr) = &self.generated {
            write!(out, " GENERATED ALWAYS AS ({expr}) STORED")?;
        }
        if let Some(default) = &self.default {
            write!(out, " DEFAULT {}", Operand(default, COMPARE))?;
        }
        match self.identity {
            None | Some(Identity::Serial) => Ok(()),
            Some(identity) => out.write_str(&generated(identity, &self.options)),
        }
    }
}

/// What makes a column an identity, with a space in front
fn generated(identity: Identity, options: &[Counting]) -> String {
    let options = if options.is_empty() { String::new() } else { format!(" ({})", told(options).trim_start()) };
    format!(" GENERATED {} AS IDENTITY{options}", always(identity))
}

fn always(identity: Identity) -> &'static str {
    if identity == Identity::Always { "ALWAYS" } else { "BY DEFAULT" }
}

/// What a sequence is told, each with a space in front
fn told(options: &[Counting]) -> String {
    options.iter().map(|option| format!(" {option}")).collect()
}

impl Display for Counting {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Counting::As(kind) => write!(out, "AS {kind}"),
            Counting::By(by) => write!(out, "INCREMENT BY {by}"),
            Counting::Least(None) => out.write_str("NO MINVALUE"),
            Counting::Least(Some(least)) => write!(out, "MINVALUE {least}"),
            Counting::Most(None) => out.write_str("NO MAXVALUE"),
            Counting::Most(Some(most)) => write!(out, "MAXVALUE {most}"),
            Counting::Start(start) => write!(out, "START WITH {start}"),
            Counting::Cycles(yes) => write!(out, "{}CYCLE", when(!yes, "NO ")),
            Counting::Cache(count) => write!(out, "CACHE {count}"),
            Counting::Restart(None) => out.write_str("RESTART"),
            Counting::Restart(Some(number)) => write!(out, "RESTART WITH {number}"),
            Counting::Owner(None) => out.write_str("OWNED BY NONE"),
            Counting::Owner(Some((table, column))) => write!(out, "OWNED BY {table}.{column}"),
            Counting::Called(name) => write!(out, "SEQUENCE NAME {name}"),
        }
    }
}

pub(super) fn index_predicate(tests: &[(Name, IndexTest)], catalog: bool) -> String {
    let mut terms = Vec::new();
    for (name, test) in tests {
        let term = match test {
            IndexTest::Integer(op, n) => {
                let bound = if catalog && i32::try_from(*n).is_err() {
                    format!("'{n}'::bigint")
                } else if catalog && *n < 0 {
                    format!("'{n}'::integer")
                } else {
                    n.to_string()
                };
                format!("{name} {} {bound}", op.written().0)
            }
            IndexTest::Text(op, value) => {
                format!("{name} {} {}{}", op.written().0, literal(value), when(catalog, "::text"))
            }
            IndexTest::Null(not) => format!("{name} IS {}NULL", when(*not, "NOT ")),
            IndexTest::Flag(yes) => format!("{}{name}", when(!yes, "NOT ")),
            IndexTest::Is(yes, not) => {
                format!("{name} IS {}{}", when(*not, "NOT "), if *yes { "TRUE" } else { "FALSE" })
            }
        };
        terms.push(if catalog && !matches!(test, IndexTest::Flag(true)) { format!("({term})") } else { term });
    }
    let all = terms.join(" AND ");
    if catalog && terms.len() > 1 { format!("({all})") } else { all }
}

pub(super) fn index_column(name: impl Display, function: Option<&IndexFunction>) -> String {
    match function {
        Some(IndexFunction::Text(calls)) => {
            calls.iter().fold(name.to_string(), |arg, call| format!("{}({arg})", call.name.text))
        }
        Some(IndexFunction::Remainder(n)) => format!("({name} % {n})"),
        None => name.to_string(),
    }
}

impl CreateIndex {
    /// Key columns in their declared order, without any INCLUDE columns.
    pub fn keys(&self) -> String {
        let direction = when(self.descending, " DESC");
        self.columns
            .iter()
            .enumerate()
            .map(|(i, name)| format!("{}{direction}", index_column(name, self.key.function(i))))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl Display for CreateIndex {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "CREATE {}INDEX ", when(self.unique, "UNIQUE "))?;
        if let Some(name) = &self.name {
            write!(out, "{}{name} ", when(self.if_not_exists, "IF NOT EXISTS "))?;
        }
        write!(out, "ON {}", self.table)?;
        match &self.key {
            IndexKey::Direct | IndexKey::Filter(_) | IndexKey::Expression(..) => write!(out, " ({})", self.keys())?,
            IndexKey::Hash => write!(out, " USING hash ({})", self.columns[0])?,
            IndexKey::Partial(column, op, n) => {
                write!(out, " ({}) WHERE {column} {} {n}", self.columns[0], op.written().0)?
            }
        }
        if !self.include.is_empty() {
            write!(out, " INCLUDE ({})", list(&self.include))?;
        }
        if self.nulls_equal {
            out.write_str(" NULLS NOT DISTINCT")?;
        }
        if !self.key.tests().is_empty() {
            write!(out, " WHERE {}", index_predicate(self.key.tests(), false))?;
        }
        Ok(())
    }
}

impl Display for Drop {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let (exists, cascade) = (when(self.if_exists, "IF EXISTS "), when(self.cascades, " CASCADE"));
        write!(out, "DROP {} {exists}{}{cascade}", self.what.to_uppercase(), list(&self.names))
    }
}

impl Display for InsertColumn {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        self.name.fmt(out)?;
        for step in &self.path {
            step.fmt(out)?;
        }
        Ok(())
    }
}

impl Display for Merge {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "MERGE INTO {}{} USING {} ON {}", self.table, clause("AS", &self.alias), self.source, self.on)?;
        for branch in &self.branches {
            let matched = match branch.found {
                Match::Both => "MATCHED",
                Match::TargetOnly => "NOT MATCHED BY SOURCE",
                Match::SourceOnly => "NOT MATCHED",
            };
            write!(out, " WHEN {matched}{} THEN ", clause("AND", &branch.condition))?;
            match &branch.action {
                MergeAction::Update(set) => write!(out, "UPDATE SET {}", list(set))?,
                MergeAction::Delete => out.write_str("DELETE")?,
                MergeAction::Nothing => out.write_str("DO NOTHING")?,
                MergeAction::Insert(insert) => {
                    out.write_str("INSERT")?;
                    insert.input(out)?;
                }
            }
        }
        out.write_str(&clause_of("RETURNING", &self.returning))
    }
}

impl Display for MergeItem {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Self::Action(label) => write!(out, "MERGE_ACTION(){}", clause("AS", label)),
            Self::Output(item) => item.fmt(out),
        }
    }
}

impl Insert {
    fn input(&self, out: &mut Formatter<'_>) -> Result {
        out.write_str(&tuple(&self.columns))?;
        if let Some(system) = self.overriding {
            write!(out, " OVERRIDING {} VALUE", if system { "SYSTEM" } else { "USER" })?;
        }
        match &self.rows {
            Rows::Defaults => out.write_str(" DEFAULT VALUES")?,
            Rows::Select(select) => write!(out, " {select}")?,
            Rows::Values(rows) => write!(out, " {}", values(rows, value_or_default))?,
        }
        Ok(())
    }
}

impl Display for Insert {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "INSERT INTO {}{}", self.table, clause("AS", &self.alias))?;
        self.input(out)?;
        if let Some(conflict) = &self.conflict {
            write!(out, " ON CONFLICT{}", clause("ON CONSTRAINT", &conflict.constraint))?;
            let keys = conflict
                .columns
                .iter()
                .map(|(name, function)| index_column(name, function.as_ref()))
                .collect::<Vec<_>>();
            out.write_str(&tuple(&keys))?;
            if !conflict.predicate.is_empty() {
                write!(out, " WHERE {}", index_predicate(&conflict.predicate, false))?;
            }
            match &conflict.update {
                None => out.write_str(" DO NOTHING")?,
                Some((set, filter)) => write!(out, " DO UPDATE SET {}{}", list(set), clause("WHERE", filter))?,
            }
        }
        out.write_str(&clause_of("RETURNING", &self.returning))
    }
}

impl Display for Assign {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        self.column.fmt(out)?;
        for step in &self.path {
            step.fmt(out)?;
        }
        if let Some(field) = &self.field {
            write!(out, ".{field}")?;
        }
        write!(out, " = {}", value_or_default(&self.value))
    }
}

impl Display for Update {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "UPDATE {}{} SET {}", self.table, clause("AS", &self.alias), list(&self.set))?;
        if let Some((table, alias)) = &self.joined {
            write!(out, " FROM {table}{}", clause("AS", alias))?;
        }
        write!(out, "{}{}", clause("WHERE", &self.filter), clause_of("RETURNING", &self.returning))
    }
}

impl Display for Delete {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "DELETE FROM {}{}", self.table, clause("AS", &self.alias))?;
        if let Some((table, alias)) = &self.joined {
            write!(out, " USING {table}{}", clause("AS", alias))?;
        }
        write!(out, "{}{}", clause("WHERE", &self.filter), clause_of("RETURNING", &self.returning))
    }
}

impl Display for With {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        if self.queries.is_empty() {
            return Ok(());
        }
        write!(out, "WITH {}{} ", when(self.is_recursive, "RECURSIVE "), list(&self.queries))
    }
}

impl Display for Named {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        write!(out, "{}{} AS ({})", self.name, tuple(&self.columns), self.query)
    }
}

impl Display for Select {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        self.with.fmt(out)?;
        if self.body().is_some() {
            self.from[0].source.fmt(out)?;
        } else {
            self.fmt_one(out)?;
        }
        out.write_str(&clause_of("ORDER BY", &self.order))?;
        if let Some(limit) = &self.limit
            && self.with_ties
        {
            write!(out, "{} FETCH FIRST ({limit}) ROWS WITH TIES", clause("OFFSET", &self.offset))?;
        } else {
            write!(out, "{}{}", clause("LIMIT", &self.limit), clause("OFFSET", &self.offset))?;
        }
        if let Some(lock) = &self.locking {
            let wait = match lock.wait {
                LockWait::Wait => "",
                LockWait::NoWait => " NOWAIT",
                LockWait::SkipLocked => " SKIP LOCKED",
            };
            write!(out, " {}{}{wait}", lock_clause(lock.mode), clause("OF", &lock.of))?;
        }
        Ok(())
    }
}

impl Select {
    /// `SELECT` with its clauses up to HAVING
    fn fmt_one(&self, out: &mut Formatter<'_>) -> Result {
        out.write_str(if self.distinct { "SELECT DISTINCT" } else { "SELECT" })?;
        if !self.distinct_on.is_empty() {
            write!(out, " DISTINCT ON{}", tuple(&self.distinct_on))?;
        }
        if !self.items.is_empty() {
            write!(out, " {}", list(&self.items))?;
        }
        if !self.from.is_empty() {
            write!(out, " FROM {}", joined(&self.from))?;
        }
        out.write_str(&clause("WHERE", &self.filter))?;
        match &self.grouping {
            None => out.write_str(&clause_of("GROUP BY", &self.group))?,
            Some(Grouping::Rollup) => write!(out, " GROUP BY ROLLUP ({})", list(&self.group))?,
            Some(Grouping::Cube) => write!(out, " GROUP BY CUBE ({})", list(&self.group))?,
            Some(Grouping::Sets(sets)) => {
                let mut groups = Vec::new();
                for set in sets {
                    let keys = set
                        .iter()
                        .map(|&i| self.group.get(i).ok_or(std::fmt::Error))
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    groups.push(format!("({})", list(&keys)));
                }
                write!(out, " GROUP BY GROUPING SETS ({})", list(&groups))?;
            }
        }
        out.write_str(&clause("HAVING", &self.having))?;
        let windows = self.windows.iter().map(|(name, spec)| format!("{name} AS {spec}")).collect::<Vec<_>>();
        out.write_str(&clause_of("WINDOW", &windows))
    }
}

fn joined(joins: &[Join]) -> String {
    let mut text = joins[0].source.to_string();
    for Join { kind, source, on } in &joins[1..] {
        text += when(*on == On::Natural, " NATURAL");
        text += match kind {
            JoinKind::Comma => ", ",
            JoinKind::Cross => " CROSS JOIN ",
            JoinKind::Inner => " JOIN ",
            JoinKind::Left => " LEFT JOIN ",
            JoinKind::Right => " RIGHT JOIN ",
            JoinKind::Full => " FULL JOIN ",
        };
        text += &source.to_string();
        text += &match on {
            On::Nothing | On::Natural => String::new(),
            On::True(expr) => format!(" ON {expr}"),
            On::Using(names, alias) => format!(" USING{}{}", tuple(names), clause("AS", alias)),
        };
    }
    text
}

impl Display for Item {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match self {
            Item::All(_) => out.write_str("*"),
            Item::AllOf(table) => write!(out, "{table}.*"),
            Item::Expr(expr, label) => write!(out, "{expr}{}", clause("AS", label)),
        }
    }
}

impl Display for Source {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match &self.from {
            From::Table(name) => name.fmt(out)?,
            From::Call(call, is_counted) => write!(out, "{call}{}", when(*is_counted, " WITH ORDINALITY"))?,
            From::Record(call, columns) => {
                let columns: Vec<String> = columns.iter().map(|(name, kind)| format!("{name} {kind}")).collect();
                let alias = self.alias.as_ref().map_or(String::new(), |alias| format!(" {alias}"));
                return write!(out, "{call} AS{alias}{}", tuple(&columns));
            }
            From::Query(select) => write!(out, "({select})")?,
            From::Lateral(select) => write!(out, "LATERAL ({select})")?,
            From::Set(kind, is_all, parts) => {
                let parts: Vec<String> = parts.iter().map(|part| format!("({part})")).collect();
                out.write_str(&parts.join(&format!(" {kind}{} ", when(*is_all, " ALL"))))?;
            }
            From::Values(rows) => out.write_str(&values(rows, Expr::to_string))?,
            From::Joined(joins) => write!(out, "({})", joined(joins))?,
        }
        write!(out, "{}{}", clause("AS", &self.alias), tuple(&self.columns))
    }
}

impl Display for SetKind {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        out.write_str(match self {
            SetKind::Union => "UNION",
            SetKind::Intersect => "INTERSECT",
            SetKind::Except => "EXCEPT",
        })
    }
}

impl Display for Order {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let nulls = self.nulls_first.map_or("", |first| if first { " NULLS FIRST" } else { " NULLS LAST" });
        write!(out, "{}{}{nulls}", self.expr, when(self.descending, " DESC"))
    }
}

/// An expression beside an operator. It gets parentheses if its own operator binds less tightly than this.
struct Operand<'a>(&'a Expr, u8);

impl Display for Operand<'_> {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let Operand(expr, least) = self;
        if level(expr) < *least { write!(out, "({expr})") } else { expr.fmt(out) }
    }
}

impl Math {
    pub(super) fn prefix_sign(self) -> &'static str {
        match self {
            Math::Not => "~",
            Math::Abs => "@",
            Math::Cbrt => "||/",
            Math::Sqrt => "|/",
            _ => "-",
        }
    }
}

fn level(expr: &Expr) -> u8 {
    match &expr.node {
        Node::Binary(Binary::Like(..) | Binary::Similar(_), ..) => MATCH,
        Node::Binary(operator, ..) | Node::Any(operator, ..) => operator.written().1,
        Node::QualifiedPrefix(..) | Node::Prefix(Math::Not | Math::Abs | Math::Cbrt | Math::Sqrt, _) => OTHER,
        Node::Not(_) => NOT,
        Node::IsNull(..) | Node::IsBool(..) | Node::IsDistinct(..) => IS,
        Node::In(..) | Node::InQuery(..) | Node::Between(..) => MATCH,
        Node::Prefix(..) | Node::Int(..0) => SIGN,
        Node::Decimal(number) if number.starts_with('-') => SIGN,
        Node::Collate(..) => COLLATE,
        Node::NamedCast(..) | Node::Cast(..) => CAST,
        _ => u8::MAX,
    }
}

/// How many terms a chain of AND or OR has, if the parser would make this tree of it
fn terms(expr: &Expr, operator: Binary) -> Option<usize> {
    match &expr.node {
        Node::Binary(other, left, right) if *other == operator => {
            let (left, right) = (terms(left, operator)?, terms(right, operator)?);
            (left.is_power_of_two() && right <= left).then_some(left + right)
        }
        _ => Some(1),
    }
}

impl Display for Expr {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        match &self.node {
            Node::Null => out.write_str("NULL"),
            Node::Bool(yes) => write!(out, "{yes}"),
            Node::Int(number) => write!(out, "{number}"),
            Node::Decimal(number) => out.write_str(number),
            Node::Bits(text) => write!(out, "{}{}", &text[..1], literal(&text[1..])),
            Node::Text(text) => out.write_str(&literal(text)),
            Node::Param(number) => write!(out, "${number}"),
            Node::Column(None, name) => name.fmt(out),
            Node::Column(Some(table), name) => write!(out, "{table}.{name}"),
            Node::Prefix(math, inner) => write!(out, "{}{}", math.prefix_sign(), Operand(inner, CAST)),
            Node::QualifiedPrefix(math, inner) => {
                write!(out, "OPERATOR(pg_catalog.{}) {}", math.prefix_sign(), Operand(inner, CAST))
            }
            Node::NamedCast(inner, name) => write!(out, "{}::{name}", Operand(inner, CAST)),
            Node::Cast(inner, kind) => write!(out, "{}::{kind}", Operand(inner, CAST)),
            Node::Collate(inner, name) => write!(out, "{} COLLATE {name}", Operand(inner, COLLATE)),
            Node::Binary(operator, left, right) if !matches!(operator, Binary::Like(..) | Binary::Similar(_)) => {
                let (text, level) = operator.written();
                let (before, behind) = match level {
                    OR | AND if terms(self, *operator).is_some() => (level, level),
                    OR | AND | COMPARE => (level + 1, level + 1),
                    _ => (level, level + 1),
                };
                write!(out, "{} {} {}", Operand(left, before), text.to_uppercase(), Operand(right, behind))
            }
            Node::Case(operand, arms, otherwise) => {
                out.write_str("CASE")?;
                operand.iter().try_for_each(|operand| write!(out, " {operand}"))?;
                arms.iter().try_for_each(|arm| write!(out, " WHEN {} THEN {}", arm.test, arm.value))?;
                write!(out, "{} END", clause("ELSE", otherwise))
            }
            Node::Call(call) => call.fmt(out),
            Node::Query(select) => write!(out, "({select})"),
            Node::Exists(select) => write!(out, "EXISTS ({select})"),
            Node::Row(all) => write!(out, "ROW({})", list(all)),
            Node::Array(all) => write!(out, "ARRAY[{}]", list(all)),
            Node::ArrayQuery(select) => write!(out, "ARRAY({select})"),
            Node::At(array, all) => {
                match array.node {
                    Node::Column(..) | Node::Param(_) | Node::Query(_) => array.fmt(out)?,
                    _ => write!(out, "({array})")?,
                }
                all.iter().try_for_each(|it| it.fmt(out))
            }
            Node::Field(inner, name) => write!(out, "({inner}).{name}"),
            _ => self.test(out),
        }
    }
}

impl Display for Subscript {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let bound = |bound: &Option<Expr>| bound.as_ref().map_or(String::new(), Expr::to_string);
        match self {
            Subscript::Entry(at) => write!(out, "[{at}]"),
            Subscript::Part(first, last) => write!(out, "[{}:{}]", bound(first), bound(last)),
        }
    }
}

impl Expr {
    /// The operators that are words. Comparisons beside them get parentheses, which are never wrong and make
    /// them easier to read.
    fn test(&self, out: &mut Formatter<'_>) -> Result {
        let part = |expr| Operand(expr, OTHER);
        let or_not = |not: &bool| when(*not, "NOT ");
        match &self.node {
            Node::Not(inner) => write!(out, "NOT {}", part(inner)),
            Node::IsNull(inner, not) => write!(out, "{} IS {}NULL", part(inner), or_not(not)),
            Node::IsBool(inner, None, not) => write!(out, "{} IS {}UNKNOWN", part(inner), or_not(not)),
            Node::IsBool(inner, Some(yes), not) => write!(out, "{} IS {}{yes}", part(inner), or_not(not)),
            Node::IsDistinct(left, right, not) => {
                write!(out, "{} IS {}DISTINCT FROM {}", part(left), or_not(not), part(right))
            }
            Node::In(inner, all, not) => write!(out, "{} {}IN ({})", part(inner), or_not(not), list(all)),
            Node::InQuery(inner, select, not) => write!(out, "{} {}IN ({select})", part(inner), or_not(not)),
            Node::Any(how, inner, all, is_all) => {
                let word = if *is_all { "ALL" } else { "ANY" };
                write!(out, "{} {} {word} ", part(inner), how.written().0)?;
                if let Node::Query(_) = all.node { all.fmt(out) } else { write!(out, "({all})") }
            }
            Node::Between(inner, low, high, not) => {
                write!(out, "{} {}BETWEEN {} AND {}", part(inner), or_not(not), part(low), part(high))
            }
            // Not as a sign, since earlier versions read a check that has one of these words.
            Node::Binary(Binary::Similar(not), inner, pattern) => {
                write!(out, "{} {}SIMILAR TO {}", part(inner), or_not(not), part(pattern))
            }
            Node::Binary(Binary::Like(not, any_case), inner, pattern) => {
                let word = if *any_case { "ILIKE" } else { "LIKE" };
                write!(out, "{} {}{word} {}", part(inner), or_not(not), part(pattern))
            }
            _ => Ok(()),
        }
    }
}

impl Call {
    /// Its arguments, and in front of the last ones their names
    fn named_args(&self) -> Vec<String> {
        let first = self.args.len() - self.names.len();
        let names = (0..first).map(|_| String::new()).chain(self.names.iter().map(|name| format!("{name} => ")));
        self.args.iter().zip(names).map(|(arg, name)| format!("{name}{arg}")).collect()
    }
}

impl Display for Call {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let mut args = if self.star { "*".to_string() } else { list(&self.named_args()) };
        let within = self.name.text == "percentile_disc" && !self.order.is_empty();
        if !within {
            args += &clause_of("ORDER BY", &self.order);
        }
        // Behind a schema, no word has a grammar of its own.
        match self.name.schema.as_ref().map_or(&self.name.text[..], |_| "") {
            // These have no parentheses in SQL.
            word if args.is_empty() && BARE.split('|').any(|bare| bare == word) => out.write_str(word),
            word if is_special(word) => write!(out, "\"{word}\"({}{args})", when(self.distinct, "DISTINCT ")),
            _ => write!(out, "{}({}{args})", self.name, when(self.distinct, "DISTINCT ")),
        }?;
        if within {
            write!(out, " WITHIN GROUP (ORDER BY {})", list(&self.order))?;
        }
        self.filter.iter().try_for_each(|filter| write!(out, " FILTER (WHERE {filter})"))?;
        if let Some(ignore) = self.ignore_nulls {
            out.write_str(if ignore { " IGNORE NULLS" } else { " RESPECT NULLS" })?;
        }
        self.over.iter().try_for_each(|window| write!(out, " OVER {window}"))
    }
}

impl Display for Window {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let mut clauses = self.base.as_ref().map_or(String::new(), Name::to_string);
        if self.direct {
            return out.write_str(&clauses);
        }
        clauses += &clause_of("PARTITION BY", &self.partition);
        clauses += &clause_of("ORDER BY", &self.order);
        if let Some(frame) = &self.frame {
            let mode = match frame.mode {
                FrameMode::Rows => "ROWS",
                FrameMode::Range => "RANGE",
                FrameMode::Groups => "GROUPS",
            };
            clauses += &format!(" {mode} BETWEEN {} AND {}", frame.start, frame.end);
            clauses += match frame.exclude {
                Exclude::Current => " EXCLUDE CURRENT ROW",
                Exclude::Ties => " EXCLUDE TIES",
                Exclude::Group => " EXCLUDE GROUP",
                Exclude::NoOthers => "",
            };
        }
        write!(out, "({})", clauses.trim_start())
    }
}

impl Display for Bound<Expr> {
    fn fmt(&self, out: &mut Formatter<'_>) -> Result {
        let (offset, side) = match self {
            Bound::Current => return out.write_str("CURRENT ROW"),
            Bound::Preceding(n) => (n, "PRECEDING"),
            Bound::Following(n) => (n, "FOLLOWING"),
        };
        let n = offset.as_ref().map_or_else(|| "UNBOUNDED".to_string(), Expr::to_string);
        write!(out, "{n} {side}")
    }
}

fn grant_words(action: &GrantAction) -> (&'static str, &'static str, &'static str, &'static str) {
    match action {
        GrantAction::Grant { option } => ("GRANT", "TO", when(*option, " WITH GRANT OPTION"), ""),
        GrantAction::Revoke { option_only, cascade } => {
            (if *option_only { "REVOKE GRANT OPTION FOR" } else { "REVOKE" }, "FROM", "", when(*cascade, " CASCADE"))
        }
    }
}
