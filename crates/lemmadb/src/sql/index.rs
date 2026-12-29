//! Computed keys follow the visible columns of a stored row. The engine maintains
//! the corresponding trees in the same transaction as the row.

use super::ast::{Binary, IndexKey};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op};
use super::run::{Row, Work};
use super::sums::hash;
use super::types::Type;
use crate::{Error, Value};
use lemmadb_core::lemma_row::{compare, copy_row, copy_value};

fn bucket(value: &Value) -> Value {
    let code = match value {
        Value::Text(bytes) => hash(bytes),
        Value::Int(n) => hash(&n.to_le_bytes()),
        _ => return Value::Null,
    };
    Value::Int(i64::from(code))
}

impl Table {
    pub(super) fn computed(&self) -> impl Iterator<Item = &Index> {
        self.indexes.iter().filter(|index| index.key != IndexKey::Direct)
    }

    pub(super) fn trees(&self) -> impl Iterator<Item = (Vec<usize>, bool)> + '_ {
        let mut next = self.columns.len();
        self.indexes.iter().map(move |index| {
            if index.key == IndexKey::Direct {
                return (index.columns.clone(), index.unique);
            }
            next += 1;
            (vec![next - 1], false)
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
                IndexKey::Direct => unreachable!(),
            };
            if !ok {
                return Err(Error::unsupported("these column types in a computed index"));
            }
        }
        Ok(())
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
                IndexKey::Direct => unreachable!(),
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
    /// An equality lookup. A partial key is safe only if this query also requires its predicate.
    pub(super) fn lookup(&self, exps: &[Exp], work: &Work) -> Option<Value> {
        if let IndexKey::Partial(at, op, bound) = self.key {
            let required = Exp::Call(Op::Compare(op), vec![Exp::Column(at), Exp::value(Value::Int(bound))]);
            if !exps.contains(&required) {
                return None;
            }
        }
        let column = Exp::Column(self.columns[0]);
        let key = if self.key == IndexKey::Lower { Exp::Call(Op::Lower, vec![column]) } else { column };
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
            let value = value.eval(&[], work).ok()?;
            Some(if self.key == IndexKey::Hash { bucket(&value) } else { value })
        })
    }
}
