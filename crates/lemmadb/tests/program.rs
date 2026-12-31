//! Runs the `lemmadb` program as a person would.

use lemmadb::Database;
use lemmadb::log::inside;
use lemmadb_core::lemma_wal;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use std::{collections::BTreeMap, fs, io, thread};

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
fn run(args: &[&str], input: impl AsRef<[u8]>) -> (String, String, i32) {
    let mut child = program(args).spawn().unwrap();
    // The program may end before it has read everything.
    let _ = child.stdin.take().unwrap().write_all(input.as_ref());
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

/// The rules of time zones stand in files of the system, and small containers don't have them.
#[test]
fn a_time_zone_without_its_file_is_an_error() {
    let ask = |sql: &str| {
        let folder = folder("no-zones");
        let output = program(&[folder.to_str().unwrap(), "-c", sql]).env("TZDIR", "/no/zones").output().unwrap();
        (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
    };
    let (out, complaint) = ask("SET TIME ZONE 'Europe/Oslo'; SHOW TIME ZONE");
    let expected = "ERROR:  invalid value for parameter \"TimeZone\": \"Europe/Oslo\"\n\
        HINT:  LemmaDB reads the rules of time zones from /no/zones, and there is no such folder. Install tzdata, or \
        name another folder in TZDIR.\n";
    assert_eq!(out, "");
    assert!(complaint.ends_with(expected), "{complaint}");
    // These need no file.
    let (out, _) = ask("SET TIME ZONE 'GMT'; SET TIME ZONE '-3'; SELECT '2024-07-01 12:00:00 EST'::timestamptz AS at");
    assert!(out.contains("\n 2024-07-01 14:00:00-03\n"), "{out}");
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
    // Nobody types here, so this is no command.
    assert_eq!(run(&[folder], "exit\n").2, 1);
    let (out, complaint, status) = run(&[folder], b"DELETE FROM t;\nSELECT 'gr\xfcn';\nDROP TABLE t;\n");
    assert_eq!((out.as_str(), status), ("DELETE 1\n", 1));
    assert_eq!(complaint, "ERROR:  invalid byte sequence for encoding \"UTF8\": 0xfc\n");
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
    // The head of the file has 20 bytes.
    let end = 20 + Database::open(&path).unwrap().recovered().good;
    let mut log = fs::OpenOptions::new().write(true).open(path.join("log")).unwrap();
    log.seek(SeekFrom::Start(end)).unwrap();
    log.write_all(b"half a commit").unwrap();
    let size = log.metadata().unwrap().len();
    // Looking at the log changes nothing.
    let before = files(&path);
    let (out, _, status) = run(&["inspect", folder], "");
    assert_eq!(files(&path), before);
    assert_eq!(status, 0);
    let last =
        format!("The commits end at byte {end} of {size}. The 13 bytes behind that don't begin with a whole one.");
    assert_eq!(out.lines().last(), Some(&last[..]));
    // Opening it cuts the rest off, says so and keeps it.
    let (out, complaint, _) = run(&[folder, "-c", "SELECT id FROM t"], "");
    assert_eq!(out, " id \n----\n  1\n(1 row)\n\n");
    assert!(complaint.starts_with("WARNING:  13 bytes at the end of the log were no whole commit"), "{complaint}");
    assert!(complaint.contains(&format!("{folder}/log.cut-1 keeps them.")), "{complaint}");
    assert_eq!(fs::read(path.join("log.cut-1")).unwrap(), b"half a commit");
    // No crash leaves whole commits behind a hole.
    run(&[folder, "-c", "INSERT INTO t VALUES (2); INSERT INTO t VALUES (3); INSERT INTO t VALUES (4)"], "");
    log.seek(SeekFrom::Start(end)).unwrap();
    log.write_all(b"?").unwrap();
    let (out, complaint, _) = run(&[folder, "-c", "SELECT id FROM t"], "");
    assert_eq!(out, " id \n----\n  1\n(1 row)\n\n");
    assert!(complaint.contains("begin with damage. 2 whole commits stand behind it"), "{complaint}");
    assert!(complaint.contains(&format!("{folder}/log.cut-2 keeps them.")), "{complaint}");
    // Nobody shall take a good backup for a bad one.
    assert!(complaint.contains("copied while the database was in use, it can look like this and still be good"));
}

/// Somebody who goes back to an older version still has what the newer one has written.
#[test]
fn a_log_of_a_newer_version_stays_as_it_is() {
    let path = folder("newer");
    let folder = path.to_str().unwrap();
    run(&[folder, "-c", "CREATE TABLE t (id int); INSERT INTO t VALUES (1)"], "");
    let mut file = fs::read(path.join("log")).unwrap();
    let (head, log) = inside(&file).unwrap();
    let (number, end) = (lemma_wal::recover(log).0.len() as u64 + 1, head.size + log.len());
    file.truncate(end);
    // No version so far has a commit that does what 9 stands for. The 1 is the end mark.
    assert!(lemma_wal::append_frame(&mut file, number, &[9]));
    file.push(1);
    fs::write(path.join("log"), file).unwrap();
    let before = files(&path);
    let (out, complaint, status) = run(&[folder, "-c", "SELECT id FROM t"], "");
    assert_eq!((out.as_str(), status), ("", 1));
    assert!(complaint.contains("this version of LemmaDB can't use") && complaint.contains("wasn't changed"));
    let (out, _, status) = run(&["inspect", folder], "");
    assert!(status == 0 && out.contains(&format!("end at byte {end} of {}. The one behind that is whole", end + 22)));
    assert_eq!(files(&path), before);
}

/// `inspect` says the same as whoever opens the folder, and neither of them changes the file.
#[test]
fn a_log_that_cannot_be_read_is_named() {
    let path = folder("unreadable");
    let folder = path.to_str().unwrap();
    run(&[folder, "-c", "CREATE TABLE t (id int); INSERT INTO t VALUES (1); VACUUM"], "");
    let good = fs::read(path.join("log")).unwrap();
    let mut damaged = good.clone();
    damaged[12] ^= 1;
    let newer = [b"LemmaDB2", &good[8..]].concat();
    // Its checksum is right, and no file can be as long as it says.
    let mut crafted = [&good[..8], &[255; 8]].concat();
    crafted.extend(lemma_wal::crc32c(&crafted).to_be_bytes());
    crafted.extend(&good[20..]);
    let cases: [(&[u8], &str); 6] = [
        (b"", "this file is empty, so its log is lost or was never written"),
        (&damaged, "the first 20 bytes of this log are damaged"),
        (&newer, "a form that this version of LemmaDB doesn't know"),
        (b"a letter", "this file isn't a log of LemmaDB"),
        (&good[..good.len() - 9], "written in one piece"),
        (&crafted, "written in one piece"),
    ];
    for (file, why) in cases {
        fs::write(path.join("log"), file).unwrap();
        let (out, complaint, status) = run(&["inspect", folder], "");
        assert!(out.contains(why) && status == 0 || complaint.contains(why) && status == 1, "{out}{complaint}");
        let (out, complaint, status) = run(&[folder, "-c", "SELECT id FROM t"], "");
        assert!(complaint.contains(why), "{complaint}");
        assert_eq!((out.as_str(), status, &fs::read(path.join("log")).unwrap()[..]), ("", 1, file));
    }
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
    let (_, complaint, status) = run(&["serve", "folder", "--port", "5433"], "");
    assert!(status == 2 && complaint.contains("[--listen 127.0.0.1:5432"), "{complaint}");
    let nowhere = folder("nowhere");
    let (_, complaint, status) = run(&["inspect", nowhere.to_str().unwrap()], "");
    assert!(status == 1 && complaint.contains("No such file or directory"), "{complaint}");
}

/// A new database is made without a question, so a mistake must not count as the name of its folder.
#[test]
fn an_option_or_a_command_is_no_folder() {
    let path = folder("mistakes");
    fs::create_dir(&path).unwrap();
    for args in [
        &["serve", "--anyone"][..],
        &["serve", "--listen"],
        &["serve", "-p"],
        &["serve", "help"],
        &["serve", "", "--listen", "127.0.0.1:0"],
        &["inspect"],
        &["inspect", "--help"],
        &["help"],
        &["version"],
        &["help", "-c", "SELECT 1"],
        &["--data", "-c", "SELECT 1"],
        &[""],
    ] {
        let mut child = program(args).current_dir(&path).stdin(Stdio::null()).spawn().unwrap();
        let status = end_of(&mut child);
        let complaint = String::from_utf8(child.wait_with_output().unwrap().stderr).unwrap();
        assert_eq!(status, Some(2), "{args:?}: {complaint}");
        assert!(complaint.contains("lemmadb serve FOLDER"), "{args:?}: {complaint}");
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0, "{args:?} left something behind");
    }
    let done = program(&["./help", "-c", "SELECT 1"]).current_dir(&path).stdin(Stdio::null()).output().unwrap();
    assert!(done.status.success() && path.join("help/log").exists());
}

/// A long log takes a while to read. So a server says what it is doing, and nobody can connect before it is done.
#[test]
fn a_server_reads_its_log_before_it_listens() {
    let path = folder("order");
    let folder = path.to_str().unwrap();
    run(&[folder, "-c", "CREATE TABLE t (id int)"], "");
    fs::OpenOptions::new().write(true).open(path.join("log")).unwrap().set_len(65 << 20).unwrap();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let (out, complaint, status) = run(&["serve", folder, "--listen", &address], "");
    assert_eq!((out.as_str(), status), ("", 1));
    let said = Vec::from_iter(complaint.lines());
    assert_eq!(said[0], "Reading a log of 68157440 bytes.");
    assert!(said[1].starts_with("Recovered ") && said[2].contains(&address), "{complaint}");
    // PostgreSQL has the usual port on many machines.
    assert!(said[2].contains("--listen"), "{complaint}");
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

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "a Mac may ask its user whether that is fine")]
fn a_server_in_a_container_is_for_anyone() {
    let path = folder("anyone");
    let (_server, address) =
        listening(program(&["serve", path.to_str().unwrap(), "--listen", "0.0.0.0:0", "--anyone"]));
    query(&address, "CREATE TABLE t (id int)");
}

/// A server that is killed when its test is over, also if the test fails
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A server for this folder, and the address where it listens
fn serve(folder: &str) -> (Server, String) {
    listening(program(&["serve", folder, "--listen", "127.0.0.1:0"]))
}

fn listening(mut command: Command) -> (Server, String) {
    let mut server = Server(command.spawn().unwrap());
    let mut line = String::new();
    BufReader::new(server.0.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let port = line.split_whitespace().find_map(|word| word.trim_end_matches('.').rsplit_once(':')).unwrap().1;
    (server, format!("127.0.0.1:{port}"))
}

/// Says hello, and runs one query that has to work.
fn query(address: &str, sql: &str) {
    ask(address, sql).unwrap();
}

/// The same for one that may fail, which gives what the server says to that
fn ask(address: &str, sql: &str) -> Result<(), String> {
    ask_on(&mut connect(address).unwrap(), sql)
}

/// A client that has said hello
fn connect(address: &str) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect(address)?;
    let hello = b"\0\x03\0\0user\0me\0\0";
    stream.write_all(&[&(hello.len() as u32 + 4).to_be_bytes(), &hello[..]].concat())?;
    Ok(stream)
}

/// Runs a query on a connection where nothing else was asked yet.
fn ask_on(stream: &mut TcpStream, sql: &str) -> Result<(), String> {
    stream.write_all(&[b"Q", &(sql.len() as u32 + 5).to_be_bytes()[..], sql.as_bytes(), b"\0"].concat()).unwrap();
    // Two times ready: after the hello, and after the query
    let mut left = 2;
    while left > 0 {
        let mut head = [0; 5];
        stream.read_exact(&mut head).unwrap();
        let mut body = vec![0; u32::from_be_bytes(head[1..].try_into().unwrap()) as usize - 4];
        stream.read_exact(&mut body).unwrap();
        if head[0] == b'E' {
            return Err(String::from_utf8_lossy(&body).into_owned());
        }
        left -= (head[0] == b'Z') as usize;
    }
    Ok(())
}

#[test]
fn a_killed_server_has_kept_what_it_answered() {
    let path = folder("killed");
    let folder = path.to_str().unwrap();
    for round in 0..3 {
        let (server, address) = serve(folder);
        if round == 0 {
            query(&address, "CREATE TABLE t (id int)");
            let (_, complaint, status) = run(&[folder, "-c", "SELECT 1"], "");
            assert!(status == 1 && complaint.contains("is already open"), "{complaint}");
        }
        query(&address, "INSERT INTO t VALUES (1)");
        drop(server);
    }
    let (out, complaint, _) = run(&[folder, "-c", "SELECT count(*) FROM t"], "");
    assert_eq!((out.as_str(), complaint.as_str()), (" count \n-------\n     3\n(1 row)\n\n", ""));
}

/// Lists that keep room for what may come can take more memory than the rows themselves. Here a row has an id, a text of
/// eight letters and a number, with two indexes, and its commit is in the log.
#[cfg(unix)]
#[test]
fn a_row_takes_little_memory() {
    const ROWS: usize = 100_000;
    let path = folder("memory");
    let (server, address) = serve(path.to_str().unwrap());
    let kilobytes = || {
        let said = Command::new("ps").args(["-o", "rss=", "-p", &server.0.id().to_string()]).output().unwrap().stdout;
        String::from_utf8(said).unwrap().trim().parse::<usize>().unwrap()
    };
    query(&address, "CREATE TABLE account (id int PRIMARY KEY, owner text NOT NULL, balance int NOT NULL)");
    query(&address, "CREATE INDEX account_owner ON account (owner)");
    let before = kilobytes();
    for first in (0..ROWS).step_by(1000) {
        let rows = (first..first + 1000).map(|n| format!("({n}, '{:08x}', 1000)", n as u64 * 2654435761 % (1 << 32)));
        query(&address, &format!("INSERT INTO account VALUES {}", rows.collect::<Vec<_>>().join(", ")));
    }
    let bytes = (kilobytes() - before) * 1024 / ROWS;
    assert!(bytes < 530, "a row takes {bytes} bytes");
}

/// Each client takes one of the files that a program may have open. Once all are taken nobody new comes in, and those
/// who are there go on.
#[cfg(unix)]
#[test]
fn a_server_without_a_free_file_goes_on() {
    let path = folder("files");
    let mut shell = Command::new("sh");
    let script = "ulimit -n 24; exec \"$0\" serve \"$1\" --listen 127.0.0.1:0";
    shell.args(["-c", script, env!("CARGO_BIN_EXE_lemmadb")]).arg(&path).stdout(Stdio::piped()).stderr(Stdio::null());
    let (_server, address) = listening(shell);
    query(&address, "CREATE TABLE t (id int)");
    let mut first = connect(&address).unwrap();
    // The server answers each client that it takes. So one that hears nothing, or is sent away, has come too late.
    let come_in = |_| {
        let mut client = connect(&address).ok()?;
        client.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        client.read_exact(&mut [0]).ok()?;
        Some(client)
    };
    let others = Vec::from_iter((0..40).map_while(come_in));
    assert!(others.len() < 24, "the server has more files than it may");
    ask_on(&mut first, "INSERT INTO t VALUES (1)").unwrap();
}

/// A limit on the size of files stands in for a full disk. What the server says as it ends may go to that disk
/// too, or nobody reads it any more. It has to end all the same.
#[test]
fn a_server_without_room_for_its_log_ends() {
    for is_read in [true, false] {
        fill_the_disk(&folder(if is_read { "full" } else { "full-and-unread" }), is_read);
    }
}

/// The status that a server ends with by itself, or `None` if it is still there after a while
fn end_of(server: &mut Child) -> Option<i32> {
    for _ in 0..200 {
        if let Some(status) = server.try_wait().unwrap() {
            return status.code();
        }
        thread::sleep(Duration::from_millis(50));
    }
    server.kill().unwrap();
    server.wait().unwrap();
    None
}

fn fill_the_disk(path: &Path, is_read: bool) {
    let folder = path.to_str().unwrap();
    let mut shell = Command::new("sh");
    let script = "trap '' XFSZ; ulimit -f 256; exec \"$0\" serve \"$1\" --listen 127.0.0.1:0";
    shell.args(["-c", script, env!("CARGO_BIN_EXE_lemmadb"), folder]).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (mut server, address) = listening(shell);
    let stderr = server.0.stderr.take().filter(|_| is_read);
    query(&address, "CREATE TABLE t (id int, filler text)");
    let row = |id| format!("INSERT INTO t VALUES ({id}, '{}')", "x".repeat(5000));
    let (last, error) = (1..100).find_map(|id| Some((id, ask(&address, &row(id)).err()?))).unwrap();
    assert!(error.contains("could not write the log"), "{error}");
    assert_eq!(end_of(&mut server.0), Some(1));
    if let Some(mut stderr) = stderr {
        let mut complaint = String::new();
        stderr.read_to_string(&mut complaint).unwrap();
        assert!(complaint.contains("lemmadb: could not write the log: "), "{complaint}");
    }
    let (out, _, _) = run(&[folder, "-c", "SELECT count(*) = max(id) AS whole, max(id) FROM t"], "");
    assert!(out.contains(&format!(" t     | {:3}\n", last - 1)), "{out}");
}

#[cfg(unix)]
#[test]
fn only_its_user_can_read_a_database() {
    use std::os::unix::fs::PermissionsExt;
    let path = folder("private");
    run(&[path.to_str().unwrap(), "-c", "CREATE TABLE t (id int)"], "");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&path), mode(&path.join("log")), mode(&path.join("lock"))), (0o700, 0o600, 0o600));
}

#[test]
fn an_enum_dump_restores_rows_defaults_and_order() {
    let source = folder("enum-source");
    let target = folder("enum-target");
    let db = Database::open(&source).unwrap();
    let mut me = db.connect();
    me.run("CREATE SCHEMA stock; CREATE TYPE stock.phase AS ENUM ('z','a')").unwrap();
    me.run("CREATE TABLE task(id int PRIMARY KEY, p stock.phase DEFAULT 'z'); CREATE INDEX by_phase ON task(p)")
        .unwrap();
    me.run("INSERT INTO task VALUES (1,DEFAULT), (2,'a'), (3,NULL)").unwrap();
    me.run("ALTER TYPE stock.phase ADD VALUE 'm' AFTER 'z'").unwrap();
    me.run("ALTER TYPE stock.phase RENAME VALUE 'z' TO 'it''s new'; INSERT INTO task VALUES (4,'m')").unwrap();
    me.run("VACUUM").unwrap();
    let mut sql = Vec::new();
    lemmadb::sql::dump(&source, &mut sql).unwrap();
    let (_, errors, status) = run(&[target.to_str().unwrap()], sql);
    assert_eq!(status, 0, "{errors}");
    let db = Database::open(target).unwrap();
    let mut other = db.connect();
    other.run("INSERT INTO task (id) VALUES (5)").unwrap();
    let answer = &other.run("SELECT p FROM task ORDER BY p,id").unwrap()[0];
    assert_eq!(answer.rows.len(), 5);
    for (row, label) in [Some("it's new"), Some("it's new"), Some("m"), Some("a"), None].into_iter().enumerate() {
        assert_eq!(answer.text(row, 0).as_deref(), label);
    }
}

#[test]
fn composite_dump_keeps_field_names_modifiers_and_schema() {
    let source = folder("composite-source");
    let target = folder("composite-target");
    let db = Database::open(&source).unwrap();
    let mut me = db.connect();
    me.run("CREATE SCHEMA stock; CREATE TYPE stock.sku AS (id int, cost numeric(5,2))").unwrap();
    me.run("ALTER TYPE stock.sku RENAME ATTRIBUTE id TO \"Code\"").unwrap();
    me.run("VACUUM").unwrap();
    let mut sql = Vec::new();
    lemmadb::sql::dump(&source, &mut sql).unwrap();
    let (_, errors, status) = run(&[target.to_str().unwrap()], sql);
    assert_eq!(status, 0, "{errors}");
    let db = Database::open(target).unwrap();
    let mut other = db.connect();
    let answer = &other.run("SELECT (p).\"Code\",(p).cost FROM (SELECT (7,1.349)::stock.sku AS p) s").unwrap()[0];
    assert_eq!(answer.text(0, 0).as_deref(), Some("7"));
    assert_eq!(answer.text(0, 1).as_deref(), Some("1.35"));
}

#[test]
fn composite_column_dump_preserves_null_empty_and_escaped_members() {
    let source = folder("composite-column-source");
    let target = folder("composite-column-target");
    let db = Database::open(&source).unwrap();
    let mut me = db.connect();
    me.run("CREATE SCHEMA parts; CREATE TYPE parts.entry AS (id int, note text, price numeric(5,2))").unwrap();
    me.run("CREATE TABLE list (n integer PRIMARY KEY, product parts.entry)").unwrap();
    me.run(r#"INSERT INTO list VALUES (1,(7,'a,b "c" \''d',1.235)),(2,(8,'',NULL)),(3,NULL),(4,(NULL,NULL,NULL))"#)
        .unwrap();
    me.run("VACUUM").unwrap();
    let mut sql = Vec::new();
    lemmadb::sql::dump(&source, &mut sql).unwrap();
    let (_, errors, status) = run(&[target.to_str().unwrap()], sql);
    assert_eq!(status, 0, "{errors}");
    let db = Database::open(target).unwrap();
    let mut other = db.connect();
    let answer = &other.run("SELECT product,(product).note,(product).price FROM list ORDER BY n").unwrap()[0];
    assert_eq!(answer.text(0, 1).as_deref(), Some(r#"a,b "c" \'d"#));
    assert_eq!(answer.text(0, 2).as_deref(), Some("1.24"));
    assert_eq!(answer.text(1, 1).as_deref(), Some(""));
    assert_eq!(answer.text(2, 0), None);
    assert_eq!(answer.text(3, 0).as_deref(), Some("(,,)"));
}

#[test]
fn a_dump_restores_typed_expression_keys_and_their_predicate() {
    let source = folder("key-source");
    let target = folder("key-target");
    let db = Database::open(&source).unwrap();
    let mut me = db.connect();
    me.run("CREATE TABLE cards (n int, label text, code text, live bool)").unwrap();
    me.run("CREATE UNIQUE INDEX key_parts ON cards ((n % 3), lower(btrim(label)), length(code)) NULLS NOT DISTINCT WHERE live").unwrap();
    me.run("INSERT INTO cards VALUES (5,' Sun ',NULL,true), (2,'sun',NULL,false)").unwrap();
    me.run("ALTER TABLE cards RENAME COLUMN label TO title").unwrap();
    me.run("VACUUM").unwrap();
    let mut sql = Vec::new();
    lemmadb::sql::dump(&source, &mut sql).unwrap();
    let (_, errors, status) = run(&[target.to_str().unwrap()], sql);
    assert_eq!(status, 0, "{errors}");
    let db = Database::open(target).unwrap();
    let mut other = db.connect();
    let duplicate = other.run("UPDATE cards SET live=true WHERE n=2").err().unwrap();
    assert_eq!(duplicate.code, "23505");
    other.run("INSERT INTO cards VALUES (2,'SUN','x',true)").unwrap();
    let query = "SELECT n FROM cards WHERE n%3=2 AND lower(btrim(title))='sun' AND length(code)=1 AND live";
    assert_eq!(other.run(query).unwrap()[0].text(0, 0).as_deref(), Some("2"));
}
