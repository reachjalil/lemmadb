//! The whole database in a web page, with two sessions. It runs at <https://lemmadb.com/play>.
//!
//! The page puts text in [`input`], calls [`run`], and reads the answer as JSON from [`text`]
//! and [`length`]. `site/src/lib/play.ts` is the other side. As in `lemmadb-web`, no name may be one of the C
//! library's.

use lemmadb::log::Memory;
use lemmadb::sql::Status;
use lemmadb::{Answer, Connection, Database, Error};
use lemmadb_core::lemma_wal;
use std::cell::RefCell;

struct Page {
    db: Database,
    sessions: [Connection; 2],
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::new(open(Vec::new()));
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ANSWER: RefCell<String> = const { RefCell::new(String::new()) };
}

fn open(log: Vec<u8>) -> Page {
    let db = Database::on(Memory(log)).expect("a log in memory can be read");
    Page { sessions: [db.connect(), db.connect()], db }
}

/// Makes room for this many bytes of text, and says where.
#[unsafe(no_mangle)]
pub extern "C" fn input(bytes: usize) -> *mut u8 {
    INPUT.with_borrow_mut(|input| {
        *input = vec![0; bytes];
        input.as_mut_ptr()
    })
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

/// Runs the SQL in the input in one of the two sessions. `now` is the time in milliseconds since 1970.
#[unsafe(no_mangle)]
pub extern "C" fn run(session: usize, now: f64) {
    #[cfg(target_os = "unknown")]
    lemmadb::sql::set_clock((now * 1000.0) as i64);
    #[cfg(not(target_os = "unknown"))]
    let _ = now;
    let sql = String::from_utf8(INPUT.take()).expect("a page's text is UTF-8");
    PAGE.with_borrow_mut(|page| {
        let session = &mut page.sessions[session];
        let mut answers = Vec::new();
        let error = session.run_each(&sql, &mut |it| answers.push(answer(&it))).err();
        let status = match session.status() {
            Status::Idle => "idle",
            Status::Open => "open",
            Status::Failed => "failed",
        };
        say(format!(
            "{{\"status\":\"{status}\",\"answers\":[{}],\"error\":{}}}",
            answers.join(","),
            error.as_ref().map_or("null".into(), problem)
        ));
    });
}

/// Kills the program. Only the first bytes of the log are left, and a new program starts from them.
#[unsafe(no_mangle)]
pub extern "C" fn crash(bytes: usize) {
    PAGE.with_borrow_mut(|page| {
        let mut log = page.db.log_bytes().unwrap_or_default();
        log.truncate(bytes);
        *page = open(log);
        let found = page.db.recovered();
        say(format!("{{\"good\":{},\"cut\":{}}}", found.good, found.cut));
    });
}

/// Answers with the place in the log where each commit ends.
#[unsafe(no_mangle)]
pub extern "C" fn commits() {
    let log = PAGE.with_borrow(|page| page.db.log_bytes()).unwrap_or_default();
    let (commits, _) = lemma_wal::recover(&log);
    let mut end = 0;
    let ends = commits.iter().map(|commit| {
        end += HEADER + commit.len();
        end.to_string()
    });
    say(format!("[{}]", ends.collect::<Vec<_>>().join(",")));
}

/// The bytes that the log puts before each commit
const HEADER: usize = 20;

fn say(json: String) {
    ANSWER.set(json);
}

fn answer(it: &Answer) -> String {
    let columns = it.columns.as_ref().map(|columns| {
        let named = columns.iter().map(|c| format!("[{},{}]", quoted(&c.name), quoted(&c.kind.to_string())));
        named.collect::<Vec<_>>().join(",")
    });
    let rows = (0..it.rows.len()).map(|row| {
        let cells = (0..it.rows[row].len()).map(|column| it.text(row, column).map_or("null".into(), |it| quoted(&it)));
        format!("[{}]", cells.collect::<Vec<_>>().join(","))
    });
    format!(
        "{{\"tag\":{},\"columns\":{},\"rows\":[{}],\"notices\":[{}]}}",
        quoted(&it.tag),
        columns.map_or("null".into(), |columns| format!("[{columns}]")),
        rows.collect::<Vec<_>>().join(","),
        it.notices.iter().map(problem).collect::<Vec<_>>().join(",")
    )
}

fn problem(it: &Error) -> String {
    let maybe = |text: &Option<String>| text.as_deref().map_or("null".into(), quoted);
    format!(
        "{{\"severity\":\"{}\",\"code\":\"{}\",\"message\":{},\"detail\":{},\"hint\":{},\"at\":{}}}",
        it.severity(),
        it.code,
        quoted(&it.message),
        maybe(&it.detail),
        maybe(&it.hint),
        it.at.map_or("null".into(), |at| at.to_string())
    )
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}
