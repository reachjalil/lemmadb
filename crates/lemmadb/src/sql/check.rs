//! Whether the catalog fits the engine's tables, which each start looks at.
//!
//! The log's checksums find accidents. But somebody can make a log with right ones in which the catalog says one
//! thing and the engine does another. All that `sql` does rests on the two being the same, so such a log is refused.

use super::catalog::{COUNTERS, SCHEMA, SCHEMA_NAME, Table, is_index, misfit, number_at, rows_of, text_at};
use super::run::Row;
use crate::log::BEFORE_COMMIT;
use crate::{Error, Value};
use lemmadb_core::lemma_core::Db;
use lemmadb_core::lemma_core::ops::{Op, decode_ops, word_at};
use std::collections::HashSet;
use std::iter;

/// What the engine has for a table: how many columns, and for each index its columns and whether it is unique
struct Shape {
    columns: usize,
    indexes: Vec<(Vec<usize>, bool)>,
}

/// The operations of each commit in a sound log, and where the commit begins
fn commits(log: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut end = 0;
    iter::from_fn(move || {
        let start = end;
        let size = u32::from_be_bytes(log.get(start + 4..start + 8)?.try_into().ok()?);
        end = start + BEFORE_COMMIT + size as usize;
        Some((start, log.get(start + BEFORE_COMMIT..end)?))
    })
}

/// Where the last commit of a log begins, if a crash came in the middle of CREATE INDEX. The engine's index has a
/// commit of its own, and the one with its name comes right behind it. An index without a name would go on refusing
/// rows if it is unique, and nobody could drop it.
///
/// A CREATE TABLE that was rolled back can leave an index at the end too. Nobody can use that one, since the catalog
/// doesn't have its table, so nothing is missing.
pub fn half_an_index(db: &mut Db, log: &[u8]) -> Option<usize> {
    let (start, ops) = commits(log).last()?;
    // A commit of rows can be large, and begins with another number.
    if ops.first() != Some(&2) {
        return None;
    }
    let [Op::AddIndex(table, ..)] = decode_ops(ops)?[..] else { return None };
    let xid = db.begin(false);
    let rows = db.scan(xid, SCHEMA).unwrap_or_default();
    db.abort(xid);
    // Nobody has looked yet whether the log has a catalog at all, so a row can be of any length.
    let is_its_table = |row: &Row| row.len() > 3 && text_at(row, 0) == "table" && number_at(row, 3) == table;
    rows.iter().any(|(_, row)| is_its_table(row)).then_some(start)
}

/// The engine's tables. It can't be asked for them, but its log has them. Nearly all of that are rows, and this
/// steps over each.
fn shapes(log: &[u8]) -> Option<Vec<Shape>> {
    let mut tables: Vec<Shape> = Vec::new();
    for (_, ops) in commits(log) {
        let mut at = 0;
        while at < ops.len() {
            let word = |place| word_at(ops, at + place).map(|word| word as usize);
            let size = match ops[at] {
                1 | 5 => 9,
                2 => 18 + 8 * word(10)?,
                3 => 25 + word(17)?,
                _ => 17,
            };
            if !matches!(ops[at], 3 | 4) {
                match decode_ops(ops.get(at..at + size)?)?.pop()? {
                    Op::AddTable(columns) => tables.push(Shape { columns, indexes: Vec::new() }),
                    Op::AddIndex(table, unique, columns) => tables.get_mut(table)?.indexes.push((columns, unique)),
                    Op::DropIndex(table) => drop(tables.get_mut(table)?.indexes.pop()),
                    _ => {}
                }
            }
            at += size;
        }
    }
    Some(tables)
}

/// Refuses a log whose catalog doesn't fit the engine's tables. The result is whether the engine has an index that the
/// catalog doesn't name.
pub fn check(db: &mut Db) -> Result<bool, Error> {
    let shapes = shapes(db.log()).ok_or_else(|| misfit("they can't be read"))?;
    if shapes[SCHEMA].indexes.len() != 2 || shapes[COUNTERS].indexes.len() != 1 {
        return Err(misfit("the catalog's own have an index too many"));
    }
    let xid = db.begin(false);
    let result = check_rows(db, xid, &shapes);
    db.abort(xid);
    result
}

fn check_rows(db: &Db, xid: u64, shapes: &[Shape]) -> Result<bool, Error> {
    let rows = db.scan(xid, SCHEMA).unwrap_or_default();
    // Nothing else can have the name of the catalog, or the number of one of its two tables.
    let (mut names, mut numbers) = (HashSet::from([SCHEMA_NAME]), HashSet::from([SCHEMA, COUNTERS]));
    let mut functions = HashSet::new();
    for (id, row) in &rows {
        let name = text_at(row, 1);
        if !has_right_kinds(row) || !names.insert(name) {
            return Err(misfit(&format!("\"{name}\" is there twice, or its row has the wrong kinds of values")));
        }
        if matches!(text_at(row, 0), "role" | "role-noinherit" | "login-role" | "login-noinherit") {
            super::roles::definition(row)?;
            continue;
        }
        if text_at(row, 0) == "relation-owner" {
            if super::roles::find(db, xid, text_at(row, 4)).is_none() {
                return Err(misfit("a relation owner is missing"));
            }
            continue;
        }
        if matches!(text_at(row, 0), "schema-owner" | "schema-usage" | "schema-create" | "schema-grant") {
            let invalid = || misfit("invalid schema privilege");
            let schema = text_at(row, 2).get(64..).ok_or_else(invalid)?;
            if text_at(row, 2) != super::schema::key(schema)
                || schema != "public" && super::catalog::row_named(db, xid, text_at(row, 2)).is_none()
            {
                return Err(invalid());
            }
            let missing = |who: &str| super::roles::find(db, xid, who).is_none();
            if text_at(row, 0) == "schema-owner" {
                if schema == "public"
                    || name != super::schema::metadata_key("schema-owner", schema, "")
                    || number_at(row, 3) != 0
                    || missing(text_at(row, 4))
                {
                    return Err(invalid());
                }
            } else {
                let grant = super::schema::read_grant(row)?;
                if grant.role != "public" && missing(&grant.role) || grant.grantor.as_deref().is_some_and(missing) {
                    return Err(invalid());
                }
            }
            continue;
        }
        if text_at(row, 0) == "namespace" {
            let n = text_at(row, 4);
            if n.is_empty()
                || n.contains(super::schema::SEP)
                || name != super::schema::key(n)
                || text_at(row, 2) != name
                || number_at(row, 3) != 0
            {
                return Err(misfit("invalid namespace"));
            }
            continue;
        }
        if text_at(row, 0) == "table"
            && name.contains(super::schema::SEP)
            && super::catalog::row_named(db, xid, &super::schema::key(super::schema::of(name))).is_none()
        {
            return Err(misfit("missing namespace"));
        }
        if text_at(row, 0) == "role-password" {
            super::roles::check_password(db, xid, row)?;
            continue;
        }
        if matches!(text_at(row, 0), "membership" | "admin-membership") {
            let link = super::roles::membership(row)?;
            if [&link.group, &link.member]
                .into_iter()
                .chain(link.grantor.as_ref())
                .any(|name| super::roles::find(db, xid, name).is_none())
            {
                return Err(misfit("a membership has a missing role"));
            }
            continue;
        }
        if matches!(text_at(row, 0), "reader" | "table-grant" | "delegated-grant" | "column-grant" | "sequence-grant") {
            let grant = super::roles::permission(row)?;
            if (grant.role != "public" && super::roles::find(db, xid, &grant.role).is_none())
                || grant.grantor.as_ref().is_some_and(|role| super::roles::find(db, xid, role).is_none())
            {
                return Err(misfit("a table grant has no role"));
            }
            continue;
        }
        let check_schema = |name: &super::ast::Name| {
            if let Some(schema) = &name.schema
                && schema != "public"
                && super::catalog::row_named(db, xid, &super::schema::key(schema)).is_none()
            {
                return Err(misfit("missing type namespace"));
            }
            Ok(())
        };
        if super::domains::is_domain(text_at(row, 0)) {
            check_schema(&super::domains::definition(row)?.0)?;
            continue;
        }
        if super::domains::is_binding(text_at(row, 0)) {
            let (name, binding) = super::domains::definition(row)?;
            let key = super::enums::key(&super::schema::physical(&name));
            let (_, domain) = super::catalog::row_named(db, xid, &key)
                .filter(|(_, record)| super::domains::is_domain(text_at(record, 0)))
                .ok_or_else(|| misfit("missing column domain"))?;
            if super::domains::definition(&domain)?.1.base != binding.base {
                return Err(misfit("column domain base type changed"));
            }
        }
        if super::routines::is_function(text_at(row, 0)) {
            let function = super::routines::definition(row)?;
            check_schema(&function.name)?;
            if !functions.insert(function.key()) {
                return Err(misfit("duplicate function signature"));
            }
            if function.owner.is_some_and(|owner| super::roles::find(db, xid, &owner).is_none()) {
                return Err(misfit("missing function owner"));
            }
            continue;
        }
        if text_at(row, 0) == "composite" {
            check_schema(&super::composite::definition(row)?.name)?;
            continue;
        }
        if super::enums::is_enum(text_at(row, 0)) {
            check_schema(&super::enums::definition(*id, row)?.name)?;
            continue;
        }
        if !is_index(row)
            && !matches!(
                text_at(row, 0),
                "table"
                    | "transition-trigger"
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
                    | "hash-child"
                    | "list-child"
                    | "range-child"
                    | "schema-child"
                    | "deferred-key"
                    | "constraint-options"
            )
        {
            return Err(unknown(name));
        }
    }
    let (mut named, mut has_nameless) = (
        rows.iter()
            .filter(|(_, row)| {
                matches!(
                    text_at(row, 0),
                    "enum"
                        | "ordered-enum"
                        | "schema-enum"
                        | "schema-ordered-enum"
                        | "composite"
                        | "function"
                        | "function-signature"
                        | "function-read"
                        | "domain"
                        | "schema-domain"
                        | "role"
                        | "role-noinherit"
                        | "login-role"
                        | "login-noinherit"
                        | "membership"
                        | "admin-membership"
                        | "role-password"
                        | "namespace"
                        | "schema-usage"
                        | "schema-create"
                        | "schema-owner"
                        | "schema-grant"
                )
            })
            .count(),
        false,
    );
    for (_, row) in rows.iter().filter(|(_, row)| text_at(row, 0) == "table") {
        let (name, number) = (text_at(row, 1), number_at(row, 3));
        let own = rows_of(db, xid, name);
        let Some(shape) = shapes.get(number).filter(|shape| numbers.insert(number) && fits(name, &own, shape)) else {
            return Err(misfit(&format!("\"{name}\" has other columns or indexes than its definition")));
        };
        if own.iter().any(|(_, row)| text_at(row, 0) == "enum-column") {
            super::enums::check_columns(db, xid, &Table::read(&own)?)?;
        }
        if own.iter().any(|(_, row)| text_at(row, 0) == "composite-column") {
            super::composite::check_columns(db, xid, &Table::read(&own)?)?;
        }
        named += own.len();
        has_nameless |= own.iter().filter(|(_, row)| is_index(row)).count() < shape.indexes.len();
    }
    if named < rows.len() {
        return Err(misfit("there is an index without a table"));
    }
    Ok(has_nameless)
}

/// The error for something in the catalog that is neither a table nor an index. That is no damage.
fn unknown(name: &str) -> Error {
    let message = format!(
        "this version of LemmaDB doesn't know what \"{name}\" in the catalog is. A newer version may have written it, \
         and that one can open the database."
    );
    Error::new("0A000", message)
}

/// Whether a row of the catalog has the kinds of values that LemmaDB writes there
fn has_right_kinds(row: &[Value]) -> bool {
    let is_text = |value: &Value| matches!(value, Value::Text(text) if std::str::from_utf8(text).is_ok());
    row[..3].iter().all(is_text)
        && matches!(row[3], Value::Int(_))
        && (is_text(&row[4]) || matches!(row[4], Value::Null))
}

/// Whether the engine has what these rows of the catalog say, the table's own first
fn fits(name: &str, rows: &[(u64, Row)], shape: &Shape) -> bool {
    let Some(((_, own), indexes)) = rows.split_first() else { return false };
    let n = indexes.partition_point(|(_, row)| is_index(row));
    let (indexes, triggers) = indexes.split_at(n);
    if triggers.iter().any(|(_, row)| {
        !matches!(
            text_at(row, 0),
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
                | "hash-child"
                | "list-child"
                | "range-child"
                | "schema-child"
                | "reader"
                | "table-grant"
                | "delegated-grant"
                | "column-grant"
                | "sequence-grant"
                | "deferred-key"
                | "constraint-options"
        )
    }) {
        return false;
    }
    let is_next = |(at, (_, row)): (usize, &(u64, Row))| number_at(row, 3) == at;
    if text_at(own, 1) != name || indexes.len() > shape.indexes.len() || !indexes.iter().enumerate().all(is_next) {
        return false;
    }
    match Table::read(rows) {
        Ok(table) => {
            let (width, said) = (table.width(), table.trees());
            let marked =
                indexes.iter().zip(&table.indexes).all(|((_, row), index)| text_at(row, 0) == table.index_kind(index));
            marked && width == shape.columns && said.eq(shape.indexes[..indexes.len()].iter().cloned())
        }
        // A newer version can have written this. Then only those who use the table get an error.
        Err(error) => error.code == "0A000",
    }
}
