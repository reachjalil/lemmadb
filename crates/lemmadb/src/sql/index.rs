//! Computed keys follow the visible columns of a stored row. The engine maintains
//! the corresponding trees in the same transaction as the row.

use super::ast::{Binary, IndexFunction, IndexKey, IndexTest, Name};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op};
use super::run::{Row, Work};
use super::sums::hash;
use super::types::{Math, NUMERIC, Type};
use crate::{Error, Value};
use lemmadb_core::lemma_row::{compare, copy_row, copy_value, encode_row};

fn bucket(value: &Value) -> Value {
    let code = match value {
        Value::Text(bytes) => hash(bytes),
        Value::Int(n) => hash(&n.to_le_bytes()),
        _ => return Value::Null,
    };
    Value::Int(i64::from(code))
}

impl IndexFunction {
    pub(super) fn legacy(&self) -> bool {
        matches!(self, Self::Text(calls) if calls.len() == 1 && matches!(calls[0].op, Op::Upper | Op::Lower))
    }

    pub(super) fn result(&self) -> Type {
        match self {
            Self::Text(calls) => calls.last().expect("a text index has a call").result,
            Self::Remainder(_) => Type::Int4,
        }
    }

    pub(super) fn check(&self, mut kind: Type) -> Result<(), Error> {
        let Self::Text(calls) = self else {
            return if kind == Type::Int4 { Ok(()) } else { Err(Error::unsupported("a remainder index on this type")) };
        };
        for call in calls {
            let at = call.name.at;
            if kind == Type::Text {
                kind = call.result;
            } else if kind.is_text()
                || kind.bound().is_some()
                || matches!(kind, Type::Bytea | Type::Bit(_) | Type::Varbit(_))
            {
                return Err(Error::unsupported("this type in an index expression").at(at));
            } else {
                let arg = super::bind::Typed { exp: Exp::Column(0), kind, at };
                return Err(super::bind::no_function(&call.name.text, &[arg], at));
            }
        }
        Ok(())
    }

    pub(super) fn apply(&self, value: &Value) -> Value {
        match (self, value) {
            (Self::Remainder(n), Value::Int(number)) => Value::Int(number % i64::from(n.get())),
            (Self::Text(calls), Value::Text(bytes)) => {
                let mut input = bytes.as_slice();
                let mut result = Value::Null;
                for call in calls {
                    let Ok(text) = std::str::from_utf8(input) else { return Value::Null };
                    result = call.op.text_key(text).expect("checked index operation");
                    let Value::Text(next) = &result else { break };
                    input = next;
                }
                result
            }
            _ => Value::Null,
        }
    }

    fn expression(&self, column: Exp) -> Exp {
        match self {
            Self::Text(calls) => calls.iter().fold(column, |arg, call| Exp::Call(call.op, vec![arg])),
            Self::Remainder(n) => {
                Exp::Call(Op::Math(Math::Modulo, Type::Int4), vec![column, Exp::value(Value::Int(i64::from(n.get())))])
            }
        }
    }
}

impl<C> IndexKey<C> {
    /// Index attributes use the function's name, numbered when earlier attributes have claimed it.
    pub(super) fn labels(&self, table: &Table, columns: &[usize]) -> Vec<String> {
        let mut labels = Vec::new();
        for (i, &at) in columns.iter().enumerate() {
            let base = match self.function(i) {
                Some(function) => function.name(),
                None => table.columns[at].name.text.as_str(),
            };
            let mut name = base.to_string();
            let mut suffix = 0;
            while labels.contains(&name) {
                suffix += 1;
                let number = suffix.to_string();
                let prefix = super::lex::clip(base, super::lex::LONGEST - number.len());
                name = format!("{prefix}{number}");
            }
            labels.push(name);
        }
        labels
    }
}

impl IndexTest {
    fn accepts(&self, kind: Type) -> bool {
        match self {
            Self::Null(_) => true,
            Self::Flag(_) | Self::Is(..) => kind == Type::Bool,
            Self::Text(..) => kind == Type::Text,
            Self::Integer(..) => matches!(kind, Type::Int2 | Type::Int4 | Type::Int8),
        }
    }

    fn matches(&self, value: &Value) -> bool {
        match self {
            Self::Null(not) => super::eval::is_null(value) != *not,
            Self::Flag(want) => matches!(value,Value::Flag(v) if v==want),
            Self::Is(want, not) => matches!(value,Value::Flag(v) if v==want) != *not,
            Self::Integer(op, n) => {
                matches!(value, Value::Int(_)) && super::eval::holds(*op, compare(value, &Value::Int(*n)))
            }
            Self::Text(op, s) => {
                matches!(value, Value::Text(_))
                    && super::eval::holds(*op, compare(value, &Value::Text(s.as_bytes().to_vec())))
            }
        }
    }

    fn required(&self, at: usize) -> Exp {
        let col = Exp::Column(at);
        let (exp, not) = match self {
            Self::Null(not) => (Exp::Call(Op::IsNull, vec![col]), *not),
            Self::Flag(want) => (col, !*want),
            Self::Is(want, not) => (Exp::Call(Op::Is(*want), vec![col]), *not),
            Self::Integer(op, n) => (Exp::Call(Op::Compare(*op), vec![col, Exp::value(Value::Int(*n))]), false),
            Self::Text(op, s) => {
                (Exp::Call(Op::Compare(*op), vec![col, Exp::value(Value::Text(s.as_bytes().to_vec()))]), false)
            }
        };
        if not { Exp::Call(Op::Not, vec![exp]) } else { exp }
    }
}

impl Table {
    pub(super) fn index_tests(&self, tests: &[(Name, IndexTest)]) -> Result<Vec<(usize, IndexTest)>, Error> {
        tests
            .iter()
            .map(|(name, t)| {
                let at = self.column(&name.text).ok_or_else(|| {
                    Error::new("42703", format!("column \"{}\" does not exist", name.text)).at(name.at)
                })?;
                if !t.accepts(self.columns[at].kind) {
                    return Err(Error::unsupported("this type in an index predicate"));
                }
                Ok((at, t.clone()))
            })
            .collect()
    }

    /// A decimal key keeps the comparison bytes of its columns together in one hidden column.
    pub(super) fn decimal_index(&self, index: &Index) -> bool {
        index.key == IndexKey::Direct && index.tree_columns().iter().any(|&at| self.columns[at].kind.each() == NUMERIC)
    }

    pub(super) fn computed(&self) -> impl Iterator<Item = &Index> {
        self.indexes.iter().filter(|index| index.key != IndexKey::Direct || self.decimal_index(index))
    }

    pub(super) fn trees(&self) -> impl Iterator<Item = (Vec<usize>, bool)> + '_ {
        let mut next = self.columns.len();
        self.indexes.iter().map(move |index| {
            if index.key == IndexKey::Direct && !self.decimal_index(index) {
                return (index.tree_columns().to_vec(), index.unique);
            }
            next += 1;
            (vec![next - 1], index.unique)
        })
    }

    pub(super) fn check_index_keys(&self) -> Result<(), Error> {
        let integer = |at: usize| matches!(self.columns[at].kind, Type::Int2 | Type::Int4 | Type::Int8);
        for index in self.computed() {
            let at = index.columns[0];
            let text = self.columns[at].kind == Type::Text;
            let ok = match index.key {
                IndexKey::Expression(ref functions, _) => {
                    functions.len() == index.parts().len()
                        && functions
                            .iter()
                            .zip(index.parts())
                            .all(|(f, &at)| f.as_ref().is_none_or(|f| f.check(self.columns[at].kind).is_ok()))
                }
                IndexKey::Filter(_) => true,
                IndexKey::Partial(test, ..) => integer(test) && (integer(at) || text),
                IndexKey::Hash => text || integer(at),
                IndexKey::Direct => self.decimal_index(index),
            };
            if !ok || !index.key.tests().iter().all(|(at, t)| t.accepts(self.columns[*at].kind)) {
                return Err(Error::unsupported("these column types in a computed index"));
            }
        }
        Ok(())
    }

    pub(super) fn parts_of(&self, index: &Index, row: &[Value]) -> Row {
        index
            .parts()
            .iter()
            .enumerate()
            .map(|(i, &at)| match index.key.function(i) {
                Some(function) => function.apply(&row[at]),
                None => self.columns[at].kind.bare(&row[at]),
            })
            .collect()
    }

    /// A foreign key supplies comparison values in index order, even if its columns have another scale.
    pub(super) fn tree_key(&self, index: &Index, parts: Row) -> Row {
        if self.decimal_index(index)
            || matches!(index.key, IndexKey::Filter(_))
            || matches!(index.key, IndexKey::Expression(..)) && index.parts().len() > 1
        {
            vec![index.encoded_key(&parts)]
        } else {
            parts
        }
    }

    pub(super) fn stored(&self, row: &[Value]) -> Row {
        let mut stored = copy_row(&row[..self.columns.len()]);
        self.append_keys(&mut stored);
        stored
    }

    pub(super) fn append_keys(&self, row: &mut Row) {
        for index in self.computed() {
            let value = &row[index.columns[0]];
            let key = match index.key {
                _ if !index.includes(row) => Value::Null,
                // The original one-column trees contain the text itself.
                IndexKey::Expression(ref functions, _) => match functions.as_slice() {
                    [Some(function)] => function.apply(value),
                    _ => index.encoded_key(&self.parts_of(index, row)),
                },
                IndexKey::Partial(at, op, bound) => {
                    let test = &row[at];
                    if matches!(test, Value::Int(_)) && super::eval::holds(op, compare(test, &Value::Int(bound))) {
                        copy_value(value)
                    } else {
                        Value::Null
                    }
                }
                IndexKey::Hash => bucket(value),
                IndexKey::Direct | IndexKey::Filter(_) => index.encoded_key(&self.parts_of(index, row)),
            };
            row.push(key);
        }
    }

    pub(super) fn visible(&self, mut rows: Vec<(u64, Row)>) -> Vec<(u64, Row)> {
        for (_, row) in &mut rows {
            row.truncate(self.columns.len());
        }
        rows
    }
}

impl Index {
    pub(super) fn column_sql(&self, table: &Table, position: usize) -> String {
        let name = super::print::quoted_name(&table.columns[self.columns[position]].name.text);
        super::print::index_column(name, self.key.function(position))
    }

    pub(super) fn includes(&self, row: &[Value]) -> bool {
        self.key.tests().iter().all(|(at, t)| t.matches(&row[*at]))
    }

    fn encoded_key(&self, parts: &[Value]) -> Value {
        // A SQL NULL exempts the row from uniqueness. A NULL inside an array is part of the value.
        if self.unique && !self.nulls_equal && parts.iter().any(super::eval::is_null) {
            return Value::Null;
        }
        encode_row(parts).map_or(Value::Null, Value::Text)
    }

    /// Unique trees and computed expressions leave INCLUDE values in the visible row.
    pub(super) fn tree_columns(&self) -> &[usize] {
        if self.unique || matches!(self.key, IndexKey::Expression(..)) { self.parts() } else { &self.columns }
    }

    pub(super) fn parts(&self) -> &[usize] {
        &self.columns[..self.columns.len() - self.included]
    }

    /// An equality lookup. A partial key is safe only if this query also requires its predicate.
    pub(super) fn lookup(&self, table: &Table, exps: &[Exp], work: &Work) -> Option<Value> {
        if !self.key.tests().iter().all(|(at, t)| exps.contains(&t.required(*at))) {
            return None;
        }
        if matches!(self.key, IndexKey::Direct | IndexKey::Filter(_) | IndexKey::Expression(..)) {
            // The binder already removed the scale from both sides of each comparison.
            let part = |(i, &at): (usize, &usize)| {
                let kind = table.columns[at].kind;
                let column = Exp::Column(at);
                let key = match self.key.function(i) {
                    Some(function) => function.expression(column),
                    None if kind.needs_key() => Exp::Call(Op::Bare(kind), vec![column]),
                    None => column,
                };
                constant(key, exps, work)
            };
            let parts = self.parts().iter().enumerate().map(part).collect::<Option<Row>>()?;
            return table.tree_key(self, parts).pop();
        }
        if let IndexKey::Partial(at, op, bound) = self.key {
            let required = Exp::Call(Op::Compare(op), vec![Exp::Column(at), Exp::value(Value::Int(bound))]);
            if !exps.contains(&required) {
                return None;
            }
        }
        let value = constant(Exp::Column(self.columns[0]), exps, work)?;
        Some(if self.key == IndexKey::Hash { bucket(&value) } else { value })
    }
}

fn constant(key: Exp, exps: &[Exp], work: &Work) -> Option<Value> {
    exps.iter().find_map(|exp| {
        let Exp::Call(Op::Compare(Binary::Equal), args) = exp else { return None };
        let [left, right] = args.as_slice() else { return None };
        let value = if *left == key {
            right
        } else if *right == key {
            left
        } else {
            return None;
        };
        let Exp::Const(_) = value else { return None };
        value.eval(&[], work).ok()
    })
}
