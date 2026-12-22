//! Runs the operators for `postgres_ops.py`: tables and queries on standard input, rows on standard output.
//!
//! A value is `n`, `b0`, `b1`, `i` and a number, or `t` and the text's bytes in hex.
use lemma_exec::{Pred, count_sum, filter, join_eq, min_max, sort_by, top_k};
use lemma_row::{Value, copy_row};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::str::SplitWhitespace;

type Rows = Vec<Vec<Value>>;

fn read(word: &str) -> Value {
    match word.as_bytes()[0] {
        b'n' => Value::Null,
        b'b' => Value::Flag(word == "b1"),
        b'i' => Value::Int(word[1..].parse().unwrap()),
        _ => Value::Text((1..word.len()).step_by(2).map(|i| u8::from_str_radix(&word[i..i + 2], 16).unwrap()).collect()),
    }
}
fn show(v: &Value) -> String {
    match v {
        Value::Null => "n".into(),
        Value::Flag(b) => format!("b{}", u8::from(*b)),
        Value::Int(n) => format!("i{n}"),
        Value::Text(t) => t.iter().fold("t".into(), |s, b| format!("{s}{b:02x}")),
    }
}
fn number(words: &mut SplitWhitespace) -> usize {
    words.next().unwrap().parse().unwrap()
}
fn pred(words: &mut SplitWhitespace) -> Pred {
    match words.next().unwrap() {
        "isnull" => Pred::IsNull(number(words)),
        "cmp" => Pred::Compare(number(words), number(words) as u8, read(words.next().unwrap())),
        "and" => Pred::And(Box::new(pred(words)), Box::new(pred(words))),
        "or" => Pred::Or(Box::new(pred(words)), Box::new(pred(words))),
        _ => Pred::Not(Box::new(pred(words))),
    }
}

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    let mut tables: HashMap<String, Rows> = HashMap::new();
    let mut last = String::new();
    for line in input.lines() {
        let words = &mut line.split_whitespace();
        let what = words.next().unwrap();
        if what == "row" {
            tables.get_mut(&last).unwrap().push(words.map(read).collect());
            continue;
        }
        let name = words.next().unwrap().to_string();
        if what == "table" {
            tables.insert(name.clone(), Vec::new());
            last = name;
            continue;
        }
        let copy = || -> Rows { tables[&name].iter().map(|row| copy_row(row)).collect() };
        let rows = match what {
            "where" => filter(copy(), &pred(words)),
            "order" => sort_by(copy(), number(words), words.next() == Some("desc")),
            "top" => {
                let (column, desc) = (number(words), words.next() == Some("desc"));
                top_k(copy(), column, desc, number(words))
            }
            "join" => {
                let right = &tables[words.next().unwrap()];
                join_eq(&tables[&name], right, number(words), number(words))
            }
            _ => {
                let column = number(words);
                let (count, sum, over) = count_sum(&tables[&name], column);
                let (low, high) = min_max(&tables[&name], column);
                let sum = if over { "over".into() } else { sum.map_or("n".into(), |s| format!("i{s}")) };
                writeln!(out, "i{count}|{sum}|{}|{}", show(&low), show(&high)).unwrap();
                Vec::new()
            }
        };
        for row in &rows {
            writeln!(out, "{}", row.iter().map(show).collect::<Vec<_>>().join("|")).unwrap();
        }
        writeln!(out, ".").unwrap();
    }
}
