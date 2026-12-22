//! A statement as SQL again. Reading the text gives the same statement, apart from the offsets.

use super::ast::{Expr, Statement};
use std::fmt;

impl fmt::Display for Statement {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let _ = out;
        todo!()
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let _ = out;
        todo!()
    }
}
