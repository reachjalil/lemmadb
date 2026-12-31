//! Several databases for one server, in one folder.
//!
//! **Two names are never the same tables.** The folder holds one database, as it does for the shell and the library. Each
//! other one is a folder in `databases` with the same files. So the shell opens every one of them, and an earlier version
//! of LemmaDB goes on with the first.
//!
//! That first one has no name at first, and every name reaches it. So nobody has to make a database before the first
//! use, and one that is older than names goes on as it is. The first client that uses a table gives it the name that it
//! has connected with, which is durable before that statement is answered. From then on all other names are other
//! databases, and whoever came in with one of them has to connect again.
//!
//! One mutex guards the names. Whoever wants the engine of a database too takes that first, so nobody may ask a
//! database for anything while they have the names. A database has a mutex of its own while it is opened, since that can
//! take long, and only those who want the same one wait for it.

use crate::log::{Folder, about, create, flush, lock, put, remove};
use crate::sql::Login;
use crate::sql::ast::{DatabaseAction, Name};
use crate::store::{CancelToken, Limits};
use crate::{Connection, Database, Error, wire};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;
use std::{fs, ptr, thread};

/// The database that is always there. Tools connect to it to make another one.
pub const ALWAYS: &str = "postgres";
/// Those that PostgreSQL copies for a new one. Here they are only names.
const TEMPLATES: [&str; 2] = ["template0", "template1"];
/// What CREATE DATABASE may ask for, since every database here is like that. An owner has to be the session's user.
const OPTIONS: &str = "allow_connections true|connection_limit -1|encoding 6|encoding unicode|encoding utf-8|\
    encoding utf8|is_template false|lc_collate c|lc_collate posix|lc_ctype c|lc_ctype posix|locale c|locale posix|\
    locale_provider libc|owner |strategy file_copy|strategy wal_log|tablespace pg_default|template template0|\
    template template1";

/// Who has just left a database can still be on the way out, so DROP and RENAME look this many times and rest in
/// between. That makes five seconds, as in PostgreSQL.
const LOOKS: usize = 250;
const REST: Duration = Duration::from_millis(20);

/// How many names a hint has at most
const MOST_NAMES: usize = 10;

/// How a server opens one of its databases
type Open = fn(&Path) -> Result<Database, Error>;

/// The databases of a server, all in one folder
pub struct Databases {
    folder: PathBuf,
    open: Open,
    names: Mutex<Names>,
}

struct Names {
    /// The name of the first database, the one that the folder itself holds, once it has one
    first: Option<String>,
    /// Whether that one had something in it already when it was opened without a name
    is_older: bool,
    /// Those that a client has asked for, by their folders
    homes: HashMap<PathBuf, Arc<Home>>,
    /// The sessions, also those that still wait for their database
    seats: Vec<Weak<Seat>>,
}

/// A database, once a client has opened it
type Home = Mutex<Option<Database>>;

/// The place of a session in its database. It is there before that is open, and goes after all that the session has.
pub(crate) struct Seat {
    all: Arc<Databases>,
    home: Arc<Home>,
    name: String,
    /// Whether the database has this name for sure
    is_settled: AtomicBool,
    /// Why the session has to end, if it has to
    over: OnceLock<Error>,
    /// What stops its statement, and the socket that it reads from
    stop: OnceLock<(CancelToken, Arc<TcpStream>)>,
}

impl Names {
    /// The sessions that came with this name and go on
    fn users(&self, name: &str) -> Vec<Arc<Seat>> {
        let seats = self.seats.iter().filter_map(Weak::upgrade);
        seats.filter(|seat| seat.name == name && seat.check().is_ok()).collect()
    }

    /// Closes a database, and nobody who is still in there can go on. `false` if somebody opens it or is at work there
    /// at this moment.
    fn close(&mut self, folder: &Path) -> bool {
        let Some(home) = self.homes.get(folder) else { return true };
        let is_closed = home.try_lock().is_ok_and(|it| it.as_ref().is_none_or(|it| it.store.close(terminated())));
        if is_closed {
            self.homes.remove(folder);
        }
        is_closed
    }

    /// An error as long as the first database is older than its name, since then nobody knows whether this is its name.
    /// A test run can be the first to come, and begins with making a database or with dropping all that it finds.
    fn check_known(&self, name: &str) -> Result<(), Error> {
        if self.first.is_some() || !self.is_older {
            return Ok(());
        }
        let error = format!("the database in this folder has no name yet, so \"{name}\" can be this one or another");
        Err(Error::new("55000", error)
            .detail("Its tables are older than names. The first client that reads or writes one gives it its name.")
            .hint("Let your program connect first, or read a table with the right name."))
    }
}

impl Databases {
    /// The databases in this folder, the first of which is open already. `open` opens another one, once a client asks
    /// for it.
    pub fn new(folder: impl AsRef<Path>, first: Database, open: Open) -> Result<Databases, Error> {
        let folder = folder.as_ref().canonicalize()?;
        let name = name_in(&folder)?;
        // A sequence or a view can be all that there is, so this asks the catalog.
        let made = first.connect().run("SELECT 1 FROM lemma_schema LIMIT 1")?;
        let is_older = name.is_none() && !made[0].rows.is_empty();
        let homes = HashMap::from([(folder.clone(), Arc::new(Mutex::new(Some(first))))]);
        let names = Names { first: name, is_older, homes, seats: Vec::new() };
        Ok(Databases { folder, open, names: Mutex::new(names) })
    }

    /// Serves each connection on a thread of its own, until the listener is gone. Each client reaches the database that
    /// it names.
    pub fn serve(self, listener: TcpListener) -> io::Result<()> {
        self.serve_with_passwords(listener, None)
    }

    /// Check a password before looking up any database when a file was supplied.
    pub fn serve_with_passwords(self, listener: TcpListener, passwords: Option<wire::Passwords>) -> io::Result<()> {
        if passwords.is_some() && !listener.local_addr()?.ip().is_loopback() {
            return Err(io::Error::other("password authentication requires a loopback address"));
        }
        let all = Arc::new(self);
        wire::serve_with(Arc::new(move |login, socket| all.connect(login, socket)), listener, passwords)
    }

    fn names(&self) -> MutexGuard<'_, Names> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn connect(self: &Arc<Self>, mut login: Login, socket: &Arc<TcpStream>) -> Result<Connection, Error> {
        let (seat, folder) = self.seat(&login.database, login.lookup_only)?;
        let mut home = seat.home.lock().unwrap_or_else(PoisonError::into_inner);
        // If somebody has dropped it since, opening it would make an empty one.
        seat.check()?;
        let database = match &*home {
            Some(database) => database.clone(),
            None => home.insert((self.open)(&folder)?).clone(),
        };
        drop(home);
        login.seat = Some(seat.clone());
        let session = database.connect_as(login);
        let _ = seat.stop.set((session.cancel_token(), socket.clone()));
        Ok(session)
    }

    /// Finds the database with this name, and counts the session there before it is open.
    fn seat(self: &Arc<Self>, name: &str, lookup_only: bool) -> Result<(Arc<Seat>, PathBuf), Error> {
        if TEMPLATES.contains(&name) {
            return Err(Error::new("55000", format!("database \"{name}\" is not currently accepting connections")));
        }
        let mut names = self.names();
        let folder = match self.find(&names, name)? {
            Some(folder) => folder,
            None if names.first.is_none() => self.folder.clone(),
            None if name == ALWAYS && !lookup_only => self.make(&mut names, name)?,
            None => return Err(self.unknown(&names, name)),
        };
        let is_settled = AtomicBool::new(names.first.is_some() || folder != self.folder);
        let home = names.homes.entry(folder.clone()).or_default().clone();
        let (all, name, over, stop) = (self.clone(), name.to_string(), OnceLock::new(), OnceLock::new());
        let seat = Arc::new(Seat { all, home, name, is_settled, over, stop });
        names.seats.retain(|seat| seat.strong_count() > 0);
        names.seats.push(Arc::downgrade(&seat));
        Ok((seat, folder))
    }

    /// The folder of the database that has this name, if there is one. One that has lost its log is still there, so that
    /// whoever wants it hears of the loss. What a crash leaves has neither a log nor a name.
    fn find(&self, names: &Names, name: &str) -> Result<Option<PathBuf>, Error> {
        if names.first.as_deref() == Some(name) {
            return Ok(Some(self.folder.clone()));
        }
        let folder = self.folder_of(name);
        let is_there = folder.join("log").try_exists()? || folder.join("name").try_exists()?;
        Ok(is_there.then_some(folder))
    }

    /// The names of all databases. While the first one has none, whoever is in there has one for it.
    fn list(&self, names: &Names) -> Result<BTreeSet<String>, Error> {
        let seats = names.seats.iter().filter_map(Weak::upgrade).filter(|seat| seat.check().is_ok());
        let mut all: BTreeSet<String> = seats.map(|seat| seat.name.clone()).collect();
        all.extend(names.first.clone().into_iter().chain([ALWAYS.to_string()]));
        let others = match fs::read_dir(self.folder.join("databases")) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(all),
            others => others?,
        };
        for folder in others {
            let folder = folder?.path();
            // Anything can lie there, also a file that somebody has left.
            let name = folder.file_name().and_then(OsStr::to_str).and_then(name_of);
            all.extend(name.filter(|name| self.find(names, name).is_ok_and(|found| found == Some(folder))));
        }
        Ok(all)
    }

    /// PostgreSQL's error for a name that no database has
    fn unknown(&self, names: &Names, name: &str) -> Error {
        let all = match self.list(names) {
            Ok(all) => all,
            Err(error) => return error,
        };
        let some = Vec::from_iter(all.iter().take(MOST_NAMES).map(|name| format!("\"{name}\""))).join(", ");
        let others = if all.len() > MOST_NAMES { " and others" } else { "" };
        let make = format!("To make this one, connect to \"{ALWAYS}\" and use CREATE DATABASE.");
        let mut hint = format!("This server has {some}{others}. {make}");
        if let Some(first) = &names.first {
            let rename = format!("ALTER DATABASE {} RENAME TO {}", Name::new(first, 0), Name::new(name, 0));
            hint += &format!(" If \"{first}\" got its name by mistake, {rename} sets that right.");
        }
        Error::new("3D000", format!("database \"{name}\" does not exist")).hint(hint)
    }

    /// Where the database with this name is, if it isn't the first one. A Mac takes `Shop` and `shop` for the same, and
    /// two ways to write an é. So only what is the same everywhere stays, and all else is the numbers of its bytes.
    fn folder_of(&self, name: &str) -> PathBuf {
        let is_safe = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-');
        let written = |byte| if is_safe(byte) { char::from(byte).to_string() } else { format!("%{byte:02x}") };
        self.folder.join("databases").join(name.bytes().map(written).collect::<String>())
    }

    /// Whether another database can have this name. While the first one has none, a session can be in there by any name
    /// and give it that one with its next statement, so such a name is taken too.
    fn check_new(&self, names: &Names, name: &str) -> Result<(), Error> {
        if name.contains(['\n', '\r']) {
            let message = format!("database name \"{name}\" contains a newline or carriage return character");
            return Err(Error::new("22023", message));
        }
        if !names.users(name).is_empty() || TEMPLATES.contains(&name) || self.find(names, name)?.is_some() {
            return Err(Error::new("42P04", format!("database \"{name}\" already exists")));
        }
        Ok(())
    }

    fn create(&self, name: &str) -> Result<(), Error> {
        let mut names = self.names();
        names.check_known(name)?;
        self.check_new(&names, name)?;
        let folder = self.folder_of(name);
        // One that has lost its log has a lock, and has to go on saying so.
        let was_here = folder.join("lock").try_exists()?;
        let made = self.make(&mut names, name);
        if made.is_err() && !was_here {
            // PostgreSQL leaves nothing of a database that it couldn't make. If this fails too, an empty one is there.
            let _ = unmake(&folder);
        }
        made.map(|_| ())
    }

    /// The folder of a database that `me` can drop, or give the new name, as soon as nobody else is in it
    fn find_to_change(
        &self,
        names: &Names,
        me: &Seat,
        name: &str,
        new: Option<&str>,
    ) -> Result<Option<PathBuf>, Error> {
        if new.is_none() && TEMPLATES.contains(&name) {
            return Err(Error::new("42809", "cannot drop a template database"));
        }
        names.check_known(name)?;
        let folder = self.find(names, name)?;
        // Any name will do for an empty database without one, and `postgres` for one that nobody has asked for yet. So
        // both are there, and DROP has nothing to do.
        let is_unknown = folder.is_none() && names.users(name).is_empty();
        if is_unknown && (new.is_some() || names.first.is_some() && name != ALWAYS) {
            return Err(self.unknown(names, name));
        }
        new.map_or(Ok(()), |new| self.check_new(names, new))?;
        if new.is_none() && me.name == name {
            return Err(Error::new("55006", "cannot drop the currently open database"));
        }
        Ok(folder)
    }

    /// Drops the database with this name, or gives it the new one, once nobody else is in it. FORCE ends all who are.
    fn change(&self, me: &Seat, name: &str, new: Option<&str>, is_forced: bool, limits: &Limits) -> Result<(), Error> {
        let mut count = 0;
        for _ in 0..LOOKS {
            let mut names = self.names();
            let folder = self.find_to_change(&names, me, name, new)?;
            let mut others = names.users(name);
            others.retain(|other| !ptr::eq(Arc::as_ptr(other), me));
            if !others.is_empty() {
                count = others.len();
            }
            if is_forced {
                others.iter().for_each(|other| other.end());
            }
            let is_free = is_forced || others.is_empty();
            if is_free && folder.as_ref().is_none_or(|folder| names.close(folder)) {
                let Some(folder) = folder else { return Ok(()) };
                let Some(new) = new else { return Ok(self.remove(&mut names, &folder)?) };
                self.rename(&mut names, &folder, new)?;
                if me.name == name {
                    // PostgreSQL refuses that. Here somebody can have given their own database a wrong name by reading it.
                    let _ = me.over.set(terminated().detail(format!("This database has the name \"{new}\" now.")));
                }
                return Ok(());
            }
            drop(names);
            limits.check()?;
            thread::sleep(REST);
        }
        let (are, sessions) = if count == 1 { ("is", "session") } else { ("are", "sessions") };
        Err(Error::new("55006", format!("database \"{name}\" is being accessed by other users"))
            .detail(format!("There {are} {count} other {sessions} using the database.")))
    }

    /// Takes a closed database off the disk. After a crash it is there with all that it had, or gone. The first one can
    /// also be empty and still have its name, since nobody may reach its tables by another one.
    fn remove(&self, names: &mut Names, folder: &Path) -> io::Result<()> {
        let _lock = lock(folder)?;
        if folder != self.folder {
            return clear(folder);
        }
        put(folder, &[], || Ok(()))?;
        flush(folder)?;
        remove(&folder.join("name"))?;
        flush(folder)?;
        (names.first, names.is_older) = (None, false);
        Ok(())
    }

    /// Gives a closed database another name. After a crash it is there with one of the two.
    fn rename(&self, names: &mut Names, folder: &Path, new: &str) -> io::Result<()> {
        let _lock = lock(folder)?;
        if folder == self.folder {
            set_name(folder, new)?;
            names.first = Some(new.to_string());
            return Ok(());
        }
        let to = self.folder_of(new);
        // No database has this name. So this is one whose folder somebody has deleted, or what a crash has left.
        names.homes.remove(&to);
        if to.try_exists()? {
            clear(&to)?;
        }
        // Which database this is, only the folder says. So that comes last, and an error before it has changed nothing.
        set_name(folder, new)?;
        fs::rename(folder, &to).map_err(about(&to))?;
        flush(&self.folder.join("databases"))
    }

    /// Makes an empty database, or one of what a crash has left. It is durable once this returns.
    fn make(&self, names: &mut Names, name: &str) -> Result<PathBuf, Error> {
        let folder = self.folder_of(name);
        // If somebody has deleted the folder of one by hand, its rows are still in memory.
        names.homes.remove(&folder);
        Folder::open(&folder)?;
        set_name(&folder, name)?;
        Ok(folder)
    }
}

impl Seat {
    /// Why the session has to end, if it has to
    pub fn check(&self) -> Result<(), Error> {
        self.over.get().map_or(Ok(()), |error| Err(error.clone()))
    }

    /// The names of all databases of the server
    pub fn databases(&self) -> Result<BTreeSet<String>, Error> {
        self.all.list(&self.all.names())
    }

    /// Ends the session, whatever it is at. Its client can still read why.
    fn end(&self) {
        let _ = self.over.set(terminated());
        if let Some((statement, socket)) = self.stop.get() {
            statement.cancel();
            let _ = socket.shutdown(Shutdown::Read);
        }
    }

    /// Called before the session uses a table or a sequence, and gives what to tell its client. `closes` is for a
    /// statement that drops one or changes it as a whole. That can't be the first use of an older database.
    pub fn settle(&self, closes: bool) -> Result<Option<Error>, Error> {
        if self.is_settled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let name = &self.name;
        let mut names = self.all.names();
        self.check()?;
        let mut notice = None;
        if names.first.is_none() {
            if closes {
                names.check_known(name)?;
            }
            set_name(&self.all.folder, name)?;
            names.first = Some(name.clone());
            let others = names.seats.iter().filter_map(Weak::upgrade);
            for other in others.filter(|it| it.name != *name && Arc::ptr_eq(&it.home, &self.home)) {
                let why =
                    format!("The first client that used a table here has given this database the name \"{name}\".");
                let _ = other.over.set(terminated().detail(why));
            }
            let text = format!("the name of this database is \"{name}\" from now on");
            let hint = format!("ALTER DATABASE {} RENAME TO gives it another one.", Name::new(name, 0));
            notice = names.is_older.then(|| Error::new("01000", text).hint(hint));
        }
        self.is_settled.store(true, Ordering::Relaxed);
        Ok(notice)
    }
}

/// Does what CREATE, DROP and ALTER DATABASE say, and gives what to tell the client.
pub(crate) fn act(
    login: &Login,
    name: &Name,
    action: &DatabaseAction,
    limits: &Limits,
) -> Result<Option<Error>, Error> {
    let Some(seat) = &login.seat else {
        let error = Error::unsupported(format!("{} outside of `lemmadb serve`", action.tag())).at(name.at);
        return Err(error.hint("Another folder is another database."));
    };
    match action {
        DatabaseAction::Create(options) => {
            check_options(options, &login.user)?;
            seat.all.create(&name.text)?;
        }
        DatabaseAction::Drop { if_exists, is_forced } => {
            match seat.all.change(seat, &name.text, None, *is_forced, limits) {
                Err(error) if *if_exists && error.code == "3D000" => {
                    return Ok(Some(Error::new("00000", format!("{}, skipping", error.message))));
                }
                done => done?,
            }
        }
        DatabaseAction::RenameTo(new) => {
            if seat.name == name.text {
                // It can still have no name at all.
                seat.settle(true)?;
            }
            seat.all.change(seat, &name.text, Some(&new.text), false, limits)?;
        }
        DatabaseAction::SetUtc => {
            let names = seat.all.names();
            if seat.name != name.text && seat.all.find(&names, &name.text)?.is_none() {
                return Err(seat.all.unknown(&names, &name.text));
            }
        }
    }
    Ok(None)
}

fn check_options(options: &[(Name, Option<String>)], user: &str) -> Result<(), Error> {
    for (at, (option, value)) in options.iter().enumerate() {
        if options[..at].iter().any(|(other, _)| other == option) {
            return Err(Error::new("42601", "conflicting or redundant options").at(option.at));
        }
        let mut values = OPTIONS.split('|').filter_map(|it| it.strip_prefix(&option.text)?.strip_prefix(' '));
        let is_so = match value {
            None => values.next().is_some(),
            Some(value) if option.text == "owner" => value == user,
            Some(value) => values.any(|it| it.eq_ignore_ascii_case(value)),
        };
        if !is_so {
            let value = value.as_deref().unwrap_or("DEFAULT");
            let error = Error::unsupported(format!("CREATE DATABASE with {} {value}", option.text.to_uppercase()));
            let hint = "Every database has the encoding UTF8 and the locale C, and belongs to whoever is connected.";
            return Err(error.hint(hint).at(option.at));
        }
    }
    Ok(())
}

/// In PostgreSQL's words, which pools look for to connect again
fn terminated() -> Error {
    Error::new("57P01", "terminating connection due to administrator command")
}

/// Deletes a folder that has a database.
fn clear(folder: &Path) -> io::Result<()> {
    unmake(folder)?;
    // The rest is no database any more.
    let _ = fs::remove_dir_all(folder);
    Ok(())
}

/// Takes the database out of a folder. After a crash it is still there, or a new one can begin there. If it had a name or
/// a lock and no log, that would look like a loss, so these two go first.
fn unmake(folder: &Path) -> io::Result<()> {
    remove(&folder.join("name"))?;
    remove(&folder.join("lock"))?;
    flush(folder)?;
    remove(&folder.join("log"))?;
    flush(folder)
}

/// The databases in subfolders, which a dump of the first database leaves out.
pub fn others(folder: &Path) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let entries = match fs::read_dir(folder.join("databases")) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(names),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry.path().join("log").try_exists()?
            && let Some(name) = entry.file_name().to_str().and_then(name_of)
        {
            names.insert(name);
        }
    }
    Ok(names)
}

/// The name whose folder is called like this. It goes the other way than [`Databases::folder_of`].
fn name_of(folder: &str) -> Option<String> {
    let mut parts = folder.split('%');
    let mut name = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let (byte, rest) = part.split_at_checked(2)?;
        name.push(u8::from_str_radix(byte, 16).ok()?);
        name.extend(rest.as_bytes());
    }
    String::from_utf8(name).ok()
}

/// The name of the database in this folder, if it has one yet
fn name_in(folder: &Path) -> io::Result<Option<String>> {
    let path = folder.join("name");
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        text => text.map_err(about(&path))?,
    };
    match text.strip_suffix('\n') {
        Some(name) if !name.is_empty() => Ok(Some(name.to_string())),
        _ => {
            let why = "this file should have the name of the database on one line";
            Err(about(&path)(io::Error::new(ErrorKind::InvalidData, why)))
        }
    }
}

/// Gives the database in this folder a name. A crash leaves the one that it had before, or this one, which is durable
/// once this returns.
fn set_name(folder: &Path, name: &str) -> io::Result<()> {
    let draft = folder.join("name.new");
    remove(&draft)?;
    create(&draft, &[name.as_bytes(), b"\n"])?;
    fs::rename(&draft, folder.join("name")).map_err(about(&draft))?;
    flush(folder)
}
