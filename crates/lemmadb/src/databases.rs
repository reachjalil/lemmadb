//! Several databases for one server, in one folder.
//!
//! **Two names are never the same tables.** The folder holds one database, as it does for the shell and the library. Each
//! other one is a folder in `databases`, with a log and a lock like any other. So the shell opens every one of them, and
//! an earlier version of LemmaDB goes on with the first.
//!
//! That first one has no name at first, and every name reaches it. So nobody has to make a database before the first
//! use, and one that is older than names goes on as it is. The first client that uses a table gives it the name that it
//! has connected with, which is durable before that statement is answered. From then on all other names are other
//! databases, and whoever came in with one of them has to connect again.
//!
//! One mutex guards the names. Whoever wants the engine of a database too takes that first, so nobody may ask a
//! database for anything while they have the names. A database has a mutex of its own while it is opened, since that can
//! take long, and only those who want the same one wait for it.

use crate::log::{Folder, about, create, flush, remove};
use crate::sql::Login;
use crate::sql::ast::{DatabaseAction, Name};
use crate::{Connection, Database, Error, wire};
use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

/// The database that is always there. Tools connect to it to make another one.
const ALWAYS: &str = "postgres";
/// Those that PostgreSQL copies for a new one. Here they are only names.
const TEMPLATES: [&str; 2] = ["template0", "template1"];
/// What CREATE DATABASE may ask for, since every database here is like that. An owner has to be the session's user.
const OPTIONS: &str = "allow_connections true|connection_limit -1|encoding 6|encoding unicode|encoding utf-8|\
    encoding utf8|is_template false|lc_collate c|lc_collate posix|lc_ctype c|lc_ctype posix|locale c|locale posix|\
    locale_provider libc|owner |strategy file_copy|strategy wal_log|tablespace pg_default|template template0|\
    template template1";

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
    /// Whether that one had tables already when it was opened without a name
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
}

impl Names {
    fn seats(&self) -> impl Iterator<Item = Arc<Seat>> {
        self.seats.iter().filter_map(Weak::upgrade)
    }

    /// PostgreSQL's error for a name that no database has
    fn unknown(&self, name: &str) -> Error {
        let first = self.first.as_ref().map_or(String::new(), |first| format!("There is \"{first}\". "));
        let hint = format!("{first}To make this one, connect to \"{ALWAYS}\" and use CREATE DATABASE.");
        Error::new("3D000", format!("database \"{name}\" does not exist")).hint(hint)
    }
}

impl Databases {
    /// The databases in this folder, the first of which is open already. `open` opens another one, once a client asks
    /// for it.
    pub fn new(folder: impl AsRef<Path>, first: Database, open: Open) -> Result<Databases, Error> {
        let folder = folder.as_ref().canonicalize()?;
        let name = name_in(&folder)?;
        let is_older = name.is_none() && !first.connect().tables()?.is_empty();
        let homes = HashMap::from([(folder.clone(), Arc::new(Mutex::new(Some(first))))]);
        let names = Names { first: name, is_older, homes, seats: Vec::new() };
        Ok(Databases { folder, open, names: Mutex::new(names) })
    }

    /// Serves each connection on a thread of its own, until the listener is gone. Each client reaches the database that
    /// it names.
    pub fn serve(self, listener: TcpListener) -> io::Result<()> {
        let all = Arc::new(self);
        wire::serve_with(Arc::new(move |login| all.connect(login)), listener)
    }

    fn names(&self) -> MutexGuard<'_, Names> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn connect(self: &Arc<Self>, mut login: Login) -> Result<Connection, Error> {
        let (seat, folder) = self.seat(&login.database)?;
        let mut home = seat.home.lock().unwrap_or_else(PoisonError::into_inner);
        let database = match &*home {
            Some(database) => database.clone(),
            None => home.insert((self.open)(&folder)?).clone(),
        };
        drop(home);
        login.seat = Some(seat);
        Ok(database.connect_as(login))
    }

    /// Finds the database with this name, and counts the session there before it is open.
    fn seat(self: &Arc<Self>, name: &str) -> Result<(Arc<Seat>, PathBuf), Error> {
        if TEMPLATES.contains(&name) {
            return Err(Error::new("55000", format!("database \"{name}\" is not currently accepting connections")));
        }
        let mut names = self.names();
        let folder = match self.find(&names, name)? {
            Some(folder) => folder,
            // If somebody has deleted the log of a database, nobody should take the first one for it.
            None if names.first.is_none() && !self.folder_of(name).try_exists()? => self.folder.clone(),
            None if name == ALWAYS => self.make(name)?,
            None => return Err(names.unknown(name)),
        };
        let is_settled = AtomicBool::new(names.first.is_some() || folder != self.folder);
        let home = names.homes.entry(folder.clone()).or_default().clone();
        let seat = Seat { all: self.clone(), home, name: name.to_string(), is_settled, over: OnceLock::new() };
        let seat = Arc::new(seat);
        names.seats.retain(|seat| seat.strong_count() > 0);
        names.seats.push(Arc::downgrade(&seat));
        Ok((seat, folder))
    }

    /// The folder of the database that has this name, if there is one. Without a log a folder is only what a crash has
    /// left.
    fn find(&self, names: &Names, name: &str) -> Result<Option<PathBuf>, Error> {
        if names.first.as_deref() == Some(name) {
            return Ok(Some(self.folder.clone()));
        }
        let folder = self.folder_of(name);
        let is_there = names.homes.contains_key(&folder) || folder.join("log").try_exists()?;
        Ok(is_there.then_some(folder))
    }

    /// Where the database with this name is, if it isn't the first one. A Mac takes `Shop` and `shop` for the same, and
    /// two ways to write an é. So only what is the same everywhere stays, and all else is the numbers of its bytes.
    fn folder_of(&self, name: &str) -> PathBuf {
        let is_safe = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-');
        let written = |byte| if is_safe(byte) { char::from(byte).to_string() } else { format!("%{byte:02x}") };
        self.folder.join("databases").join(name.bytes().map(written).collect::<String>())
    }

    /// Whether no other database can have this name. While the first one has none, a session can be in there by any name
    /// and give it that one with its next statement.
    fn is_taken(&self, names: &Names, name: &str) -> Result<bool, Error> {
        let is_in_use = names.seats().any(|seat| seat.name == name && seat.over().is_none());
        Ok(is_in_use || TEMPLATES.contains(&name) || self.find(names, name)?.is_some())
    }

    fn create(&self, name: &str) -> Result<(), Error> {
        let names = self.names();
        if name == ALWAYS || self.is_taken(&names, name)? {
            return Err(Error::new("42P04", format!("database \"{name}\" already exists")));
        }
        self.make(name).map(|_| ())
    }

    /// Makes an empty database, or one of what a crash has left. It is durable once this returns.
    fn make(&self, name: &str) -> Result<PathBuf, Error> {
        let folder = self.folder_of(name);
        Folder::open(&folder)?;
        Ok(folder)
    }
}

impl Seat {
    /// Why the session has to end, if it has to
    pub fn over(&self) -> Option<Error> {
        self.over.get().cloned()
    }

    /// Called before the session uses a table, and gives what to tell its client. `closes` is for a statement that drops
    /// the table or changes it as a whole.
    ///
    /// The first to come to an older database can be a test run, which begins with dropping all tables under a name of
    /// its own. So the first use can't be one of that kind.
    pub fn settle(&self, closes: bool) -> Result<Option<Error>, Error> {
        if self.is_settled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let (name, shown) = (&self.name, Name::new(&self.name, 0));
        let mut names = self.all.names();
        if let Some(error) = self.over() {
            return Err(error);
        }
        let mut notice = None;
        if names.first.is_none() {
            if names.is_older && closes {
                let error = format!("this database has no name yet, and \"{name}\" may be the wrong one");
                return Err(Error::new("55000", error)
                    .detail("Its tables are older than names. The first client that uses one gives it its name, but not by dropping or changing it.")
                    .hint(format!("If \"{name}\" is right, read a table first. If not, connect to \"{ALWAYS}\" and use CREATE DATABASE {shown}.")));
            }
            set_name(&self.all.folder, name)?;
            names.first = Some(name.clone());
            for other in names.seats().filter(|it| it.name != *name && Arc::ptr_eq(&it.home, &self.home)) {
                let why =
                    format!("The first client that used a table here has given this database the name \"{name}\".");
                let _ = other.over.set(terminated().detail(why));
            }
            let text = format!("the name of this database is \"{name}\" from now on");
            notice = names.is_older.then(|| Error::new("00000", text));
        }
        self.is_settled.store(true, Ordering::Relaxed);
        Ok(notice)
    }
}

/// Does what CREATE DATABASE says.
pub(crate) fn act(login: &Login, name: &Name, action: &DatabaseAction) -> Result<(), Error> {
    let Some(seat) = &login.seat else {
        let error = Error::unsupported(format!("{} outside of `lemmadb serve`", action.tag())).at(name.at);
        return Err(error.hint("Another folder is another database."));
    };
    match action {
        DatabaseAction::Create(options) => {
            check_options(options, &login.user)?;
            seat.all.create(&name.text)
        }
    }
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

/// The name of the first database in this folder, if it has one yet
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

/// Gives the first database in this folder a name. A crash leaves the one that it had before, or this one, which is
/// durable once this returns.
fn set_name(folder: &Path, name: &str) -> io::Result<()> {
    let draft = folder.join("name.new");
    remove(&draft)?;
    create(&draft, &[name.as_bytes(), b"\n"])?;
    fs::rename(&draft, folder.join("name")).map_err(about(&draft))?;
    flush(folder)
}
