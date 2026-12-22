//! Where a database keeps its log.
//!
//! The engine turns each commit into bytes and stores nothing itself. Whoever hosts it
//! gives it a [`Log`]. [`Folder`] is the one for a database of its own: files in one
//! folder. A host that replicates its log implements the same four calls, and answers
//! `append` once its own rule for durable is met.
//!
//! None of this is proved. It is Rust over the operating system, and it is tested by
//! killing the program and by cutting and damaging the files.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A log that outlives the program.
///
/// After an error from `append`, `cut` or `replace` nobody can know what is stored, since
/// the operating system may have dropped it. The database then refuses all further work,
/// and opening it again reads what is really there.
pub trait Log: Send {
    /// Everything that is stored. Called once, before anything else.
    fn read(&mut self) -> io::Result<Vec<u8>>;

    /// Keeps the first `good` bytes. The rest is what a crash left of an unfinished write,
    /// or damage. Returns once that is durable, and the good bytes too: a program that was
    /// killed can have left commits that were written and never flushed.
    fn cut(&mut self, good: u64, rest: &[u8]) -> io::Result<()>;

    /// Adds bytes to the end, and returns once they are durable.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Puts another log in place of this one. A crash at any moment leaves one or the other.
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// A log in a folder that one program has open at a time.
///
/// | File | What it is |
/// |---|---|
/// | `log` | The log |
/// | `lock` | Locked while a program has the folder open |
/// | `log.new` | A new log that isn't finished. The next start deletes it. |
/// | `log.cut-N` | Bytes that recovery couldn't use, kept for a person to look at |
pub struct Folder {
    path: PathBuf,
    file: File,
    // The lock ends when this file is closed.
    _lock: File,
}

impl Folder {
    /// Opens the folder, and makes it if it isn't there. A second program gets `WouldBlock`.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Folder> {
        let path = path.as_ref().to_path_buf();
        fs::create_dir_all(&path)?;
        let lock = OpenOptions::new().write(true).create(true).truncate(false).open(path.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(ErrorKind::WouldBlock, "another program has this database open"));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
        match fs::remove_file(path.join("log.new")) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path.join("log"))?;
        let folder = Folder { path, file, _lock: lock };
        folder.flush_names()?;
        Ok(folder)
    }

    /// Makes new names in the folder last, and the folder's own name in its parent.
    fn flush_names(&self) -> io::Result<()> {
        File::open(&self.path)?.sync_all()?;
        match self.path.canonicalize()?.parent() {
            Some(parent) => File::open(parent)?.sync_all(),
            None => Ok(()),
        }
    }

    fn keep(&self, rest: &[u8]) -> io::Result<()> {
        for n in 1u64.. {
            match OpenOptions::new().write(true).create_new(true).open(self.path.join(format!("log.cut-{n}"))) {
                Ok(mut file) => {
                    file.write_all(rest)?;
                    file.sync_all()?;
                    return self.flush_names();
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!("a folder can't hold 2^64 files")
    }
}

impl Log for Folder {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn cut(&mut self, good: u64, rest: &[u8]) -> io::Result<()> {
        if !rest.is_empty() {
            self.keep(rest)?;
            self.file.set_len(good)?;
        }
        self.file.seek(SeekFrom::Start(good))?;
        self.file.sync_all()
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        // On a Mac, Rust asks the drive itself to flush (F_FULLFSYNC). A plain fsync there doesn't.
        self.file.sync_data()
    }

    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        let draft = self.path.join("log.new");
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&draft)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&draft, self.path.join("log"))?;
        self.file = file;
        self.flush_names()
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
