// Built into a debug copy of lemma_core by engine/tools/agree.py, so it can print private state.
//
// Each line is a call, its answer and the database after it, split by tabs.

use super::*;
use lemma_exec::Pred;
use rowlock::RowMode::{KeyShare, NoKeyUpdate, Share, Update};

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
}

fn value(random: &mut Random) -> Value {
    match random.below(8) {
        0 => Value::Null,
        1 => Value::Flag(random.below(2) == 1),
        2 => Value::Int(i64::MIN),
        3 => Value::Int(-1),
        4 | 5 => Value::Int(random.below(3) as i64),
        6 => Value::Text(vec![]),
        _ => Value::Text(vec![random.below(2) as u8 * 97, 98]),
    }
}

fn row(random: &mut Random, columns: usize) -> Vec<Value> {
    (0..columns).map(|_| value(random)).collect()
}

fn condition(random: &mut Random, columns: usize, depth: u64) -> Pred {
    let column = random.below(columns as u64) as usize;
    match random.below(if depth == 0 { 4 } else { 8 }) {
        0 => Pred::IsNull(column),
        1 => Pred::Compare(column, random.below(6) as u8, value(random)),
        2 | 3 => Pred::Compare(column, 0, value(random)),
        4 => Pred::Or(Box::new(condition(random, columns, depth - 1)), Box::new(condition(random, columns, 0))),
        5 => Pred::Not(Box::new(condition(random, columns, depth - 1))),
        _ => Pred::And(Box::new(condition(random, columns, depth - 1)), Box::new(condition(random, columns, 0))),
    }
}

pub fn run(seed: u64, steps: usize) {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut db = Db::new();
    let mut open: Vec<u64> = Vec::new();
    let mut marks: Vec<(u64, u64)> = Vec::new();
    let mut drafts: Vec<Draft> = Vec::new();
    // Half of the histories fight over two rows of one table.
    let hot = seed % 2 == 0;
    println!("start\t\t{db:?}");
    for step in 0..steps {
        let tables = db.tables.len();
        let beyond = u64::from(tables == 0 || random.below(20) == 0);
        let table = random.below(tables as u64 + beyond) as usize;
        let columns = if table < tables { db.tables[table].columns } else { 1 };
        let xid = if open.is_empty() || random.below(25) == 0 { random.below(9) }
            else { open[random.below(open.len() as u64) as usize] };
        let id = if hot { 1 + random.below(2) } else { random.below(5) };
        if !drafts.is_empty() && random.below(3) == 0 {
            let at = random.below(drafts.len() as u64) as usize;
            let before = format!("{:?}", drafts[at]);
            if drafts[at].stage == Stage::Full || random.below(8) == 0 {
                let answer = db.finish_index(drafts.swap_remove(at));
                println!("finish_index {before}\t{answer:?}\t{db:?}");
            } else {
                let count = random.below(4) as usize;
                let answer = db.grow_index(&mut drafts[at], count);
                println!("grow_index {count} {before}\t({:?}, {answer:?})\t", drafts[at]);
            }
            continue;
        }
        // A table, two committed rows, and then three transactions that change them.
        let choice = match step {
            0 => 0,
            // The others begin with an index, before any writer can be in its way.
            1 if !hot => 1,
            5 if seed % 4 == 0 => 1,
            1 | 5 | 6 | 7 if hot => 3,
            2 | 3 if hot => 10,
            4 if hot => 31,
            // Cleaning up, or cutting the log
            _ if random.below(7) == 0 => 37 + random.below(4).min(2),
            _ if hot && open.len() < 3 && random.below(2) == 0 => 3,
            _ if hot && random.below(4) == 0 => 45,
            _ if hot && random.below(4) > 0 => 16 + random.below(9),
            _ if hot && random.below(3) > 0 => 40 + random.below(5),
            _ => random.below(48),
        };
        if choice == 0 && tables < if hot { 1 } else { 2 } {
            let columns = 1 + random.below(2) as usize;
            let answer = db.create_table(columns);
            println!("create_table {columns}\t{answer:?}\t{db:?}");
        } else if choice <= 2 {
            let beyond = u64::from(random.below(9) == 0);
            let mut names = vec![random.below(columns as u64 + beyond) as usize];
            if random.below(3) == 0 { names.push(random.below(columns as u64) as usize); }
            if random.below(12) == 0 { names.clear(); }
            let unique = random.below(2) == 0;
            if step > 1 && random.below(3) > 0 {
                // Mostly for a transaction that has just begun
                let xid = if random.below(5) == 0 { xid } else {
                    open.push(db.begin(false));
                    println!("begin false\t{}\t{db:?}", open[open.len() - 1]);
                    open[open.len() - 1]
                };
                let call = format!("start_index {xid} {table} {names:?} {unique}");
                let answer = db.start_index(xid, table, names, unique);
                println!("{call}\t{answer:?}\t{db:?}");
                drafts.extend(answer.ok());
                continue;
            }
            let call = format!("create_index {table} {names:?} {unique}");
            let answer = db.create_index(table, names, unique);
            println!("{call}\t{answer:?}\t{db:?}");
        } else if choice <= 6 && open.len() < 3 || open.is_empty() {
            let repeatable = random.below(2) == 0;
            let xid = db.begin(repeatable);
            open.push(xid);
            println!("begin {repeatable}\t{xid:?}\t{db:?}");
        } else if choice <= 15 {
            let width = if random.below(30) == 0 { 3 } else { columns };
            let row = row(&mut random, width);
            let call = format!("insert {xid} {table} {row:?}");
            let answer = db.insert(xid, table, row);
            println!("{call}\t{answer:?}\t{db:?}");
        } else if choice <= 21 {
            let row = row(&mut random, columns);
            let call = format!("update {xid} {table} {id} {row:?}");
            let answer = db.update(xid, table, id, row);
            println!("{call}\t{answer:?}\t{db:?}");
        } else if choice <= 24 {
            let answer = db.delete(xid, table, id);
            println!("delete {xid} {table} {id}\t{answer:?}\t{db:?}");
        } else if choice <= 27 {
            println!("scan {xid} {table}\t{:?}\t", db.scan(xid, table));
            println!("get {xid} {table} {id}\t{:?}\t", db.get(xid, table, id));
            let pred = if random.below(2) == 0 { Pred::Not(Box::new(Pred::IsNull(2))) } else { condition(&mut random, columns, 2) };
            let (column, desc, limit) = (random.below(columns as u64) as usize, random.below(4) == 0, random.below(4) as usize);
            let rows = plan::query(&db, xid, table, &pred, column, desc, limit);
            println!("query {xid} {table} {pred:?} {column} {desc} {limit}\t{rows:?}\t");
            let (_, reads) = plan::query_counted(&db, xid, table, &pred, column, desc, limit);
            println!("reads {xid} {table} {pred:?} {column} {desc} {limit}\t{reads:?}\t");
            let early = plan::stops_early(&db, xid, table, &pred, column, desc, limit);
            println!("stops_early {xid} {table} {pred:?} {column} {desc} {limit}\t{early:?}\t");
            let first = plan::early(&db, xid, table, &pred, column, desc, limit);
            println!("early {xid} {table} {pred:?} {column} {desc} {limit}\t{first:?}\t");
            println!("index_used {table} {pred:?}\t{:?}\t", plan::uses_index(&db, table, &pred));
            println!("matching_rows {xid} {table} {pred:?}\t{:?}\t", plan::matching(&db, xid, table, &pred));
            println!("matching_lent {xid} {table} {pred:?}\t{:?}\t", plan::matching_lent(&db, xid, table, &pred));
            let (from, most) = (random.below(4), random.below(5) as usize);
            println!("part {xid} {table} {pred:?} {from} {most}\t{:?}\t", plan::part(&db, xid, table, &pred, from, most));
            println!("part_lent {xid} {table} {pred:?} {from} {most}\t{:?}\t", plan::part_lent(&db, xid, table, &pred, from, most));
        } else if choice == 28 {
            let on = random.below(3) > 0;
            let answer = db.hold(xid, on);
            println!("hold {xid} {on}\t{answer:?}\t{db:?}");
        } else if choice >= 45 {
            let mode = [KeyShare, Share, NoKeyUpdate, Update][random.below(4) as usize];
            let wait = random.below(4) > 0;
            let answer = db.lock(xid, table, id, mode, wait);
            println!("lock {xid} {table} {id} {mode:?} {wait}\t{answer:?}\t{db:?}");
        } else if choice >= 43 {
            let answer = db.mark(xid);
            marks.extend(answer.map(|mark| (xid, mark)));
            println!("mark {xid}\t{answer:?}\t{db:?}");
        } else if choice >= 40 {
            // Mostly a mark that was made, which can be gone by now.
            let made: Vec<(u64, u64)> = marks.iter().filter(|it| open.contains(&it.0)).copied().collect();
            let at = random.below(made.len() as u64 + 1) as usize;
            let (xid, mark) = if at < made.len() { made[at] } else { (xid, random.below(4)) };
            let answer = db.undo_to(xid, mark);
            println!("undo_to {xid} {mark}\t{answer:?}\t{db:?}");
        } else if choice <= 30 {
            let indexes = if table < tables { db.tables[table].indexes.len() as u64 } else { 0 };
            let index = random.below(indexes + 1) as usize;
            let width = if table < tables && index < db.tables[table].indexes.len() {
                db.tables[table].indexes[index].columns.len()
            } else {
                1
            };
            let key = row(&mut random, width);
            println!("index_scan {xid} {table} {index} {key:?}\t{:?}\t", db.index_scan(xid, table, index, &key));
        } else if choice <= 35 {
            open.retain(|it| *it != xid);
            let answer = db.commit(xid);
            println!("commit {xid}\t{answer:?}\t{db:?}");
        } else if choice == 36 {
            open.retain(|it| *it != xid);
            let answer = db.abort(xid);
            println!("abort {xid}\t{answer:?}\t{db:?}");
        } else if choice == 37 && random.below(3) > 0 {
            // Mostly on a table that has an index
            let indexed = db.tables.iter().position(|it| !it.indexes.is_empty());
            let table = if random.below(4) > 0 { indexed.unwrap_or(table) } else { table };
            let answer = db.drop_last_index(table);
            println!("drop_last_index {table}\t{answer:?}\t{db:?}");
        } else if choice == 37 {
            println!("stored\t{:?}\t", db.stored());
            println!("table_count\t{:?}\t", db.tables());
            println!("table_has_unique {table}\t{:?}\t", db.has_unique(table));
            let (old, new) = (row(&mut random, columns), row(&mut random, columns));
            println!("table_moves_key {table} {old:?} {new:?}\t{:?}\t", db.moves_key(table, &old, &new));
            println!("rows_stored {table}\t{:?}\t", db.rows_stored(table));
            for index in 0..2 {
                println!("entries_in {table} {index}\t{:?}\t", db.entries_in(table, index));
            }
        } else if choice == 38 && step % 3 == 0 {
            let mut log = db.log.clone();
            let lost = random.below(log.len() as u64 / 2 + 1) as usize;
            log.truncate(log.len() - lost);
            if !log.is_empty() && random.below(3) == 0 {
                let at = random.below(log.len() as u64) as usize;
                log[at] ^= 1 << random.below(8);
            }
            let (back, good) = Db::recover(&log);
            println!("recover {log:?}\t({back:?}, {good})\t");
            if random.below(2) == 0 {
                println!("start\t\t{back:?}");
                db = back;
                open.clear();
                drafts.clear();
            }
        } else {
            match random.below(8) {
                0 => {
                    let answer = db.vacuum();
                    println!("vacuum\t{answer:?}\t{db:?}");
                }
                1 => {
                    let answer = db.drop_empty(table);
                    println!("drop_empty {table}\t{answer:?}\t{db:?}");
                }
                2 => println!("oldest\t{:?}\t", db.oldest()),
                6 => {
                    // Mostly as after storing the log, and else as after a file that was written anew
                    let frames = if random.below(3) > 0 { db.frames() } else { random.below(9) };
                    db.cut_log(frames);
                    println!("cut_log {frames}\t\t{db:?}");
                }
                7 => println!("frame_count\t{:?}\t", db.frames()),
                _ => {
                    let ids: Vec<u64> = (0..random.below(5)).map(|_| random.below(6)).collect();
                    let answer = db.vacuum_rows(table, &ids);
                    println!("vacuum_rows {table} {ids:?}\t{answer:?}\t{db:?}");
                }
            }
        }
    }
}
