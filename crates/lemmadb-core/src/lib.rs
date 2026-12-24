//! The LemmaDB engine: rows, index keys, snapshots, locks, indexes, a log and queries.
//!
//! It is a state machine in memory. Calls go in, and [`lemma_core::Db::log`] gives the bytes
//! that a host has to store before it tells anyone that a transaction committed. The engine
//! opens no file, starts no thread and reads no clock, so the same code runs under a program
//! of its own, inside another server, or in a test that cuts the log at every byte.
//!
//! Every module here is generated from the Rattle source in `engine/`, where the functions
//! have contracts. `cargo` compiles the same statements without the contracts. So what you
//! run is tested, and not proved: see `proofs/README.md` for what each word covers.

// The generated modules keep the statements of their source, which follows Rattle's style.
#![allow(clippy::all, dead_code, unused_labels, unused_variables)]

pub mod lemma_core;
pub mod lemma_exec;
pub mod lemma_file;
pub mod lemma_index;
pub mod lemma_key;
pub mod lemma_lock;
pub mod lemma_mvcc;
pub mod lemma_row;
pub mod lemma_wal;
