//! Window functions see the rows left by HAVING, before DISTINCT and LIMIT.

use super::ast::{Bound, Call, Exclude, Expr, Frame, FrameMode, Name, Window};
use super::bind::{Aggregate, Binder, ORDERING, Total, Typed, check_compared, no_function};
use super::eval::{Exp, Op, is_null, is_random, is_true, size};
use super::run::{Row, Work};
use super::select::{FloatSum, MOST_COLUMNS, bytes_of, combine_bits};
use super::types::interval::Interval;
use super::types::{Math, NUMERIC, TIME, TIMESTAMP, Type, from_float, numeric, to_float};
use crate::{Error, Value};
use lemmadb_core::lemma_row::copy_value;
use std::cmp::Ordering;
use std::ops::Range;

#[derive(PartialEq)]
enum What {
    Number,
    Rank,
    Dense,
    Percent,
    Cumulative,
    Lag,
    Lead,
    First,
    Last,
    Nth,
    Tile,
    Aggregate(Box<Aggregate>),
}

#[derive(PartialEq)]
pub struct Function {
    what: What,
    ignore_nulls: bool,
    args: Vec<Exp>,
    filter: Option<Exp>,
    spec: Definition,
}

#[derive(Clone, Default, PartialEq)]
pub struct Definition {
    keys: Vec<Key>,
    partition: usize,
    frame: Option<Box<Frame<Exp>>>,
}

#[derive(Clone, PartialEq)]
struct Key {
    exp: Exp,
    kind: Type,
    down: bool,
    nulls_first: bool,
}

pub fn known(name: &str) -> bool {
    matches!(
        name,
        "row_number"
            | "rank"
            | "dense_rank"
            | "percent_rank"
            | "cume_dist"
            | "lag"
            | "lead"
            | "first_value"
            | "last_value"
            | "nth_value"
            | "ntile"
    )
}

impl Binder<'_, '_> {
    pub fn window(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let name = &call.name.text[..];
        let Some(spec) = &call.over else {
            return Err(Error::new("42809", format!("window function {name} requires an OVER clause")).at(at));
        };
        let place = match self.calls {
            Err("window functions") if self.place.is_empty() => {
                return Err(Error::new("42P20", "window function calls cannot be nested").at(at));
            }
            Err("window definitions")
                if matches!(self.place, "" | "window ROWS" | "window RANGE" | "window GROUPS") =>
            {
                "window definitions"
            }
            _ => self.place,
        };
        match place {
            "" => {}
            "aggregate functions" => {
                return Err(Error::new("42803", "aggregate function calls cannot contain window function calls").at(at));
            }
            place => return Err(Error::new("42P20", format!("window functions are not allowed in {place}")).at(at)),
        }
        let aggregate = matches!(
            name,
            "count"
                | "sum"
                | "avg"
                | "min"
                | "max"
                | "bool_and"
                | "bool_or"
                | "every"
                | "string_agg"
                | "array_agg"
                | "bit_and"
                | "bit_or"
                | "bit_xor"
                | "variance"
                | "var_pop"
                | "var_samp"
                | "stddev"
                | "stddev_pop"
                | "stddev_samp"
        );
        if !known(name) && !aggregate {
            if super::bind::is_aggregate(name) || !super::bind::is_function(name) {
                return Err(Error::unsupported(format!("the window function {name}")).at(at));
            }
            let message = format!("OVER specified, but {name} is not a window function nor an aggregate function");
            return Err(Error::new("42809", message).at(at));
        }
        if call.ignore_nulls.is_some() && !matches!(name, "lag" | "lead" | "first_value" | "last_value" | "nth_value") {
            if aggregate {
                return Err(Error::new("42809", "aggregate functions do not accept RESPECT/IGNORE NULLS").at(at));
            }
            return Err(Error::new("0A000", format!("function {name} does not allow RESPECT/IGNORE NULLS")));
        }
        if call.filter.is_some() && !aggregate {
            return Err(Error::new("0A000", "FILTER is not implemented for non-aggregate window functions").at(at));
        }
        if call.distinct || !call.order.is_empty() {
            let clause = if call.distinct { "DISTINCT" } else { "aggregate ORDER BY" };
            return Err(Error::new("0A000", format!("{clause} is not implemented for window functions")).at(at));
        }
        let (what, args, kind) = self.without_rows("window functions", |binder| {
            if !aggregate {
                return binder.window_args(call, at);
            }
            let given = binder.arguments(call)?;
            if !call.names.is_empty() {
                return Err(no_function(name, &given, at));
            }
            let (what, args, of, kind) = binder.total(call, given, at)?;
            let total = Aggregate { what, args, kind: of, distinct: false, order: Vec::new() };
            Ok((What::Aggregate(Box::new(total)), Vec::new(), kind.plain()))
        })?;
        let spec = self.without_rows("window definitions", |binder| binder.definition(spec))?;
        let mut window = Function { what, args, spec, filter: None, ignore_nulls: call.ignore_nulls.unwrap_or(false) };
        if let Some(filter) = &call.filter {
            self.place = "FILTER";
            let condition = self.without_rows("FILTER", |binder| binder.condition(filter, "FILTER"));
            self.place = "";
            window.filter = Some(condition?);
        }
        let same = |other: &Function| *other == window && !window.has(&is_random);
        let index = self.windows.iter().position(same).unwrap_or_else(|| {
            self.windows.push(window);
            self.windows.len() - 1
        });
        if index >= MOST_COLUMNS {
            return Err(Error::unsupported("too many window functions").at(at));
        }
        Ok(Typed { exp: Exp::Window(index), kind, at })
    }

    fn window_args(&mut self, call: &Call, at: usize) -> Result<(What, Vec<Exp>, Type), Error> {
        use Type::{Int2, Int4, Int8, Unknown};
        let name = &call.name.text[..];
        let args = self.arguments(call)?;
        let missing = || no_function(name, &args, at);
        let integer = |it: &Typed| matches!(it.kind, Unknown | Int2 | Int4);
        if !call.names.is_empty() {
            return Err(missing());
        }
        let what = match (name, &args[..]) {
            ("row_number", []) => What::Number,
            ("rank", []) => What::Rank,
            ("dense_rank", []) => What::Dense,
            ("percent_rank", []) => What::Percent,
            ("cume_dist", []) => What::Cumulative,
            ("ntile", [n]) if integer(n) => What::Tile,
            ("first_value", [_]) => What::First,
            ("last_value", [_]) => What::Last,
            ("nth_value", [_, n]) if integer(n) => What::Nth,
            ("lag" | "lead", [_] | [_, _] | [_, _, _]) if args.get(1).is_none_or(integer) => {
                if name == "lag" {
                    What::Lag
                } else {
                    What::Lead
                }
            }
            _ => return Err(missing()),
        };
        if args.is_empty() {
            let kind = if matches!(what, What::Percent | What::Cumulative) { Type::Float8 } else { Int8 };
            return Ok((what, Vec::new(), kind));
        }
        if what == What::Tile {
            return Ok((what, vec![self.convert(args[0].clone(), Int4)?.exp], Int4));
        }
        let mut value = args[0].clone();
        let mut default = None;
        if let Some(other) = args.get(2) {
            let pair = self.same_type(vec![value, other.clone()], name);
            let (mut both, kind) = pair.map_err(|e| if e.code == "42804" { missing() } else { e })?;
            default = both.pop();
            value = Typed { exp: both.remove(0), kind, at };
        }
        if value.kind == Unknown {
            return Err(Error::new("42804", "could not determine polymorphic type because input has type unknown"));
        }
        let mut inputs = vec![value.exp];
        if let Some(offset) = args.get(1) {
            inputs.push(self.convert(offset.clone(), Int4)?.exp);
        }
        inputs.extend(default);
        Ok((what, inputs, value.kind.plain()))
    }

    pub fn define_windows(&mut self, windows: &[(Name, Window)]) -> Result<(), Error> {
        for (name, spec) in windows {
            if self.named_windows.iter().any(|(other, _)| *other == name.text) {
                return Err(Error::new("42P20", format!("window \"{}\" is already defined", name.text)).at(spec.at));
            }
            let def = self.without_rows("window definitions", |binder| binder.definition(spec))?;
            self.named_windows.push((name.text.clone(), def));
        }
        Ok(())
    }

    fn definition(&mut self, spec: &Window) -> Result<Definition, Error> {
        let mut def = Definition::default();
        if let Some(base) = &spec.base {
            let name = &base.text;
            let Some((_, old)) = self.named_windows.iter().find(|(other, _)| other == name) else {
                return Err(Error::new("42704", format!("window \"{name}\" does not exist")).at(spec.at));
            };
            if !spec.direct {
                old.check_copy(spec, name)?;
            }
            def = old.clone();
        }
        for expr in &spec.partition {
            def.keys.push(self.window_key(expr, false, false)?);
            def.partition += 1;
        }
        for entry in &spec.order {
            let first = entry.nulls_first.unwrap_or(entry.descending);
            def.keys.push(self.window_key(&entry.expr, entry.descending, first)?);
        }
        if let Some(frame) = &spec.frame {
            let order = &def.keys[def.partition..];
            if frame.mode == FrameMode::Groups && order.is_empty() {
                return Err(Error::new("42P20", "GROUPS mode requires an ORDER BY clause").at(spec.at));
            }
            let offset = |binder: &mut Self, expr: &Expr| binder.offset(expr, frame.mode, order, spec.at);
            let bound = frame.map(|expr| offset(self, expr))?;
            if frame.mode == FrameMode::Range && frame.has_offset() {
                let key = &mut def.keys[def.partition];
                if key.kind == Type::Date {
                    key.exp = Exp::Call(Op::Cast(Type::Date, TIMESTAMP, false), vec![key.exp.clone()]);
                    key.kind = TIMESTAMP;
                }
            }
            def.frame = Some(Box::new(bound));
        }
        Ok(def)
    }

    fn window_key(&mut self, expr: &Expr, down: bool, nulls_first: bool) -> Result<Key, Error> {
        let it = self.value(expr)?;
        check_compared(it.kind, ORDERING, self.work).map_err(|error| error.at(it.at))?;
        Ok(Key { exp: it.exp, kind: it.kind, down, nulls_first })
    }

    fn offset(&mut self, expr: &Expr, mode: FrameMode, order: &[Key], at: usize) -> Result<Exp, Error> {
        let outside = self.place;
        self.place = match mode {
            FrameMode::Rows => "window ROWS",
            FrameMode::Groups => "window GROUPS",
            FrameMode::Range => "window RANGE",
        };
        let result = if mode != FrameMode::Range {
            self.count(expr, if mode == FrameMode::Rows { "ROWS" } else { "GROUPS" })
        } else if let [key] = order {
            self.range_offset(expr, key.kind)
        } else {
            let message = "RANGE with offset PRECEDING/FOLLOWING requires exactly one ORDER BY column";
            Err(Error::new("42P20", message).at(at))
        };
        self.place = outside;
        result
    }

    fn range_offset(&mut self, expr: &Expr, kind: Type) -> Result<Exp, Error> {
        use Type::{Int2, Int4, Int8, Unknown};
        let it = self.expr(expr)?;
        let message = format!("RANGE with offset PRECEDING/FOLLOWING is not supported for column type {}", kind.name());
        let wanted = match kind.plain() {
            Int2 | Int4 | Int8 if it.kind == Unknown => kind,
            Int2 | Int4 | Int8 => Int8,
            NUMERIC => NUMERIC,
            Type::Float4 | Type::Float8 => Type::Float8,
            k if k.is_time() || matches!(k, TIME | Type::Interval) => Type::Interval,
            _ => return Err(Error::new("0A000", message).at(it.at)),
        };
        let fits = match wanted {
            Int8 => matches!(it.kind, Int2 | Int4 | Int8),
            NUMERIC => it.kind.is_number() && !it.kind.is_float(),
            Type::Float8 => it.kind.is_number(),
            _ => it.kind == Type::Interval,
        };
        if it.kind != Unknown && !fits {
            return Err(Error::new("0A000", format!("{message} and offset type {}", it.kind.name()))
                .hint("Cast the offset value to an appropriate type.")
                .at(it.at));
        }
        if let Some((_, inside)) = it.exp.needs(&[]) {
            let at = inside.or(self.places.last().map(|(_, at)| *at)).unwrap_or(it.at);
            return Err(Error::new("42P10", "argument of RANGE must not contain variables").at(at));
        }
        Ok(self.convert(it, wanted)?.exp)
    }
}

impl Definition {
    pub fn keys(&self) -> impl Iterator<Item = &Exp> {
        self.keys.iter().map(|key| &key.exp)
    }

    fn check_copy(&self, spec: &Window, name: &str) -> Result<(), Error> {
        let clause = if !spec.partition.is_empty() {
            "PARTITION BY"
        } else if !spec.order.is_empty() && self.partition < self.keys.len() {
            "ORDER BY"
        } else if self.frame.is_some() {
            let message = format!("cannot copy window \"{name}\" because it has a frame clause");
            let mut error = Error::new("42P20", message).at(spec.at);
            if spec.order.is_empty() && spec.frame.is_none() {
                error = error.hint("Omit the parentheses in this OVER clause.");
            }
            return Err(error);
        } else {
            return Ok(());
        };
        Err(Error::new("42P20", format!("cannot override {clause} clause of window \"{name}\"")).at(spec.at))
    }
}

impl Key {
    fn order(&self, a: &Value, b: &Value) -> Ordering {
        if is_null(a) || is_null(b) {
            let cmp = is_null(a).cmp(&is_null(b));
            return if self.nulls_first { cmp.reverse() } else { cmp };
        }
        let cmp = self.kind.compare(a, b).cmp(&1);
        if self.down { cmp.reverse() } else { cmp }
    }
}

struct Member {
    key: Row,
    row: Row,
}

// A longer ordering breaks ties for its prefixes. Calls with the same keys share one sort.
pub fn arrange(windows: &mut Vec<Function>) -> Vec<usize> {
    let mut positions = vec![0; windows.len()];
    let mut groups: Vec<Vec<(usize, Function)>> = Vec::new();
    for (index, window) in windows.drain(..).enumerate() {
        if let Some(group) = groups.iter_mut().find(|group| group[0].1.same_order(&window)) {
            group.push((index, window));
        } else {
            groups.push(vec![(index, window)]);
        }
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group[0].1.spec.keys.len()));
    for (index, window) in groups.into_iter().flatten() {
        positions[index] = windows.len();
        windows.push(window);
    }
    positions
}

impl Function {
    pub fn same_order(&self, other: &Self) -> bool {
        self.spec.partition == other.spec.partition && self.spec.keys == other.spec.keys
    }

    pub fn expressions(&mut self) -> impl Iterator<Item = &mut Exp> {
        let args = match &mut self.what {
            What::Aggregate(total) => &mut total.args,
            _ => &mut self.args,
        };
        self.spec.keys.iter_mut().map(|key| &mut key.exp).chain(args).chain(&mut self.filter)
    }

    pub fn has(&self, test: &dyn Fn(&Exp) -> bool) -> bool {
        let args = match &self.what {
            What::Aggregate(total) => &total.args,
            _ => &self.args,
        };
        self.spec.keys.iter().any(|key| key.exp.has(&test))
            || self.spec.frame.iter().any(|frame| frame.offsets().any(|exp| exp.has(&test)))
            || args.iter().chain(&self.filter).any(|exp| exp.has(&test))
    }

    fn compare(&self, left: &Member, right: &Member) -> Ordering {
        for ((a, b), key) in left.key.iter().zip(&right.key).zip(&self.spec.keys) {
            let order = key.order(a, b);
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    }

    pub fn apply(&self, ordered: &[Self], rows: Vec<Row>, work: &Work) -> Result<Vec<Row>, Error> {
        let frames = ordered
            .iter()
            .map(|window| match window.what {
                What::Number | What::Rank | What::Dense | What::Percent | What::Cumulative | What::Tile => Ok(None),
                _ => window.spec.bounds(work),
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            work.limits.check()?;
            let key = self.spec.keys.iter().map(|key| key.exp.eval(&row, work)).collect::<Result<Row, _>>()?;
            work.makes(bytes_of(&key) + size_of::<Value>() * ordered.len())?;
            members.push(Member { key, row });
        }
        members.sort_by(|a, b| self.compare(a, b));
        let mut rest = &mut members[..];
        while !rest.is_empty() {
            work.limits.check()?;
            let mut end = 1;
            while end < rest.len()
                && self.spec.keys[..self.spec.partition]
                    .iter()
                    .enumerate()
                    .all(|(at, key)| key.order(&rest[0].key[at], &rest[end].key[at]).is_eq())
            {
                work.limits.check()?;
                end += 1;
            }
            let (partition, tail) = rest.split_at_mut(end);
            let mut groups = Vec::new();
            if frames.iter().flatten().any(|frame| frame.mode == FrameMode::Groups && frame.has_offset()) {
                work.makes((partition.len() + 1) * size_of::<usize>())?;
                groups.reserve_exact(partition.len() + 1);
                groups.push(0);
                for i in 1..partition.len() {
                    work.limits.check()?;
                    if self.compare(&partition[i - 1], &partition[i]).is_ne() {
                        groups.push(i);
                    }
                }
                groups.push(partition.len());
            }
            for (window, frame) in ordered.iter().zip(&frames) {
                window.fill(partition, frame.as_ref(), &groups, work)?;
            }
            rest = tail;
        }
        Ok(members.into_iter().map(|member| member.row).collect())
    }

    fn fill(
        &self,
        rows: &mut [Member],
        bounds: Option<&Frame<Value>>,
        groups: &[usize],
        work: &Work,
    ) -> Result<(), Error> {
        let mut running = Running::default();
        let present = self.present(rows, work)?;
        let (mut first, mut dense, mut tiles) = (0, 0, None);
        while first < rows.len() {
            work.limits.check()?;
            let mut end = first + 1;
            while end < rows.len() && self.compare(&rows[first], &rows[end]).is_eq() {
                work.limits.check()?;
                end += 1;
            }
            dense += 1;
            for i in first..end {
                work.limits.check()?;
                let frame = match bounds {
                    Some(bounds) => {
                        let span =
                            self.spec.frame_for(bounds, rows, first..end, i, (dense as usize - 1, groups), work)?;
                        portions(span, first..end, i, bounds.exclude)
                    }
                    None => [0..end, 0..0, 0..0],
                };
                let value = match self.what {
                    What::Number => Value::Int(i as i64 + 1),
                    What::Rank => Value::Int(first as i64 + 1),
                    What::Dense => Value::Int(dense),
                    What::Percent => Value::Int(from_float(first as f64 / (rows.len() - 1).max(1) as f64)),
                    What::Cumulative => Value::Int(from_float(end as f64 / rows.len() as f64)),
                    What::Tile => self.tile(rows, i, &mut tiles, work)?,
                    What::Lag | What::Lead => self.neighbor(rows, i, present.as_deref(), work)?,
                    What::Aggregate(ref total) => running.value(total, self.filter.as_ref(), rows, frame, work)?,
                    _ => self.in_frame(rows, i, frame, present.as_deref(), work)?,
                };
                work.makes(size(&value))?;
                rows[i].row.push(value);
            }
            first = end;
        }
        Ok(())
    }

    /// Index stored values once per partition. Expressions still run only where a fetch needs them.
    fn present(&self, rows: &[Member], work: &Work) -> Result<Option<Vec<usize>>, Error> {
        if !self.ignore_nulls {
            return Ok(None);
        }
        let Some(Exp::Column(at)) = self.args.first() else {
            return Ok(match self.args.first() {
                Some(Exp::Const(value)) if is_null(&value.0) => Some(Vec::new()),
                _ => None,
            });
        };
        let mut positions = Vec::new();
        for (i, member) in rows.iter().enumerate() {
            work.limits.check()?;
            if !is_null(&member.row[*at]) {
                work.makes(size_of::<usize>())?;
                positions.push(i);
            }
        }
        Ok(Some(positions))
    }

    fn non_null(
        &self,
        rows: &[Member],
        indices: impl Iterator<Item = usize>,
        mut n: usize,
        work: &Work,
    ) -> Result<Option<Value>, Error> {
        for index in indices {
            work.limits.check()?;
            let value = self.args[0].eval(&rows[index].row, work)?;
            if !is_null(&value) {
                n -= 1;
                if n == 0 {
                    return Ok(Some(value));
                }
            }
        }
        Ok(None)
    }

    fn neighbor(&self, rows: &[Member], i: usize, present: Option<&[usize]>, work: &Work) -> Result<Value, Error> {
        let here = &rows[i].row;
        let mut offset = 1;
        if let Some(exp) = self.args.get(1) {
            let Value::Int(n) = exp.eval(here, work)? else { return Ok(Value::Null) };
            offset = n;
        }
        let step = if self.what == What::Lag { -offset } else { offset };
        let found = if !self.ignore_nulls || step == 0 {
            rows.get((i as i64 + step) as usize).map(|target| self.args[0].eval(&target.row, work)).transpose()?
        } else if let Some(positions) = present {
            let index = if step < 0 {
                positions.partition_point(|&at| at < i).checked_sub((-step) as usize)
            } else {
                positions.partition_point(|&at| at <= i).checked_add((step - 1) as usize)
            };
            index
                .and_then(|index| positions.get(index))
                .map(|&at| self.args[0].eval(&rows[at].row, work))
                .transpose()?
        } else if step < 0 {
            self.non_null(rows, (0..i).rev(), (-step) as usize, work)?
        } else {
            self.non_null(rows, i + 1..rows.len(), step as usize, work)?
        };
        match found {
            Some(value) => Ok(value),
            None => self.args.get(2).map_or(Ok(Value::Null), |exp| exp.eval(here, work)),
        }
    }

    fn in_frame(
        &self,
        rows: &[Member],
        i: usize,
        frame: Portions,
        present: Option<&[usize]>,
        work: &Work,
    ) -> Result<Value, Error> {
        let n = if self.what == What::Nth {
            let Value::Int(n) = self.args[1].eval(&rows[i].row, work)? else { return Ok(Value::Null) };
            if n <= 0 {
                return Err(Error::new("22016", "argument of nth_value must be greater than zero"));
            }
            n as usize
        } else {
            1
        };
        let last = self.what == What::Last;
        let index = if let Some(positions) = present {
            let start = |at| positions.partition_point(|&index| index < at);
            let ranges = frame.map(|part| start(part.start)..start(part.end));
            nth_in(ranges, n, last).map(|at| positions[at])
        } else if self.ignore_nulls {
            let indices = frame.into_iter().flatten();
            let found = if last {
                self.non_null(rows, indices.rev(), n, work)?
            } else {
                self.non_null(rows, indices, n, work)?
            };
            return Ok(found.unwrap_or(Value::Null));
        } else {
            nth_in(frame, n, last)
        };
        index.map_or(Ok(Value::Null), |index| self.args[0].eval(&rows[index].row, work))
    }

    fn tile(&self, rows: &[Member], i: usize, tiles: &mut Option<(usize, usize)>, work: &Work) -> Result<Value, Error> {
        let (start, count) = match *tiles {
            Some(pair) => pair,
            None => {
                let Value::Int(n) = self.args[0].eval(&rows[i].row, work)? else { return Ok(Value::Null) };
                if n <= 0 {
                    return Err(Error::new("22014", "argument of ntile must be greater than zero"));
                }
                *tiles.insert((i, n as usize))
            }
        };
        // The first buckets each get one of the leftover rows.
        let width = rows.len() / count;
        let large = rows.len() % count;
        let split = large * (width + 1);
        let at = i - start;
        let bucket = if at < split { at / (width + 1) } else { large + (at - split) / width };
        Ok(Value::Int(bucket as i64 + 1))
    }
}

/// EXCLUDE TIES can leave three pieces: earlier groups, the current row and later groups.
type Portions = [Range<usize>; 3];

/// Skip whole pieces of an excluded frame, even for a very large N.
fn nth_in(frame: Portions, mut n: usize, last: bool) -> Option<usize> {
    if last {
        return frame.into_iter().rev().find_map(|mut piece| piece.next_back());
    }
    for piece in frame {
        if n <= piece.len() {
            return Some(piece.start + n - 1);
        }
        n -= piece.len();
    }
    None
}

fn portions(span: Range<usize>, peers: Range<usize>, i: usize, exclude: Exclude) -> Portions {
    let omit = match exclude {
        Exclude::NoOthers => return [span, 0..0, 0..0],
        Exclude::Current => i..i + 1,
        Exclude::Ties | Exclude::Group => peers,
    };
    if omit.end <= span.start || omit.start >= span.end {
        return [span, 0..0, 0..0];
    }
    let keep = if exclude == Exclude::Ties && span.contains(&i) { i..i + 1 } else { 0..0 };
    // A running sum that excludes the current row can still extend its previous result.
    let tail = if omit.end < span.end { omit.end..span.end } else { 0..0 };
    [span.start..span.start.max(omit.start), keep, tail]
}

/// Tied rows share a result. As the frame grows, only new rows need their arguments evaluated.
#[derive(Default)]
struct Running {
    frame: Portions,
    result: Option<Value>,
    inputs: Vec<Row>,
    count: u64,
    sum: i128,
    numbers: numeric::Sum,
    floats: FloatSum,
}

impl Running {
    fn value(
        &mut self,
        total: &Aggregate,
        filter: Option<&Exp>,
        rows: &[Member],
        frame: Portions,
        work: &Work,
    ) -> Result<Value, Error> {
        if frame == self.frame
            && let Some(result) = &self.result
        {
            return Ok(copy_value(result));
        }
        let mut added = frame.clone();
        if frame[0].start == self.frame[0].start
            && frame[0].end >= self.frame[0].end
            && frame[1..] == self.frame[1..]
            && frame[1..].iter().all(Range::is_empty)
        {
            added[0].start = self.frame[0].end;
        } else {
            *self = Self::default();
        }
        for member in added.into_iter().flat_map(|range| &rows[range]) {
            work.limits.check()?;
            if let Some(condition) = filter
                && !is_true(&condition.eval(&member.row, work)?)
            {
                continue;
            }
            self.include(total, &member.row, work)?;
        }
        self.frame = frame;
        let result = match total.what {
            Total::Rows | Total::Count => Value::Int(self.count as i64),
            Total::Least | Total::Greatest | Total::Bits(_) => self.result.as_ref().map_or(Value::Null, copy_value),
            Total::Sum | Total::Average | Total::Spread(..) if total.kind.is_float() => self.floats.result(total.what),
            Total::Spread(sample, root) => self.numbers.clone().spread(sample, root)?,
            Total::Sum | Total::Average if matches!(total.kind, Type::Numeric(_)) => {
                self.numbers.clone().result(total.what == Total::Average)?
            }
            Total::Sum | Total::Average if matches!(total.kind, Type::Int2 | Type::Int4 | Type::Int8) => {
                if self.count == 0 {
                    Value::Null
                } else if total.what == Total::Sum && total.kind != Type::Int8 {
                    Value::Int(i64::try_from(self.sum).map_err(|_| Type::Int8.out_of_range())?)
                } else {
                    numeric::Sum::of(self.count, self.sum).result(total.what == Total::Average)?
                }
            }
            _ => super::select::summarize(total, &self.inputs, 0, &work.limits)?,
        };
        self.result = Some(copy_value(&result));
        Ok(result)
    }

    fn include(&mut self, total: &Aggregate, row: &Row, work: &Work) -> Result<(), Error> {
        if total.what == Total::Rows {
            self.count += 1;
            return Ok(());
        }
        let value = total.args[0].eval(row, work)?;
        if is_null(&value) && !matches!(total.what, Total::Entries(_)) {
            return Ok(());
        }
        self.count += 1;
        match (total.what, &value) {
            (Total::Count, _) => {}
            (Total::Bits(math), _) => {
                let previous = self.result.as_ref().unwrap_or(&Value::Null);
                self.result = Some(combine_bits(math, total.kind, previous, &value)?);
            }
            (Total::Sum | Total::Average | Total::Spread(..), Value::Int(n)) if total.kind.is_float() => {
                self.floats.add(to_float(*n), total.kind, total.what)?;
            }
            (Total::Spread(..), _) => self.numbers.add(total.kind.number(&value), true),
            (Total::Sum | Total::Average, _) if matches!(total.kind, Type::Numeric(_)) => {
                self.numbers.add(total.kind.number(&value), false);
            }
            (Total::Least | Total::Greatest, _) => {
                let wins = if total.what == Total::Least { 0 } else { 2 };
                let better = |best: &Value| {
                    let order = total.kind.compare(&value, best);
                    is_null(best) || order == wins || order == 1 && total.kind.needs_key() && !total.kind.is_text()
                };
                if self.result.as_ref().is_none_or(better) {
                    self.result = Some(value);
                }
            }
            (Total::Sum | Total::Average, Value::Int(n))
                if matches!(total.kind, Type::Int2 | Type::Int4 | Type::Int8) =>
            {
                self.sum += i128::from(*n);
            }
            _ => {
                let mut args = vec![value];
                for arg in &total.args[1..] {
                    args.push(arg.eval(row, work)?);
                }
                work.makes(bytes_of(&args))?;
                self.inputs.push(args);
            }
        }
        Ok(())
    }
}

pub fn check_bounds(frame: &Frame<Expr>, at: usize, end: usize, between: bool) -> Result<(), Error> {
    use Bound::*;
    let (message, place) = match (&frame.start, &frame.end) {
        (Following(None), _) => ("frame start cannot be UNBOUNDED FOLLOWING", at),
        (_, Preceding(None)) => ("frame end cannot be UNBOUNDED PRECEDING", end),
        (Current, Preceding(_)) => ("frame starting from current row cannot have preceding rows", end),
        (Following(_), Current) if !between => ("frame starting from following row cannot end with current row", at),
        (Following(_), Preceding(_) | Current) => ("frame starting from following row cannot have preceding rows", end),
        _ => return Ok(()),
    };
    Err(Error::new("42P20", message).at(place))
}

impl<T> Bound<T> {
    fn amount(&self) -> Option<&T> {
        match self {
            Self::Preceding(n) | Self::Following(n) => n.as_ref(),
            Self::Current => None,
        }
    }

    fn map<U>(&self, convert: impl FnOnce(&T) -> Result<U, Error>) -> Result<Bound<U>, Error> {
        Ok(match self {
            Self::Preceding(n) => Bound::Preceding(n.as_ref().map(convert).transpose()?),
            Self::Following(n) => Bound::Following(n.as_ref().map(convert).transpose()?),
            Self::Current => Bound::Current,
        })
    }
}

impl<T> Frame<T> {
    fn offsets(&self) -> impl Iterator<Item = &T> {
        self.start.amount().into_iter().chain(self.end.amount())
    }

    fn has_offset(&self) -> bool {
        self.offsets().next().is_some()
    }

    fn map<U>(&self, mut convert: impl FnMut(&T) -> Result<U, Error>) -> Result<Frame<U>, Error> {
        Ok(Frame {
            mode: self.mode,
            exclude: self.exclude,
            start: self.start.map(&mut convert)?,
            end: self.end.map(convert)?,
        })
    }
}

impl Definition {
    fn bounds(&self, work: &Work) -> Result<Option<Frame<Value>>, Error> {
        let Some(frame) = &self.frame else { return Ok(None) };
        let offset = |exp: &Exp, side: &str| {
            let value = exp.eval(&[], work)?;
            if is_null(&value) {
                return Err(Error::new("22004", format!("frame {side} offset must not be null")));
            }
            if frame.mode != FrameMode::Range && matches!(value,Value::Int(n) if n < 0) {
                return Err(Error::new("22013", format!("frame {side} offset must not be negative")));
            }
            Ok(value)
        };
        let start = frame.start.map(|exp| offset(exp, "starting"))?;
        let end = frame.end.map(|exp| offset(exp, "ending"))?;
        Ok(Some(Frame { mode: frame.mode, exclude: frame.exclude, start, end }))
    }

    fn frame_for(
        &self,
        frame: &Frame<Value>,
        rows: &[Member],
        peers: Range<usize>,
        i: usize,
        (group, groups): (usize, &[usize]),
        work: &Work,
    ) -> Result<Range<usize>, Error> {
        let position = |bound: &Bound<Value>, end: bool| {
            let here = if frame.mode == FrameMode::Groups { group } else { i } + usize::from(end);
            let boundary = |at: usize| {
                if frame.mode == FrameMode::Groups {
                    groups.get(at).copied().unwrap_or(rows.len())
                } else {
                    at.min(rows.len())
                }
            };
            match bound {
                Bound::Preceding(None) => Ok(0),
                Bound::Following(None) => Ok(rows.len()),
                Bound::Current if frame.mode == FrameMode::Rows => Ok(here),
                Bound::Current => Ok(if end { peers.end } else { peers.start }),
                Bound::Preceding(Some(Value::Int(n))) if frame.mode != FrameMode::Range => {
                    Ok(boundary(here.saturating_sub(usize::try_from(*n).unwrap_or(usize::MAX))))
                }
                Bound::Following(Some(Value::Int(n))) if frame.mode != FrameMode::Range => {
                    Ok(boundary(here.saturating_add(usize::try_from(*n).unwrap_or(usize::MAX))))
                }
                _ => self.range_position(rows, i, bound, end, work),
            }
        };
        let start = position(&frame.start, false)?;
        let end = position(&frame.end, true)?;
        Ok(start..end.max(start))
    }

    /// Find the first key on or after the lower boundary, or strictly past the upper one.
    fn range_position(
        &self,
        rows: &[Member],
        i: usize,
        bound: &Bound<Value>,
        end: bool,
        work: &Work,
    ) -> Result<usize, Error> {
        let key = &self.keys[self.partition];
        let current = &rows[i].key[self.partition];
        let subtract = matches!(bound, Bound::Preceding(_)) != key.down;
        let Some(offset) = bound.amount() else { unreachable!() };
        let target = key.shift(current, offset, subtract, work)?;
        // A bound beyond bigint includes the last representable key only on the inner side.
        let end = match (key.kind, current, offset) {
            (Type::Int8, Value::Int(a), Value::Int(n)) if a.checked_add(if subtract { -*n } else { *n }).is_none() => {
                matches!(bound, Bound::Following(_))
            }
            _ => end,
        };
        let (mut low, mut high) = (0, rows.len());
        while low < high {
            work.limits.check()?;
            let mid = (low + high) / 2;
            let order = key.order(&rows[mid].key[self.partition], &target);
            if order.is_lt() || end && order.is_eq() {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        Ok(low)
    }
}

impl Key {
    fn shift(&self, value: &Value, offset: &Value, subtract: bool, work: &Work) -> Result<Value, Error> {
        if is_null(value) {
            return Ok(Value::Null);
        }
        let kind = self.kind.plain();
        let invalid = || Error::new("22013", "invalid preceding or following size in window function");
        let math = if subtract { Math::Minus } else { Math::Plus };
        match (kind, value, offset) {
            (Type::Int2 | Type::Int4 | Type::Int8, Value::Int(a), Value::Int(n)) => {
                if *n < 0 {
                    return Err(invalid());
                }
                Ok(Value::Int(if subtract { a.saturating_sub(*n) } else { a.saturating_add(*n) }))
            }
            (Type::Float4 | Type::Float8, Value::Int(a), Value::Int(n)) => {
                let (a, n) = (to_float(*a), to_float(*n));
                if n < 0.0 || n.is_nan() {
                    return Err(invalid());
                }
                let limit = if subtract { a - n } else { a + n };
                Ok(Value::Int(from_float(limit)))
            }
            (NUMERIC, _, _) => {
                let n = NUMERIC.number(offset);
                if matches!(n,numeric::Numeric::Other(x) if x.is_nan())
                    || NUMERIC.compare(offset, &numeric::of_units(0, 0).keep()) == 0
                {
                    return Err(invalid());
                }
                Ok(numeric::call(math, NUMERIC.number(value), n, &work.limits)?.keep())
            }
            _ => {
                if Type::Interval.compare(offset, &Interval::default().keep()) == 0 {
                    return Err(invalid());
                }
                if let (TIME, Value::Int(t)) = (kind, value) {
                    let n = Interval::of(offset).micros;
                    return Ok(Value::Int(if subtract { t.saturating_sub(n) } else { t.saturating_add(n) }));
                }
                let args = vec![Exp::value(copy_value(value)), Exp::value(copy_value(offset))];
                Exp::Call(Op::Math(math, kind), args).eval(&[], work)
            }
        }
    }
}
