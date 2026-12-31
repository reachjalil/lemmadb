//! Computed keys follow the visible columns of a stored row. The engine maintains
//! the corresponding trees in the same transaction as the row.

use super::ast::{Binary, IndexKey};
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

impl Table {
    /// A decimal key keeps the comparison bytes of its columns together in one hidden column.
    pub(super) fn decimal_index(&self, index: &Index) -> bool {
        index.key == IndexKey::Direct && index.columns.iter().any(|&at| self.columns[at].kind.each() == NUMERIC)
    }

    pub(super) fn computed(&self) -> impl Iterator<Item = &Index> {
        self.indexes.iter().filter(|index| index.key != IndexKey::Direct || self.decimal_index(index))
    }

    pub(super) fn trees(&self) -> impl Iterator<Item = (Vec<usize>, bool)> + '_ {
        let mut next = self.columns.len();
        self.indexes.iter().map(move |index| {
            if index.key == IndexKey::Direct && !self.decimal_index(index) {
                return (index.columns.clone(), index.unique);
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
                IndexKey::Lower => text,
                IndexKey::Partial(test, ..) => integer(test) && (integer(at) || text),
                IndexKey::Hash => text || integer(at),
                IndexKey::Direct => self.decimal_index(index),
            };
            if !ok {
                return Err(Error::unsupported("these column types in a computed index"));
            }
        }
        Ok(())
    }

    pub(super) fn parts_of(&self, index: &Index, row: &[Value]) -> Row {
        index.parts().iter().map(|&at| self.columns[at].kind.bare(&row[at])).collect()
    }

    /// A foreign key supplies comparison values in index order, even if its columns have another scale.
    pub(super) fn tree_key(&self, index: &Index, parts: Row) -> Row {
        if self.decimal_index(index) { vec![index.decimal_key(&parts)] } else { parts }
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
                IndexKey::Lower => match value {
                    Value::Text(bytes) => Value::Text(bytes.to_ascii_lowercase()),
                    _ => Value::Null,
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
                IndexKey::Direct => index.decimal_key(&self.parts_of(index, row)),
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
    fn decimal_key(&self, parts: &[Value]) -> Value {
        // A SQL NULL exempts the row from uniqueness. A NULL inside an array is part of the value.
        if self.unique && !self.nulls_equal && parts.iter().any(super::eval::is_null) {
            return Value::Null;
        }
        encode_row(parts).map_or(Value::Null, Value::Text)
    }

    fn parts(&self) -> &[usize] {
        &self.columns[..self.columns.len() - self.included]
    }

    /// An equality lookup. A partial key is safe only if this query also requires its predicate.
    pub(super) fn lookup(&self, table: &Table, exps: &[Exp], work: &Work) -> Option<Value> {
        if self.key == IndexKey::Direct {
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
        let key = if self.key == IndexKey::Lower { Exp::Call(Op::Lower, vec![column]) } else { column };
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
