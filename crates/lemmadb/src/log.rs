//! Where a database keeps its log.
//!
//! The engine turns each commit into bytes and stores nothing itself. Whoever hosts it
//! gives it a [`Log`]. [`Folder`] is the one for a database of its own: files in one
//! folder. A host that replicates its log implements the same four calls, and answers
//! `append` once its own rule for durable is met.
//!
//! None of this is proved. It is Rust over the operating system, and it is tested by
//! killing the program and by cutting and damaging the files.

use std::borrow::Cow;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A log that outlives the program.
///
/// After an error from `append` nobody can know what is stored, since the operating system
/// may have dropped it. The database then refuses all further work, and opening it again
/// reads what is really there. After an error from `replace` it reads the log at once, and
/// goes on if that is still the old one.
pub trait Log: Send {
    /// Everything that is stored. Called before anything else. Zeros at the end can be room for later commits.
    fn read(&mut self) -> io::Result<Vec<u8>>;

    /// Keeps the first `good` bytes, and the next `append` goes on from there. The rest, as [`used`] gives it, is
    /// what a crash left of an unfinished write, or damage. Returns once that is durable, and the good bytes too:
    /// a program that was killed can have left commits that were written and never flushed.
    fn cut(&mut self, good: u64, rest: &[u8]) -> io::Result<()>;

    /// Adds bytes to the end, and returns once they are durable.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Puts another log in place of this one. A crash at any moment leaves one or the other.
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// These bytes without the zeros at their end, which are room that nobody has used yet.
pub fn used(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().rposition(|byte| *byte != 0).map_or(0, |last| last + 1)]
}

/// A log in a folder that one program has open at a time.
///
/// | File | What it is |
/// |---|---|
/// | `log` | The log, and zeros as room for more. A file of this name that doesn't start like one is refused, and stays as it is. |
/// | `lock` | Locked while a program has the folder open. Without this file a second one could get in. |
/// | `log.new` | A new log that isn't finished. The next start deletes it. |
/// | `log.cut-N` | Bytes that recovery couldn't use, kept for a person to look at |
pub struct Folder {
    /// From the root on, so that it stays the same folder if the program moves to another one
    path: PathBuf,
    file: File,
    /// How many bytes of the log are durable
    len: u64,
    /// How long the file is. What is behind `len` is zero.
    room: u64,
    // The lock ends when this file is closed.
    _lock: File,
}

/// The engine starts each commit with these bytes, and so the log.
const START: &[u8] = b"LMW1";

/// The file's length is a multiple of this. If each commit made the file longer, each flush would have to store
/// the new length too, in another place of the disk, and take about twice as long.
const ROOM: u64 = 64 * 1024;

impl Folder {
    /// Opens the folder, and makes it if it isn't there. A second program gets `WouldBlock`.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Folder> {
        if !cfg!(unix) {
            // On Windows a program can't flush a folder, so a new name in one could be lost.
            let why = "LemmaDB keeps a database in a folder on Linux, macOS and other Unix systems only";
            return Err(io::Error::new(ErrorKind::Unsupported, why));
        }
        make(path.as_ref())?;
        let path = path.as_ref().canonicalize()?;
        let lock = open(&path.join("lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(ErrorKind::WouldBlock, format!("the database in {} is already open", path.display()))
            }
            TryLockError::Error(error) => about(&path)(error),
        })?;
        let file = open(&path.join("log"))?;
        check(&file).map_err(about(&path.join("log")))?;
        let draft = path.join("log.new");
        match fs::remove_file(&draft) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(about(&draft)(error)),
            _ => {}
        }
        flush(&path)?;
        let len = file.metadata()?.len();
        Ok(Folder { path, len, room: len, file, _lock: lock })
    }
}

/// Puts the path in front of an error, since the system's text leaves it out.
fn about(path: &Path) -> impl FnOnce(io::Error) -> io::Error {
    move |error| io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// Files that only the user who makes them can read, as PostgreSQL's
fn files() -> OpenOptions {
    let mut files = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut files, 0o600);
    files.read(true).write(true);
    files
}

fn open(path: &Path) -> io::Result<File> {
    files().create(true).truncate(false).open(path).map_err(about(path))
}

/// Refuses a file that is somebody else's, or so damaged that a person should look at it.
fn check(log: &File) -> io::Result<()> {
    let mut start = Vec::new();
    log.take(START.len() as u64).read_to_end(&mut start)?;
    // A crash in the first write can leave less than that.
    if START.starts_with(&start) {
        return Ok(());
    }
    Err(io::Error::new(ErrorKind::InvalidData, "this file isn't a log of LemmaDB"))
}

/// Writes a file that wasn't there and flushes it, or leaves none.
fn create(path: &Path, bytes: &[u8]) -> io::Result<File> {
    let mut file = files().create_new(true).open(path).map_err(about(path))?;
    match file.write_all(bytes).and_then(|()| file.sync_all()) {
        Ok(()) => Ok(file),
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(about(path)(error))
        }
    }
}

/// Makes the names in a folder durable, which the flush of a file doesn't do.
fn flush(folder: &Path) -> io::Result<()> {
    File::open(folder).and_then(|it| it.sync_all()).map_err(about(folder))
}

/// Makes a folder that only its user can look into.
fn make_private(folder: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(folder);
    #[cfg(not(unix))]
    fs::create_dir(folder)
}

/// Makes a folder and the missing ones above it. Each has a durable name before anything is in it.
fn make(folder: &Path) -> io::Result<()> {
    if !folder.is_dir() {
        if let Some(above) = folder.parent().filter(|it| !it.as_os_str().is_empty()) {
            make(above)?;
        }
        match make_private(folder) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(about(folder)(error)),
            _ => {}
        }
    }
    folder.canonicalize().map_err(about(folder))?.parent().map_or(Ok(()), flush)
}

impl Log for Folder {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_to_end(&mut bytes).map_err(about(&self.path.join("log")))?;
        Ok(bytes)
    }

    fn cut(&mut self, good: u64, rest: &[u8]) -> io::Result<()> {
        if !rest.is_empty() {
            let mut names = (1u64..).map(|n| self.path.join(format!("log.cut-{n}")));
            create(&names.find(|name| !name.exists()).expect("a folder can't hold 2^64 files"), rest)?;
            flush(&self.path)?;
            self.file.set_len(good).map_err(about(&self.path.join("log")))?;
            self.room = good;
        }
        self.file.sync_all().map_err(about(&self.path.join("log")))?;
        self.len = good;
        Ok(())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let end = self.len + bytes.len() as u64;
        let room = if end > self.room { end.next_multiple_of(ROOM) } else { self.room };
        let mut all = Cow::from(bytes);
        if room > self.room {
            // Real zeros, since the file system would note for a hole too when it gets its first bytes.
            all.to_mut().resize((room - self.len) as usize, 0);
        }
        let at = self.file.seek(SeekFrom::Start(self.len));
        // On a Mac, Rust asks the drive itself to flush (F_FULLFSYNC). A plain fsync there doesn't.
        let done = at.and_then(|_| self.file.write_all(&all)).and_then(|()| self.file.sync_data());
        if done.is_err() {
            // The system can go on showing bytes that the disk never got, and say nothing at the next
            // flush. So they go, before a new start takes them for stored. If this fails too, it changes nothing.
            let _ = self.file.set_len(self.len);
            return done.map_err(about(&self.path.join("log")));
        }
        (self.len, self.room) = (end, room);
        Ok(())
    }

    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        let draft = self.path.join("log.new");
        let file = create(&draft, bytes)?;
        if let Err(error) = fs::rename(&draft, self.path.join("log")) {
            let _ = fs::remove_file(&draft);
            return Err(about(&draft)(error));
        }
        self.file = file;
        self.len = bytes.len() as u64;
        self.room = self.len;
        // Until this is done, a power cut can bring the old log back.
        flush(&self.path)
    }
}

/// A log in memory, for a database that nobody needs to keep, and for tests.
#[derive(Default)]
pub struct Memory(pub Vec<u8>);

impl Log for Memory {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn cut(&mut self, good: u64, _rest: &[u8]) -> io::Result<()> {
        self.0.truncate(good as usize);
        Ok(())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0 = bytes.to_vec();
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A folder for one test, which is gone after it
    struct Place(PathBuf);

    impl Place {
        fn new(test: &str) -> Place {
            let path = std::env::temp_dir().join(format!("lemmadb-{}-{test}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Place(path)
        }

        /// Opens the folder as the database does, with this many good bytes, and gives all that it had.
        fn open(&self, good: usize) -> (Folder, Vec<u8>) {
            let mut folder = Folder::open(&self.0).unwrap();
            let bytes = folder.read().unwrap();
            folder.cut(good as u64, used(&bytes[good..])).unwrap();
            (folder, used(&bytes).to_vec())
        }

        /// The log's file has this many blocks, used or not.
        #[track_caller]
        fn is_long(&self, blocks: u64) {
            assert_eq!(fs::metadata(self.0.join("log")).unwrap().len(), blocks * ROOM);
        }

        /// What is in a file, without the room at its end
        fn has(&self, name: &str) -> Option<Vec<u8>> {
            fs::read(self.0.join(name)).ok().map(|bytes| used(&bytes).to_vec())
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn one_program_at_a_time_has_a_folder() {
        let place = Place::new("lock");
        let (mut first, _) = place.open(0);
        first.append(b"LMW1 one").unwrap();
        fs::write(place.0.join("log.new"), "the first program may be writing this").unwrap();
        let error = Folder::open(&place.0).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert!(place.has("log.new").is_some(), "the second one touched what isn't its own");
        first.append(b" two").unwrap();
        drop(first);
        assert_eq!(place.open(12).1, b"LMW1 one two");
        assert_eq!(place.has("log.new"), None);
    }

    #[test]
    fn what_is_cut_off_is_kept() {
        let place = Place::new("cut");
        place.open(0).0.append(b"LMW1, bad").unwrap();
        place.open(4).0.append(b" and new").unwrap();
        place.is_long(1);
        assert_eq!(place.has("log.cut-1").unwrap(), b", bad");
        place.open(8);
        assert_eq!(place.has("log.cut-1").unwrap(), b", bad");
        assert_eq!(place.has("log.cut-2").unwrap(), b" new");
        assert_eq!(place.open(8).1, b"LMW1 and");
        assert_eq!(place.has("log.cut-3"), None);
    }

    #[test]
    fn the_file_has_room_for_the_next_commits() {
        let place = Place::new("room");
        let (mut folder, _) = place.open(0);
        folder.append(b"LMW1").unwrap();
        place.is_long(1);
        folder.append(&vec![b'+'; ROOM as usize - 4]).unwrap();
        place.is_long(1);
        // This commit ends with a zero, which is no room.
        folder.append(b"-\0").unwrap();
        place.is_long(2);
        let good = ROOM as usize + 2;
        drop(folder);
        let (mut folder, bytes) = place.open(good);
        assert_eq!((bytes.len(), bytes.last()), (good - 1, Some(&b'-')));
        place.is_long(2);
        folder.append(b"next").unwrap();
        assert!(place.has("log").unwrap().ends_with(b"+-\0next"));
        folder.append(&vec![b'+'; 3 * ROOM as usize]).unwrap();
        place.is_long(5);
        assert_eq!(place.has("log.cut-1"), None);
    }

    #[test]
    fn a_new_log_takes_the_place_of_the_old() {
        let place = Place::new("replace");
        let (mut folder, _) = place.open(0);
        folder.append(b"a long log").unwrap();
        folder.replace(b"short").unwrap();
        assert_eq!(place.has("log").unwrap(), b"short");
        folder.append(b"er").unwrap();
        place.is_long(1);
        // A folder is in the way, first of the new file and then of its last name. The old log goes on.
        fs::rename(place.0.join("log"), place.0.join("old")).unwrap();
        for name in ["log.new", "log"] {
            fs::create_dir(place.0.join(name)).unwrap();
            assert!(folder.replace(b"new").unwrap_err().to_string().contains("/log.new: "));
            fs::remove_dir(place.0.join(name)).unwrap();
        }
        assert_eq!(place.has("log.new"), None);
        fs::rename(place.0.join("old"), place.0.join("log")).unwrap();
        assert_eq!(used(&folder.read().unwrap()), b"shorter");
        folder.append(b" and longer").unwrap();
        assert_eq!(place.has("log").unwrap(), b"shorter and longer");
        folder.replace(b"LMW1 new").unwrap();
        folder.append(b"er").unwrap();
        drop(folder);
        assert_eq!(place.open(10).1, b"LMW1 newer");
        assert_eq!(place.has("log.new"), None);
    }

    #[test]
    fn a_file_that_is_no_log_stays_as_it_is() {
        let place = Place::new("other");
        fs::write(place.0.join("log"), "notes").unwrap();
        let error = Folder::open(&place.0).err().unwrap().to_string();
        assert!(error.ends_with("/log: this file isn't a log of LemmaDB"), "{error}");
        assert_eq!(place.has("log").unwrap(), b"notes");
        // A crash in the first write of a real log leaves less than a whole commit.
        let mut db = lemmadb_core::lemma_core::Db::new();
        db.create_table(1).unwrap();
        for length in [0, 1, 4, 5] {
            fs::write(place.0.join("log"), &db.log()[..length]).unwrap();
            Folder::open(&place.0).unwrap();
        }
    }

    #[test]
    fn missing_folders_are_made() {
        let place = Place::new("make");
        let deep = place.0.join("a/b/../c/db");
        for _ in 0..2 {
            assert_eq!(Folder::open(&deep).unwrap().path, place.0.canonicalize().unwrap().join("a/c/db"));
        }
        // The same folder by a path from where the program is now, which would lead elsewhere from elsewhere
        let up = "../".repeat(std::env::current_dir().unwrap().components().count());
        let near = Path::new(&up).join(deep.strip_prefix("/").unwrap());
        assert_eq!(Folder::open(near).unwrap().path, place.0.canonicalize().unwrap().join("a/c/db"));
    }

    #[test]
    fn an_error_names_the_file() {
        let place = Place::new("error");
        let text = |path: PathBuf| Folder::open(path).err().unwrap().to_string();
        fs::write(place.0.join("file"), "").unwrap();
        assert!(text(place.0.join("file")).contains("/file/lock: "));
        assert!(text(place.0.join("file/db")).contains("/file/db: "));
        let closed = place.0.join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, PermissionsExt::from_mode(0o555)).unwrap();
        // Permissions don't stop root.
        if fs::write(closed.join("probe"), "").is_err() {
            assert!(text(closed.clone()).contains("/closed/lock: "));
            assert!(text(closed.join("db")).contains("/closed/db: "));
        }
    }
}
