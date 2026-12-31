//! Views: queries with a name, which FROM reads like tables.
//!
//! PostgreSQL settles what the names in a view mean when it is made, whatever becomes of the tables later. Here the
//! catalog keeps its text, and each statement settles the names again. So the text says of each relation which columns it
//! had, as in `FROM public.city AS city (id, name)`, and nobody sees the others there. With that a `*` goes on to mean the
//! same after a table has got a new column, and so does `name` after that column is called `title`.

use super::ast::{CreateView, Expr, From, Item, Join, Name, Node, Part, Select, Source};
use super::bind::{self, is_aggregate};
use super::catalog::{SCHEMA, Table, number_at, sort_of};
use super::define::{self, Entries, is_not, named_columns, put_literal, unplaced};
use super::eval::internal;
use super::parse::{asks_lock, asks_sequence};
use super::run::{Row, Work, failure};
use super::select::{Query, bind};
use crate::tables::Mode;
use crate::{Answer, Column, Error};
use lemmadb_core::lemma_core::Outcome;
use std::cell::Cell;
use std::mem;
use std::rc::Rc;
use std::sync::Arc;

/// How many views a statement can read. If each one joins the one before with itself, there are soon too many.
const MOST: usize = 10_000;

/// What is known while views are read or made
#[derive(Default)]
pub struct Views {
    /// Those that are being read, each of which reads the next one
    open: Vec<String>,
    /// How many have been read so far
    count: usize,
    /// While a new one is read, each relation in it: where its name stands, and what the text has to say there instead
    entries: Option<Vec<(usize, Source)>>,
    watch: Option<Watch>,
}

impl Views {
    /// Whether the text that is being read is that of a view
    pub fn is_reading(&self) -> bool {
        !self.open.is_empty()
    }

    /// Whether it is that of a new view
    pub fn is_making(&self) -> bool {
        self.entries.is_some()
    }

    /// Whether a new view reads a relation under this name
    pub fn has_met(&self, name: &str) -> bool {
        let mut names = self.entries.iter().flatten().filter_map(|(_, source)| source.alias.as_ref());
        names.any(|alias| alias.text == name)
    }
}

/// Something that a view may use, and whether it does
struct Watch {
    relation: String,
    part: Used,
    is_used: Rc<Cell<bool>>,
}

/// What a view can use of a relation
#[derive(Clone, Copy, PartialEq)]
pub enum Used {
    /// Anything, or nothing but its rows
    Any,
    /// The column at this place
    Column(usize),
    /// The primary key, on which the other columns depend if the view groups by it
    Key,
}

/// Why nobody can write to a view with this query, in PostgreSQL's words. A simple view has no reason.
pub(super) fn unwritable(select: &Select) -> Option<String> {
    let mut is_total = false;
    for item in select.items.clone().iter_mut() {
        let Item::Expr(expr, _) = item else { continue };
        expr.each(&mut |part| is_total |= matches!(&part.node, Node::Call(call) if is_aggregate(&call.name.text)));
    }
    let is_simple = matches!(&select.from[..], [Join { source: Source { from: From::Table(_), .. }, .. }]);
    let reasons = [
        (select.distinct || !select.distinct_on.is_empty(), "containing DISTINCT"),
        (!select.group.is_empty() || select.grouping.is_some(), "containing GROUP BY"),
        (select.having.is_some(), "containing HAVING"),
        (select.is_set(), "containing UNION, INTERSECT, or EXCEPT"),
        (!select.with.queries.is_empty(), "containing WITH"),
        (select.limit.is_some() || select.offset.is_some(), "containing LIMIT or OFFSET"),
        (is_total, "that return aggregate functions"),
        (!is_simple, "that do not select from a single table or view"),
    ];
    let found = reasons.iter().find(|(is_so, _)| *is_so);
    found.map(|(_, what)| format!("Views {what} are not automatically updatable."))
}

/// Only columns projected directly from a single table have an unambiguous write target.
pub(super) fn projection(query: &Query) -> Option<&Table> {
    let [input] = &query.inputs[..] else { return None };
    let super::select::Reads::Table(table) = &input.from else { return None };
    if table.view.is_some()
        || query.has(&|part| matches!(part, super::eval::Exp::Sub(..)))
        || query.items.len() < query.columns.len()
        || query
            .items
            .iter()
            .take(query.columns.len())
            .any(|item| !matches!(item, super::eval::Exp::Column(at) if *at < table.columns.len()))
    {
        return None;
    }
    Some(table)
}

/// Puts into the query of a new view what its text has to say in place of relations and of literals. There each relation has
/// an alias, so no query could name its schema before a column. That goes, unless something else had the name then.
fn settle(select: &mut Select, entries: &[(usize, Source)], rewritten: &[(usize, String)]) -> Result<(), Error> {
    // What can stand before a column, and the schema that can stand before that
    let mut names: Vec<(String, Option<String>)> = Vec::new();
    select.each(&mut |part| {
        let Part::Source(source) = part else { return };
        let own = match &source.from {
            From::Table(name) => Some(name),
            From::Call(call, _) | From::Record(call, _) => Some(&call.name),
            _ => None,
        };
        let Some(shown) = source.alias.as_ref().or(own) else { return };
        let entry = entries.iter().find(|(at, _)| own.is_some_and(|own| own.at == *at)).map(|(_, entry)| entry);
        let schema = match entry {
            Some(Source { from: From::Table(name), .. }) if source.alias.is_none() => name.schema.clone(),
            _ => None,
        };
        names.push((shown.text.clone(), schema));
        entry.into_iter().for_each(|entry| source.clone_from(entry));
    });
    let mut refused = None;
    select.each(&mut |part| {
        let table = match part {
            Part::Source(_) => return,
            Part::Table(table) => table,
            Part::Expr(expr) => {
                put_literal(expr, rewritten);
                let Node::Column(Some(table), _) = &mut expr.node else { return };
                table
            }
        };
        let Some(schema) = table.schema.take() else { return };
        if names.iter().any(|(name, own)| *name == table.text && own.as_ref() != Some(&schema)) {
            refused = Some(table.at);
        }
    });
    let what = "a schema before a column of a view, where something else in FROM has the same name,";
    refused.map_or(Ok(()), |at| Err(Error::unsupported(what).hint("Give one of them another alias.").at(at)))
}

/// Whether a view has this relation in FROM
fn reads(view: &Table, relation: &str) -> bool {
    let mut found = false;
    let mut show = |part: Part| {
        if let Part::Source(Source { from: From::Table(name), .. }) = part {
            // Stored table references are qualified. An unqualified name can refer to a WITH query.
            found |= name.schema.is_some() && super::schema::physical(name) == relation;
        }
    };
    view.view.clone().iter_mut().for_each(|select| select.each(&mut show));
    found
}

/// CREATE OR REPLACE can only add columns at the end.
fn check_columns(old: &[Column], new: &[Column]) -> Result<(), Error> {
    let wrong = |message: String| Err(Error::new("42P16", message));
    if new.len() < old.len() {
        return wrong("cannot drop columns from view".to_string());
    }
    for (old, new) in old.iter().zip(new) {
        if old.name != new.name {
            let what = format!("cannot change name of view column \"{}\" to \"{}\"", old.name, new.name);
            let hint = "Use ALTER VIEW ... RENAME COLUMN ... to change name of view column instead.";
            return wrong(what).map_err(|error: Error| error.hint(hint));
        }
        if old.kind != new.kind {
            let kinds = format!("from {} to {}", old.kind, new.kind);
            return wrong(format!("cannot change data type of view column \"{}\" {kinds}", old.name));
        }
    }
    Ok(())
}

/// Views that are read
impl Work<'_> {
    /// The query of a view
    pub fn open(&mut self, view: &Table) -> Result<Query, Error> {
        self.apart(|work| work.read_view(view))
    }

    /// Reads the text of a view, which knows nothing of the statement around it.
    pub fn apart<T>(&mut self, read: impl FnOnce(&mut Self) -> T) -> T {
        let context = &mut self.context;
        let around = (mem::take(&mut context.around), mem::take(&mut context.with), context.outside, context.barred);
        (context.outside, context.barred) = (0, (0, ""));
        let making = (context.rewritten.take(), context.views.entries.take(), context.views.watch.take());
        let found = read(self);
        let context = &mut self.context;
        (context.around, context.with, context.outside, context.barred) = around;
        (context.rewritten, context.views.entries, context.views.watch) = making;
        found
    }

    fn read_view(&mut self, view: &Table) -> Result<Query, Error> {
        self.limits.check()?;
        self.check_stack()?;
        let views = &mut self.context.views;
        let select = view.view.as_ref().ok_or_else(|| internal("a view has no query"))?;
        if views.open.contains(&view.name) {
            let message = format!("infinite recursion detected in rules for relation \"{}\"", view.name);
            return Err(Error::new("42P17", message));
        }
        views.count += 1;
        if views.count > MOST {
            return Err(Error::unsupported(format!("a statement that reads more than {MOST} views")));
        }
        views.open.push(view.name.clone());
        let query = bind(self, select, false);
        self.context.views.open.pop();
        let mut query = query.map_err(unplaced)?.0;
        query.columns.iter_mut().zip(&view.columns).for_each(|(column, own)| column.name.clone_from(&own.name.text));
        Ok(query)
    }

    /// Does what views need with a relation in FROM, whose columns have so many names in the text. Nobody changes those of a
    /// table in PostgreSQL's catalog, so there are none.
    pub fn meet_views(&mut self, name: &Name, schema: &str, source: &mut bind::Source, names: usize) {
        let (views, is_public) = (&mut self.context.views, !matches!(schema, "pg_catalog" | "information_schema"));
        if views.is_reading() && is_public {
            source.columns.truncate(names);
            // A key that came later says nothing about the columns that the view knows.
            if source.key.iter().any(|column| *column >= names) {
                source.key.clear();
            }
        }
        if let Some(entries) = &mut views.entries {
            let columns =
                source.columns.iter().filter(|_| is_public).map(|column| Name::new(&column.name, 0)).collect();
            let alias = Some(Name::new(&source.name, 0));
            let from = From::Table(Name { schema: Some(schema.to_string()), ..name.clone() });
            entries.push((name.at, Source { from, alias, columns }));
        }
        let Some(watch) =
            views.watch.as_ref().filter(|it| is_public && it.relation == super::schema::join(schema, &name.text))
        else {
            return;
        };
        match watch.part {
            Used::Column(at) if at < source.columns.len() => {
                source.columns[at].is_used = Some(watch.is_used.clone());
            }
            Used::Key => source.key.clear(),
            _ => {}
        }
    }

    /// Gives the columns of a view their types, which only its query knows.
    pub fn settle_view(&mut self, view: &mut Arc<Table>) -> Result<(), Error> {
        if view.view.is_some() {
            // Another one may be open, and even the same.
            let views = mem::take(&mut self.context.views);
            let query = self.only_named(|work| work.open(view));
            self.context.views = views;
            let query = query?;
            let view = Arc::make_mut(view);
            view.writable =
                view.view.as_ref().is_some_and(|select| unwritable(select).is_none()) && projection(&query).is_some();
            view.columns.iter_mut().zip(query.columns).for_each(|(column, known)| column.kind = known.kind);
        }
        Ok(())
    }

    /// The error for a statement that writes to a view. PostgreSQL does it for a simple one.
    pub fn cannot_write(&mut self, name: &Name, view: &Arc<Table>, what: &str) -> Error {
        let mut view = view.clone();
        for _ in 0..MOST {
            let Some(select) = &view.view else { break };
            if let Some(reason) = unwritable(select) {
                return Error::new("55000", format!("cannot {what} view \"{}\"", view.name)).detail(reason);
            }
            let [Join { source: Source { from: From::Table(inner), .. }, .. }] = &select.from[..] else { break };
            match self.table(inner) {
                Ok(inner) => view = inner,
                Err(error) => return unplaced(error),
            }
        }
        let hint = format!("The view reads \"{}\". Write to that table.", view.name);
        Error::unsupported("INSERT, UPDATE or DELETE on a view").hint(hint).at(name.at)
    }
}

/// Views that are made, changed and dropped
impl Work<'_> {
    /// Settles names without running a subquery, as for a statement that is only prepared.
    pub(super) fn only_named<T>(&mut self, read: impl FnOnce(&mut Self) -> T) -> T {
        let values = self.context.values.take();
        let found = read(self);
        self.context.values = values;
        found
    }

    pub fn create_view(&mut self, create: &CreateView) -> Result<Answer, Error> {
        let (mut select, mut relations, mut refused) = (create.select.clone(), Vec::new(), None);
        select.each(&mut |part| match part {
            Part::Source(Source { from: From::Table(name), .. }) => relations.push(name.clone()),
            Part::Expr(Expr { node: Node::Param(number), at }) => {
                refused = Some(Error::new("42P02", format!("there is no parameter ${number}")).at(*at));
            }
            Part::Expr(Expr { node: Node::Call(call), at })
                if asks_sequence(&call.name.text) || asks_lock(&call.name.text) =>
            {
                refused = Some(Error::unsupported(format!("{} in a view", call.name.text)).at(*at));
            }
            _ => {}
        });
        refused.map_or(Ok(()), Err)?;
        if create.replaces
            && !create.temporary
            && super::catalog::row_named(self.turn.view(), self.transaction.xid, &self.sought(&create.name)).is_some()
        {
            // The view that goes can't be the first thing that somebody uses here, and the tables come first below.
            self.settle(true)?;
        }
        // Until this transaction ends, nobody can change what it reads.
        for name in &relations {
            if self.local_relation(name).is_none() {
                self.claim(&self.sought(name), false)?;
            }
        }
        let mut columns = Vec::new();
        self.context.views.entries = Some(Vec::new());
        let mut writable = false;
        let read = |work: &mut Self| {
            let (query, _) = bind(work, &create.select, false)?;
            writable = unwritable(&create.select).is_none() && projection(&query).is_some();
            if create.check.is_some() {
                if let Some(reason) = unwritable(&create.select) {
                    return Err(Error::new(
                        "0A000",
                        "WITH CHECK OPTION is supported only on automatically updatable views",
                    )
                    .hint(reason));
                }
                if !writable {
                    return Err(Error::unsupported("WITH CHECK OPTION beyond a direct projection of one table"));
                }
            }
            columns = query.columns;
            Ok(())
        };
        let rewritten = self.only_named(|work| work.rewritten(read));
        let entries = self.context.views.entries.take().unwrap_or_default();
        let rewritten = rewritten?;
        settle(&mut select, &entries, &rewritten)?;
        let sources = entries.iter().filter_map(|(_, source)| match &source.from {
            From::Table(name) => Some(name),
            _ => None,
        });
        let local = sources.clone().find(|name| name.is_in("pg_temp"));
        let temporary = create.temporary
            || create.name.is_in("pg_temp")
            || local.is_some()
            || create.name.schema.is_none() && self.search_path(true).first().is_some_and(|s| s == "pg_temp");
        if temporary && create.materialized {
            return Err(Error::unsupported("a temporary materialized view").at(create.name.at));
        }
        if temporary && sources.into_iter().any(|name| !name.is_in("pg_temp")) {
            return Err(Error::unsupported("a temporary view with permanent dependencies").at(create.name.at));
        }
        let target = if temporary { create.name.clone() } else { self.for_create(&create.name)? };
        let create = &CreateView { name: target, ..create.clone() };
        let too_many = "CREATE VIEW specifies more column names than columns";
        let (name, named) = (create.name.text.clone(), named_columns(&create.columns, &columns, too_many)?);
        let mut view = Table {
            name,
            columns: named,
            view: Some(select),
            view_check: create.check,
            writable,
            materialized: create.materialized,
            no_data: create.no_data,
            ..Table::default()
        };
        define::check_columns(&view)?;
        columns.iter_mut().zip(&view.columns).for_each(|(column, own)| column.name.clone_from(&own.name.text));
        if temporary {
            return self.create_temp_view(create, view, &columns, local);
        }
        let old = if create.replaces { self.close(&self.sought(&create.name))? } else { None };
        let entries = match old {
            Some((old, _)) if old.view.is_none() || old.materialized => {
                return Err(Error { hint: None, ..is_not(&create.name.text, "view", "") });
            }
            Some((old, entries)) => {
                self.require_owner(&old)?;
                check_columns(&self.only_named(|work| work.open(&old))?.columns, &columns)?;
                view.owner.clone_from(&old.owner);
                view.number = old.number;
                entries
            }
            None => {
                self.is_there(&create.name, false)?;
                view.owner = self.creator();
                self.make(&mut view)?;
                Vec::new()
            }
        };
        let count = if create.materialized { Some(self.populate(&view, false)?) } else { None };
        self.write_view(entries, &view, &columns)?;
        match count {
            _ if create.no_data => self.tagged("CREATE MATERIALIZED VIEW"),
            Some(count) => self.tagged(&format!("SELECT {count}")),
            None => self.tagged("CREATE VIEW"),
        }
    }

    fn create_temp_view(
        &mut self,
        create: &CreateView,
        mut view: Table,
        columns: &[Column],
        local: Option<&Name>,
    ) -> Result<Answer, Error> {
        if create.name.schema.is_some() && !create.name.is_in("pg_temp") {
            return Err(Error::new("42P16", "cannot create temporary relation in non-temporary schema"));
        }
        if create.name.text == super::catalog::SCHEMA_NAME || super::system::system(&Name::new(&view.name, 0)).is_some()
        {
            return Err(Error::unsupported("a temporary view with a catalog name").at(create.name.at));
        }
        if !create.temporary
            && !create.name.is_in("pg_temp")
            && let Some(name) = local
            && let Some(table) = self.known.temporary.find(name)
        {
            let kind = if table.view.is_some() { "view" } else { "table" };
            self.notices.push(
                Error::new("00000", format!("view \"{}\" will be a temporary view", view.name))
                    .detail(format!("It depends on temporary {kind} {}.", name.text)),
            );
        }
        view.number = usize::MAX;
        view.temp_owner = self.creator();
        let old = self.known.temporary.find(&create.name);
        if create.replaces
            && let Some(old) = old
        {
            if old.view.is_none() {
                return Err(Error { hint: None, ..is_not(&view.name, "view", "") });
            }
            self.require_owner(&old)?;
            check_columns(&self.only_named(|work| work.open(&old))?.columns, columns)?;
            view.temp_owner.clone_from(&old.temp_owner);
            self.known.temporary.replace(view);
        } else {
            if self.known.temporary.taken(&view.name) {
                return Err(define::exists(&view.name));
            }
            self.known.temporary.insert(view, super::ast::OnCommit::Preserve);
        }
        self.tagged("CREATE VIEW")
    }

    fn populate(&mut self, view: &Table, concurrently: bool) -> Result<usize, Error> {
        if view.no_data {
            return Ok(0);
        }
        let query = self.open(view)?;
        let mut rows = self.query(&query)?;
        for row in &mut rows {
            super::run::stored_zeros(view, row);
        }
        let count = rows.len();
        let style = self.context.style.get();
        if concurrently {
            for index in view.indexes.iter().filter(|index| index.unique) {
                if let Some(row) = define::twice(view, &rows, index) {
                    // A complete duplicate must violate the required unique index. Only then compare whole rows.
                    self.check_repeated_rows(view, &rows)?;
                    return Err(super::run::duplicate(view, index, row, style));
                }
            }
        } else {
            define::check_unique(view, &view.indexes, &rows, style)?;
        }
        for mut row in rows {
            self.limits.check()?;
            view.append_keys(&mut row);
            self.wrote(super::run::size_in_log(&row))?;
            self.add_row(view.number, row)?;
        }
        Ok(count)
    }

    /// PostgreSQL checks repeated complete rows before it tries to insert by unique key.
    fn check_repeated_rows(&self, view: &Table, rows: &[Row]) -> Result<(), Error> {
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            self.limits.check()?;
            if row.iter().any(super::eval::is_null) || seen.insert(lemmadb_core::lemma_row::encode_row(row)) {
                continue;
            }
            let column = |(value, column): (&crate::Value, &super::ast::ColumnDef)| {
                let text = column.kind.print_in(value, self.context.style.get()).unwrap_or_default();
                if text.is_empty() || text.chars().any(|c| c.is_whitespace() || "(),\"\\".contains(c)) {
                    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\"\""))
                } else {
                    text
                }
            };
            let values = row.iter().zip(&view.columns).map(column).collect::<Vec<_>>().join(",");
            let name = super::schema::bare(&view.name);
            let what =
                format!("new data for materialized view \"{name}\" contains duplicate rows without any null columns");
            return Err(Error::new("21000", what).detail(format!("Row: ({values})")));
        }
        Ok(())
    }

    pub fn refresh(&mut self, name: &Name, concurrently: bool, no_data: bool) -> Result<Answer, Error> {
        let resolved = self.sought(name);
        // An exclusive lock admits ordinary readers, but serializes refreshes and index changes.
        let mode = if concurrently { Mode::Lock(super::ast::TableLock::Exclusive as u8) } else { Mode::Change };
        let Some((old, entries)) = self.for_change(&resolved, mode)? else {
            return Err(Error::new("42P01", format!("relation \"{}\" does not exist", name.shown())));
        };
        if !old.materialized || old.name != resolved {
            return Err(Error::new("0A000", format!("\"{}\" is not a materialized view", name.text)));
        }
        self.require_schema_usage(name)?;
        if let Some(who) = self.context.settings.borrow().selected_role()
            && !self.owns_relation(&old, who)?
        {
            return Err(Error::new("42501", format!("permission denied for materialized view {}", name.text)));
        }
        if concurrently {
            if old.no_data {
                return Err(Error::new(
                    "0A000",
                    "CONCURRENTLY cannot be used when the materialized view is not populated",
                ));
            }
            if no_data {
                return Err(Error::new(
                    "42601",
                    "REFRESH options CONCURRENTLY and WITH NO DATA cannot be used together",
                ));
            }
            if !old.indexes.iter().any(|index| index.unique && index.key == super::ast::IndexKey::Direct) {
                let target = super::schema::qualified(&old.name);
                let message = format!("cannot refresh materialized view \"{target}\" concurrently");
                return Err(Error::new("55000", message).hint(
                    "Create a unique index with no WHERE clause on one or more columns of the materialized view.",
                ));
            }
        }
        self.as_view_owner(&old, |work| work.refresh_as_owner(old.clone(), entries, concurrently, no_data))
    }

    /// Base-table permissions follow the view owner. Expressions in the calling statement keep the caller's role.
    pub(super) fn as_view_owner<T>(&mut self, view: &Table, run: impl FnOnce(&mut Self) -> T) -> T {
        let Some(owner) = view.owner.as_ref().or(view.temp_owner.as_ref()) else { return run(self) };
        let previous = self.context.settings.borrow().clone();
        Arc::make_mut(&mut self.context.settings.borrow_mut()).select_role(owner, true);
        let result = run(self);
        self.context.settings.replace(previous);
        result
    }

    fn refresh_as_owner(
        &mut self,
        mut old: Arc<Table>,
        entries: Entries,
        concurrently: bool,
        no_data: bool,
    ) -> Result<Answer, Error> {
        self.settle_view(&mut old)?;
        let mut fresh = (*old).clone();
        fresh.no_data = no_data;
        let mut sources = Vec::new();
        if let Some(select) = &mut fresh.view {
            select.each(&mut |part| {
                if let Part::Source(Source { from: From::Table(source), .. }) = part
                    && source.schema.is_some()
                {
                    sources.push(source.clone());
                }
            });
        }
        for source in sources {
            self.claim_mode(&self.sought(&source), Mode::Read)?;
        }
        // Keep the old rows visible until this transaction commits the replacement definition.
        self.make(&mut fresh)?;
        self.populate(&fresh, concurrently)?;
        self.transaction.made.push(old.number);
        self.write_definition(entries, &fresh)?;
        self.tagged("REFRESH MATERIALIZED VIEW")
    }

    /// Writes the definition of a view, which has to give these columns when it is read again.
    fn write_view(&mut self, entries: Entries, view: &Table, columns: &[Column]) -> Result<(), Error> {
        self.write_definition(entries, view)?;
        let again = self.table(&Name::known(&view.name))?;
        if self.only_named(|work| work.open(&again))?.columns == columns {
            return Ok(());
        }
        Err(internal("a view would have other columns when it is read again"))
    }

    /// The views that read this relation themselves, the oldest first
    fn readers(&mut self, relation: &str) -> Result<Vec<Arc<Table>>, Error> {
        let mut views = self.relations("CREATE VIEW");
        views.extend(self.relations("CREATE MATERIALIZED VIEW"));
        if self.transaction.repeatable {
            // The relation may be all that a view reads which this transaction can't see.
            let now = self.look(|db, xid| db.scan(xid, SCHEMA).unwrap_or_default());
            let is_known =
                |number| views.iter().any(|view| view.number == number) || self.transaction.made.contains(&number);
            if now
                .iter()
                .any(|(_, row)| matches!(sort_of(row), "view" | "materialized view") && !is_known(number_at(row, 3)))
            {
                return Err(failure(Outcome::Conflict));
            }
        }
        views.retain(|view| reads(view, relation));
        views.sort_unstable_by_key(|view| view.number);
        Ok(views)
    }

    fn uses(&mut self, view: &Table, relation: &str, part: Used) -> Result<bool, Error> {
        if part == Used::Any {
            return Ok(true);
        }
        let is_used = Rc::new(Cell::new(false));
        self.context.views.watch = Some(Watch { relation: relation.to_string(), part, is_used: is_used.clone() });
        let read = self.only_named(|work| work.read_view(view));
        self.context.views.watch = None;
        if part == Used::Key { Ok(read.is_err()) } else { read.map(|_| is_used.get()) }
    }

    /// The names of the views that use this part of a relation, once nobody else can change them
    fn close_readers(&mut self, relation: &str, part: Used) -> Result<Vec<String>, Error> {
        self.close_each(|work| {
            let mut names = Vec::new();
            for view in work.readers(relation)? {
                if work.uses(&view, relation, part)? {
                    names.push(view.name.clone());
                }
            }
            Ok(names)
        })
    }

    /// Drops all views that rest on this part of a relation, which messages call `what`. Gives each with what it rests on.
    pub fn drop_readers(&mut self, relation: &str, part: Used, what: &str) -> Result<Vec<(String, String)>, Error> {
        self.check_stack()?;
        let mut dropped = Vec::new();
        for name in self.close_readers(relation, part)? {
            // One that reads two of them can be gone by now.
            let Some((view, entries)) = self.close(&name)? else { continue };
            self.transaction.made.push(view.number);
            entries.into_iter().try_for_each(|(id, _)| self.drop_entry(id))?;
            let own = format!("view {}", self.described(&name));
            dropped.push((own.clone(), what.to_string()));
            dropped.extend(self.drop_readers(&name, Used::Any, &own)?);
        }
        Ok(dropped)
    }

    /// Refuses another type for a column that a view uses.
    pub fn check_unread(&mut self, relation: &str, column: usize, name: &str) -> Result<(), Error> {
        for view in self.readers(relation)? {
            if self.uses(&view, relation, Used::Column(column))? {
                let rule = format!("rule _RETURN on view {}", self.described(&view.name));
                let error = Error::new("0A000", "cannot alter type of a column used by a view or rule");
                return Err(error.detail(format!("{rule} depends on column \"{name}\".")));
            }
        }
        Ok(())
    }

    /// Lets the views that read a relation go on to read it, once it has another name or has lost the columns at these
    /// places, which none of them uses.
    pub fn keep_readers(&mut self, old: &str, new: &str, gone: &[usize]) -> Result<(), Error> {
        for name in self.close_readers(old, Used::Any)? {
            let Some((view, entries)) = self.close(&name)? else { continue };
            let mut view = Table::clone(&view);
            view.view.iter_mut().for_each(|select| {
                select.each(&mut |part| {
                    let Part::Source(source) = part else { return };
                    match &mut source.from {
                        From::Table(name) if name.schema.is_some() && super::schema::physical(name) == old => {
                            *name = super::schema::qualified(new)
                        }
                        _ => return,
                    }
                    let mut places = 0..;
                    source.columns.retain(|_| places.next().is_none_or(|place| !gone.contains(&place)));
                });
            });
            self.write_definition(entries, &view)?;
        }
        // Whatever this has forgotten, no view stops working without a word.
        self.readers(new)?.iter().try_for_each(|view| self.only_named(|work| work.open(view)).map(|_| ()))
    }
}
