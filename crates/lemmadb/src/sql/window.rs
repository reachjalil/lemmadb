//! Window functions see the rows left by HAVING, before DISTINCT and LIMIT.

use super::ast::{Call, Window};
use super::bind::{Binder, ORDERING, Typed, check_compared, no_function, sort_keys};
use super::eval::{Exp, Op, is_random};
use super::run::{Row, Work};
use super::select::{MOST_COLUMNS, bytes_of};
use super::types::Type;
use crate::{Error, Value};
use lemmadb_core::lemma_row::compare;
use std::cmp::Ordering;

#[derive(PartialEq)]
enum What {
    Number,
    Rank,
    Dense,
}

#[derive(PartialEq)]
pub struct Function {
    what: What,
    keys: Vec<(Exp, bool)>,
    partition: usize,
}

pub fn known(name: &str) -> bool {
    matches!(name, "row_number" | "rank" | "dense_rank")
}

impl Binder<'_, '_> {
    pub fn window(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let name = &call.name.text[..];
        let Some(spec) = &call.over else {
            return Err(Error::new("42809", format!("window function {name} requires an OVER clause")).at(at));
        };
        let place = match self.calls {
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
        if !known(name) {
            if super::bind::is_aggregate(name) || !super::bind::is_function(name) {
                return Err(Error::unsupported(format!("the window function {name}")).at(at));
            }
            let message = format!("OVER specified, but {name} is not a window function nor an aggregate function");
            return Err(Error::new("42809", message).at(at));
        }
        if call.filter.is_some() {
            return Err(Error::new("0A000", "FILTER is not implemented for non-aggregate window functions").at(at));
        }
        if !call.args.is_empty() || !call.names.is_empty() {
            return Err(no_function(name, &self.arguments(call)?, at));
        }
        let what = match name {
            "row_number" => What::Number,
            "rank" => What::Rank,
            _ => What::Dense,
        };
        let window = self.without_rows("window definitions", |binder| binder.definition(spec, what))?;
        let same = |other: &Function| *other == window && !window.has(&is_random);
        let index = self.windows.iter().position(same).unwrap_or_else(|| {
            self.windows.push(window);
            self.windows.len() - 1
        });
        if index >= MOST_COLUMNS {
            return Err(Error::unsupported("too many window functions").at(at));
        }
        Ok(Typed { exp: Exp::Window(index), kind: Type::Int8, at })
    }

    fn definition(&mut self, spec: &Window, what: What) -> Result<Function, Error> {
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
        Ok(Function { what, keys, partition })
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
        self.keys.iter_mut().map(|(exp, _)| exp)
    }

    pub fn has(&self, test: &dyn Fn(&Exp) -> bool) -> bool {
        self.keys.iter().any(|(exp, _)| exp.has(&test))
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
        let (mut first, mut dense) = (0, 0);
        for i in 0..rows.len() {
            work.limits.check()?;
            if i == 0 || !same(&rows[first].key, &rows[i].key) {
                first = i;
                dense += 1;
            }
            let number = match self.what {
                What::Number => i + 1,
                What::Rank => first + 1,
                What::Dense => dense,
            };
            rows[i].row.push(Value::Int(number as i64));
        }
        Ok(())
    }
}
