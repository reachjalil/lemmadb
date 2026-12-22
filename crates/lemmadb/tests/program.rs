//! Runs the `lemmadb` program as a person would.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::{collections::BTreeMap, fs};

/// A folder for one test, which isn't there yet
fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&path);
    path
}

fn program(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lemmadb"));
    command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

/// What the program prints, what it complains about, and its status
fn run(args: &[&str], input: &str) -> (String, String, i32) {
    let mut child = program(args).spawn().unwrap();
    // The program may end before it has read everything.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr), output.status.code().unwrap())
}

#[test]
fn a_database_outlives_the_program() {
    let folder = folder("outlives");
    let folder = folder.to_str().unwrap();
    let (out, complaint, status) = run(&[folder, "-c", "CREATE TABLE t (id int); INSERT INTO t VALUES (1), (20)"], "");
    assert_eq!((out.as_str(), status), ("CREATE TABLE\nINSERT 0 2\n", 0));
    assert!(complaint.contains("research preview"), "{complaint}");
    // It says so once.
    let (out, complaint, status) = run(&[folder, "-c", "SELECT id FROM t ORDER BY id"], "");
    assert_eq!((out.as_str(), complaint.as_str(), status), (" id \n----\n  1\n 20\n(2 rows)\n\n", "", 0));
}

#[test]
fn a_file_runs_up_to_its_first_error() {
    let folder = folder("file");
    let folder = folder.to_str().unwrap();
    let file = "-- a file\nCREATE TABLE t (id int);\n\nINSERT INTO t\n  VALUES (1);\nSELECT nothing\nFROM t;\nINSERT INTO t VALUES (2);\n";
    let (out, complaint, status) = run(&[folder], file);
    assert_eq!((out.as_str(), status), ("CREATE TABLE\nINSERT 0 1\n", 1));
    let expected = "ERROR:  column \"nothing\" does not exist\nLINE 1: SELECT nothing\n               ^\n";
    assert!(complaint.ends_with(expected), "{complaint}");
    // The last statement may leave out its semicolon, and `\q` ends the file.
    let (out, _, status) = run(&[folder], "SELECT count(*) FROM t");
    assert_eq!((out.as_str(), status), (" count \n-------\n     1\n(1 row)\n\n", 0));
    assert_eq!(run(&[folder], "\\q\nSELECT nothing;\n").2, 0);
    assert_eq!(run(&[folder], "\\nothing\n"), ("".into(), "invalid command \\nothing\nTry \\? for help.\n".into(), 1));
}

#[test]
fn an_open_transaction_ends_with_the_program() {
    let folder = folder("open");
    let folder = folder.to_str().unwrap();
    assert_eq!(run(&[folder], "CREATE TABLE t (id int); BEGIN; INSERT INTO t VALUES (1);").2, 0);
    let (out, _, _) = run(&[folder, "-c", "SELECT count(*) FROM t"], "");
    assert_eq!(out, " count \n-------\n     0\n(1 row)\n\n");
}

#[test]
fn tables_are_listed_and_described() {
    let folder = folder("described");
    let folder = folder.to_str().unwrap();
    let (_, complaint, status) = run(&[folder], "\\d\n");
    assert!(status == 1 && complaint.ends_with("Did not find any tables.\n"), "{complaint}");
    let make = "CREATE TABLE b (id int PRIMARY KEY); CREATE TABLE \"A b\" (n text); CREATE INDEX b_i ON b (id);";
    assert_eq!(run(&[folder], make).2, 0);
    let list = "List of tables\n Name \n------\n A b\n b\n(2 rows)\n\n";
    for command in ["\\d\n", "\\dt\n"] {
        assert_eq!(run(&[folder], command), (list.into(), "".into(), 0));
    }
    let (b, _, _) = run(&[folder], "\\d B;\n");
    assert!(b.contains("Table \"b\"\n") && b.contains(" id     | integer | not null | \n"), "{b}");
    assert!(b.ends_with("Indexes:\n    \"b_pkey\" PRIMARY KEY, btree (id)\n    \"b_i\" btree (id)\n\n"), "{b}");
    assert!(run(&[folder], "\\d \"A b\"\n").0.contains(" n      | text |"));
    assert_eq!(run(&[folder], "\\d c\n"), ("".into(), "Did not find any table named \"c\".\n".into(), 1));
}

/// Each file in a folder, with what is in it
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let paths = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    paths.map(|path| (path.clone(), fs::read(path).unwrap())).collect()
}

#[test]
fn a_damaged_log_is_reported() {
    let path = folder("damaged");
    let folder = path.to_str().unwrap();
    run(&[folder, "-c", "CREATE TABLE t (id int); INSERT INTO t VALUES (1)"], "");
    let good = fs::read(path.join("log")).unwrap().len();
    fs::OpenOptions::new().append(true).open(path.join("log")).unwrap().write_all(b"half a commit").unwrap();
    // Looking at the log changes nothing.
    let before = files(&path);
    let (out, _, status) = run(&["inspect", folder], "");
    assert_eq!(files(&path), before);
    assert_eq!(status, 0);
    assert!(out.lines().last().unwrap().contains(&format!("byte {good} of {}", good + 13)), "{out}");
    // Opening it cuts the rest off, says so and keeps it.
    let (out, complaint, _) = run(&[folder, "-c", "SELECT id FROM t"], "");
    assert_eq!(out, " id \n----\n  1\n(1 row)\n\n");
    assert!(complaint.starts_with("WARNING:  13 bytes at the end of the log"), "{complaint}");
    assert_eq!(fs::read(path.join("log.cut-1")).unwrap(), b"half a commit");
}

/// What `inspect` says that each commit did.
#[test]
fn the_log_can_be_read() {
    let folder = folder("inspected");
    let folder = folder.to_str().unwrap();
    let did = || -> Vec<String> {
        let (out, complaint, status) = run(&["inspect", folder], "");
        assert_eq!((complaint.as_str(), status), ("", 0));
        // Without the line of titles and the one that says where the log ends
        let commits = out.lines().filter(|line| line.trim_start().starts_with(|first: char| first.is_ascii_digit()));
        commits.map(|line| line[34..].to_string()).collect()
    };
    run(&[folder, "-c", "SELECT 1"], "");
    let before = did().len();
    let sql = "CREATE TABLE t (id int PRIMARY KEY); INSERT INTO t VALUES (1), (2), (3); DELETE FROM t WHERE id > 1;
        BEGIN; CREATE TABLE \"\x1b[2J\" (n int); INSERT INTO t VALUES (4); COMMIT; DROP TABLE t";
    assert_eq!(run(&[folder], sql).2, 0);
    assert_eq!(
        did()[before..].join("\n"),
        "add a table with room for 1 column\n\
         add a unique index on columns [0] of t\n\
         CREATE TABLE t (id integer NOT NULL, CONSTRAINT t_pkey PRIMARY KEY (id))\n\
         write 3 rows of t\n\
         remove 2 rows of t\n\
         add a table with room for 1 column\n\
         CREATE TABLE \"\\x1B[2J\" (n integer); write 1 row of t\n\
         drop table t"
    );
}

#[test]
fn wrong_arguments_are_refused() {
    assert_eq!(run(&["--version"], "").0, concat!("lemmadb ", env!("CARGO_PKG_VERSION"), "\n"));
    assert!(run(&[], "").0.contains("lemmadb FOLDER -c SQL"));
    assert!(run(&["serve", "--help"], "").0.contains("There is no shutdown procedure."));
    assert_eq!(run(&["--nothing"], "").2, 2);
    let nowhere = folder("nowhere");
    let (_, complaint, status) = run(&["inspect", nowhere.to_str().unwrap()], "");
    assert!(status == 1 && complaint.contains("No such file or directory"), "{complaint}");
}

#[test]
fn a_server_is_for_this_machine_only() {
    let path = folder("public");
    for address in ["0.0.0.0:0", "[::]:0", "192.0.2.1:5432"] {
        let (_, complaint, status) = run(&["serve", path.to_str().unwrap(), "--listen", address], "");
        assert_eq!(status, 1);
        assert!(complaint.contains("no passwords and no TLS"), "{complaint}");
    }
    // It didn't even make the folder.
    assert!(!path.exists());
}

/// A server for this folder, and the address where it listens
fn serve(folder: &str) -> (Child, String) {
    let mut child = program(&["serve", folder, "--listen", "127.0.0.1:0"]).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let address = line.split_whitespace().find(|word| word.starts_with("127.0.0.1:")).unwrap();
    (child, address.trim_end_matches('.').to_string())
}

/// Says hello, runs one query and returns when it is done.
fn query(address: &str, sql: &str) {
    let mut stream = TcpStream::connect(address).unwrap();
    let hello = b"\0\x03\0\0user\0me\0\0";
    stream.write_all(&[&(hello.len() as u32 + 4).to_be_bytes(), &hello[..]].concat()).unwrap();
    stream.write_all(&[b"Q", &(sql.len() as u32 + 5).to_be_bytes()[..], sql.as_bytes(), b"\0"].concat()).unwrap();
    // Two times ready: after the hello, and after the query
    let mut left = 2;
    while left > 0 {
        let mut head = [0; 5];
        stream.read_exact(&mut head).unwrap();
        let mut body = vec![0; u32::from_be_bytes(head[1..].try_into().unwrap()) as usize - 4];
        stream.read_exact(&mut body).unwrap();
        assert_ne!(head[0], b'E', "{}", String::from_utf8_lossy(&body));
        left -= (head[0] == b'Z') as usize;
    }
}

#[test]
fn a_killed_server_has_kept_what_it_answered() {
    let path = folder("killed");
    let folder = path.to_str().unwrap();
    for round in 0..3 {
        let (mut child, address) = serve(folder);
        if round == 0 {
            query(&address, "CREATE TABLE t (id int)");
            let (_, complaint, status) = run(&[folder, "-c", "SELECT 1"], "");
            assert!(status == 1 && complaint.contains("is already open"), "{complaint}");
        }
        query(&address, "INSERT INTO t VALUES (1)");
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let (out, complaint, _) = run(&[folder, "-c", "SELECT count(*) FROM t"], "");
    assert_eq!((out.as_str(), complaint.as_str()), (" count \n-------\n     3\n(1 row)\n\n", ""));
}
