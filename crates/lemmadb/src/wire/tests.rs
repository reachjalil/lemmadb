//! What no client should send. These conversations go through a pair of sockets without an address, since
//! thousands of TCP connections would use up the machine's ports for half a minute.

use super::*;
use std::env;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

/// A client's end of a connection, and the thread that talks to it
fn connect(db: &Database, patience: Duration) -> (UnixStream, thread::JoinHandle<io::Result<()>>) {
    let (client, server) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(PATIENCE)).unwrap();
    client.set_write_timeout(Some(PATIENCE)).unwrap();
    let (db, server) = (db.clone(), TcpStream::from(OwnedFd::from(server)));
    let thread = thread::Builder::new().stack_size(STACK);
    let place = Place { passwords: None, number: 1, is_full: false, tokens: Tokens::default(), patience };
    (client, thread.spawn(move || talk(&move |login, _| Ok(db.connect_as(login)), server, place)).unwrap())
}

/// Sends the bytes, hangs up, and gives what the server said to that. A panic there is one here too.
fn say(db: &Database, bytes: &[u8]) -> Vec<u8> {
    // About once in 200,000 times a Mac doesn't tell the one end of such a pair that the other has hung up. Two
    // threads that only read and write show it too, without LemmaDB. So there it may happen once.
    let tries = if cfg!(target_os = "macos") { 2 } else { 1 };
    let mut answers = (0..tries).filter_map(|_| try_to_say(db, bytes));
    answers.next().unwrap_or_else(|| panic!("the server didn't hang up after {bytes:?}"))
}

/// `None` if the server doesn't hang up either
fn try_to_say(db: &Database, bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut client, server) = connect(db, PATIENCE);
    // The server may hang up before it has read everything.
    let _ = client.write_all(bytes).and_then(|()| client.shutdown(Shutdown::Write));
    let mut answers = Vec::new();
    match client.read_to_end(&mut answers) {
        Err(error) if error.kind() == ErrorKind::WouldBlock => return None,
        Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset, "after {bytes:?}"),
        Ok(_) => {}
    }
    let _ = server.join().unwrap();
    Some(answers)
}

fn startup() -> Vec<u8> {
    let body = b"\0\x03\0\0user\0me\0application_name\0test\0\0";
    [&(body.len() as u32 + 4).to_be_bytes(), &body[..]].concat()
}

fn sent(kind: u8, body: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    message(&mut out, kind, |out| out.extend(body.concat()));
    out
}

/// Messages as a driver sends them, some of them with errors in their SQL
fn usual_messages() -> Vec<Vec<u8>> {
    let parse = b"s\0SELECT id, $1 FROM kept WHERE id <> $2\0\0\x02\0\0\0\x19\0\0\0\x17";
    let bind = b"p\0s\0\0\x02\0\0\0\x01\0\x02\0\0\0\x03one\0\0\0\x04\0\0\0\x07\0\x02\0\x01\0\0";
    vec![
        sent(b'Q', &[b"SELECT 1; SELECT 'a', NULL\0"]),
        sent(b'Q', &[b"BEGIN; INSERT INTO kept VALUES (2); SELECT * FROM kept\0"]),
        sent(b'Q', &[b"SELECT nothing\0"]),
        sent(b'P', &[parse]),
        sent(b'B', &[bind]),
        sent(b'D', &[b"Ss\0"]),
        sent(b'D', &[b"Pp\0"]),
        sent(b'E', &[b"p\0\0\0\0\x01"]),
        sent(b'E', &[b"p\0\0\0\0\0"]),
        sent(b'P', &[b"\0INSERT INTO kept VALUES (3)\0\0\0"]),
        sent(b'B', &[b"\0\0\0\0\0\0\0\0"]),
        sent(b'E', &[b"\0\0\0\0\0"]),
        sent(b'C', &[b"Ss\0"]),
        sent(b'C', &[b"Pp\0"]),
        sent(b'H', &[]),
        sent(b'd', &[b"1\n"]),
        sent(b'F', &[&[0; 14]]),
        sent(b'S', &[]),
        sent(b'X', &[]),
    ]
}

#[test]
fn only_a_lost_listener_ends_the_server() {
    let (not_a_socket, no_buffers, aborted) = if cfg!(target_os = "macos") { (38, 55, 53) } else { (88, 105, 103) };
    let is_gone = |number| is_gone(&io::Error::from_raw_os_error(number));
    // EBADF, EINVAL
    assert!([9, 22, not_a_socket].into_iter().all(is_gone));
    // EPERM of a firewall, EINTR, ENOMEM, ENFILE, EMFILE
    assert!(![1, 4, 12, 23, 24, no_buffers, aborted].into_iter().any(is_gone));
}

/// Numbers that look random and are the same in every run
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

/// Damages the bytes in up to three places.
fn damage(bytes: &mut Vec<u8>, random: &mut Random) {
    for _ in 0..random.below(4) {
        let at = random.below(bytes.len() + 1);
        match random.below(4) {
            0 => bytes.truncate(at),
            1 => bytes.insert(at, random.below(256) as u8),
            2 if at < bytes.len() => bytes[at] = random.below(256) as u8,
            // Something that a length may be
            3 if at + 4 <= bytes.len() => {
                let length = [0, 3, 4, 5, 1 << 20, 64 << 20, i32::MAX as u32, u32::MAX][random.below(8)];
                bytes[at..at + 4].copy_from_slice(&length.to_be_bytes());
            }
            _ => {}
        }
    }
}

#[test]
fn broken_messages_harm_nobody_else() {
    let db = Database::memory();
    db.connect().run("CREATE TABLE kept (id int PRIMARY KEY); INSERT INTO kept VALUES (1)").unwrap();
    let good = [startup(), sent(b'Q', &[b"SELECT id FROM kept WHERE id = 1\0"]), sent(b'X', &[])].concat();
    // Each client is told another secret, so only the end is always the same.
    let is_well = || {
        let said = say(&db, &good);
        assert!(said.ends_with(b"D\0\0\0\x0b\0\x01\0\0\0\x011C\0\0\0\x0dSELECT 1\0Z\0\0\0\x05I"), "{said:?}");
    };
    is_well();
    let usual = usual_messages();
    let all = [startup(), usual.concat()].concat();
    for end in 0..all.len() {
        say(&db, &all[..end]);
    }
    is_well();
    // SEED=number sends others.
    let mut random = Random(env::var("SEED").map_or(0x1e55a, |seed| seed.parse().unwrap()));
    for round in 0..4000 {
        let mut hello = startup();
        if random.below(8) == 0 {
            damage(&mut hello, &mut random);
        }
        let mut bytes: Vec<u8> = (0..random.below(8)).flat_map(|_| usual[random.below(usual.len())].clone()).collect();
        damage(&mut bytes, &mut random);
        say(&db, &[hello, bytes].concat());
        if round % 100 == 99 {
            is_well();
        }
    }
}

#[test]
fn a_slow_client_has_to_go() {
    let (mut client, server) = connect(&Database::memory(), Duration::from_millis(100));
    // It promises 100 bytes, and one at a time wins no time.
    client.write_all(&100u32.to_be_bytes()).unwrap();
    while client.write_all(&[0]).is_ok() {
        thread::sleep(Duration::from_millis(20));
    }
    let error = server.join().unwrap().unwrap_err();
    assert!(matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock), "{error}");
}

#[test]
fn the_deadline_includes_the_password_exchange() {
    let passwords = Passwords::read(std::path::Path::new("/dev/null")).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let place = Place {
        passwords: Some(Arc::new(passwords)),
        number: 1,
        is_full: false,
        tokens: Tokens::default(),
        patience: Duration::from_millis(150),
    };
    let stream = TcpStream::from(OwnedFd::from(server));
    client.write_all(&startup()).unwrap();
    let server = thread::spawn(move || talk(&|_, _| panic!("opened a database before login"), stream, place));
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    assert_eq!(answer, sent(b'R', &[&10i32.to_be_bytes(), b"SCRAM-SHA-256\0\0"]));
    let error = server.join().unwrap().unwrap_err();
    assert!(matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock), "{error}");
}
