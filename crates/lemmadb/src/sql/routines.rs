//! Scalar SQL expressions and PL/pgSQL return blocks. Parse every body as a restricted
//! expression before storing it. The caller evaluates arguments once, even for repeated uses.

use super::ast::{Expr, Name, Statement};
use super::bind::{Binder, Field, Source};
use super::catalog::{SCHEMA, entry, misfit, row_named, statement, text_at};
use super::eval::{Exp, is_true};
use super::run::{Work, failure, size_in_log};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;

#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    pub name: Name,
    pub params: Vec<(Option<Name>, Type)>,
    pub result: Type,
    pub trigger: bool,
    pub pl: bool,
    pub immutable: bool,
    pub body: String,
}

pub struct Body {
    pub guard: Option<(Expr, String)>,
    pub value: Expr,
    pub on_zero: Option<Expr>,
}

#[derive(Clone, PartialEq)]
pub struct Program {
    guard: Option<(Exp, String)>,
    value: Exp,
    on_zero: Option<Exp>,
}

impl Program {
    pub fn evaluate(&self, args: &[Value], work: &Work) -> Result<Value, Error> {
        if let Some((test, message)) = &self.guard
            && is_true(&test.eval(args, work)?)
        {
            return Err(Error::new("P0001", message.clone()));
        }
        match (self.value.eval(args, work), &self.on_zero) {
            (Err(error), Some(other)) if error.code == "22012" => other.eval(args, work),
            (answer, _) => answer,
        }
    }
}

fn key(name: &str) -> String {
    format!("{:64}{name}", "function:")
}

pub fn definition(row: &[Value]) -> Result<Routine, Error> {
    if let Some(Statement::Function(create, false)) = statement(row)?
        && text_at(row, 0) == "function"
        && text_at(row, 1) == key(&create.name.text)
        && text_at(row, 2) == text_at(row, 1)
        && Statement::Function(create.clone(), false).to_string() == text_at(row, 4)
    {
        return Ok(*create);
    }
    Err(misfit("invalid function definition"))
}

impl Routine {
    pub fn types(&self) -> Vec<Type> {
        self.params.iter().map(|(_, kind)| *kind).collect()
    }

    pub(super) fn compile(&self, work: &mut Work) -> Result<Program, Error> {
        let body = super::parse::routine_body(self)?;
        let columns = self
            .params
            .iter()
            .enumerate()
            .map(|(at, (name, kind))| {
                let text = name.as_ref().map_or_else(|| format!("${}", at + 1), |name| name.text.clone());
                Field::new(text, *kind, Exp::Column(at))
            })
            .collect();
        let sources = [Source { columns, ..Source::default() }];
        let mut binder = Binder::new(&sources, work, "a function body");
        let guard = match body.guard {
            Some((expr, message)) => Some((binder.condition(&expr, "IF")?, message)),
            None => None,
        };
        let mut result = |expr: &Expr| {
            let bound = binder.expr(expr)?;
            binder.assign(bound, &self.name.text, self.result, "return expression")
        };
        Ok(Program { guard, value: result(&body.value)?, on_zero: body.on_zero.as_ref().map(result).transpose()? })
    }
}

impl Work<'_> {
    pub fn routine(&mut self, name: &Name) -> Result<Option<(u64, Routine)>, Error> {
        if name.is_in("pg_catalog") {
            return Ok(None);
        }
        self.turn.read_definition(self.transaction.view());
        let row = row_named(self.turn.view(), self.transaction.xid, &key(&name.text));
        row.map(|(id, row)| Ok((id, definition(&row)?))).transpose()
    }

    pub fn create_function(&mut self, create: &Routine, replace: bool) -> Result<Answer, Error> {
        if create.name.schema.is_some() && !create.name.is_in("public") {
            return Err(Error::unsupported("functions and types in user schemas"));
        }
        self.settle(false)?;
        self.turn.rest_on_all();
        let found = self.routine(&create.name)?;
        if let Some((_, old)) = &found {
            if old.types() != create.types() {
                return Err(Error::unsupported("overloaded functions"));
            }
            if !replace {
                return Err(Error::new(
                    "42723",
                    format!("function \"{}\" already exists with same argument types", create.name.text),
                ));
            }
            if old.result != create.result
                || old.params.iter().zip(&create.params).any(|((old, _), (new, _))| old.is_some() && old != new)
            {
                return Err(Error::new("42P13", "cannot change function signature"));
            }
        }
        if create.trigger {
            self.guard_objects()?;
            super::parse::trigger_body(create)?;
        } else {
            create.compile(self)?;
        }
        let key = key(&create.name.text);
        let sql = Statement::Function(Box::new(create.clone()), false).to_string();
        let row = entry("function", &key, &key, 0, Some(sql));
        definition(&row)?;
        if let Some((id, _)) = found {
            let size = size_in_log(&row);
            match self.turn.update(self.transaction.xid, SCHEMA, id, row) {
                Outcome::Done => self.wrote_definition(size)?,
                Outcome::Blocked(_) | Outcome::Missing => return Err(failure(Outcome::Conflict)),
                other => return Err(failure(other)),
            }
        } else {
            self.add_entry(row)?;
        }
        self.tagged("CREATE FUNCTION")
    }

    pub fn drop_function(&mut self, name: &Name, types: &[Type]) -> Result<Answer, Error> {
        if name.schema.is_some() && !name.is_in("public") {
            return Err(Error::unsupported("functions and types in user schemas"));
        }
        self.settle(false)?;
        self.turn.rest_on_all();
        let Some((id, function)) = self.routine(name)?.filter(|(_, function)| function.types() == types) else {
            let args = types.iter().map(|kind| kind.name()).collect::<Vec<_>>().join(", ");
            return Err(Error::new("42883", format!("function {name}({args}) does not exist")));
        };
        if function.trigger {
            self.check_trigger_users(name)?;
        }
        self.drop_entry(id)?;
        self.tagged("DROP FUNCTION")
    }
}
