//! SQL for a snapshot of one log. The original folder stays open to its server.

use super::ast::{Counting, Expr, From, Identity, Item, Join, Name, Node, Part, Select, Source, Statement};
use super::catalog::{SCHEMA, Table, text_at};
use super::sequence::{Sequence, next_of};
use super::text::quoted_text;
use crate::log::{BEFORE_COMMIT, Memory, inside};
use crate::{Database, Error, Value};
use lemmadb_core::lemma_wal::MAX_PAYLOAD;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

const HEADER: &str = "SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SET search_path = public;
SET TimeZone = 'UTC';
SET DateStyle = 'ISO, MDY';
SET IntervalStyle = 'postgres';";

type Tables = BTreeMap<String, Table>;
type Sequences = BTreeMap<String, Sequence>;

/// A writer can be partway through a frame. A whole bad frame cannot be such a prefix.
fn partial(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return b"LMW1".starts_with(bytes);
    }
    if !bytes.starts_with(b"LMW1") {
        return false;
    }
    let Some(length) = bytes.get(4..8) else { return true };
    let size = u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
    size <= MAX_PAYLOAD && bytes.len() < BEFORE_COMMIT + size
}

fn snapshot(folder: &Path) -> Result<Database, Error> {
    let file = fs::read(folder.join("log"))?;
    let (head, bytes) = inside(&file)?;
    let db = Database::on(Memory(bytes.to_vec()))?;
    let found = db.recovered();
    // Recovery can also discard a complete index frame whose catalog entry hasn't arrived.
    let end = if found.cut == 0 { bytes.len() } else { lemmadb_core::lemma_wal::recover(bytes).1 };
    if (end as u64) < head.whole || found.behind != 0 || !partial(&bytes[end..]) {
        return Err(Error::new("XX001", "the log is damaged"));
    }
    Ok(db)
}

fn tables(db: &Database, objects: &mut Vec<String>) -> Result<Tables, Error> {
    let turn = db.store.look()?;
    let xid = turn.reader();
    let rows = turn.view().scan(xid, SCHEMA).ok_or_else(|| Error::new("XX001", "missing catalog"))?;
    let mut kept = db.store.kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut tables = Tables::new();
    let mut functions = Vec::new();
    let mut reads_tables = false;
    let mut memberships = Vec::new();
    let mut schema_grants = BTreeMap::new();
    let mut links = Vec::new();
    for (id, row) in rows {
        if matches!(text_at(&row, 0), "schema-usage" | "schema-create" | "schema-grant") {
            let schema = text_at(&row, 2)[64..].to_string();
            schema_grants.entry(schema).or_insert_with(Vec::new).push(super::schema::read_grant(&row)?);
        } else if text_at(&row, 0) == "schema-owner" {
            let schema = Name::new(&text_at(&row, 2)[64..], 0);
            let role = Name::new(text_at(&row, 4), 0);
            memberships.push(format!("ALTER SCHEMA {schema} OWNER TO {role}"));
        } else if text_at(&row, 0) == "namespace" {
            objects.push(format!("CREATE SCHEMA {}", Name::new(text_at(&row, 4), 0)));
        } else if text_at(&row, 0) == "role-password" {
            // Restoring a dump must not reactivate a superseded password from a file.
            let role = text_at(&row, 1).get(64..).ok_or_else(|| Error::new("XX001", "invalid password record"))?;
            memberships.push(format!("ALTER ROLE {} PASSWORD NULL", Name::new(role, 0)));
        } else if matches!(text_at(&row, 0), "membership" | "admin-membership") {
            links.push((super::roles::membership(&row)?, text_at(&row, 4).to_owned()));
        } else if super::enums::is_enum(text_at(&row, 0)) {
            objects.push(super::enums::definition(id, &row)?.sql());
        } else if super::routines::is_function(text_at(&row, 0)) {
            let function = super::routines::definition(&row)?;
            reads_tables |= function.reads;
            functions.push(text_at(&row, 4).to_string());
            if let Some(owner) = &function.owner {
                memberships.push(
                    Statement::FunctionOwner(function.name.clone(), function.types(), Name::new(owner, 0)).to_string(),
                );
            }
        } else if matches!(
            text_at(&row, 0),
            "domain" | "composite" | "schema-domain" | "role" | "role-noinherit" | "login-role" | "login-noinherit"
        ) {
            objects.push(text_at(&row, 4).to_string());
        } else if text_at(&row, 0) == "table" {
            let name = text_at(&row, 1);
            let table = kept.table(turn.view(), xid, name)?.ok_or_else(|| Error::new("XX001", "missing table"))?;
            tables.insert(name.to_string(), (*table).clone());
        }
    }
    // Role creation must precede password resets and each SET ROLE.
    // A qualified domain can only be restored after its namespace.
    objects
        .sort_by(|a, b| b.starts_with("CREATE SCHEMA ").cmp(&a.starts_with("CREATE SCHEMA ")).then_with(|| a.cmp(b)));
    // Keep creation order for DROP SCHEMA dependency messages.
    // A quoted SQL body resolves its table names at the call, possibly on another search path.
    if reads_tables {
        objects.push("SET check_function_bodies = off".into());
    }
    objects.extend(functions);
    if reads_tables {
        objects.push("SET check_function_bodies = on".into());
    }
    memberships.sort();
    objects.extend(memberships);
    for (schema, grants) in schema_grants {
        super::schema::restore_grants(&schema, grants, objects)?;
    }
    links.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.grantor.cmp(&b.0.grantor)));
    // A grant can be replayed only after its grantor has obtained ADMIN.
    let mut admins = BTreeSet::new();
    while !links.is_empty() {
        let at = links
            .iter()
            .position(|(link, _)| {
                link.grantor.as_ref().is_none_or(|by| admins.contains(&(link.group.clone(), by.clone())))
            })
            .ok_or_else(|| Error::unsupported("restoring a membership after its grantor lost ADMIN"))?;
        let (link, sql) = links.remove(at);
        if let Some(grantor) = link.grantor {
            objects.push(format!("SET ROLE {}", Name::new(grantor, 0)));
            objects.push(sql);
            objects.push("RESET ROLE".into());
        } else {
            objects.push(sql);
        }
        if link.admin {
            admins.insert((link.group, link.member));
        }
    }
    Ok(tables)
}

/// A renamed serial or identity can still have the name of its first table and column.
fn sequences(tables: &mut Tables) -> Result<(Sequences, BTreeSet<String>), Error> {
    let mut all = Sequences::new();
    for table in tables.values() {
        if let Some(sequence) = &table.sequence {
            all.insert(sequence.name.clone(), sequence.clone());
        }
        for at in 0..table.columns.len() {
            if let Some(mut sequence) = table.counting(at) {
                sequence.owner = Some((Name::new(&table.name, 0), table.columns[at].name.clone()));
                all.insert(sequence.name.clone(), sequence);
            }
        }
    }
    let mut identities = BTreeSet::new();
    for table in tables.values_mut() {
        for column in &mut table.columns {
            let Some(identity) = column.identity else { continue };
            let explicit = column.called().map(|name| Name::new(name, 0));
            let name = explicit.or_else(|| column.sequence(&table.name)).ok_or_else(missing)?;
            let sequence = all.get(&name.text).ok_or_else(missing)?;
            column.label = None;
            if identity == Identity::Serial {
                column.identity = None;
                column.default = Some(next_of(&name.text));
            } else {
                identities.insert(name.text.clone());
                column.options = vec![Counting::Called(name)];
                let options = sequence.definition().options.into_iter();
                column.options.extend(options.filter(|it| !matches!(it, Counting::Owner(_) | Counting::As(_))));
            }
        }
    }
    Ok((all, identities))
}

fn missing() -> Error {
    Error::new("XX001", "missing sequence")
}

/// Restore each grant option before the statements that depend on it.
fn grants(out: &mut dyn Write, table: &Table) -> Result<(), Error> {
    let mut pending: Vec<_> = table.grants.iter().collect();
    let mut authority = BTreeSet::new();
    while !pending.is_empty() {
        let ready = pending
            .iter()
            .position(|grant| {
                grant.grantor.as_deref().is_none_or(|by| {
                    authority.contains(&(by, grant.right, None))
                        || authority.contains(&(by, grant.right, grant.column.as_deref()))
                })
            })
            .ok_or_else(|| Error::unsupported("dumping a grant whose grantor lost the grant option"))?;
        let grant = pending.remove(ready);
        if let Some(by) = &grant.grantor {
            writeln!(out, "SET ROLE {};", Name::new(by, 0))?;
        }
        writeln!(out, "{};", grant.sql(super::schema::qualified(&table.name)))?;
        if grant.grantor.is_some() {
            writeln!(out, "RESET ROLE;")?;
        }
        if grant.option {
            authority.insert((grant.role.as_str(), grant.right, grant.column.as_deref()));
        }
    }
    Ok(())
}

fn definitions(out: &mut dyn Write, table: &Table) -> io::Result<()> {
    for row in table.entries() {
        if matches!(
            text_at(&row, 0),
            "transition-trigger"
                | "after-row"
                | "before-row"
                | "statement-trigger"
                | "column-trigger"
                | "enum-column"
                | "composite-column"
                | "domain-column"
                | "schema-domain-column"
                | "partition-index"
                | "relation-owner"
                | "partition-fk"
                | "reader"
                | "table-grant"
                | "delegated-grant"
                | "column-grant"
                | "sequence-grant"
                | "deferred-key"
                | "constraint-options"
        ) {
            continue;
        }
        let sql = text_at(&row, 4);
        if !sql.is_empty() {
            writeln!(out, "{sql};")?;
        }
    }
    Ok(())
}

/// Each statement commits by itself, even when a table is larger than a transaction.
fn data(out: &mut dyn Write, db: &Database, table: &Table) -> Result<(), Error> {
    let turn = db.store.look()?;
    let rows = turn.view().scan(turn.reader(), table.number).ok_or_else(|| Error::new("XX001", "missing rows"))?;
    let name = super::schema::qualified(&table.name);
    let always = table.columns.iter().any(|column| column.identity == Some(Identity::Always));
    let overriding = if always { " OVERRIDING SYSTEM VALUE" } else { "" };
    for (_, row) in rows {
        if row.is_empty() {
            writeln!(out, "INSERT INTO {name} DEFAULT VALUES;")?;
            continue;
        }
        write!(out, "INSERT INTO {name}{overriding} VALUES (")?;
        for (at, (column, value)) in table.columns.iter().zip(&row).enumerate() {
            if at != 0 {
                write!(out, ", ")?;
            }
            if column.generated.is_some() {
                write!(out, "DEFAULT")?;
                continue;
            }
            match column.kind.print(value) {
                Some(text) => write!(out, "{}", quoted_text(&text))?,
                None => write!(out, "NULL")?,
            }
        }
        writeln!(out, ");")?;
    }
    Ok(())
}

/// Keep base tables visible to GROUP BY and writable views. New columns get names the old query never used.
fn expand_stars(select: &mut Select, tables: &Tables) {
    let single = select.from.len() == 1;
    if !single && select.items.iter().any(|item| matches!(item, Item::All(_))) {
        return;
    }
    let sql = select.to_string();
    let mut number = 0;
    for join in &mut select.from {
        let source = &mut join.source;
        let (From::Table(name), Some(alias)) = (&source.from, &source.alias) else { continue };
        if name.schema.is_none() {
            continue;
        }
        let Some(table) = tables.get(&super::schema::physical(name)) else { continue };
        if source.columns.len() >= table.columns.len() {
            continue;
        }
        let mut items = Vec::new();
        for item in std::mem::take(&mut select.items) {
            if matches!(&item, Item::All(_)) || matches!(&item, Item::AllOf(other) if other == alias) {
                for column in &source.columns {
                    let node = Node::Column(Some(Box::new(alias.clone())), column.clone());
                    items.push(Item::Expr(Expr { node, at: 0 }, None));
                }
            } else {
                items.push(item);
            }
        }
        select.items = items;
        while source.columns.len() < table.columns.len() {
            number += 1;
            let extra = format!("__added_{number}");
            if !sql.contains(&extra) {
                source.columns.push(Name::new(extra, 0));
            }
        }
    }
}

/// A view of an older table sees only the columns it knew, even in a star or an unqualified name.
fn project(source: &mut Source, table: &Table) {
    if source.columns.len() >= table.columns.len() {
        return;
    }
    let mut inner = source.clone();
    inner.columns = table.columns.iter().map(|column| column.name.clone()).collect();
    let item = |column: &super::ast::ColumnDef| {
        Item::Expr(Expr { node: Node::Column(None, column.name.clone()), at: 0 }, None)
    };
    let items = table.columns.iter().take(source.columns.len()).map(item).collect();
    let select = Select { items, from: vec![Join::first(inner)], ..Select::default() };
    source.from = From::Query(Box::new(select));
}

fn views(out: &mut dyn Write, tables: &Tables) -> Result<(), Error> {
    let mut pending = BTreeMap::new();
    for table in tables.values().filter(|table| table.view.is_some()) {
        let mut view = table.clone();
        let mut reads = BTreeSet::new();
        let select = view.view.as_mut().expect("a view");
        expand_stars(select, tables);
        select.each(&mut |part| {
            let Part::Source(source) = part else { return };
            let From::Table(name) = &source.from else { return };
            if name.schema.is_some()
                && let Some(other) = tables.get(&super::schema::physical(name))
            {
                if other.view.is_some() {
                    reads.insert(super::schema::physical(name));
                }
                project(source, other);
            }
        });
        pending.insert(table.name.clone(), (view, reads));
    }
    while !pending.is_empty() {
        let next = pending.iter().find(|(_, (_, reads))| reads.is_empty()).map(|(name, _)| name.clone());
        let name = next.ok_or_else(|| Error::new("XX001", "circular view definitions"))?;
        let (view, _) = pending.remove(&name).expect("the next view");
        definitions(out, &view)?;
        for (_, reads) in pending.values_mut() {
            reads.remove(&name);
        }
    }
    Ok(())
}

fn counters(out: &mut dyn Write, db: &Database, all: &Sequences) -> Result<(), Error> {
    let mut me = db.connect();
    for name in all.keys() {
        let name = super::schema::qualified(name);
        let answer = me.run(&format!("SELECT last_value, is_called FROM {name}"))?;
        let Some([Value::Int(last), Value::Flag(called)]) = answer[0].rows.first().map(Vec::as_slice) else {
            return Err(missing());
        };
        writeln!(out, "SELECT setval({}, {last}, {called});", quoted_text(&name.to_string()))?;
    }
    Ok(())
}

fn create_tables<'a>(out: &mut dyn Write, tables: impl Iterator<Item = &'a Table>) -> io::Result<()> {
    // A default may use the sequence of an identity on a table that comes later.
    let mut defaults = Vec::new();
    let mut partitions = Vec::new();
    for table in tables {
        let mut create = table.clone();
        // Attach after creating the indexes so a leaf keeps the names it had before attachment.
        if let Some((_, mut bounds)) = create.bound.take() {
            bounds.parent = super::schema::qualified(&bounds.parent.text);
            partitions.push(Statement::AttachPartition(super::schema::qualified(&table.name), bounds));
        }
        create.foreign.clear();
        create.checks.retain(|check| !check.not_valid);
        for column in &mut create.columns {
            let mut counts = false;
            if let Some(expr) = &mut column.default {
                expr.each(&mut |part| counts |= matches!(&part.node, Node::Call(call) if call.name.text == "nextval"));
            }
            if counts && let Some(default) = column.default.take() {
                defaults.push((super::schema::qualified(&table.name), column.name.clone(), default));
            }
        }
        definitions(out, &create)?;
    }
    for partition in partitions {
        writeln!(out, "{partition};")?;
    }
    for (table, column, default) in defaults {
        writeln!(out, "ALTER TABLE {table} ALTER COLUMN {column} SET DEFAULT {default};")?;
    }
    Ok(())
}

/// Write one database as SQL that psql and the shell can load into an empty database.
pub fn dump(folder: &Path, out: &mut dyn Write) -> Result<(), Error> {
    let db = snapshot(folder)?;
    let mut objects = Vec::new();
    let mut tables = tables(&db, &mut objects)?;
    let (all, identities) = sequences(&mut tables)?;
    let standalone = || all.values().filter(|seq| !identities.contains(&seq.name));
    let ordinary = || tables.values().filter(|it| it.view.is_none() && it.sequence.is_none());
    writeln!(out, "{HEADER}")?;
    for sql in objects {
        writeln!(out, "{sql};")?;
    }
    for sequence in standalone() {
        let mut create = sequence.definition();
        create.options.retain(|it| !matches!(it, Counting::Owner(_)));
        writeln!(out, "{};", Statement::CreateSequence(create))?;
    }
    create_tables(out, ordinary())?;
    for sequence in standalone() {
        if let Some((table, column)) = &sequence.owner {
            let name = super::schema::qualified(&sequence.name);
            let table = super::schema::stored(&table.text);
            writeln!(out, "ALTER SEQUENCE {name} OWNED BY {table}.{column};")?;
        }
    }
    for table in ordinary() {
        data(out, &db, table)?;
    }
    // Cyclic references need all the rows on both sides before either constraint can be added.
    for table in ordinary() {
        let name = super::schema::qualified(&table.name);
        for check in table.checks.iter().filter(|check| check.not_valid) {
            writeln!(out, "ALTER TABLE {name} ADD CONSTRAINT {} CHECK ({}) NOT VALID;", check.name, check.expr)?;
        }
        for key in table.foreign.iter().filter(|_| table.bound.is_none()) {
            let mut key = key.clone();
            key.parent = super::schema::qualified(&key.parent.text);
            let columns = key.columns.iter().map(Name::to_string).collect::<Vec<_>>().join(", ");
            writeln!(out, "ALTER TABLE {name} ADD CONSTRAINT {} FOREIGN KEY ({columns}) {key};", key.name)?;
        }
    }
    counters(out, &db, &all)?;
    views(out, &tables)?;
    for table in tables.values() {
        if let Some(owner) = &table.owner {
            let kind = if table.sequence.is_some() {
                "SEQUENCE"
            } else if table.materialized {
                "MATERIALIZED VIEW"
            } else if table.view.is_some() {
                "VIEW"
            } else {
                "TABLE"
            };
            writeln!(out, "ALTER {kind} {} OWNER TO {};", super::schema::qualified(&table.name), Name::new(owner, 0))?;
        }
        grants(out, table)?;
        for (trigger, enabled) in &table.triggers {
            writeln!(out, "{};", trigger.sql(&table.name))?;
            if !enabled {
                writeln!(
                    out,
                    "{};",
                    Statement::ChangeTrigger(super::schema::qualified(&table.name), trigger.name.clone(), Some(false))
                )?;
            }
        }
    }
    writeln!(out, "-- End of LemmaDB dump.")?;
    out.flush()?;
    Ok(())
}
