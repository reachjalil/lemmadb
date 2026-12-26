//! Window functions see the rows left by HAVING, before DISTINCT and LIMIT.

use super::ast::{Call, Window};
use super::bind::{Aggregate, Binder, ORDERING, Total, Typed, check_compared, no_function, sort_keys};
use super::eval::{Exp, Op, is_null, is_random, is_true, size};
use super::run::{Row, Work};
use super::select::{MOST_COLUMNS, bytes_of};
use super::types::{Type, numeric};
use crate::{Error, Value};
use lemmadb_core::lemma_row::{compare, copy_value};
use std::cmp::Ordering;
use std::ops::Range;

#[derive(PartialEq)]
enum What {
    Number,
    Rank,
    Dense,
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
    args: Vec<Exp>,
    filter: Option<Exp>,
    keys: Vec<(Exp, bool)>,
    partition: usize,
}

pub fn known(name: &str) -> bool {
    matches!(
        name,
        "row_number" | "rank" | "dense_rank" | "lag" | "lead" | "first_value" | "last_value" | "nth_value" | "ntile"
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
            Err("window definitions") if self.place.is_empty() => "window definitions",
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
            "count" | "sum" | "avg" | "min" | "max" | "bool_and" | "bool_or" | "string_agg" | "array_agg"
        );
        if !known(name) && !aggregate {
            if super::bind::is_aggregate(name) || !super::bind::is_function(name) {
                return Err(Error::unsupported(format!("the window function {name}")).at(at));
            }
            let message = format!("OVER specified, but {name} is not a window function nor an aggregate function");
            return Err(Error::new("42809", message).at(at));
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
        let mut window = self.without_rows("window definitions", |binder| binder.definition(spec, what, args))?;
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
            return Ok((what, Vec::new(), Int8));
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

    fn definition(&mut self, spec: &Window, what: What, args: Vec<Exp>) -> Result<Function, Error> {
        let mut keys = Vec::new();
        for expr in &spec.partition {
            let it = self.value(expr)?;
            check_compared(it.kind, ORDERING).map_err(|error| error.at(it.at))?;
            let key = if it.kind.has_twins() { Exp::Call(Op::Bare(it.kind), vec![it.exp]) } else { it.exp };
            keys.push((key, false));
        }
        let partition = keys.len();
        for entry in &spec.order {
            keys.extend(sort_keys(entry, &self.value(&entry.expr)?)?);
        }
        Ok(Function { what, args, keys, partition, filter: None })
    }
}

struct Member {
    key: Row,
    row: Row,
}

fn same(left: &[Value], right: &[Value]) -> bool {
    left.iter().zip(right).all(|(a, b)| compare(a, b) == 1)
}

impl Function {
    pub fn expressions(&mut self) -> impl Iterator<Item = &mut Exp> {
        let args = match &mut self.what {
            What::Aggregate(total) => &mut total.args,
            _ => &mut self.args,
        };
        self.keys.iter_mut().map(|(exp, _)| exp).chain(args).chain(&mut self.filter)
    }

    pub fn has(&self, test: &dyn Fn(&Exp) -> bool) -> bool {
        let args = match &self.what {
            What::Aggregate(total) => &total.args,
            _ => &self.args,
        };
        self.keys.iter().any(|(exp, _)| exp.has(&test)) || args.iter().chain(&self.filter).any(|exp| exp.has(&test))
    }

    fn compare(&self, left: &Member, right: &Member) -> Ordering {
        for ((a, b), (_, down)) in left.key.iter().zip(&right.key).zip(&self.keys) {
            let order = compare(a, b).cmp(&1);
            if order != Ordering::Equal {
                return if *down { order.reverse() } else { order };
            }
        }
        Ordering::Equal
    }

    pub fn apply(&self, rows: Vec<Row>, work: &Work) -> Result<Vec<Row>, Error> {
        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            work.limits.check()?;
            let key = self.keys.iter().map(|(exp, _)| exp.eval(&row, work)).collect::<Result<Row, _>>()?;
            work.makes(bytes_of(&key) + size_of::<Value>())?;
            members.push(Member { key, row });
        }
        members.sort_by(|a, b| self.compare(a, b));
        let mut rest = &mut members[..];
        while !rest.is_empty() {
            work.limits.check()?;
            let mut end = 1;
            while end < rest.len() && same(&rest[0].key[..self.partition], &rest[end].key[..self.partition]) {
                work.limits.check()?;
                end += 1;
            }
            let (partition, tail) = rest.split_at_mut(end);
            self.fill(partition, work)?;
            rest = tail;
        }
        Ok(members.into_iter().map(|member| member.row).collect())
    }

    fn fill(&self, rows: &mut [Member], work: &Work) -> Result<(), Error> {
        let mut running = Running::default();
        let (mut first, mut dense, mut tiles) = (0, 0, None);
        while first < rows.len() {
            work.limits.check()?;
            let mut end = first + 1;
            while end < rows.len() && same(&rows[first].key, &rows[end].key) {
                work.limits.check()?;
                end += 1;
            }
            dense += 1;
            for i in first..end {
                work.limits.check()?;
                let value = match self.what {
                    What::Number => Value::Int(i as i64 + 1),
                    What::Rank => Value::Int(first as i64 + 1),
                    What::Dense => Value::Int(dense),
                    What::Tile => self.tile(rows, i, &mut tiles, work)?,
                    What::Lag | What::Lead => self.neighbor(rows, i, work)?,
                    What::Aggregate(ref total) => running.value(total, self.filter.as_ref(), rows, 0..end, work)?,
                    _ => self.in_frame(rows, i, 0..end, work)?,
                };
                work.makes(size(&value))?;
                rows[i].row.push(value);
            }
            first = end;
        }
        Ok(())
    }

    fn neighbor(&self, rows: &[Member], i: usize, work: &Work) -> Result<Value, Error> {
        let here = &rows[i].row;
        let mut offset = 1;
        if let Some(exp) = self.args.get(1) {
            let Value::Int(n) = exp.eval(here, work)? else { return Ok(Value::Null) };
            offset = n;
        }
        let index = i as i64 + if self.what == What::Lag { -offset } else { offset };
        if let Some(target) = rows.get(index as usize) {
            self.args[0].eval(&target.row, work)
        } else {
            self.args.get(2).map_or(Ok(Value::Null), |exp| exp.eval(here, work))
        }
    }

    fn in_frame(&self, rows: &[Member], i: usize, frame: std::ops::Range<usize>, work: &Work) -> Result<Value, Error> {
        let index = match self.what {
            What::First => frame.start,
            What::Last => frame.end.saturating_sub(1),
            What::Nth => {
                let Value::Int(n) = self.args[1].eval(&rows[i].row, work)? else { return Ok(Value::Null) };
                if n <= 0 {
                    return Err(Error::new("22016", "argument of nth_value must be greater than zero"));
                }
                frame.start + n as usize - 1
            }
            _ => unreachable!(),
        };
        if frame.contains(&index) { self.args[0].eval(&rows[index].row, work) } else { Ok(Value::Null) }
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

/// Tied rows share a result. As the frame grows, only new rows need their arguments evaluated.
#[derive(Default)]
struct Running {
    frame: Range<usize>,
    result: Option<Value>,
    inputs: Vec<Row>,
    count: u64,
    sum: i128,
}

impl Running {
    fn value(
        &mut self,
        total: &Aggregate,
        filter: Option<&Exp>,
        rows: &[Member],
        frame: Range<usize>,
        work: &Work,
    ) -> Result<Value, Error> {
        if frame == self.frame
            && let Some(result) = &self.result
        {
            return Ok(copy_value(result));
        }
        if frame.start != self.frame.start || frame.end < self.frame.end {
            *self = Self { frame: frame.start..frame.start, ..Self::default() };
        }
        for member in &rows[self.frame.end..frame.end] {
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
            Total::Least | Total::Greatest => self.result.as_ref().map_or(Value::Null, copy_value),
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
            (Total::Least | Total::Greatest, _) => {
                let wins = if total.what == Total::Least { 0 } else { 2 };
                let better = |best: &Value| {
                    let order = total.kind.compare(&value, best);
                    is_null(best) || order == wins || order == 1 && total.kind.has_twins() && !total.kind.is_text()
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
