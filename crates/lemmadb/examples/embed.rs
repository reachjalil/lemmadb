//! LemmaDB inside a program, without a server. Run it twice, and the first visit is still there.
//!
//! `cargo run --example embed`

use lemmadb::{Database, Error};

fn main() -> Result<(), Error> {
    // `Database::memory()` is the same without a disk.
    let db = Database::open("target/embed")?;
    let mut me = db.connect();
    me.run("CREATE TABLE IF NOT EXISTS visit (id serial PRIMARY KEY, at timestamptz DEFAULT now())")?;
    // This returns once the row is on the disk.
    me.run("INSERT INTO visit DEFAULT VALUES")?;
    let visits = &me.run("SELECT id, at FROM visit ORDER BY id")?[0];
    for row in 0..visits.rows.len() {
        println!("visit {} at {}", visits.text(row, 0).unwrap(), visits.text(row, 1).unwrap());
    }
    Ok(())
}
