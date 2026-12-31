//! Computed keys follow the visible columns of a stored row. The engine maintains
//! the corresponding trees in the same transaction as the row.

use super::ast::{Binary, IndexFunction, IndexKey, IndexTest, Name};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op};
use super::run::{Row, Work};
use super::sums::hash;
use super::types::{NUMERIC, Type};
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
    pub(super) fn check(self, kind: Type) -> Result<(), Error> {
        let (Self::Lower(at) | Self::Upper(at)) = self;
        if kind == Type::Text {
            return Ok(());
        }
        if kind.is_text() || kind.bound().is_some() {
            return Err(Error::unsupported("this type in an index expression").at(at));
        }
        let arg = super::bind::Typed { exp: Exp::Column(0), kind, at };
        Err(super::bind::no_function(self.name(), &[arg], at))
    }

    fn apply(self, value: &Value) -> Value {
        let Value::Text(bytes) = value else { return Value::Null };
        Value::Text(match self {
            Self::Lower(_) => bytes.to_ascii_lowercase(),
            Self::Upper(_) => bytes.to_ascii_uppercase(),
        })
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
                IndexKey::Expression(..) => text,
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
        if let Some(function) = index.key.function() {
            return vec![function.apply(&row[index.columns[0]])];
        }
        index.parts().iter().map(|&at| self.columns[at].kind.bare(&row[at])).collect()
    }

    /// A foreign key supplies comparison values in index order, even if its columns have another scale.
    pub(super) fn tree_key(&self, index: &Index, parts: Row) -> Row {
        if self.decimal_index(index) || matches!(index.key, IndexKey::Filter(_)) {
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
                IndexKey::Expression(function, _) => function.apply(value),
                IndexKey::Partial(at, op, bound) => {
                    let test = &row[at];
                    if matches!(test, Value::Int(_)) && super::eval::holds(op, compare(test, &Value::Int(bound))) {
                        copy_value(value)
                    } else {
                        Value::Null
                    }
                }
                IndexKey::Filter(_) => index.encoded_key(&self.parts_of(index, row)),
                IndexKey::Hash => bucket(value),
                IndexKey::Direct => index.encoded_key(&self.parts_of(index, row)),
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

    /// The engine compares every column of a unique tree, so its INCLUDE values stay in the row.
    pub(super) fn tree_columns(&self) -> &[usize] {
        if self.unique { self.parts() } else { &self.columns }
    }

    pub(super) fn parts(&self) -> &[usize] {
        &self.columns[..self.columns.len() - self.included]
    }

    /// An equality lookup. A partial key is safe only if this query also requires its predicate.
    pub(super) fn lookup(&self, table: &Table, exps: &[Exp], work: &Work) -> Option<Value> {
        if !self.key.tests().iter().all(|(at, t)| exps.contains(&t.required(*at))) {
            return None;
        }
        if matches!(self.key, IndexKey::Direct | IndexKey::Filter(_)) {
            // The binder already removed the scale from both sides of each comparison.
            let part = |&at: &usize| {
                let kind = table.columns[at].kind;
                let column = Exp::Column(at);
                let key = if kind.needs_key() { Exp::Call(Op::Bare(kind), vec![column]) } else { column };
                constant(key, exps, work)
            };
            let parts = self.parts().iter().map(part).collect::<Option<Row>>()?;
            return encode_row(&parts).map(Value::Text);
        }
        if let IndexKey::Partial(at, op, bound) = self.key {
            let required = Exp::Call(Op::Compare(op), vec![Exp::Column(at), Exp::value(Value::Int(bound))]);
            if !exps.contains(&required) {
                return None;
            }
        }
        let column = Exp::Column(self.columns[0]);
        let key = match self.key.function() {
            Some(IndexFunction::Lower(_)) => Exp::Call(Op::Lower, vec![column]),
            Some(IndexFunction::Upper(_)) => Exp::Call(Op::Upper, vec![column]),
            None => column,
        };
        let value = constant(key, exps, work)?;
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
