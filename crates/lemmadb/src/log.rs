//! Where a database keeps its log.
//!
//! The engine turns each commit into bytes and stores nothing itself. Whoever hosts it
//! gives it a [`Log`]. [`Folder`] is the one that the program uses: files in one folder.
//! Whoever wants to keep the log somewhere else implements the same four calls. There,
//! too, `append` may only return once the bytes are safe.
//!
//! The engine chooses the next append operation. The Rust that performs it and reports success
//! is tested by killing the program and by cutting and damaging the files.

use lemmadb_core::lemma_wal::{MAX_PAYLOAD, crc32c, recover};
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
    /// The log, and whatever a crash has left behind it. Called before anything else, and then whenever somebody wants
    /// to see it.
    fn read(&mut self) -> io::Result<Vec<u8>>;

    /// Splits what `read` gave in two. The log stays, and the next `append` goes on from its end. The rest is what a
    /// crash left of an unfinished write, or damage. Returns once that is durable, and all of the log too: a program
    /// that was killed can have left commits that were written and never flushed.
    fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()>;

    /// Adds bytes to the end, [`MOST`] or less, and returns once they are durable.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Puts another log in place of this one. A crash at any moment leaves one or the other.
    ///
    /// It has one state of the database in several commits, so less than all of these bytes can have half of a
    /// transaction. If some of them are lost later, `cut` has to give an error and change nothing.
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// A log in a folder that one program has open at a time.
///
/// | File | What it is |
/// |---|---|
/// | `log` | The log, as the next table shows it. A file of this name that doesn't start like one is refused, and stays as it is. |
/// | `lock` | Locked while a program has the folder open. Without this file a second one could get in. |
/// | `log.first` | Made before `lock`, and renamed to `log` once that is written. So a folder with a `lock` and neither of these has lost its log. |
/// | `log.new` | A new log that isn't finished. The next start deletes it. |
/// | `log.cut-N` | Bytes that recovery couldn't use, kept for a person to look at |
/// | `name` | What a server with [several databases](crate::databases) calls this one |
/// | `name.new` | A name that isn't finished. The next one takes its place. |
/// | `databases` | The others of that server, each in a folder like this one |
///
/// | Bytes of `log` | What they are |
/// |---|---|
/// | 0 to 7 | `LemmaDB1`. Another digit would say that the rest has another form. |
/// | 8 to 15 | How many bytes of the log were written in one piece when the file was made, the highest byte first |
/// | 16 to 19 | The CRC-32C of the 16 bytes before, the highest byte first |
/// | from 20 on | The log as the engine gives it |
/// | the next one | The end mark, a 1. It is written together with the commit before it, and the next one is written over it. |
/// | the rest | Zeros, as room for more |
///
/// The end mark tells the zeros at the end of a commit from the room. So what a killed program leaves of a commit
/// reaches the engine without zeros in the place of the rest, and can't look whole. A power cut can also leave later
/// bytes of a commit without those before them, and that only the checksum shows.
pub struct Folder {
    /// From the root on, so that it stays the same folder if the program moves to another one
    path: PathBuf,
    file: File,
    head: Head,
    /// How many bytes of the log are durable
    len: u64,
    /// How long the file is
    room: u64,
    /// The lock ends when this file is closed.
    lock: File,
}

/// What stands before the log in its file
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
    /// How many bytes that takes. It is none in a file from before version 0.1.
    pub size: usize,
    /// So many bytes of the log were written in one piece. Fewer of them can have half of a transaction.
    pub whole: u64,
}

const HEAD: usize = 20;
/// The first bytes of the file
const FORM: &[u8] = b"LemmaDB1";
/// What stands behind the last commit
const MARK: u8 = 1;
/// The engine starts each commit with these bytes. So a file from before version 0.1 does too.
const COMMIT: &[u8] = b"LMW1";
/// How many bytes the engine puts before what a commit does: these four, the length, the number and the checksum
pub const BEFORE_COMMIT: usize = 20;
/// The most that one `append` gets, which is enough for any commit
pub const MOST: usize = BEFORE_COMMIT + MAX_PAYLOAD;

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
        let [first, was_here] = ["log.first", "lock"].map(|name| path.join(name));
        if !was_here.try_exists().map_err(about(&was_here))? {
            files().create(true).truncate(false).open(&first).map_err(about(&first))?;
            // Otherwise a power cut could leave the `lock` alone, and that would look as if the log was lost.
            flush(&path)?;
        }
        let lock = lock(&path)?;
        // For a second after a Mac has changed the log, a container on it can see the new bytes with the old length.
        // The last commit looks torn then, and would be cut off. A list of the folder brings the length up to date,
        // which `tests/turns.py` shows.
        fs::read_dir(&path).map_err(about(&path))?.count();
        let found = find(&path.join("log"))?;
        remove(&path.join("log.new"))?;
        let (head, file) = match found {
            Some(found) => {
                // A second program that began at the same moment can have left it. It would hide a loss later on.
                remove(&first)?;
                found
            }
            None if first.try_exists()? && !path.join("name").try_exists()? => begin(&path)?,
            None => {
                let why = "this file isn't there, but a database was in this folder, so its log is lost. Go back to a \
                           backup, or use another folder.";
                return Err(about(&path.join("log"))(io::Error::new(ErrorKind::InvalidData, why)));
            }
        };
        flush(&path)?;
        let room = file.metadata()?.len();
        Ok(Folder { path, file, head, len: 0, room, lock })
    }

    fn log(&self) -> PathBuf {
        self.path.join("log")
    }

    /// Looks whether `lock` and `log` are still the files that this program has opened. No lock keeps anybody from
    /// moving or deleting them, and then a new database can take their place.
    fn check_files(&self) -> io::Result<()> {
        for (name, opened) in [("lock", &self.lock), ("log", &self.file)] {
            let path = self.path.join(name);
            if !is_at(&path, opened).map_err(about(&path))? {
                let why = "this file or its folder was moved or deleted, or another program has the database open too";
                return Err(about(&path)(io::Error::other(why)));
            }
        }
        Ok(())
    }

    /// Looks whether nobody else has written behind the last commit, either. A container and the Mac that it runs on
    /// don't see each other's locks, and two machines on one network drive may not.
    fn check(&self) -> io::Result<()> {
        self.check_files()?;
        // A log from before version 0.1 has no mark. Nothing is added to it, and it is only replaced.
        if self.head.size == 0 {
            return Ok(());
        }
        self.expect(self.behind(self.len, 8)?.strip_prefix(&[MARK]).is_some_and(is_room))
    }

    /// The same at a start, where the log has to end as `read` has found it. If the log is long, that was seconds ago,
    /// and a program that doesn't see the lock can have gone on committing.
    fn check_since_read(&self, mut len: u64, rest: &[u8]) -> io::Result<()> {
        self.check_files()?;
        // After damage the rest can be long, so this never has all of it in memory again.
        for part in rest.chunks(1 << 20) {
            self.expect(self.behind(len, part.len() as u64)? == part)?;
            len += part.len() as u64;
        }
        let end = self.behind(len, u64::MAX)?;
        self.expect(is_room(end.strip_prefix(&[MARK]).unwrap_or(&end)))
    }

    /// What the file has behind this many bytes of the log, but no more than `most` bytes of it
    fn behind(&self, len: u64, most: u64) -> io::Result<Vec<u8>> {
        let look = |mut file: &File| {
            let mut found = Vec::new();
            file.seek(SeekFrom::Start(self.head.size as u64 + len))?;
            file.take(most).read_to_end(&mut found)?;
            Ok(found)
        };
        // In a container, a file that is open can go on showing what it had before somebody else wrote to it. So this
        // opens it anew.
        let found = match File::open(self.log()) {
            // EMFILE and ENFILE: clients have taken all files that there can be. That is no reason to stop.
            Err(error) if matches!(error.raw_os_error(), Some(23 | 24)) => look(&self.file),
            file => file.and_then(|file| look(&file)),
        };
        found.map_err(about(&self.log()))
    }

    fn expect(&self, is_ours: bool) -> io::Result<()> {
        let other = || about(&self.log())(io::Error::other("another program has written to this log"));
        is_ours.then_some(()).ok_or_else(other)
    }

    /// Writes the end mark behind this many bytes of the log.
    fn mark(&mut self, len: u64) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(HEAD as u64 + len))?;
        self.file.write_all(&[MARK])
    }

    /// Writes the last bytes of the log anew, as many as one `append` can have written.
    ///
    /// After a flush that failed, the system can go on showing bytes that the disk never got, and say nothing at the
    /// next flush. If the program was killed right then, nobody has taken them away. So a start doesn't believe that
    /// what it has read there is stored, or will be with the next flush.
    fn write_again(&mut self, log: &[u8]) -> io::Result<()> {
        // The bytes that were written in one piece took their place only after their flush.
        let from = log.len().saturating_sub(MOST).max(self.head.whole as usize);
        self.file.seek(SeekFrom::Start((HEAD + from) as u64))?;
        self.file.write_all(&log[from..])
    }

    /// Takes away all that is behind this many bytes of the log.
    fn end_at(&mut self, len: u64) -> io::Result<()> {
        self.mark(len)?;
        // If only the new length got to the disk, zeros at the end of the last commit would look like room.
        self.file.sync_data()?;
        self.file.set_len(HEAD as u64 + len + 1)
    }
}

fn is_room(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| *byte == 0)
}

/// The first free name in a folder for bytes from the end of its log that recovery can't use
pub fn place_for_rest(folder: &Path) -> PathBuf {
    let mut names = (1u64..).map(|n| folder.join(format!("log.cut-{n}")));
    names.find(|name| !name.exists()).expect("a folder can't hold 2^64 files")
}

/// The log in the bytes of its file, and the head before it. The end mark and the room are left out, so only what a
/// crash has left of the last write can stand behind the log, or damage.
pub fn inside(file: &[u8]) -> io::Result<(Head, &[u8])> {
    let head = Head::read(file)?;
    let bytes = &file[head.size..];
    // In an old file no mark tells the zeros of the last commit from the room, so they count if they make it whole. A
    // copy without its head is read as an old file too, and has a mark.
    let sure = if head.size == 0 { recover(bytes).1 } else { 0 };
    let last = bytes[sure..].iter().rposition(|byte| *byte != 0);
    let used = &bytes[..last.map_or(sure, |last| sure + last + 1)];
    let is_marked = used.len() > sure && used.last() == Some(&MARK);
    Ok((head, &used[..used.len() - usize::from(is_marked)]))
}

impl Head {
    /// The same head as it stands in the file
    fn bytes(self) -> Vec<u8> {
        let mut bytes = [FORM, &self.whole.to_be_bytes()].concat();
        bytes.extend(crc32c(&bytes).to_be_bytes());
        bytes
    }

    /// Reads the head from a file, of which the first 20 bytes are enough.
    fn read(file: &[u8]) -> io::Result<Head> {
        // One letter could be the beginning of an old log or of a head, so it isn't taken for either.
        if file.starts_with(COMMIT) || file.len() > 1 && COMMIT.starts_with(file) {
            return Ok(Head { size: 0, whole: 0 });
        }
        if let Some(whole) = file.get(8..16) {
            let whole = u64::from_be_bytes(whole.try_into().expect("these are eight bytes"));
            let head = Head { size: HEAD, whole };
            if file.starts_with(&head.bytes()) {
                return Ok(head);
            }
        }
        let (kind, why) = match file.strip_prefix(b"LemmaDB") {
            Some([b'0' | b'2'..=b'9', ..]) => (
                ErrorKind::Unsupported,
                "this log has a form that this version of LemmaDB doesn't know. A newer version may have written it, \
                 and that one can open the database. The log wasn't changed.",
            ),
            // No crash leaves this, but a copy that failed does. Taken for a new database, it would hide the loss.
            _ if file.is_empty() => {
                (ErrorKind::InvalidData, "this file is empty, so its log is lost or was never written")
            }
            _ if file.starts_with(FORM) || FORM.starts_with(file) => {
                (ErrorKind::InvalidData, "the first 20 bytes of this log are damaged")
            }
            _ if file.iter().take(HEAD).all(|byte| *byte == 0) => {
                (ErrorKind::InvalidData, "this file begins with zeros, so its log is lost or was never written")
            }
            _ => (ErrorKind::InvalidData, "this file isn't a log of LemmaDB"),
        };
        Err(io::Error::new(kind, why))
    }
}

/// Puts the path in front of an error, since the system's text leaves it out.
pub(crate) fn about(path: &Path) -> impl FnOnce(io::Error) -> io::Error {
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

/// Keeps other programs out of the folder for as long as this file is open.
pub(crate) fn lock(folder: &Path) -> io::Result<File> {
    let path = folder.join("lock");
    let lock = files().create(true).truncate(false).open(&path).map_err(about(&path))?;
    lock.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::Error::new(
            ErrorKind::WouldBlock,
            format!(
                "the database in {} is already open. Don't delete its file `lock`, since two programs at once \
                 would lose each other's commits.",
                folder.display()
            ),
        ),
        TryLockError::Error(error) => about(folder)(error),
    })?;
    Ok(lock)
}

/// Opens the log, if there is one. A file that is somebody else's, or that a person should look at, is an error.
fn find(log: &Path) -> io::Result<Option<(Head, File)>> {
    let file = match files().open(log) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        file => file.map_err(about(log))?,
    };
    let mut start = Vec::new();
    let head = (&file).take(HEAD as u64).read_to_end(&mut start).and_then(|_| Head::read(&start));
    Ok(Some((head.map_err(about(log))?, file)))
}

/// Writes the log of a new database. It gets its name as a whole, so a crash never leaves a part of a head there. What a
/// crash has left in the draft goes, since it can be from a database that was dropped. The draft itself always stays,
/// or a crash right then would look like a loss.
fn begin(folder: &Path) -> io::Result<(Head, File)> {
    let (draft, head) = (folder.join("log.first"), Head { size: HEAD, whole: 0 });
    let written = files().truncate(true).open(&draft).and_then(|mut file| {
        file.write_all(&[&head.bytes()[..], &[MARK]].concat())?;
        file.sync_all()?;
        fs::rename(&draft, folder.join("log"))?;
        Ok(file)
    });
    Ok((head, written.map_err(about(&draft))?))
}

/// Writes a new log and puts it in place of the old one. The folder isn't flushed yet.
///
/// Writing can take seconds. So `check` is asked right before the new log takes the place of the other.
pub(crate) fn put(folder: &Path, log: &[u8], check: impl FnOnce() -> io::Result<()>) -> io::Result<File> {
    let draft = folder.join("log.new");
    let head = Head { size: HEAD, whole: log.len() as u64 };
    let file = create(&draft, &[&head.bytes(), log, &[MARK]])?;
    let done = check().and_then(|()| fs::rename(&draft, folder.join("log")).map_err(about(&draft)));
    if done.is_err() && is_at(&draft, &file).unwrap_or(false) {
        let _ = fs::remove_file(&draft);
    }
    done.map(|()| file)
}

/// Whether the file that was opened still has this name
fn is_at(path: &Path, opened: &File) -> io::Result<bool> {
    match fs::metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        there => Ok(id(&there?) == id(&opened.metadata()?)),
    }
}

/// The disk of a file and its number there, which it keeps under another name
fn id(file: &fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    return (std::os::unix::fs::MetadataExt::dev(file), std::os::unix::fs::MetadataExt::ino(file));
    // Nobody can open a folder there.
    #[cfg(not(unix))]
    (0, file.len())
}

/// Writes a file that wasn't there and flushes it, or leaves none.
pub(crate) fn create(path: &Path, parts: &[&[u8]]) -> io::Result<File> {
    let mut file = files().create_new(true).open(path).map_err(about(path))?;
    let written = parts.iter().try_for_each(|part| file.write_all(part));
    match written.and_then(|()| file.sync_all()) {
        Ok(()) => Ok(file),
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(about(path)(error))
        }
    }
}

/// Deletes a file, if it is there.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(about(path)(error)),
        _ => Ok(()),
    }
}

/// Makes the names in a folder durable, which the flush of a file doesn't do.
pub(crate) fn flush(folder: &Path) -> io::Result<()> {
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

/// Only report a completion after the corresponding call succeeds.
fn write_and_sync<T: Write>(file: &mut T, bytes: &[u8], sync: impl Fn(&T) -> io::Result<()>) -> io::Result<()> {
    use lemmadb_core::lemma_wal::{STORED, SYNC, WRITE, io_step};

    let mut waiting = WRITE;
    loop {
        let finished = match waiting {
            WRITE => {
                file.write_all(bytes)?;
                WRITE
            }
            SYNC => {
                sync(file)?;
                SYNC
            }
            STORED => return Ok(()),
            _ => return Err(io::Error::other("invalid log write order")),
        };
        waiting = io_step(waiting, finished);
    }
}

impl Log for Folder {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        self.check_files()?;
        let mut file = Vec::new();
        let done = self.file.seek(SeekFrom::Start(0)).and_then(|_| self.file.read_to_end(&mut file));
        let found = done.and_then(|_| inside(&file)).map_err(about(&self.log()))?;
        let (start, len) = (found.0.size, found.1.len());
        file.truncate(start + len);
        file.drain(..start);
        Ok(file)
    }

    fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
        let (good, whole) = (log.len() as u64, self.head.whole);
        if good < whole {
            let why = format!(
                "{whole} bytes of this log were written in one piece, and only the first {good} are there and good. \
                 They can have half of a transaction, so the database doesn't open. The log wasn't changed. Go back \
                 to a backup. https://lemmadb.com/docs/crash says how to look at what is left."
            );
            return Err(about(&self.log())(io::Error::new(ErrorKind::InvalidData, why)));
        }
        self.check_since_read(good, rest)?;
        if !rest.is_empty() {
            create(&place_for_rest(&self.path), &[rest])?;
            flush(&self.path)?;
        }
        if self.head.size == 0 {
            // An old log may have been written in one piece or not. Nobody can tell, so from now on it has to be whole.
            return self.replace(log);
        }
        self.write_again(log).map_err(about(&self.log()))?;
        // Up to here the log is as it was. What follows would harm a commit that somebody else has added meanwhile.
        self.check_since_read(good, rest)?;
        // The last commit can be on the disk without its mark, so this writes one in any case.
        let done = if rest.is_empty() { self.mark(good) } else { self.end_at(good) };
        done.and_then(|()| self.file.sync_all()).map_err(about(&self.log()))?;
        self.len = good;
        self.room = self.file.metadata()?.len();
        Ok(())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.check()?;
        let start = HEAD as u64 + self.len;
        let mut all = [bytes, &[MARK]].concat();
        let end = start + all.len() as u64;
        if end > self.room {
            // Real zeros, since the file system would note for a hole too when it gets its first bytes.
            all.resize((end.next_multiple_of(ROOM) - start) as usize, 0);
        }
        let at = self.file.seek(SeekFrom::Start(start));
        // On a Mac, Rust asks the drive itself to flush (F_FULLFSYNC). A plain fsync there doesn't.
        let done = at.and_then(|_| write_and_sync(&mut self.file, &all, File::sync_data));
        if done.is_err() {
            // Nobody was told of these bytes, so they go. A new start would have to keep them, and on a full disk it
            // couldn't. This may fail too, and then nothing is lost: the byte behind the last commit stays in any case,
            // as the mark or as the first of the new bytes.
            let _ = self.mark(self.len);
            let _ = self.file.set_len(start + 1);
            return done.map_err(about(&self.log()));
        }
        // Another program that looked at the same moment as this one can have written to the same place since.
        let first = &bytes[..bytes.len().min(BEFORE_COMMIT)];
        self.expect(self.behind(self.len, first.len() as u64)? == first)?;
        self.len += bytes.len() as u64;
        self.room = self.room.max(start + all.len() as u64);
        Ok(())
    }

    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.check()?;
        self.file = put(&self.path, bytes, || self.check())?;
        self.len = bytes.len() as u64;
        self.head = Head { size: HEAD, whole: self.len };
        self.room = HEAD as u64 + self.len + 1;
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
    fn cut(&mut self, log: &[u8], _rest: &[u8]) -> io::Result<()> {
        self.0.truncate(log.len());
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
    use lemmadb_core::lemma_wal::append_frame;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::time::{Duration, Instant};
    use std::{iter, thread};

    #[test]
    fn only_a_complete_write_can_reach_sync_and_its_error_reaches_the_caller() {
        let mut short = [0; 2];
        let failed = write_and_sync(&mut &mut short[..], b"abc", |_| panic!("synced a short write"));
        assert_eq!(failed.unwrap_err().kind(), ErrorKind::WriteZero);
        assert_eq!(&short, b"ab");

        let mut bytes = Vec::new();
        let failed = write_and_sync(&mut bytes, b"abc", |written| {
            assert_eq!(written, b"abc");
            Err(ErrorKind::Other.into())
        });
        assert_eq!(failed.unwrap_err().kind(), ErrorKind::Other);

        let calls = std::cell::Cell::new(0);
        write_and_sync(&mut bytes, b"def", |written| {
            assert_eq!(written, b"abcdef");
            calls.set(calls.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(calls.get(), 1);
    }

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
            folder.cut(&bytes[..good], &bytes[good..]).unwrap();
            (folder, bytes)
        }

        /// What is in a file
        fn has(&self, name: &str) -> Option<Vec<u8>> {
            fs::read(self.0.join(name)).ok()
        }

        /// The log in its file, which has this many bytes in one piece and ends as it should.
        #[track_caller]
        fn is(&self, whole: usize, log: &[u8]) {
            let file = self.has("log").unwrap();
            let end = HEAD + log.len();
            assert_eq!(inside(&file).unwrap(), (Head { size: HEAD, whole: whole as u64 }, log));
            assert_eq!((file[end], file[end + 1..].iter().all(|byte| *byte == 0)), (MARK, true));
        }

        /// The log's file has this many blocks, used or not.
        #[track_caller]
        fn is_long(&self, blocks: u64) {
            assert_eq!(fs::metadata(self.0.join("log")).unwrap().len(), blocks * ROOM);
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A file with this log, as `replace` writes it if `whole` is its length
    fn file(whole: usize, log: &[u8]) -> Vec<u8> {
        [&Head { size: HEAD, whole: whole as u64 }.bytes(), log, &[MARK]].concat()
    }

    /// The commits of a log that say this
    fn commits(all: &[&[u8]]) -> Vec<u8> {
        let mut log = Vec::new();
        for (commit, number) in all.iter().zip(1..) {
            assert!(append_frame(&mut log, number, commit));
        }
        log
    }

    #[test]
    fn one_program_at_a_time_has_a_folder() {
        let place = Place::new("lock");
        let (mut first, _) = place.open(0);
        first.append(b"one").unwrap();
        fs::write(place.0.join("log.new"), "the first program may be writing this").unwrap();
        let error = Folder::open(&place.0).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert!(place.has("log.new").is_some(), "the second one touched what isn't its own");
        first.append(b" two").unwrap();
        drop(first);
        assert_eq!(place.open(7).1, b"one two");
        assert_eq!(place.has("log.new"), None);
    }

    /// The file has a whole head as soon as it is there, so one without it never comes from a crash.
    #[test]
    fn a_new_log_begins_with_a_head() {
        let place = Place::new("new");
        // A crash can leave a part of the draft, or all of a log that nobody has any more.
        let dropped = file(3, b"old");
        let cases: [&[(&str, &[u8])]; 4] = [
            &[],
            &[("log.first", b"")],
            &[("log.first", b"Lem"), ("lock", b"")],
            &[("log.first", &dropped), ("lock", b""), ("log.new", b"Lem")],
        ];
        for (number, left) in cases.into_iter().enumerate() {
            let place = Place(place.0.join(number.to_string()));
            fs::create_dir(&place.0).unwrap();
            left.iter().for_each(|(name, bytes)| fs::write(place.0.join(name), bytes).unwrap());
            let folder = Folder::open(&place.0).unwrap();
            assert_eq!(place.has("log").unwrap(), file(0, b""));
            drop(folder);
            assert_eq!(place.open(0).1, b"");
            place.is(0, b"");
            assert_eq!(["log.first", "log.new", "log.cut-1"].map(|name| place.has(name)), [None, None, None]);
        }
    }

    /// A new database in its place would hide the loss.
    #[test]
    fn a_lost_log_is_noticed() {
        let place = Place::new("lost");
        for (lost, name) in [(&["log"][..], ""), (&["log"], "shop"), (&["log", "lock"], "shop")] {
            let place = Place(place.0.join(format!("{}{name}", lost.len())));
            // This one began at the same moment, and lost.
            drop(Folder::open(&place.0).unwrap());
            fs::write(place.0.join("log.first"), "").unwrap();
            place.open(0).0.append(b"one").unwrap();
            if !name.is_empty() {
                fs::write(place.0.join("name"), name).unwrap();
            }
            lost.iter().for_each(|name| fs::remove_file(place.0.join(name)).unwrap());
            for _ in 0..2 {
                let error = Folder::open(&place.0).err().unwrap().to_string();
                assert!(error.contains("/log: this file isn't there, but a database was in this folder"), "{error}");
                assert_eq!(place.has("log"), None);
            }
        }
        // Without its lock nothing is lost.
        let place = Place(place.0.join("copy"));
        place.open(0).0.append(b"one").unwrap();
        fs::remove_file(place.0.join("lock")).unwrap();
        assert_eq!(place.open(3).1, b"one");
    }

    #[test]
    fn what_is_cut_off_is_kept() {
        let place = Place::new("cut");
        place.open(0).0.append(b"good, bad").unwrap();
        place.open(4).0.append(b" and new").unwrap();
        place.is_long(1);
        assert_eq!(place.has("log.cut-1").unwrap(), b", bad");
        place.open(8);
        assert_eq!(place.has("log.cut-1").unwrap(), b", bad");
        assert_eq!(place.has("log.cut-2").unwrap(), b" new");
        assert_eq!(place.has("log").unwrap(), file(0, b"good and"));
        assert_eq!(place.open(8).1, b"good and");
        assert_eq!(place.has("log.cut-3"), None);
    }

    /// The last commit can reach the disk as a whole, and the byte behind it not.
    #[test]
    fn a_missing_end_mark_is_written_again() {
        let place = Place::new("mark");
        let log = commits(&[b"one"]);
        for room in [0, 500] {
            let file = [&file(0, &log)[..HEAD + log.len()], &vec![0; room]].concat();
            fs::write(place.0.join("log"), file).unwrap();
            assert_eq!(place.open(log.len()).1, log);
            place.is(0, &log);
            assert_eq!(place.has("log.cut-1"), None);
        }
    }

    #[test]
    fn the_file_has_room_for_the_next_commits() {
        let place = Place::new("room");
        let (mut folder, _) = place.open(0);
        folder.append(b"first").unwrap();
        place.is_long(1);
        // With the head and the end mark, this uses up the room to its last byte.
        let mut log = [&b"first"[..], &vec![b'+'; ROOM as usize - HEAD - 6]].concat();
        folder.append(&log[5..]).unwrap();
        place.is_long(1);
        place.is(0, &log);
        // The first three end as the room does, or as the end mark.
        let more: [(&[u8], u64); 4] = [(b"-\0\0", 2), (b"-\x01", 2), (b"\x01\0", 2), (&[b'+'; 3 * ROOM as usize], 5)];
        for (commit, blocks) in more {
            folder.append(commit).unwrap();
            log.extend(commit);
            place.is_long(blocks);
            drop(folder);
            let bytes;
            (folder, bytes) = place.open(log.len());
            assert_eq!(bytes, log);
            place.is_long(blocks);
        }
        place.is(0, &log);
        assert_eq!(place.has("log.cut-1"), None);
    }

    #[test]
    fn a_new_log_takes_the_place_of_the_old() {
        let place = Place::new("replace");
        let (mut folder, _) = place.open(0);
        folder.append(b"a long log").unwrap();
        folder.replace(b"short").unwrap();
        assert_eq!(place.has("log").unwrap(), file(5, b"short"));
        folder.append(b"er").unwrap();
        place.is_long(1);
        // Something is in the way of the new file. The old log goes on.
        fs::create_dir(place.0.join("log.new")).unwrap();
        assert!(folder.replace(b"new").unwrap_err().to_string().contains("/log.new: "));
        fs::remove_dir(place.0.join("log.new")).unwrap();
        assert_eq!(folder.read().unwrap(), b"shorter");
        folder.append(b" and longer").unwrap();
        place.is(5, b"shorter and longer");
        folder.replace(b"new").unwrap();
        folder.append(b"er").unwrap();
        drop(folder);
        assert_eq!(place.open(5).1, b"newer");
        place.is(3, b"newer");
        assert_eq!(place.has("log.new"), None);
    }

    /// Whoever takes the folder away or writes to it, this program stops there and changes nothing.
    #[test]
    fn a_folder_that_is_no_longer_ours_is_left_alone() {
        let place = Place::new("ours");
        let (db, aside) = (place.0.join("db"), place.0.join("aside"));
        let remove_lock = || fs::remove_file(db.join("lock")).unwrap();
        let move_away = || fs::rename(&db, &aside).unwrap();
        let open_too = || drop(Folder::open(&db).unwrap());
        let write_log = || {
            fs::write(db.join("log.new"), file(3, b"new")).unwrap();
            fs::rename(db.join("log.new"), db.join("log")).unwrap();
        };
        let write_behind = || {
            let mut log = files().open(db.join("log")).unwrap();
            log.seek(SeekFrom::Start(HEAD as u64 + 3)).unwrap();
            log.write_all(b"LMW1").unwrap();
        };
        let cases: [(&str, &dyn Fn()); 6] = [
            ("/db/lock: this file or its folder was moved", &remove_lock),
            ("/db/lock: this file or its folder was moved", &|| (remove_lock(), open_too()).1),
            ("/db/lock: this file or its folder was moved", &move_away),
            ("/db/lock: this file or its folder was moved", &|| (move_away(), open_too()).1),
            ("/db/log: this file or its folder was moved", &write_log),
            ("/db/log: another program has written to this log", &write_behind),
        ];
        for ((why, happens), replaces) in cases.iter().flat_map(|case| [(case, false), (case, true)]) {
            let mut folder = Folder::open(&db).unwrap();
            folder.cut(b"", b"").unwrap();
            folder.append(b"one").unwrap();
            happens();
            let before = (contents(&db), contents(&aside));
            let done = if replaces { folder.replace(b"two") } else { folder.append(b"two") };
            assert!(done.unwrap_err().to_string().contains(why), "{why}");
            assert_eq!((contents(&db), contents(&aside)), before, "{why}");
            // Whoever asks whether the old log is still in place gets no for an answer.
            assert!(!folder.read().is_ok_and(|log| log == b"one"), "{why}");
            let _ = (fs::remove_dir_all(&db), fs::remove_dir_all(&aside));
        }
    }

    /// A program that doesn't see the lock can go on committing while this one reads the log.
    #[test]
    fn a_start_leaves_alone_what_was_written_while_it_read() {
        let place = Place::new("meanwhile");
        let path = place.0.join("log");
        let (one, two) = (b"one".as_slice(), b"LMW1 half\0\0\0\0\0\0\0\0\0\0 and half".as_slice());
        let after = file(0, &[one, two].concat());
        // It has seen nothing of the other program's commit, the first part of it, or all but a page in the middle.
        for rest in [b"", &two[..9], b"LMW1\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0 and half"] {
            fs::write(&path, file(0, &[one, rest].concat())).unwrap();
            let mut folder = Folder::open(&place.0).unwrap();
            assert_eq!(folder.read().unwrap(), [one, rest].concat());
            fs::write(&path, &after).unwrap();
            let error = folder.cut(one, rest).unwrap_err().to_string();
            assert!(error.contains("/log: another program has written to this log"), "{error}");
            assert_eq!((place.has("log"), place.has("log.cut-1")), (Some(after.clone()), None));
        }
        // The other program can have put a shorter log in place, which has nothing where the old one ends.
        let mut folder = Folder::open(&place.0).unwrap();
        let bytes = folder.read().unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, file(0, one)).unwrap();
        assert!(folder.cut(&bytes, b"").is_err_and(|error| error.to_string().contains("the database open too")));
        assert_eq!(place.has("log").unwrap(), file(0, one));
    }

    /// How often a test tries to let something happen at the right moment. The first time is nearly always enough, but
    /// with one processor for all threads it can take hundreds.
    fn tries() -> impl Iterator<Item = ()> {
        let start = Instant::now();
        iter::from_fn(move || (start.elapsed() < Duration::from_secs(10)).then_some(()))
    }

    /// Does the work while another thread does something else, again and again.
    fn beside<T>(other: impl Fn() + Sync, work: impl FnOnce() -> T) -> T {
        let (both, is_done) = (Barrier::new(2), AtomicBool::new(false));
        thread::scope(|scope| {
            scope.spawn(|| {
                both.wait();
                while !is_done.load(Relaxed) {
                    other();
                }
            });
            both.wait();
            let done = work();
            is_done.store(true, Relaxed);
            done
        })
    }

    /// To keep what is cut off takes a while, and the other program can go on then too.
    #[test]
    fn a_start_looks_again_before_it_cuts() {
        let place = Place::new("again");
        let (log, cut_off) = (place.0.join("log"), place.0.join("log.cut-1"));
        let torn = vec![7; 4 << 20];
        let is_refused = tries().any(|()| {
            fs::write(&log, file(0, &torn)).unwrap();
            let _ = fs::remove_file(&cut_off);
            let mut folder = Folder::open(&place.0).unwrap();
            assert_eq!(folder.read().unwrap(), torn);
            let go_on = || {
                if cut_off.exists() {
                    fs::write(&log, file(0, &[&torn[..], b" and more"].concat())).unwrap();
                }
            };
            beside(go_on, || folder.cut(b"", &torn)).is_err()
        });
        assert!(is_refused, "nobody looked after the rest was kept");
    }

    /// Two programs that look at the same moment both find the end of the log, and then one writes over the other.
    #[test]
    fn a_commit_that_is_not_there_is_not_confirmed() {
        let place = Place::new("over");
        let (mut folder, _) = place.open(0);
        folder.append(b"one").unwrap();
        // This one writes at the end of the file, wherever it should. So the commit isn't where it belongs either.
        folder.file = OpenOptions::new().append(true).open(place.0.join("log")).unwrap();
        let error = folder.append(b"two").unwrap_err().to_string();
        assert!(error.contains("/log: another program has written to this log"), "{error}");
        assert_eq!(folder.len, 3);
    }

    /// The files in a folder and what is in them, or nothing if there is no such folder
    fn contents(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let Ok(files) = fs::read_dir(folder) else { return Vec::new() };
        let mut files = Vec::from_iter(files.map(|file| file.unwrap().path()));
        files.sort();
        files.into_iter().map(|file| (file.clone(), fs::read(file).unwrap())).collect()
    }

    /// Writing a new log takes a while, and the folder can be taken away meanwhile.
    #[test]
    fn a_new_log_looks_again_before_it_takes_the_place_of_the_old() {
        let place = Place::new("late");
        let (mut folder, _) = place.open(0);
        folder.append(b"old").unwrap();
        let (lock, aside) = (place.0.join("lock"), place.0.join("aside"));
        let new = vec![7; 4 << 20];
        let is_refused = tries().any(|()| {
            let take_away = || {
                if place.0.join("log.new").exists() {
                    let _ = fs::rename(&lock, &aside);
                }
            };
            let done = beside(take_away, || folder.replace(&new));
            let _ = fs::rename(&aside, &lock);
            done.is_err()
        });
        assert!(is_refused, "nobody looked while the new log was written");
        assert_eq!(place.has("log.new"), None);
        // The lock is back, so the old log can go on.
        folder.append(b"er").unwrap();
    }

    /// A shorter log can have one transaction in several commits, so a part of it is worse than nothing.
    #[test]
    fn what_was_written_in_one_piece_is_whole_or_refused() {
        let place = Place::new("piece");
        let (mut folder, _) = place.open(0);
        folder.replace(b"one piece").unwrap();
        folder.append(b" and more").unwrap();
        drop(folder);
        let before = place.has("log").unwrap();
        let mut folder = Folder::open(&place.0).unwrap();
        let bytes = folder.read().unwrap();
        for good in 0..9 {
            let error = folder.cut(&bytes[..good], &bytes[good..]).unwrap_err().to_string();
            assert!(error.contains(&format!("only the first {good} are there")), "{error}");
        }
        assert_eq!((place.has("log").unwrap(), place.has("log.cut-1")), (before, None));
        folder.cut(&bytes[..9], &bytes[9..]).unwrap();
        assert_eq!(place.has("log").unwrap(), file(9, b"one piece"));
        assert_eq!(place.has("log.cut-1").unwrap(), b" and more");
    }

    #[test]
    fn a_log_from_before_version_0_1_gets_the_new_form() {
        let place = Place::new("old");
        let log = commits(&[b"one", b"two\0\0"]);
        // Behind the last commit an old file has room, or what a crash has left of the next one.
        let crashes: [(&[u8], &[u8]); 3] = [(b"", b""), (&[0; 500], b""), (b"LMW1 torn\0\0\0", b"LMW1 torn")];
        for (behind, left) in crashes {
            fs::write(place.0.join("log"), [&log, behind].concat()).unwrap();
            let (mut folder, bytes) = place.open(log.len());
            assert_eq!(bytes, [&log, left].concat());
            assert_eq!(place.has("log").unwrap(), file(log.len(), &log));
            assert_eq!(place.has("log.cut-1").unwrap_or_default(), left);
            folder.append(b"next").unwrap();
            place.is(log.len(), &[&log[..], b"next"].concat());
        }
        // A crash in the first write could leave less than one commit.
        for length in [2, 3, 4] {
            fs::write(place.0.join("log"), &log[..length]).unwrap();
            assert_eq!(place.open(0).1, &log[..length]);
            place.is(0, b"");
        }
    }

    #[test]
    fn a_file_that_is_no_log_stays_as_it_is() {
        let place = Place::new("other");
        let good = file(0, b"");
        let newer = [b"LemmaDB2", &good[8..]].concat();
        let cases: [(&[u8], &str); 7] = [
            (b"", "this file is empty, so its log is lost or was never written"),
            (b"notes", "this file isn't a log of LemmaDB"),
            (b"LMW2 and so on", "this file isn't a log of LemmaDB"),
            (b"L", "the first 20 bytes of this log are damaged"),
            (&good[..19], "the first 20 bytes of this log are damaged"),
            (&newer, "this log has a form that this version of LemmaDB doesn't know."),
            (&[0; 4096], "this file begins with zeros, so its log is lost or was never written"),
        ];
        for (log, why) in cases {
            fs::write(place.0.join("log"), log).unwrap();
            fs::write(place.0.join("log.new"), "a draft").unwrap();
            let error = Folder::open(&place.0).err().unwrap().to_string();
            assert!(error.contains(&format!("/log: {why}")), "{error}");
            assert_eq!((place.has("log").unwrap(), place.has("log.new").unwrap()), (log.to_vec(), b"a draft".to_vec()));
        }
    }

    /// The checksum of a commit that ends with these letters is also right with eight zeros in their place.
    const LETTERS: &[u8] = b"letters: sqakybvo";

    /// Commits that end as the room and the end mark do, and one that deceives the checksum if its end is missing
    fn odd_commits() -> Vec<u8> {
        commits(&[b"one", b"zeros\0\0\0", b"ones\x01\x01", LETTERS, b"zero and one\0\x01"])
    }

    /// Before there was an end mark, this commit looked whole although its last letters never reached the disk.
    #[test]
    fn a_part_of_a_commit_is_not_taken_for_all_of_it() {
        let log = commits(&[LETTERS]);
        let part = &log[..log.len() - 8];
        assert_eq!(recover(&[part, &[0; 8]].concat()).1, log.len(), "the checksum shows it, so take other letters");
        let torn = [&file(0, b"")[..HEAD], part, &[0; 500]].concat();
        assert_eq!(inside(&torn).unwrap().1, part);
    }

    /// Whatever is missing at its end, the engine gets the log and a first part of what was being written.
    #[test]
    fn a_file_can_end_anywhere() {
        let log = odd_commits();
        let whole = file(0, &log);
        let ends = ends(&log);
        for end in 0..=whole.len() {
            for room in [0, 1, 500] {
                let cut = [&whole[..end], &vec![0; room]].concat();
                let Ok((_, found)) = inside(&cut) else {
                    assert!(end < HEAD, "{end} bytes are no log");
                    continue;
                };
                assert!(end >= HEAD && log.starts_with(found), "{end} bytes and {room} zeros give something else");
                // Each commit is there that has a byte of the next one behind it, or the end mark.
                let sure = ends.iter().rfind(|sure| HEAD + **sure < end).unwrap_or(&0);
                assert!(found.len() >= *sure, "{end} bytes and {room} zeros have lost a commit");
            }
        }
    }

    /// Where each commit of a log ends
    fn ends(log: &[u8]) -> Vec<usize> {
        let mut end = 0;
        let size = |commit: &Vec<u8>| {
            end += BEFORE_COMMIT + commit.len();
            end
        };
        recover(log).0.iter().map(size).collect()
    }

    #[test]
    fn each_changed_byte_is_noticed() {
        let log = odd_commits();
        let whole = [file(0, &log), vec![0; 50]].concat();
        let ends = ends(&log);
        for (at, was) in whole.iter().enumerate() {
            // Each commit before this byte is still there, but for the last one if it is the end mark.
            let is_mark = at == HEAD + log.len();
            let sure = *ends.iter().rfind(|end| HEAD + **end + usize::from(is_mark) <= at).unwrap_or(&0);
            for byte in (0..=255).filter(|byte| byte != was) {
                let mut changed = whole.clone();
                changed[at] = byte;
                let Ok((_, found)) = inside(&changed) else {
                    assert!(at < HEAD);
                    continue;
                };
                assert!(at >= HEAD, "nobody noticed that byte {at} of the head is {byte}");
                let good = recover(found).1;
                assert!(
                    good >= sure && log.starts_with(&found[..good]),
                    "byte {at} as {byte} leaves {good} good bytes"
                );
            }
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
            assert!(text(closed.clone()).contains("/closed/log.first: "));
            assert!(text(closed.join("db")).contains("/closed/db: "));
        }
    }
}
