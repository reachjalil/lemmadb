//! The engine in a web page, so that a reader can cut its log and see what recovery gives.
//!
//! The page passes numbers in, and reads answers as JSON text from [`text`] and [`length`].
//! `site/src/scripts/engine.ts` is the other side.

use lemmadb_core::lemma_core::Db;
use lemmadb_core::lemma_row::Value;
use std::cell::RefCell;

thread_local! {
    static LOG: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ANSWER: RefCell<String> = const { RefCell::new(String::new()) };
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
