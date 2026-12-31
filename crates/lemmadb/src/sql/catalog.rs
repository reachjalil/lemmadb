//! What tables, indexes, sequences and views there are, as rows of the engine like any others.
//!
//! The text of a definition is the catalog, as in SQLite. The engine's table 0 has a row for each table and
//! each index. A sequence or a view has one like a table's, so that older versions say that they can't read this
//! one, and read all the others. A transaction reads it under its own snapshot and writes to it like to any
//! table, so that CREATE TABLE and DROP TABLE are undone with the transaction that did them.
//!
//! The engine makes tables and indexes at once and can't drop them. So a name that is gone leaves a table
//! that nobody can find, and the next compaction leaves it out.

use super::ast::{
    Check, ColumnDef, CreateIndex, CreateTable, CreateView, ForeignKey, IndexKey, Key, Name, Node, Select, Statement,
};
use super::eval::internal;
use super::parse::parse;
use super::run::Row;
use super::sequence::{Given, Sequence};
use super::system::{Listing, TypeEntry};
use super::types::Type;
use crate::store::Turn;
use crate::{Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::{Value::Int, Value::Null, encode_row};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// The engine's table with the definitions, and the name that a query can read it by
pub const SCHEMA: usize = 0;
pub const SCHEMA_NAME: &str = "lemma_schema";
const SCHEMA_SQL: &str = "CREATE TABLE lemma_schema (kind text NOT NULL, name text NOT NULL, \
    parent text NOT NULL, number bigint NOT NULL, sql text)";
/// The indexes of that table: on the name, which is unique, and on the table that a row belongs to
const BY_NAME: usize = 0;
const BY_PARENT: usize = 1;

/// The engine's table with the counters: a table, a column, and the next number
pub const COUNTERS: usize = 1;

/// What a counter is found by: the engine's number of a table, and the place of a column in it. A sequence with an entry
/// of its own has a table without rows for that, and there it is the first column.
pub type Counter = (usize, usize);

/// The next number of a counter, and whether that is also its last one, since nobody has got it yet
pub type State = (i64, bool);

/// A listing, and when a definition was changed last before that, as a position in the log
pub type Dated = (u64, Arc<Listing>);

/// What the sessions of a database share besides the engine. All of it can be read again from the engine.
#[derive(Default)]
pub struct Kept {
    /// Tables by the rows of the catalog that define them, so that no text is read twice
    pub tables: HashMap<Vec<u8>, Arc<Table>>,
    /// All of them, for whoever sees what was committed last
    pub listing: Option<Dated>,
    /// Sequence identities follow a counter across renames, table rewrites and VACUUM.
    pub identities: super::sequence::Identities,
    /// The counters that were used
    pub counters: HashMap<Counter, State>,
    /// Those that have moved since they were written to the log. There the second part of a state has a row of its own, at
    /// the place of the column with all bits turned round.
    pub counted: Vec<Counter>,
    /// How long the log may get before anybody looks again whether it could be shorter
    pub look: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    /// Only a pg_class entry for a standalone composite type.
    pub standalone: bool,
    pub partition_fk: bool,
    pub owner: Option<String>,
    pub temp_owner: Option<String>,
    pub partition_key: Option<usize>,
    pub partition_by: super::ast::PartitionBy,
    pub bound: Option<(usize, super::ast::Bounds)>,
    /// Populated only when binding a parent against a statement's snapshot.
    pub children: Vec<Arc<Table>>,
    pub name: String,
    /// The engine's number for it
    pub number: usize,
    pub columns: Vec<ColumnDef>,
    /// By name, which is the order in which PostgreSQL checks them
    pub checks: Vec<Check>,
    pub foreign: Vec<ForeignKey>,
    pub grants: Vec<super::roles::Permission>,
    pub triggers: Vec<(super::triggers::Trigger, bool)>,
    /// In the engine's order
    pub indexes: Vec<Index>,
    /// Set if this is a sequence. Then the columns are those that a query of it has.
    pub sequence: Option<Sequence>,
    /// The query of a view. Then the columns only have names, since their types are those of what it reads.
    pub view: Option<Box<Select>>,
    pub view_check: Option<super::ast::CheckOption>,
    /// Settled with the types of a view's columns.
    pub writable: bool,
    /// A materialized view has a physical row for each result at its last refresh.
    pub materialized: bool,
    /// WITH NO DATA prevents reads until the next refresh with data.
    pub no_data: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    /// An attached index follows its parent through DROP INDEX and recovery.
    pub parent: Option<String>,
    pub key: IndexKey<usize>,
    /// Number of trailing columns named by INCLUDE in the index definition.
    pub included: usize,
    /// A descending index reads the same tree backwards. All its keys reverse together.
    pub descending: bool,
    pub name: String,
    /// The engine's number for it, among those of its table
    pub number: usize,
    pub columns: Vec<usize>,
    pub unique: bool,
    /// Whether it belongs to a constraint, and can't be dropped without that
    pub is_key: bool,
    pub primary: bool,
    /// Equality exclusions use a unique engine index but have their own SQL behavior.
    pub exclusion: bool,
    pub nulls_equal: bool,
}

/// One row of the catalog
pub fn entry(kind: &str, name: &str, parent: &str, number: usize, sql: Option<String>) -> Vec<Value> {
    let text = |text: &str| Value::Text(text.into());
    vec![text(kind), text(name), text(parent), Int(number as i64), sql.map_or(Null, |sql| text(&sql))]
}

/// The text in a column of a row of the catalog, or nothing for a NULL
pub fn text_at(row: &[Value], column: usize) -> &str {
    match &row[column] {
        Value::Text(bytes) => std::str::from_utf8(bytes).unwrap_or_default(),
        _ => "",
    }
}

pub fn number_at(row: &[Value], column: usize) -> usize {
    if let Int(number) = &row[column] { *number as usize } else { usize::MAX }
}

/// The rows of a table and of its indexes, the table first
pub fn rows_of(db: &Db, xid: u64, table: &str) -> Vec<(u64, Row)> {
    let mut rows = db.index_scan(xid, SCHEMA, BY_PARENT, &[Value::Text(table.into())]).unwrap_or_default();
    rows.sort_unstable_by(in_order);
    rows
}

/// Earlier readers do not restore indexes of materialized views.
pub(super) const MATERIALIZED_INDEX: &str = "materialized-index";

/// Older readers refuse a decimal index before they can use its hidden column as an ordinary key.
pub(super) const DECIMAL_INDEX: &str = "decimal-index";

pub(super) const DECIMAL_UNIQUE: &str = "decimal-unique";

/// Older readers know only non-unique ascending indexes on lower(text).
pub(super) const EXPRESSION_INDEX: &str = "expression-index";

/// Earlier readers cannot reconstruct a unique tree from only the leading columns.
pub(super) const INCLUDE_UNIQUE: &str = "include-unique";

pub(super) const FILTERED_EXPRESSION: &str = "filtered-expression-index";

/// Earlier readers only know an expression in an index with one column.
const COMPOSITE_EXPRESSION: &str = "composite-expression-index";

/// Older readers cannot restore a partitioned expression index from a dump.
const PARTITION_EXPRESSION: &str = "partition-expression-index";

/// Older readers can reconstruct only a single lower or upper call on each column.
const COMPUTED_EXPRESSION: &str = "computed-expression-index";

impl Table {
    pub(super) fn index_kind(&self, index: &Index) -> &'static str {
        if let IndexKey::Expression(functions, _) = &index.key
            && functions.iter().flatten().any(|f| !f.legacy())
        {
            COMPUTED_EXPRESSION
        } else if self.materialized {
            MATERIALIZED_INDEX
        } else if let IndexKey::Expression(_, ref tests) = index.key {
            if self.partition_key.is_some() || index.parent.is_some() {
                PARTITION_EXPRESSION
            } else if index.columns.len() > 1 {
                COMPOSITE_EXPRESSION
            } else if !tests.is_empty() {
                FILTERED_EXPRESSION
            } else if index.unique || index.descending || index.key.function(0).is_some_and(|f| f.name() == "upper") {
                EXPRESSION_INDEX
            } else {
                "index"
            }
        } else if index.unique && index.included != 0 {
            INCLUDE_UNIQUE
        } else if !self.decimal_index(index) {
            "index"
        } else if index.unique {
            DECIMAL_UNIQUE
        } else {
            DECIMAL_INDEX
        }
    }
}

pub(super) fn is_index(row: &[Value]) -> bool {
    matches!(
        text_at(row, 0),
        "index"
            | MATERIALIZED_INDEX
            | DECIMAL_INDEX
            | DECIMAL_UNIQUE
            | EXPRESSION_INDEX
            | FILTERED_EXPRESSION
            | COMPOSITE_EXPRESSION
            | PARTITION_EXPRESSION
            | COMPUTED_EXPRESSION
            | INCLUDE_UNIQUE
    )
}

/// The order of rows of the catalog: by table, and there its own first
fn in_order((_, one): &(u64, Row), (_, other): &(u64, Row)) -> Ordering {
    let key = |row| {
        (
            text_at(row, 2),
            match text_at(row, 0) {
                "table" => 0,
                _ if is_index(row) => 1,
                _ => 2,
            },
            number_at(row, 3),
        )
    };
    key(one).cmp(&key(other))
}

/// The row of a table or an index, whichever has this name
pub fn row_named(db: &Db, xid: u64, name: &str) -> Option<(u64, Vec<Value>)> {
    db.index_scan(xid, SCHEMA, BY_NAME, &[Value::Text(name.into())])?.pop()
}

/// Whether a row of the catalog is about a table, an index, a sequence or a view
pub fn sort_of(row: &[Value]) -> &'static str {
    match text_at(row, 0) {
        "table" if text_at(row, 4).starts_with("CREATE SEQUENCE") => "sequence",
        "table" if text_at(row, 4).starts_with("CREATE MATERIALIZED VIEW") => "materialized view",
        "table" if text_at(row, 4).starts_with("CREATE VIEW") => "view",
        "table" => "table",
        _ => "index",
    }
}

/// The tables that one session has looked up, which it can take from here as long as no definition changes, and the
/// numbers that sequences have given it
#[derive(Default)]
pub struct Known {
    pub(super) cursors: super::cursor::Cursors,
    pub(super) temporary: super::temporary::Temporary,
    /// When a definition was changed last, as a position in the log
    at: u64,
    tables: HashMap<String, Arc<Table>>,
    /// The listing that the session used last, so that it needn't ask the others for it
    pub listing: Option<Dated>,
    pub given: RefCell<Given>,
    pub(super) events: RefCell<super::notify::Pending>,
    pub(super) channels: super::notify::Channels,
}

impl Known {
    /// The tables that are known from this position on. All others are forgotten.
    pub fn since(&mut self, at: u64) -> &mut HashMap<String, Arc<Table>> {
        if self.at != at {
            (self.at, self.tables) = (at, HashMap::new());
        }
        &mut self.tables
    }
}

impl Kept {
    /// How far a counter is, if it was ever used. What this transaction doesn't see in the log yet is in `counters`.
    pub fn state(&self, db: &Db, xid: u64, counter @ (table, column): Counter) -> Option<State> {
        let stored = |column| stored(db, xid, (table, column)).map(|(_, number)| number);
        self.counters.get(&counter).copied().or_else(|| Some((stored(column)?, stored(!column) == Some(1))))
    }

    pub fn count(&mut self, counter @ (table, column): Counter, state: State) {
        let old = self.counters.insert(counter, state);
        let flag = old.is_none_or(|old| old.1 != state.1).then_some((table, !column));
        for moved in [Some(counter), flag].into_iter().flatten() {
            if !self.counted.contains(&moved) {
                self.counted.push(moved);
            }
        }
    }

    /// The table with this name, if this transaction sees one
    pub fn table(&mut self, db: &Db, xid: u64, name: &str) -> Result<Option<Arc<Table>>, Error> {
        let mut rows = rows_of(db, xid, name);
        if name == SCHEMA_NAME {
            rows.push((0, entry("table", name, name, SCHEMA, Some(SCHEMA_SQL.into()))));
            rows.push((0, entry("index", "lemma_schema_name", name, BY_NAME, Some(index_on("name", "UNIQUE ")))));
            rows.push((0, entry("index", "lemma_schema_parent", name, BY_PARENT, Some(index_on("parent", "")))));
        }
        if rows.is_empty() { Ok(None) } else { self.read(&rows).map(Some) }
    }

    /// All tables, sequences and views that this transaction sees, the oldest first
    pub fn list(&mut self, db: &Db, xid: u64) -> Arc<Listing> {
        let mut rows = db.scan(xid, SCHEMA).unwrap_or_default();
        let owners = rows
            .iter()
            .filter(|(_, row)| text_at(row, 0) == "schema-owner")
            .map(|(_, row)| (text_at(row, 2)[64..].to_string(), text_at(row, 4).to_string()))
            .collect();
        let types = rows
            .iter()
            .filter_map(|(id, row)| match text_at(row, 0) {
                kind if super::enums::is_enum(kind) => Some(super::enums::definition(*id, row).map(TypeEntry::Enum)),
                kind if super::domains::is_domain(kind) => Some(
                    super::domains::definition(row)
                        .map(|(name, domain)| TypeEntry::Domain(*id, name, Box::new(domain))),
                ),
                "composite" => Some(
                    super::composite::definition(row).map(|shape| TypeEntry::Standalone(*id, Arc::new(shape.table()))),
                ),
                "table" => Some(Ok(TypeEntry::Relation(text_at(row, 1).to_string()))),
                _ => None,
            })
            .collect::<Result<Vec<_>, _>>();
        let functions = rows
            .iter()
            .filter(|(_, row)| super::routines::is_function(text_at(row, 0)))
            .map(|(id, row)| super::routines::definition(row).map(|routine| (*id, routine)))
            .collect();
        let namespaces = rows
            .iter()
            .filter(|(_, row)| text_at(row, 0) == "namespace")
            .map(|(_, row)| text_at(row, 4).to_string())
            .collect();
        let roles = rows
            .iter()
            .filter(|(_, row)| matches!(text_at(row, 0), "role" | "role-noinherit" | "login-role" | "login-noinherit"))
            .filter_map(|(_, row)| super::roles::definition(row).ok())
            .map(|(name, inherit, login)| (name.text, inherit, login))
            .collect();
        let memberships = rows
            .iter()
            .filter(|(_, row)| matches!(text_at(row, 0), "membership" | "admin-membership"))
            .filter_map(|(_, row)| super::roles::membership(row).ok())
            .collect();
        rows.retain(|(_, row)| {
            !matches!(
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
        });
        rows.sort_unstable_by(in_order);
        let (mut tables, mut unread) = (Vec::new(), None);
        for rows in rows.chunk_by(|(_, one), (_, other)| text_at(one, 2) == text_at(other, 2)) {
            match self.read(rows) {
                Ok(table) => tables.push(table),
                Err(error) => unread = unread.or(Some(error)),
            }
        }
        if let Ok(entries) = &types {
            for entry in entries {
                if let TypeEntry::Standalone(_, table) = entry {
                    tables.push(table.clone());
                }
            }
        }
        tables.sort_unstable_by_key(|table| table.number);
        Arc::new(
            Listing::new(tables, unread)
                .with_functions(functions)
                .with_roles(roles, memberships)
                .with_namespaces(namespaces, owners)
                .with_types(types),
        )
    }

    /// The table that these rows of the catalog define, its own first
    pub fn read(&mut self, rows: &[(u64, Row)]) -> Result<Arc<Table>, Error> {
        let key: Vec<u8> = rows.iter().filter_map(|(_, row)| encode_row(row)).flatten().collect();
        if let Some(table) = self.tables.get(&key) {
            return Ok(table.clone());
        }
        // Old definitions stay until there are many more than tables, and then all go.
        let count = self.listing.as_ref().map_or(0, |(_, listing)| listing.count());
        if self.tables.len() >= 1000 + 2 * count {
            self.tables.clear();
        }
        let table = Arc::new(Table::read(rows)?);
        self.tables.insert(key, table.clone());
        Ok(table)
    }
}

fn options_marker(name: &str) -> String {
    format!("{:64}{name}", "constraint-options:")
}

fn deferred_marker(name: &str) -> String {
    format!("{:64}{name}", "deferred-key:")
}

fn index_on(column: &str, unique: &str) -> String {
    format!("CREATE {unique}INDEX lemma_schema_{column} ON lemma_schema ({column})")
}

impl Table {
    /// Reads the definition from the rows of the catalog, the table's own first.
    pub fn read(rows: &[(u64, Row)]) -> Result<Table, Error> {
        let owner = |row: &Row| text_at(row, 0) == "relation-owner";
        let Some((_, record)) = rows.iter().find(|(_, row)| owner(row)) else { return Self::read_base(rows) };
        let without: Vec<_> = rows
            .iter()
            .filter(|(_, row)| !owner(row))
            .map(|(id, r)| (*id, lemmadb_core::lemma_row::copy_row(r)))
            .collect();
        if without.is_empty() || without.len() + 1 != rows.len() {
            return Err(misfit("invalid owner record"));
        }
        let mut table = Self::read_base(&without)?;
        if text_at(record, 1) != format!("{:64}{}", "owner:", table.name) || text_at(record, 4).is_empty() {
            return Err(misfit("invalid relation owner"));
        }
        table.owner = Some(text_at(record, 4).to_string());
        Ok(table)
    }

    fn read_base(rows: &[(u64, Row)]) -> Result<Table, Error> {
        let own = &rows[0].1;
        let name = text_at(own, 1);
        let wrong = || misfit(&format!("\"{name}\" has an index or a definition of another one"));
        let mut view = None;
        let mut no_data = false;
        let mut create = match statement(own)? {
            Some(Statement::CreateTable(create)) if super::schema::physical(&create.name) == name => create,
            Some(Statement::CreateSequence(create)) if super::schema::physical(&create.name) == name => {
                let mut table = Table::of(Sequence::read(&create, number_at(own, 3))?);
                for (_, row) in &rows[1..] {
                    let grant = super::roles::permission(row)?;
                    if !grant.sequence {
                        return Err(wrong());
                    }
                    table.grants.push(grant);
                }
                return Ok(table);
            }
            Some(Statement::CreateView(create))
                if !create.temporary && super::schema::physical(&create.name) == name =>
            {
                let columns = create.columns.into_iter().map(|name| ColumnDef::new(name, Type::Unknown)).collect();
                if !create.materialized {
                    return Ok(Table {
                        name: name.to_string(),
                        number: number_at(own, 3),
                        columns,
                        view: Some(create.select),
                        view_check: create.check,
                        ..Table::default()
                    });
                }
                // A materialized view uses the same index definitions as a table.
                if rows[1..].iter().any(|(_, row)| !is_index(row)) {
                    return Err(wrong());
                }
                view = Some(create.select);
                no_data = create.no_data;
                CreateTable {
                    partition: None,
                    name: create.name,
                    if_not_exists: false,
                    columns,
                    keys: Vec::new(),
                    checks: Vec::new(),
                    foreign: Vec::new(),
                }
            }
            _ => return Err(wrong()),
        };
        for (_, row) in &rows[1..] {
            let (name, kind) = match text_at(row, 0) {
                tag @ ("enum-column" | "composite-column") => {
                    let (name, id) = super::enums::bound(row)?;
                    (name, if tag == "enum-column" { Type::Enum(id) } else { Type::Composite(id) })
                }
                kind if super::domains::is_binding(kind) => {
                    let (name, domain) = super::domains::definition(row)?;
                    (name, domain.base)
                }
                _ => continue,
            };
            let column = create.columns.get_mut(number_at(row, 3)).ok_or_else(wrong)?;
            if column.kind != Type::Unknown
                || column.domain.as_ref().is_none_or(|d| super::schema::physical(d) != super::schema::physical(&name))
            {
                return Err(wrong());
            }
            column.kind = kind;
        }
        if view.is_none()
            && let Some(column) = create.columns.iter().find(|c| c.kind == Type::Unknown)
        {
            let Some(domain) = &column.domain else { return Err(wrong()) };
            return Err(Error::new(
                "0A000",
                format!("the definition of \"{name}\" can't be read by this version of LemmaDB"),
            )
            .detail(format!(
                "A newer version may have written it. This one says: type \"{}\" does not exist",
                domain.shown()
            )));
        }
        for column in &mut create.columns {
            if let Some(label) = &mut column.label
                && column.identity.is_some()
            {
                label.text = super::schema::join(super::schema::of(name), &label.text);
            }
            for option in &mut column.options {
                if let super::ast::Counting::Called(seq) = option {
                    *seq = Name::new(super::schema::physical(seq), 0);
                }
            }
        }
        for key in &mut create.foreign {
            key.parent = Name::new(super::schema::physical(&key.parent), 0);
        }
        let place = |name: &Name| create.columns.iter().position(|column| column.name == *name);
        let partition_key = create.partition.as_ref().map(|(_, key)| place(key).ok_or_else(wrong)).transpose()?;
        let partition_by = create.partition.as_ref().map(|(by, _)| *by).unwrap_or_default();
        let mut bound = None;
        let mut indexes: Vec<Index> = Vec::new();
        let mut linked = std::collections::HashSet::new();
        let mut triggers = Vec::new();
        let mut grants = Vec::new();
        let mut deferred = false;
        let mut partition_fk = false;
        let mut has_options = false;
        for (_, row) in &rows[1..] {
            if text_at(row, 0) == "partition-index" {
                let at = number_at(row, 3);
                let index = indexes.get_mut(at).ok_or_else(wrong)?;
                let parent = text_at(row, 4);
                if text_at(row, 1) != partition_marker(&index.name)
                    || !linked.insert(at)
                    || parent.is_empty() != partition_key.is_some()
                {
                    return Err(wrong());
                }
                index.parent = (!parent.is_empty()).then(|| parent.to_owned());
                continue;
            }
            if matches!(text_at(row, 0), "enum-column" | "composite-column")
                || super::domains::is_binding(text_at(row, 0))
            {
                continue;
            }
            if text_at(row, 0) == "partition-fk" {
                if partition_fk
                    || text_at(row, 1) != format!("{:64}{}", "partition-fk:", name)
                    || create.foreign.is_empty()
                {
                    return Err(wrong());
                }
                partition_fk = true;
                continue;
            }
            if text_at(row, 0) == "constraint-options" {
                if has_options || text_at(row, 1) != options_marker(name) {
                    return Err(wrong());
                }
                has_options = true;
                continue;
            }
            if text_at(row, 0) == "deferred-key" {
                if deferred || text_at(row, 1) != deferred_marker(name) {
                    return Err(wrong());
                }
                deferred = true;
                continue;
            }
            if matches!(
                text_at(row, 0),
                "reader" | "table-grant" | "delegated-grant" | "column-grant" | "sequence-grant"
            ) {
                let grant = super::roles::permission(row)?;
                if grant.sequence
                    || grant
                        .column
                        .as_ref()
                        .is_some_and(|name| !create.columns.iter().any(|col| col.name.text == *name))
                {
                    return Err(wrong());
                }
                grants.push(grant);
                continue;
            }
            if matches!(text_at(row, 0), "hash-child" | "list-child" | "range-child" | "schema-child") {
                let Some(Statement::CreatePartition(child, false, mut bounds)) = statement(row)? else {
                    return Err(wrong());
                };
                let at = number_at(row, 3);
                if partition_key.is_some()
                    || bound.is_some()
                    || super::schema::physical(&child) != name
                    || at >= create.columns.len()
                    || !bounds.valid(create.columns[at].kind)
                    || bounds.label() != text_at(row, 0)
                        && !(bounds.label() == "range-child" && text_at(row, 0) == "schema-child")
                {
                    return Err(wrong());
                }
                bounds.parent = Name::new(super::schema::physical(&bounds.parent), 0);
                bound = Some((at, bounds));
                continue;
            }
            if matches!(
                text_at(row, 0),
                "transition-trigger" | "after-row" | "before-row" | "statement-trigger" | "column-trigger"
            ) {
                let trigger = super::triggers::read(row)?;
                trigger.0.validate_columns(name, &create.columns).map_err(|_| wrong())?;
                triggers.push(trigger);
                continue;
            }
            let index = text_at(row, 1);
            let key = create.keys.iter().find(|key| {
                key.name.text == super::schema::bare(index) && super::schema::of(name) == super::schema::of(index)
            });
            let (columns, unique, descending, included, key_kind, nulls_equal) = match (key, statement(row)?) {
                (Some(key), None) => (key.columns.clone(), true, false, 0, IndexKey::Direct, key.nulls_equal),
                (None, Some(Statement::CreateIndex(mut made)))
                    if super::schema::physical(&made.table) == name
                        && super::schema::of(index) == super::schema::of(name) =>
                {
                    let count = made.include.len();
                    made.columns.extend(made.include);
                    let tests = || {
                        made.key
                            .tests()
                            .iter()
                            .map(|(col, t)| Ok((place(col).ok_or_else(wrong)?, t.clone())))
                            .collect::<Result<Vec<_>, Error>>()
                    };
                    let key = match made.key {
                        IndexKey::Direct => IndexKey::Direct,
                        IndexKey::Expression(ref functions, _) => IndexKey::Expression(functions.clone(), tests()?),
                        IndexKey::Hash => IndexKey::Hash,
                        IndexKey::Filter(_) => IndexKey::Filter(tests()?),
                        IndexKey::Partial(column, op, n) => IndexKey::Partial(place(&column).ok_or_else(wrong)?, op, n),
                    };
                    (made.columns, made.unique, made.descending, count, key, made.nulls_equal)
                }
                _ => return Err(wrong()),
            };
            let columns = columns.iter().map(place).collect::<Option<_>>().ok_or_else(wrong)?;
            let (is_key, primary) = (key.is_some(), key.is_some_and(|key| key.primary));
            let (name, number) = (index.to_string(), number_at(row, 3));
            let exclusion = key.is_some_and(|key| key.exclusion);
            indexes.push(Index {
                parent: None,
                key: key_kind,
                name,
                number,
                columns,
                unique,
                descending,
                included,
                is_key,
                primary,
                exclusion,
                nulls_equal,
            });
        }
        if (partition_key.is_some() && linked.len() != indexes.len())
            || (partition_key.is_none() && bound.is_none() && !linked.is_empty())
        {
            return Err(wrong());
        }
        if create.keys.iter().any(|key| indexes.iter().all(|index| super::schema::bare(&index.name) != key.name.text)) {
            return Err(wrong());
        }
        let mut checks = create.checks;
        checks.sort_unstable_by(|one, other| one.name.text.cmp(&other.name.text));
        if deferred != create.foreign.iter().any(|k| k.initially_deferred.is_some())
            || has_options
                != (create.foreign.iter().any(|k| k.not_valid || k.match_full) || checks.iter().any(|c| c.not_valid))
        {
            return Err(wrong());
        }
        let (name, number, columns) = (name.to_string(), number_at(own, 3), create.columns);
        triggers.sort_by(|(a, _), (b, _)| a.name.text.cmp(&b.name.text));
        Ok(Table {
            materialized: view.is_some(),
            view,
            no_data,
            partition_fk,
            partition_key,
            partition_by,
            bound,
            name,
            number,
            columns,
            checks,
            foreign: create.foreign,
            grants,
            indexes,
            triggers,
            ..Table::default()
        })
    }

    /// The rows of the catalog that `read` takes, the table's own first
    pub fn entries(&self) -> Vec<Row> {
        let mut rows = self.base_entries();
        if let Some(owner) = &self.owner {
            let key = format!("{:64}{}", "owner:", self.name);
            rows.push(entry("relation-owner", &key, &self.name, 0, Some(owner.clone())));
        }
        rows
    }

    fn base_entries(&self) -> Vec<Row> {
        let own =
            |statement: Statement| entry("table", &self.name, &self.name, self.number, Some(statement.to_string()));
        if let Some(sequence) = &self.sequence {
            let mut entries = vec![own(Statement::CreateSequence(sequence.definition()))];
            entries.extend(self.grants.iter().map(|grant| grant.row(&self.name)));
            return entries;
        }
        let named = super::schema::stored;
        let (name, columns, mut checks) = (named(&self.name), self.columns.clone(), self.checks.clone());
        // A table that gets another name keeps its checks, so they don't name it.
        for check in &mut checks {
            check.expr.each(&mut |part| {
                if let Node::Column(table, _) = &mut part.node {
                    *table = None;
                }
            });
        }
        let mut create = CreateTable {
            partition: self.partition_key.map(|at| (self.partition_by, self.columns[at].name.clone())),
            name,
            if_not_exists: false,
            columns,
            keys: Vec::new(),
            checks,
            foreign: self.foreign.clone(),
        };
        for column in &mut create.columns {
            if let Some(label) = &mut column.label
                && column.identity.is_some()
            {
                label.text = super::schema::bare(&label.text).to_string();
            }
            for option in &mut column.options {
                if let super::ast::Counting::Called(seq) = option {
                    *seq = super::schema::stored(&seq.text);
                }
            }
        }
        for key in &mut create.foreign {
            key.parent = super::schema::stored(&key.parent.text);
        }
        let mut entries = Vec::new();
        for (at, index) in self.indexes.iter().enumerate() {
            let mut columns: Vec<_> = index.columns.iter().map(|at| self.columns[*at].name.clone()).collect();
            let text = if index.is_key {
                create.keys.push(Key {
                    name: Name::new(super::schema::bare(&index.name), 0),
                    columns,
                    primary: index.primary,
                    exclusion: index.exclusion,
                    nulls_equal: index.nulls_equal,
                    index: None,
                });
                None
            } else {
                let (name, table) = (Some(Name::new(super::schema::bare(&index.name), 0)), named(&self.name));
                let include = columns.split_off(columns.len() - index.included);
                let tests =
                    || index.key.tests().iter().map(|(at, t)| (self.columns[*at].name.clone(), t.clone())).collect();
                let key = match index.key {
                    IndexKey::Direct => IndexKey::Direct,
                    IndexKey::Expression(ref functions, _) => IndexKey::Expression(functions.clone(), tests()),
                    IndexKey::Hash => IndexKey::Hash,
                    IndexKey::Filter(_) => IndexKey::Filter(tests()),
                    IndexKey::Partial(at, op, n) => IndexKey::Partial(self.columns[at].name.clone(), op, n),
                };
                let index = CreateIndex {
                    key,
                    include,
                    descending: index.descending,
                    unique: index.unique,
                    nulls_equal: index.nulls_equal,
                    name,
                    if_not_exists: false,
                    table,
                    columns,
                };
                Some(Statement::CreateIndex(index).to_string())
            };
            let kind = self.index_kind(index);
            entries.push(entry(kind, &index.name, &self.name, at, text));
        }
        for (at, index) in self.indexes.iter().enumerate() {
            if self.partition_key.is_some() || index.parent.is_some() {
                entries.push(entry(
                    "partition-index",
                    &partition_marker(&index.name),
                    &self.name,
                    at,
                    index.parent.clone(),
                ));
            }
        }
        for (at, column) in self.columns.iter().enumerate() {
            if let Some(name) = &column.domain {
                entries.push(match column.kind {
                    Type::Enum(id) => super::enums::binding("enum-column", &self.name, at, name, id),
                    Type::Composite(id) => super::enums::binding("composite-column", &self.name, at, name, id),
                    kind => super::domains::binding(&self.name, at, name, kind),
                });
            }
        }
        // Earlier readers must not enforce a reference against an empty root.
        if !self.foreign.is_empty() && (self.partition_fk || self.bound.is_some() || self.partition_key.is_some()) {
            let marker = format!("{:64}{}", "partition-fk:", self.name);
            entries.push(entry("partition-fk", &marker, &self.name, 0, None));
        }
        if self.foreign.iter().any(|key| key.initially_deferred.is_some()) {
            // A reader that cannot parse the child definition must never delete the parent.
            entries.push(entry("deferred-key", &deferred_marker(&self.name), &self.name, 0, None));
        }
        if self.foreign.iter().any(|key| key.not_valid || key.match_full) || self.checks.iter().any(|c| c.not_valid) {
            entries.push(entry("constraint-options", &options_marker(&self.name), &self.name, 0, None));
        }
        entries.extend(self.grants.iter().map(|grant| grant.row(&self.name)));
        entries.extend(self.triggers.iter().map(|(trigger, on)| trigger.entry(&self.name, *on)));
        if let Some((at, bounds)) = &self.bound {
            let label = format!("{}:", bounds.label());
            let key = format!("{label:64}{}", self.name);
            let child = named(&self.name);
            let mut bounds = bounds.clone();
            bounds.parent = named(&bounds.parent.text);
            // Earlier readers would match a qualified parent to a table in public.
            let kind = if bounds.label() == "range-child" && (child.schema.is_some() || bounds.parent.schema.is_some())
            {
                "schema-child"
            } else {
                bounds.label()
            };
            let sql = Statement::CreatePartition(child, false, bounds).to_string();
            entries.push(entry(kind, &key, &self.name, *at, Some(sql)));
        }
        let definition = if let Some(select) = &self.view {
            Statement::CreateView(CreateView {
                check: self.view_check,
                temporary: false,
                name: create.name,
                replaces: false,
                columns: create.columns.into_iter().map(|column| column.name).collect(),
                select: select.clone(),
                materialized: self.materialized,
                no_data: self.no_data,
            })
        } else {
            Statement::CreateTable(create)
        };
        entries.insert(0, own(definition));
        entries
    }

    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name.text == name)
    }

    /// How many columns the engine's table has. Behind a view there is one without rows, which stays as it is when the
    /// view gets more columns.
    pub fn width(&self) -> usize {
        if self.view.is_some() && !self.materialized { 1 } else { self.columns.len() + self.computed().count() }
    }

    /// Whether a key or a check of it has this name
    pub fn has_constraint(&self, name: &str) -> bool {
        let name = super::schema::bare(name);
        let is_key = self.indexes.iter().any(|index| index.is_key && super::schema::bare(&index.name) == name);
        is_key
            || self.foreign.iter().any(|key| key.name.text == name)
            || self.checks.iter().any(|check| check.name.text == name)
    }

    /// The columns of the primary key, or none
    pub fn key(&self) -> &[usize] {
        self.indexes.iter().find(|index| index.primary).map_or(&[], |index| &index.columns)
    }
}

/// The statement in a row of the catalog. The index of a key has none, since its table's text has the key.
pub fn statement(row: &[Value]) -> Result<Option<Statement>, Error> {
    let unread = |error: Error| {
        let message = format!("the definition of \"{}\" can't be read by this version of LemmaDB", text_at(row, 1));
        let detail = format!("A newer version may have written it. This one says: {}", error.message);
        Error::new("0A000", message).detail(detail)
    };
    Ok(parse(text_at(row, 4)).map_err(unread)?.pop().map(|(_, statement)| statement))
}

/// The error for a log that LemmaDB can't have written
pub fn misfit(what: &str) -> Error {
    Error::new("XX001", format!("this log can't be used, since its catalog doesn't fit its tables: {what}"))
}

/// An engine with the two tables of the catalog, which are what every log begins with
pub fn first() -> Result<Db, Error> {
    let mut new = Db::new();
    let is_made = new.create_table(5) == Some(SCHEMA)
        && new.create_index(SCHEMA, vec![1], true) == Outcome::Done
        && new.create_index(SCHEMA, vec![2], false) == Outcome::Done
        && new.create_table(3) == Some(COUNTERS)
        && new.create_index(COUNTERS, vec![0, 1], true) == Outcome::Done;
    if is_made { Ok(new) } else { Err(internal("the catalog can't be made")) }
}

/// Makes the catalog, or what a crash has left out of it.
pub fn prepare(turn: &mut Turn) -> Result<(), Error> {
    let new = first()?;
    let old = turn.db().log();
    if new.log().starts_with(old) {
        turn.go_on_with(new)?;
    } else if !old.starts_with(new.log()) {
        return Err(misfit("the catalog's own aren't the first ones"));
    }
    Ok(())
}

/// The row of the log for a counter, if there is one yet: its number in the engine, and what it says
fn stored(db: &Db, xid: u64, (table, column): Counter) -> Option<(u64, i64)> {
    let (id, row) = db.index_scan(xid, COUNTERS, 0, &[Int(table as i64), Int(column as i64)])?.pop()?;
    Some((id, number_at(&row, 2) as i64))
}

/// Writes the counters that have moved. Every statement does this at its end, so a value is in the log before
/// anyone can commit a row with it. It is a transaction of its own, so a ROLLBACK doesn't take it back.
/// The result is how many it has written.
pub fn write_counters(turn: &mut Turn, kept: &mut Kept) -> Result<usize, Error> {
    let moved = std::mem::take(&mut kept.counted);
    for &(table, column) in &moved {
        let next = kept.counters.get(&(table, column)).map(|(next, _)| *next);
        let is_fresh = kept.counters.get(&(table, !column)).is_some_and(|(_, is_fresh)| *is_fresh);
        let new = vec![Int(table as i64), Int(column as i64), Int(next.unwrap_or(is_fresh.into()))];
        let xid = turn.db().begin(false);
        let written = match stored(turn.db(), xid, (table, column)) {
            Some((id, _)) => turn.update(xid, COUNTERS, id, new),
            // Few counters ever get a number that is still to be given.
            None if next.is_none() && !is_fresh => Outcome::Done,
            None => turn.db().insert(xid, COUNTERS, new),
        };
        if !matches!((written, turn.commit_number(xid)), (Outcome::Done | Outcome::Row(_), Outcome::Done)) {
            return Err(internal("a counter can't be written"));
        }
    }
    // A long transaction can take many numbers from one counter, and none of its old versions is needed any more.
    turn.tidy();
    Ok(moved.len())
}

fn partition_marker(name: &str) -> String {
    format!("{:64}{}", "partition-index:", name)
}

#[cfg(test)]
mod tests {
    use crate::Database;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_long_transaction_leaves_few_versions_of_a_counter() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (id serial, n int); BEGIN").unwrap();
        for _ in 0..1000 {
            me.run("INSERT INTO t (n) VALUES (1)").unwrap();
        }
        // The rows themselves are 1000.
        assert!(db.store.enter().unwrap().db().stored() < 1300);
    }

    /// If one that waits did anything, it could wake the other one, and then the other one it, without end.
    #[test]
    fn two_indexes_that_wait_do_nothing() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (a int)").unwrap();
        me.run("BEGIN; INSERT INTO t VALUES (1)").unwrap();
        let next_transaction = || {
            let mut turn = db.store.enter().unwrap();
            let xid = turn.begin(false);
            turn.abort(xid, 0);
            xid
        };
        let first = next_transaction();
        thread::scope(|scope| {
            for name in ["one", "two"] {
                let mut other = db.connect();
                scope.spawn(move || other.run(&format!("CREATE INDEX {name} ON t (a)")).unwrap());
            }
            thread::sleep(Duration::from_millis(50));
            assert!(next_transaction() <= first + 3, "each has begun one, and this is another");
            me.run("COMMIT").unwrap();
        });
    }
}
