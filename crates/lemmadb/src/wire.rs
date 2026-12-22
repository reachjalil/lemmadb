//! PostgreSQL's protocol, version 3, so that `psql` and ordinary drivers can connect.
//! <https://www.postgresql.org/docs/18/protocol.html>
//!
//! There are no passwords and no TLS yet, so a server listens on this machine only.

use crate::Database;
use std::io;
use std::net::TcpListener;

/// Serves each connection on a thread of its own, until the listener fails.
pub fn serve(db: &Database, listener: TcpListener) -> io::Result<()> {
    let _ = (db, listener);
    todo!()
}
