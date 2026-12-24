//! Functions that give rows in the list of a query, such as `SELECT id, unnest(tags) FROM post`.
//!
//! They stand side by side in one more input behind those of FROM, and each is a column there. So nothing is left of a row
//! for which they give none, and NULL is where one has fewer rows than another.

use super::{Binder, FROM, INSIDE, Typed, on_json, plain};
use crate::Error;
use crate::sql::ast::Call;
use crate::sql::eval::{Exp, Op, is_random};
use crate::sql::select::{Input, Reads};
use crate::sql::subquery::{Args, handed};
use std::mem;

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
        INSIDE => "aggregate function calls cannot contain set-returning function calls",
        FROM => "set-returning functions must appear at top level of FROM",
        _ => &format!("set-returning functions are not allowed in {place}"),
    };
    let error = Error::new("0A000", message);
    if let INSIDE | "CASE" | "COALESCE" = place {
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
        let it = self.call(call, at)?;
        let Exp::Call(Op::Series | Op::Steps(_) | Op::Rows, _) = it.exp else { return Ok(it) };
        let Calls { first, all } = match &mut self.calls {
            Ok(calls) => calls,
            Err(place) => return Err(misplaced(place).at(at)),
        };
        let first = *first;
        let refused = [
            (on_json::columns(&call.name.text).len() > 1, "a row as a value"),
            (gives_rows(&it.exp, first), "a function that gives rows inside of another one"),
            (it.exp.has(&is_random), "a random value, a sequence or a lock inside of a function that gives rows"),
        ];
        if let Some((_, what)) = refused.iter().find(|(is_so, _)| *is_so) {
            return Err(Error::unsupported(*what).at(at));
        }
        // The same one twice gives the same rows.
        let known = all.iter().position(|other| other.exp == it.exp);
        let place = first + known.unwrap_or(all.len());
        if known.is_none() {
            all.push(it.clone());
        }
        Ok(Typed { exp: Exp::Column(place), ..it })
    }
}
