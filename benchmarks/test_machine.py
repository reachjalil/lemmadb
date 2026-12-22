"""What counts as a line of code, in Rust and in AnTT."""
import tempfile
import unittest
from pathlib import Path

from machine import code_lines

RUST = """//! What this file is for
use std::fs::{
    self, File,
};
pub(crate) mod parts;

/* A longer
   comment */
/// What it does
fn open() -> &'static str { // code with a comment behind it
    "/* no comment"
}

#[cfg(test)]
mod tests {
    fn test() {}
}
"""

ANTT = """from std.List use List,
    append
pub mod Sorting
use Engine as E

-- What it says
from_bytes : List ℕ → Row
from_bytes bytes = row
mod _ {A : Type 0} where
  first : A
"""


class Lines(unittest.TestCase):
    def count(self, name, text):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder, name)
            file.write_text(text)
            return code_lines([file])

    def test_only_code_counts(self):
        self.assertEqual(self.count("lib.rs", RUST), 3)
        self.assertEqual(self.count("Lib.antt", ANTT), 4)
        self.assertEqual(self.count("tests.rs", RUST), 0)


if __name__ == "__main__":
    unittest.main()
