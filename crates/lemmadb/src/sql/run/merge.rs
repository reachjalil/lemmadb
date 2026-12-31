//! MERGE reads both inputs before it writes. A branch sees only the sides present in its candidate.

use super::*;
use ast::{Match, MergeAction, MergeItem};

pub struct Merge {
    rules: Rules,
    using: Input,
    source_width: usize,
    on: Exp,
    branches: Vec<Branch>,
    events: Vec<Event>,
    pub(super) returning: Returning,
}

enum Input {
    Table(Arc<Table>),
    Query(Box<Query>),
}

struct Branch {
    found: Match,
    condition: Option<Exp>,
    action: Action,
}

enum Action {
    Nothing,
    Change(Box<Change>),
    Insert(Box<Insert>),
}

fn independent<'a>(expressions: impl Iterator<Item = &'a Exp>) -> Result<(), Error> {
    if asks(expressions)? {
        return Err(Error::unsupported("a correlated subquery in MERGE"));
    }
    Ok(())
}

impl Work<'_> {
    fn merge_input(&mut self, input: &ast::Source, start: usize) -> Result<(Input, Source), Error> {
        let alias = input.alias.as_ref();
        if let ast::From::Table(name) = &input.from
            && input.columns.is_empty()
            && self.named(name)?.is_none()
            && !matches!(name.schema.as_deref(), Some("pg_catalog" | "information_schema"))
        {
            let table = self.table(name)?;
            if table.view.is_none() && table.sequence.is_none() {
                self.require_columns(&table, "SELECT", &[])?;
                let mut right = source(&table, alias, start);
                self.protect(&table, &mut right)?;
                return Ok((Input::Table(table), right));
            }
        }
        let select = ast::Select {
            items: vec![Item::All(Name::new("*", 0))],
            from: vec![ast::Join::first(input.clone())],
            ..ast::Select::default()
        };
        let query = select::bind(self, &select, false)?.0;
        let original = match &input.from {
            ast::From::Table(name) => Some(name),
            _ => None,
        };
        let name = alias.or(original).map_or_else(String::new, |a| a.text.clone());
        let right = Source { name, columns: fields(query.columns.clone(), start), ..Source::default() };
        Ok((Input::Query(Box::new(query)), right))
    }

    fn merge_privileges(&self, table: &Table, merge: &ast::Merge) -> Result<Vec<Assign>, Error> {
        // Check all target privileges before inspecting expressions on the source.
        // Even a clause which will never run needs its write privilege.
        let mut updated = Vec::new();
        for branch in &merge.branches {
            match &branch.action {
                MergeAction::Update(set) => {
                    let columns = set.iter().map(|a| column_of(table, &a.column)).collect::<Result<Vec<_>, _>>()?;
                    self.require_columns(table, "UPDATE", &columns)?;
                    updated.extend_from_slice(set);
                }
                MergeAction::Delete => self.require(table, "DELETE")?,
                MergeAction::Insert(insert) => {
                    let columns =
                        insert.columns.iter().map(|a| column_of(table, &a.name)).collect::<Result<Vec<_>, _>>()?;
                    self.require_columns(table, "INSERT", &columns)?;
                }
                MergeAction::Nothing => self.require_columns(table, "SELECT", &[])?,
            }
        }
        Ok(updated)
    }

    fn merge_branches(
        &mut self,
        merge: &ast::Merge,
        sources: &[Source; 2],
        table: &Arc<Table>,
        updated: &[Assign],
    ) -> Result<(Vec<Branch>, Vec<Event>), Error> {
        let mut branches = Vec::new();
        let mut events = Vec::new();

        for branch in &merge.branches {
            let visible = match branch.found {
                Match::Both => &sources[..],
                Match::SourceOnly => &sources[1..],
                Match::TargetOnly => &sources[..1],
            };
            let condition = branch
                .condition
                .as_ref()
                .map(|expr| Binder::new(visible, self, "WHEN").condition(expr, "WHEN"))
                .transpose()?;
            independent(condition.iter())?;
            let action = match &branch.action {
                MergeAction::Nothing => Action::Nothing,
                MergeAction::Insert(insert) => {
                    events.push(Event::Insert);
                    let insert = self.bind_insert(insert, visible)?;
                    if let Supply::Values(sets) = &insert.rows {
                        independent(sets.iter().flat_map(values))?;
                    }
                    Action::Insert(Box::new(insert))
                }
                change => {
                    let set = if let MergeAction::Update(assignments) = change {
                        events.push(Event::Update);
                        let mut set = self.bind_set(table, visible, assignments)?;
                        independent(values(&set))?;
                        self.work_out(&mut set)?;
                        Some(set)
                    } else {
                        events.push(Event::Delete);
                        None
                    };
                    Action::Change(Box::new(Change {
                        label: table.name.clone(),
                        rules: self.write_rules(table.clone(), Some(updated))?,
                        joined: None,
                        conditions: Vec::new(),
                        asks: false,
                        set,
                        returning: None,
                    }))
                }
            };
            branches.push(Branch { found: branch.found, condition, action });
        }
        let events = [Event::Insert, Event::Update, Event::Delete].into_iter().filter(|e| events.contains(e)).collect();
        Ok((branches, events))
    }

    fn merge_output(&mut self, merge: &ast::Merge, sources: [Source; 2], action: usize) -> Result<Returning, Error> {
        let returning = if merge.returning.is_empty() {
            None
        } else {
            // PostgreSQL expands an unqualified star with the source first.
            let [left, right] = sources;
            let joined = [right, left];
            let (mut columns, mut items) = (Vec::new(), Vec::new());
            for entry in &merge.returning {
                match entry {
                    MergeItem::Action(label) => {
                        columns.push(select::column(
                            label.as_ref().map_or("merge_action", |a| a.text.as_str()),
                            Type::Text,
                        ));
                        items.push(Exp::Column(action));
                    }
                    MergeItem::Output(item) => {
                        if let Some((names, exprs)) = self.returning_from(&joined, std::slice::from_ref(item))? {
                            columns.extend(names);
                            items.extend(exprs);
                        }
                    }
                }
            }
            independent(items.iter())?;
            Some((columns, items))
        };
        Ok(returning)
    }

    pub(super) fn bind_merge(&mut self, merge: &ast::Merge) -> Result<Merge, Error> {
        let table = self.claimed_table(&merge.table)?;
        if table.view.is_some() {
            return Err(Error::unsupported("MERGE into a view").at(merge.table.at));
        }
        let updated = self.merge_privileges(&table, merge)?;
        let width = table.columns.len();
        let mut left = source(&table, merge.alias.as_ref(), 0);
        self.protect(&table, &mut left)?;
        let (using, right) = self.merge_input(&merge.source, width)?;
        if right.name == left.name {
            return Err(Error::new("42712", format!(r#"table name "{}" specified more than once"#, right.name)));
        }
        let count = right.columns.len();
        let sources = [left, right];
        let on = Binder::new(&sources, self, "JOIN/ON").condition(&merge.on, "JOIN/ON")?;
        independent(std::iter::once(&on))?;
        let rules = self.write_rules(table.clone(), Some(&updated))?;
        let (branches, events) = self.merge_branches(merge, &sources, &table, &updated)?;
        let returning = self.merge_output(merge, sources, width + count)?;
        Ok(Merge { rules, using, source_width: count, on, branches, events, returning })
    }
}

// One original row can be reached by several source rows. Count an action only if it writes.
#[derive(Default)]
struct Changes {
    touched: HashSet<(usize, u64)>,
    rows: Vec<Row>,
    count: usize,
}

impl Work<'_> {
    pub(super) fn merge(&mut self, merge: &Merge) -> Result<Answer, Error> {
        let table = &merge.rules.table;
        let source = match &merge.using {
            Input::Table(input) => {
                self.fetch(input, &input.name, &[], 0, usize::MAX)?.into_iter().map(|(_, row)| row).collect()
            }
            Input::Query(query) => self.query(query)?,
        };
        let children =
            if table.partition_key.is_some() { table.children.as_slice() } else { std::slice::from_ref(table) };
        let mut targets = Vec::new();
        for child in children {
            for (id, row) in self.fetch(child, &child.name, &[], 0, usize::MAX)? {
                targets.push((child, id, row, false));
            }
        }
        for &event in &merge.events {
            self.fire_statement(table, event, true, &merge.rules.updated, &[])?;
        }
        // Both inputs are snapshots. Keep a matched bit per target instead of storing their cross product.
        let mut done = Changes::default();
        let width = table.columns.len();
        for input in source {
            self.limits.check()?;
            let mut matched = false;
            for (child, id, old, seen) in &mut targets {
                self.limits.check()?;
                let mut both = copy_row(&old[..width]);
                both.extend(copy_row(&input));
                if is_true(&merge.on.eval(&both, self)?) {
                    *seen = true;
                    matched = true;
                    self.apply_merge(merge, Match::Both, Some((child, *id)), both, &mut done)?;
                }
            }
            if !matched {
                let mut row: Row = (0..width).map(|_| Value::Null).collect();
                row.extend(input);
                self.apply_merge(merge, Match::SourceOnly, None, row, &mut done)?;
            }
        }
        if merge.branches.iter().any(|branch| branch.found == Match::TargetOnly) {
            for (child, id, mut old, seen) in targets {
                self.limits.check()?;
                if !seen {
                    old.truncate(width);
                    old.extend((0..merge.source_width).map(|_| Value::Null));
                    self.apply_merge(merge, Match::TargetOnly, Some((child, id)), old, &mut done)?;
                }
            }
        }
        self.done(&merge.rules, &merge.events, format!("MERGE {}", done.count), &merge.returning, done.rows)
    }

    fn apply_merge(
        &mut self,
        merge: &Merge,
        found: Match,
        target: Option<(&Arc<Table>, u64)>,
        row: Row,
        done: &mut Changes,
    ) -> Result<(), Error> {
        for branch in &merge.branches {
            if branch.found != found {
                continue;
            }
            if let Some(expr) = &branch.condition
                && !is_true(&expr.eval(&row, self)?)
            {
                continue;
            }
            let returning = merge.returning.is_some();
            let input = if returning { copy_row(&row[merge.rules.table.columns.len()..]) } else { Vec::new() };
            let (event, mut result) = match &branch.action {
                Action::Nothing => break,
                Action::Insert(insert) => {
                    let own = match &insert.rows {
                        Supply::Values(sets) => &sets[0],
                        Supply::Query(_) => unreachable!("MERGE has a single VALUES row"),
                    };
                    let new = self.filled(insert, own, &row)?;
                    let Some(new) = self.insert_row(insert, new, &mut HashSet::new())? else { break };
                    (Event::Insert, new)
                }
                Action::Change(change) => {
                    let (table, id) = target.expect("updates and deletes have a target");
                    if !done.touched.insert((table.number, id)) {
                        return Err(Error::new("21000", "MERGE command cannot affect row a second time")
                            .hint("Ensure that not more than one source row matches any one target row."));
                    }
                    let event = if change.set.is_some() { Event::Update } else { Event::Delete };
                    let new = self
                        .change_row(change, table, (id, row, None), true)?
                        .ok_or_else(|| failure(Outcome::Conflict))?;
                    (event, new)
                }
            };
            done.count += 1;
            if returning {
                result.extend(input);
                result.push(Value::Text(event.name().as_bytes().to_vec()));
                self.makes(select::bytes_of(&result))?;
                done.rows.push(result);
            }
            break;
        }
        Ok(())
    }
}
