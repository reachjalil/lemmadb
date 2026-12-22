//! Words to statements, by recursive descent.

use super::ast::{Expr, Statement};
use crate::Error;

/// All statements in a text, each with the byte offset where it starts.
pub fn parse(sql: &str) -> Result<Vec<(usize, Statement)>, Error> {
    let _ = sql;
    todo!()
}

/// One expression, as the catalog keeps a default or a check.
pub fn parse_expr(sql: &str) -> Result<Expr, Error> {
    let _ = sql;
    todo!()
}
