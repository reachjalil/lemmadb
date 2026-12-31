//! Functions that give rows in the list of a query, such as `SELECT id, unnest(tags) FROM post`.
//!
//! They stand side by side in one more input behind those of FROM, and each is a column there. So nothing is left of a row
//! for which they give none, and NULL is where one has fewer rows than another.

use super::{Binder, FROM, INSIDE, Typed, no_function, on_json, plain};
use crate::sql::ast::{Call, Expr, Name, Node};
use crate::sql::eval::{Exp, Op, is_random};
use crate::sql::select::{Input, Reads};
use crate::sql::subquery::{Args, handed};
use crate::sql::system::{Fact, TREE_FIELDS};
use crate::sql::types::Type::{Int2, Int4, Record, Text};
use crate::{Error, Type, Value};
use std::mem;

/// The only function of `information_schema`, and the names of its columns
pub const EXPAND: &str = "_pg_expandarray";
pub const FIELDS: [&str; 2] = ["x", "n"];

/// Those that a query has
pub struct Calls {
    /// Where their input begins in a row of all inputs
    first: usize,
    all: Vec<Typed>,
}

impl Calls {
    pub fn new(first: usize) -> Calls {
        Calls { first, all: Vec::new() }
    }

    /// Refuses one that a query would have to call for each of its groups. It can only be in their keys, and `exps` is what
    /// the query gives for a group.
    pub fn check<'e>(&self, keys: &[Exp], mut exps: impl Iterator<Item = &'e Exp>) -> Result<(), Error> {
        let own = |exp: &Exp| Some(exp.needs(keys)?.0).filter(|column| *column >= self.first);
        exps.find_map(own).map_or(Ok(()), |column| {
            let what = "a function that gives rows beside groups, unless it is one of their keys,";
            Err(Error::unsupported(what).at(self.all[column - self.first].at))
        })
    }

    /// The input that they make, unless there are none
    pub fn input(self) -> Option<Input> {
        if self.all.is_empty() {
            return None;
        }
        let (kinds, mut calls, mut args) = (self.all.iter().map(|it| it.kind).collect(), Vec::new(), Args::new());
        for mut it in self.all {
            plain(&mut it.exp);
            // They see the other inputs as LATERAL does.
            calls.push(it.exp.replace(&mut |part| match part {
                Exp::Column(_) | Exp::Outer(_) => Some(handed(&mut args, part.clone(), it.at)),
                _ => None,
            }));
        }
        Some(Input::new(Reads::Call(calls, false), "functions of the list".to_string(), self.first, kinds, args))
    }
}

/// The place in the only row of an INSERT. PostgreSQL makes rows of them there, though not if VALUES has several.
pub const ALONE: &str = "the only row of an INSERT";

/// The error for one in a place where none can be
fn misplaced(place: &str) -> Error {
    let message = match place {
        ALONE => return Error::unsupported("a function that gives rows in VALUES").hint("INSERT ... SELECT takes it."),
        "window functions" => "window function calls cannot contain set-returning function calls",
        INSIDE => "aggregate function calls cannot contain set-returning function calls",
        FROM => "set-returning functions must appear at top level of FROM",
        _ => &format!("set-returning functions are not allowed in {place}"),
    };
    let error = Error::new("0A000", message);
    if let INSIDE | "window functions" | "CASE" | "COALESCE" = place {
        return error.hint("You might be able to move the set-returning function into a LATERAL FROM item.");
    }
    error
}

/// Whether it has a column of the input that begins here
fn gives_rows(exp: &Exp, first: usize) -> bool {
    exp.has(&|part| matches!(part, Exp::Column(place) if *place >= first))
}

impl Binder<'_, '_> {
    /// Refuses a condition for what this names in a message, if a function in it gives rows.
    pub fn check_one(&self, it: &Typed, what: &str) -> Result<(), Error> {
        match &self.calls {
            Ok(calls) if gives_rows(&it.exp, calls.first) => {
                Err(Error::new("42804", format!("argument of {what} must not return a set")).at(it.at))
            }
            _ => Ok(()),
        }
    }

    /// Binds something in a place where no function can give rows, which PostgreSQL's message calls so. The place around
    /// it goes first, unless that is one that only says so once it is complete.
    pub fn without_rows<T>(&mut self, place: &'static str, bind: impl FnOnce(&mut Self) -> T) -> T {
        if !matches!(self.calls, Ok(_) | Err(INSIDE | "CASE" | "COALESCE")) {
            return bind(self);
        }
        let calls = mem::replace(&mut self.calls, Err(place));
        let done = bind(self);
        self.calls = calls;
        done
    }

    /// A call in an expression. One that gives rows becomes a column of them.
    pub fn single(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        if call.name.is_in("information_schema") {
            return self.pair(call, at);
        }
        let it = self.call(call, at)?;
        if let Exp::Call(Op::Rows, _) = it.exp
            && on_json::columns(&call.name.text).len() > 1
        {
            return Err(Error::unsupported("a row as a value").at(at));
        }
        self.listed(it)
    }

    /// The column that a value becomes if it is one of many rows
    fn listed(&mut self, it: Typed) -> Result<Typed, Error> {
        let Exp::Call(Op::Series | Op::Steps(_) | Op::Rows, _) = it.exp else { return Ok(it) };
        let Calls { first, all } = match &mut self.calls {
            Ok(calls) => calls,
            Err(place) => return Err(misplaced(place).at(it.at)),
        };
        let first = *first;
        if gives_rows(&it.exp, first) {
            return Err(Error::unsupported("a function that gives rows inside of another one").at(it.at));
        }
        if it.exp.has(&is_random) {
            let what = "a random value, a sequence or a lock inside of a function that gives rows";
            return Err(Error::unsupported(what).at(it.at));
        }
        // The same one twice gives the same rows.
        let known = all.iter().position(|other| other.exp == it.exp);
        let place = first + known.unwrap_or(all.len());
        if known.is_none() {
            all.push(it.clone());
        }
        Ok(Typed { exp: Exp::Column(place), ..it })
    }

    // ---- The entries of an array with their places

    /// `information_schema._pg_expandarray(a)`: a row for each entry of an array, with the entry and its place. The JDBC
    /// driver asks for the columns of a key with it.
    pub fn expanded(&mut self, call: &Call, at: usize) -> Result<[Typed; 2], Error> {
        let args = self.arguments(call)?;
        let [array] = &args[..] else { return Err(no_function(&call.name.shown(), &args, at)) };
        if array.kind.element().is_none() || !call.is_plain() {
            return Err(no_function(&call.name.shown(), &args, at));
        }
        let mut own = |name, args| self.function(&Name::special(name, at), args, at);
        let count = own("cardinality", vec![array.clone()])?;
        let places = own("generate_series", vec![Typed::new(Exp::value(Value::Int(1)), Int4, at), count])?;
        Ok([own("unnest", vec![array.clone()])?, places])
    }

    /// The same as one value, which is the text of such a row
    fn pair(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let [entry, place] = self.expanded(call, at)?;
        if entry.kind != Int2 {
            return Err(Error::unsupported("a row as a value").at(at));
        }
        let text = |text: &str| Typed::new(Exp::value(Value::Text(text.into())), Text, at);
        let parts = vec![text("("), self.listed(entry)?, text(","), self.listed(place)?, text(")")];
        Ok(Typed { kind: Record, ..self.function(&Name::special("concat", at), parts, at)? })
    }

    /// Coerce every member before making the record, even if the caller needs just one field.
    pub(super) fn composite(&mut self, inner: &Expr, id: u32, at: usize, explicit: bool) -> Result<Typed, Error> {
        let kind = Type::Composite(id);
        if matches!(inner.node, Node::Null) {
            return Ok(Typed::new(Exp::value(Value::Null), kind, at));
        }
        let shape = self.work.shape(id)?;
        let name = self.work.type_display(&shape.name);
        let mut args = vec![Exp::value(shape.oids())];
        match &inner.node {
            Node::Row(fields) => {
                if fields.len() != shape.fields.len() {
                    let which = if fields.len() < shape.fields.len() { "few" } else { "many" };
                    return Err(Error::new("42846", format!("cannot cast type record to {name}"))
                        .detail(format!("Input has too {which} columns."))
                        .at(at));
                }
                for (expr, (member, field)) in fields.iter().zip(shape.fields) {
                    let arg = if explicit {
                        self.cast(expr, field, at)?.exp
                    } else {
                        let it = self.expr(expr)?;
                        self.assign(it, &member.text, field, "expression")?
                    };
                    args.push(Exp::Call(Op::Send(field), vec![arg]));
                }
            }
            Node::Text(text) => {
                let value = shape.parse(text, self.work.context.literals).map_err(|e| e.at(inner.at))?;
                return Ok(Typed::new(Exp::value(value), kind, at));
            }
            _ => {
                let value = self.expr(inner)?;
                if value.kind == kind {
                    return Ok(value);
                }
                if matches!(inner.node, Node::Param(_)) && value.kind == Type::Unknown {
                    return self.settle(value, kind);
                }
                return Err(Error::unsupported("a computed cast to a composite type").at(at));
            }
        }
        Ok(Typed::call(Op::Composite, args, kind, at))
    }

    /// A field of a named composite, expanded array or partition tree row.
    pub fn field(&mut self, inner: &Expr, name: &Name) -> Result<Typed, Error> {
        let place = FIELDS.iter().position(|field| *field == name.text);
        let none = || {
            let message = format!("could not identify column \"{}\" in record data type", name.text);
            Error::new("42703", message).at(inner.at)
        };
        if let Node::Call(call) = &inner.node
            && call.name.is_in("information_schema")
        {
            let [entry, count] = self.expanded(call, inner.at)?;
            return self.listed(if place.ok_or_else(none)? == 0 { entry } else { count });
        }
        if let Node::Call(call) = &inner.node
            && call.name.text == "pg_partition_tree"
            && !call.name.is_in("public")
        {
            let mut it = self.call(call, inner.at)?;
            if let Exp::Call(Op::Rows, rows) = &mut it.exp
                && let [Exp::Call(Op::System(Fact::PartitionTree(field)), _)] = rows.as_mut_slice()
            {
                let index = TREE_FIELDS.iter().position(|(n, _)| *n == name.text).ok_or_else(none)?;
                *field = Some(index);
                it.kind = TREE_FIELDS[index].1;
                return self.listed(it);
            }
        }
        let it = self.expr(inner)?;
        if let Type::Composite(id) = it.kind {
            let shape = self.work.shape(id)?;
            let Some(index) = shape.fields.iter().position(|(field, _)| field.text == name.text) else {
                let shown = self.work.type_display(&shape.name);
                let message = format!("column \"{}\" not found in data type {shown}", name.text);
                return Err(Error::new("42703", message).at(inner.at));
            };
            let kind = shape.fields[index].1;
            return Ok(Typed::call(Op::Field(index, kind), vec![it.exp], kind, inner.at));
        }
        if it.kind != Record {
            return Err(Error::unsupported("a field of a value").at(inner.at));
        }
        let place = place.ok_or_else(none)?;
        let at = it.at;
        let text = |text: &str| Typed::new(Exp::value(Value::Text(text.into())), Text, at);
        let mut own = |name, args| self.function(&Name::special(name, at), args, at);
        let bare = own("btrim", vec![Typed { kind: Text, ..it }, text("()")])?;
        let number = Typed::new(Exp::value(Value::Int(place as i64 + 1)), Int4, at);
        let part = own("split_part", vec![bare, text(","), number])?;
        let part = self.function(&Name::new("nullif", at), vec![part, text("")], at)?;
        self.cast_to(part, [Int2, Int4][place], at)
    }
}
