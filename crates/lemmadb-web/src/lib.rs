//! The engine in a web page, so that its figures show what it really does.
//!
//! The page passes numbers in, and gets a number back or reads a longer answer as JSON text from
//! [`text`] and [`length`]. `site/src/lib/engine.ts` is the other side.
//!
//! The names that the page calls are the names of these functions for the linker too. So none may be a name of
//! the C library, such as `read`: on Linux, Rust's own library would call ours in its place.

use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_key::encode_key;
use lemmadb_core::lemma_row::Value;
use std::cell::RefCell;

thread_local! {
    static LOG: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ANSWER: RefCell<String> = const { RefCell::new(String::new()) };
    static DB: RefCell<Db> = RefCell::new(Db::new());
}

/// Where the last answer is in memory
#[unsafe(no_mangle)]
pub extern "C" fn text() -> *const u8 {
    ANSWER.with_borrow(|answer| answer.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn length() -> usize {
    ANSWER.with_borrow(|answer| answer.len())
}

fn account(name: &str, balance: i64) -> Vec<Value> {
    vec![Value::Text(name.as_bytes().to_vec()), Value::Int(balance)]
}

/// Runs a short history of accounts, and answers with the log's bytes and where each commit ends.
#[unsafe(no_mangle)]
pub extern "C" fn accounts() {
    let mut db = Db::new();
    let mut commits = Vec::new();
    let table = db.create_table(2).expect("an empty log takes a table");
    commits.push(("Create the table", db.log().len()));
    let me = db.begin(true);
    db.insert(me, table, account("Ada", 100));
    db.insert(me, table, account("Bo", 0));
    db.commit(me);
    commits.push(("Ada has 100, Bo has 0", db.log().len()));
    for (says, ada, bo) in [("Move 30 from Ada to Bo", 70, 30), ("Move 5 from Bo to Ada", 75, 25)] {
        let me = db.begin(true);
        db.update(me, table, 1, account("Ada", ada));
        db.update(me, table, 2, account("Bo", bo));
        db.commit(me);
        commits.push((says, db.log().len()));
    }
    let ends: Vec<String> =
        commits.iter().map(|(says, end)| format!("{{\"says\":\"{says}\",\"end\":{end}}}")).collect();
    let bytes: Vec<String> = db.log().iter().map(u8::to_string).collect();
    answer(format!("{{\"commits\":[{}],\"bytes\":[{}]}}", ends.join(","), bytes.join(",")));
    LOG.set(db.log().to_vec());
}

/// Recovers from the first `bytes` of that log, as after a crash there, and answers with what is left.
#[unsafe(no_mangle)]
pub extern "C" fn recover(bytes: usize) {
    let (mut db, good) = LOG.with_borrow(|log| Db::recover(&log[..bytes.min(log.len())]));
    let me = db.begin(true);
    let rows: Vec<String> = db.scan(me, 0).unwrap_or_default().iter().map(|(_, row)| account_json(row)).collect();
    answer(format!("{{\"good\":{good},\"rows\":[{}]}}", rows.join(",")));
}

fn account_json(row: &[Value]) -> String {
    match row {
        [Value::Text(name), Value::Int(balance)] => {
            format!("{{\"name\":\"{}\",\"balance\":{balance}}}", String::from_utf8_lossy(name))
        }
        _ => unreachable!("`accounts` writes no other rows"),
    }
}

fn answer(json: String) {
    ANSWER.set(json);
}

// ---- A history that the page makes, call by call, on one table of numbers

#[unsafe(no_mangle)]
pub extern "C" fn fresh() {
    let mut db = Db::new();
    db.create_table(1).expect("an empty log takes a table");
    DB.set(db);
}

#[unsafe(no_mangle)]
pub extern "C" fn begin(repeatable: bool) -> u32 {
    DB.with_borrow_mut(|db| db.begin(repeatable) as u32)
}

/// Adds a row and gives its id, or 0 if the engine refuses.
#[unsafe(no_mangle)]
pub extern "C" fn insert(xid: u32, number: i32) -> u32 {
    match DB.with_borrow_mut(|db| db.insert(xid.into(), 0, vec![Value::Int(number.into())])) {
        Outcome::Row(id) => id as u32,
        _ => 0,
    }
}

/// Whether the engine did it at once. If not, the transaction has to wait, or was rolled back.
#[unsafe(no_mangle)]
pub extern "C" fn update(xid: u32, id: u32, number: i32) -> bool {
    let row = vec![Value::Int(number.into())];
    DB.with_borrow_mut(|db| db.update(xid.into(), 0, id.into(), row)) == Outcome::Done
}

/// What a scan by this transaction shows in the row, or NaN if it doesn't show the row.
#[unsafe(no_mangle)]
pub extern "C" fn read_row(xid: u32, id: u32) -> f64 {
    let rows = DB.with_borrow(|db| db.scan(xid.into(), 0)).unwrap_or_default();
    match rows.iter().find(|row| row.0 == id.into()) {
        Some((_, row)) => match row[0] {
            Value::Int(number) => number as f64,
            _ => f64::NAN,
        },
        None => f64::NAN,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn commit(xid: u32) -> bool {
    DB.with_borrow_mut(|db| db.commit(xid.into())) == Outcome::Done
}

#[unsafe(no_mangle)]
pub extern "C" fn roll_back(xid: u32) -> bool {
    DB.with_borrow_mut(|db| db.abort(xid.into())) == Outcome::Done
}

/// Removes the versions that nobody can see any more, and gives their number.
#[unsafe(no_mangle)]
pub extern "C" fn vacuum() -> usize {
    DB.with_borrow_mut(Db::vacuum)
}

/// How many versions of rows are stored.
#[unsafe(no_mangle)]
pub extern "C" fn stored() -> usize {
    DB.with_borrow(Db::stored)
}

// ---- Index keys

/// Some rows of a name and a number, with the bytes of their keys. `name` counts those of the name alone.
#[unsafe(no_mangle)]
pub extern "C" fn keys() {
    let name = |it: &str| Value::Text(it.as_bytes().to_vec());
    let rows = [
        [name(""), Value::Int(7)],
        [name("a"), Value::Int(-1)],
        [name("a"), Value::Int(2)],
        [name("a"), Value::Null],
        [name("a\0\u{1}"), Value::Int(2)],
        [name("ab"), Value::Int(2)],
        [Value::Null, Value::Int(3)],
    ];
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let key = |row: &[Value]| encode_key(row, &vec![false; row.len()]).expect("one direction for each value");
            let (first, second) = (json(&row[0]), json(&row[1]));
            let (bytes, name) = (key(row), key(&row[..1]).len());
            format!("{{\"row\":[{first},{second}],\"key\":{bytes:?},\"name\":{name}}}")
        })
        .collect();
    answer(format!("[{}]", rows.join(",")));
}

/// Text as the list of its bytes, since a zero is one of them.
fn json(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Flag(flag) => flag.to_string(),
        Value::Int(number) => number.to_string(),
        Value::Text(bytes) => format!("{bytes:?}"),
    }
}
