//! SQL expressions, single-table reads and PL/pgSQL return blocks.
//! Parse each body before storing it and evaluate arguments once, even for repeated uses.

use super::ast::{Expr, From, Item, Name, Node, Part, Select, Statement};
use super::bind::{Binder, Field, Source};
use super::catalog::{SCHEMA, entry, misfit, number_at, statement, text_at};
use super::eval::{Exp, is_true};
use super::run::{Row, Work, failure, size_in_log};
use super::schema::{physical, stored};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;

#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    pub name: Name,
    pub owner: Option<String>,
    pub reads: bool,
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

pub(super) fn is_function(kind: &str) -> bool {
    matches!(kind, "function" | "function-signature" | "function-read")
}

pub fn definition(row: &[Value]) -> Result<Routine, Error> {
    let bad = || misfit("invalid function definition");
    let Some(Statement::Function(mut create, false)) = statement(row)? else { return Err(bad()) };
    if number_at(row, 3) != 0 || Statement::Function(create.clone(), false).to_string() != text_at(row, 4) {
        return Err(bad());
    }
    match text_at(row, 0) {
        // The first format used just the name, always in public.
        "function"
            if create.schema() == "public"
                && text_at(row, 1) == format!("{:64}{}", "function:", create.name.text)
                && text_at(row, 2) == text_at(row, 1) => {}
        kind @ ("function-signature" | "function-read") if text_at(row, 1) == create.key() => {
            create.reads = kind == "function-read";
            if create.reads {
                create.read_query().map_err(|_| bad())?;
            }
            let owner = text_at(row, 2).strip_prefix(&format!("{:64}", "function-owner:")).ok_or_else(bad)?;
            create.owner = (!owner.is_empty()).then(|| owner.to_owned());
        }
        _ => return Err(bad()),
    }
    Ok(*create)
}

impl Routine {
    pub(super) fn schema(&self) -> &str {
        self.name.schema.as_deref().unwrap_or("public")
    }

    pub(super) fn key(&self) -> String {
        let args = self.types().iter().map(|kind| kind.oid().to_string()).collect::<Vec<_>>().join(",");
        format!("{:64}{args}:{}", "signature:", physical(&self.name))
    }

    pub(super) fn row(&self) -> Row {
        let owner = format!("{:64}{}", "function-owner:", self.owner.as_deref().unwrap_or_default());
        let sql = Statement::Function(Box::new(self.clone()), false).to_string();
        let kind = if self.reads { "function-read" } else { "function-signature" };
        entry(kind, &self.key(), &owner, 0, Some(sql))
    }

    pub fn types(&self) -> Vec<Type> {
        self.params.iter().map(|(_, kind)| kind.plain()).collect()
    }

    /// An ordinary SQL function takes the first row. An explicit scalar subquery checks for a second row.
    fn read_query(&self) -> Result<Box<Select>, Error> {
        let refused = || Error::unsupported("this SQL function body").at(self.name.at);
        let mut statements = super::parse::parse(&self.body)?;
        let Some((_, Statement::Select(mut select))) = statements.pop() else { return Err(refused()) };
        if !statements.is_empty() || self.pl || self.trigger {
            return Err(refused());
        }
        if select.from.is_empty() {
            let [Item::Expr(Expr { node: Node::Query(inner), .. }, _)] = select.items.as_slice() else {
                return Err(refused());
            };
            let inner = inner.clone();
            select.items.clear();
            if *select != Select::default() {
                return Err(refused());
            }
            select = inner;
        } else {
            if !matches!(select.limit.as_ref().map(|expr| &expr.node), None | Some(Node::Int(0..))) || select.with_ties
            {
                return Err(refused());
            }
            if !matches!(select.limit.as_ref().map(|expr| &expr.node), Some(Node::Int(0))) {
                select.limit = Some(Expr { at: 0, node: Node::Int(1) });
            }
        }
        if select.locking.is_some()
            || !select.with.queries.is_empty()
            || select.from.len() != 1
            || !matches!(select.from[0].source.from, From::Table(_))
            || !matches!(&select.items[..], [Item::Expr(..)])
        {
            return Err(refused());
        }
        let mut valid = true;
        select.each(&mut |part| {
            if let Part::Expr(expr) = part {
                valid &= self.read_expression(expr);
            }
        });
        if !valid {
            return Err(refused());
        }
        Ok(select)
    }

    fn read_expression(&self, expr: &mut Expr) -> bool {
        match &expr.node {
            Node::Param(n) if (1..=self.params.len()).contains(n) => {
                // The separator cannot appear in a SQL identifier, even quoted.
                expr.node = Node::Column(None, Name::new(format!("{}{n}", super::schema::SEP), expr.at));
                true
            }
            Node::Param(_)
            | Node::Query(_)
            | Node::Exists(_)
            | Node::ArrayQuery(_)
            | Node::InQuery(..)
            | Node::NamedCast(..) => false,
            Node::Call(call) => {
                call.over.is_none()
                    && matches!(
                        call.name.text.as_str(),
                        "abs"
                            | "coalesce"
                            | "length"
                            | "upper"
                            | "lower"
                            | "greatest"
                            | "least"
                            | "nullif"
                            | "count"
                            | "sum"
                            | "avg"
                            | "max"
                            | "min"
                    )
            }
            _ => true,
        }
    }

    fn compile_read(&self, work: &mut Work) -> Result<Program, Error> {
        let select = self.read_query()?;
        let From::Table(name) = &select.from[0].source.from else { unreachable!() };
        if super::system::system(name).is_some() || work.table(name)?.sorts() != "tables" {
            return Err(Error::unsupported("a SQL function reading something other than a table"));
        }
        let mut columns = Vec::new();
        for (at, (name, kind)) in self.params.iter().enumerate() {
            let position = format!("{}{}", super::schema::SEP, at + 1);
            columns.push(Field::new(position, *kind, Exp::Column(at)));
            if let Some(name) = name {
                columns.push(Field::new(name.text.clone(), *kind, Exp::Column(at)));
            }
        }
        let sources = [Source { name: self.name.text.clone(), columns, ..Source::default() }];
        let mut binder = Binder::new(&sources, work, "a function body");
        binder.defer_subquery = true;
        let result = binder.expr(&Expr { at: 0, node: Node::Query(select) })?;
        let actual = result.kind;
        let value = binder.assign(result, &self.name.text, self.result, "return expression").map_err(|error| {
            if error.code != "42804" {
                return error;
            }
            Error::new("42P13", format!("return type mismatch in function declared to return {}", self.result.name()))
                .detail(format!("Actual return type is {}.", actual.name()))
        })?;
        Ok(Program { guard: None, value, on_zero: None })
    }

    pub(super) fn compile(&self, work: &mut Work) -> Result<Program, Error> {
        if self.reads {
            return work.apart(|work| self.compile_read(work));
        }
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
    /// A schema hides only the same argument types further down the path.
    pub(super) fn routines(&mut self, name: &Name) -> Result<Vec<(u64, Routine)>, Error> {
        self.turn.read_definition(self.transaction.view());
        let path = if let Some(schema) = &name.schema {
            if !matches!(schema.as_str(), "pg_catalog" | "public") && !self.has_schema(schema) {
                return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")).at(name.at));
            }
            self.require_schema_usage(name)?;
            vec![schema.clone()]
        } else {
            self.path_names()
        };
        self.list();
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for schema in path {
            for (id, routine) in &self.listed()?.functions {
                if routine.name.text == name.text && routine.schema() == schema && seen.insert(routine.types()) {
                    found.push((*id, routine.clone()));
                }
            }
        }
        Ok(found)
    }

    pub(super) fn function_display(&mut self, routine: &Routine) -> Result<String, Error> {
        let bare = Name::new(&routine.name.text, 0);
        let types = routine.types();
        let first = self.routines(&bare)?.into_iter().find(|(_, r)| r.types() == types);
        let name = if first.is_some_and(|(_, r)| r.schema() == routine.schema()) {
            bare
        } else {
            super::schema::qualified(&physical(&routine.name))
        };
        let args = types.iter().map(|kind| kind.name()).collect::<Vec<_>>().join(",");
        Ok(format!("{name}({args})"))
    }

    pub(super) fn exact_function(&mut self, name: &Name, types: &[Type]) -> Result<(u64, Routine), Error> {
        let types = types.iter().map(|t| t.plain()).collect::<Vec<_>>();
        let candidates = self.routines(name).map_err(|error| Error { at: None, ..error })?;
        candidates.into_iter().find(|(_, r)| r.types() == types).ok_or_else(|| {
            let args = types.iter().map(|kind| kind.name()).collect::<Vec<_>>().join(", ");
            Error::new("42883", format!("function {name}({args}) does not exist"))
        })
    }

    fn put_function(&mut self, id: Option<u64>, function: &Routine) -> Result<(), Error> {
        let row = function.row();
        definition(&row)?;
        let Some(id) = id else { return self.add_entry(row) };
        let size = size_in_log(&row);
        match self.turn.update(self.transaction.xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size),
            Outcome::Blocked(_) | Outcome::Missing => Err(failure(Outcome::Conflict)),
            other => Err(failure(other)),
        }
    }

    fn function_rights(&self, routine: &Routine, name: &str, dropping: bool) -> Result<(), Error> {
        if let Some(who) = self.creator()
            && !self.has_owner(routine.owner.as_deref(), &who)?
            && !(dropping && self.owns_schema(routine.schema(), &who))
        {
            return Err(Error::new("42501", format!("must be owner of function {name}")));
        }
        Ok(())
    }

    pub fn create_function(&mut self, create: &Routine, replace: bool) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let mut create = create.clone();
        let full = self.for_create(&create.name).map_err(|error| Error { at: None, ..error })?;
        create.name = Name { at: create.name.at, ..stored(&full.text) };
        create.owner = self.creator();
        self.list();
        let found = self.listed()?.functions.iter().find(|(_, old)| old.key() == create.key()).cloned();
        if let Some((_, old)) = &found {
            if !replace {
                return Err(Error::new(
                    "42723",
                    format!("function \"{}\" already exists with same argument types", create.name.text),
                ));
            }
            self.function_rights(old, &create.name.text, false)?;
            create.owner.clone_from(&old.owner);
            if old.result != create.result
                || old.trigger != create.trigger
                || old.params.iter().zip(&create.params).any(|((old, _), (new, _))| old.is_some() && old != new)
            {
                return Err(Error::new("42P13", "cannot change function signature"));
            }
        }
        if create.trigger {
            super::parse::trigger_body(&create)?;
        } else {
            create.reads = !create.pl && super::parse::routine_body(&create).is_err();
            if create.reads && self.context.setting("check_function_bodies", false)?.as_deref() == Some("off") {
                create.read_query()?;
            } else {
                create.compile(self)?;
            }
        }
        self.put_function(found.map(|(id, _)| id), &create)?;
        self.tagged("CREATE FUNCTION")
    }

    pub fn function_owner(&mut self, name: &Name, types: &[Type], owner: &Name) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        let (id, mut function) = self.exact_function(name, types)?;
        function.owner = if owner.text == "postgres" || owner.text == self.context.login.user {
            None
        } else if super::roles::find(self.turn.view(), self.transaction.xid, &owner.text).is_some() {
            Some(owner.text.clone())
        } else {
            return Err(Error::new("42704", format!("role \"{owner}\" does not exist")));
        };
        self.put_function(Some(id), &function)?;
        self.tagged("ALTER FUNCTION")
    }

    pub fn drop_function(&mut self, name: &Name, types: &[Type]) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let (id, function) = self.exact_function(name, types)?;
        self.function_rights(&function, &name.shown(), true)?;
        if function.trigger {
            self.check_trigger_users(&function)?;
        }
        self.drop_entry(id)?;
        self.tagged("DROP FUNCTION")
    }
}
