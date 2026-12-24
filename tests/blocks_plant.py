"""Only on the branch try-blocks: plants one mistake in the program. usage: blocks_plant.py NAME"""
import sys

LOG, STORE, DATABASES = (f"crates/lemmadb/src/{it}.rs" for it in ("log", "store", "databases"))
FLUSH = "let done = at.and_then(|_| self.file.write_all(&all)).and_then(|()| self.file.sync_data());"


def early(wait):
    """The answer doesn't wait for the flush, which another thread begins right then. The next commit is written once
    that is over, so no other flush covers it."""
    return (LOG, FLUSH, """static BEFORE: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);
        if let Some(it) = BEFORE.lock().unwrap().take() { let _ = it.join(); }
        let done = at.and_then(|_| self.file.write_all(&all)).and_then(|()| {
            let file = self.file.try_clone()?;
            *BEFORE.lock().unwrap() = Some(std::thread::spawn(move || { let _ = file.sync_data(); }));
            WAIT
            Ok(())
        });""".replace("WAIT", f"std::thread::sleep(std::time::Duration::from_micros({wait}));" if wait else ""))


MISTAKES = {
    "none": None,
    "early": early(0), "early-300": early(300), "early-600": early(600),
    "no-flush": (LOG, FLUSH, "let done = at.and_then(|_| self.file.write_all(&all));"),
    # ---- Other orders in log.rs
    "flush-before-write": (LOG, FLUSH, "let done = at.and_then(|_| self.file.sync_data()).and_then(|()| self.file.write_all(&all));"),
    "no-mark": (LOG, "let mut all = [bytes, &[MARK]].concat();", "let mut all = [bytes, &[0]].concat();"),
    "mark-first": (LOG, FLUSH, "let _ = at; let last = bytes.len() as u64; let done = self.file.seek(SeekFrom::Start(start + last)).and_then(|_| "
                   "self.file.write_all(&all[last as usize..])).and_then(|()| self.file.sync_data()).and_then(|()| self.file.seek(SeekFrom::Start(start)))"
                   ".and_then(|_| self.file.write_all(&all[..last as usize])).and_then(|()| self.file.sync_data());"),
    "hole": (LOG, "all.resize((end.next_multiple_of(ROOM) - start) as usize, 0);",
             "let _ = self.file.set_len(end.next_multiple_of(ROOM));"),
    "new-unflushed": (LOG, "written.and_then(|()| file.sync_all())", "written"),
    "rename-unflushed": (LOG, "// Until this is done, a power cut can bring the old log back.\n        flush(&self.path)", "Ok(())"),
    "short-first": (LOG, "self.mark(len)?;\n        // If only the new length got to the disk, zeros at the end of the last commit would look like room.\n"
                    "        self.file.sync_data()?;\n        self.file.set_len(HEAD as u64 + len + 1)",
                    "self.file.set_len(HEAD as u64 + len + 1)?;\n        self.mark(len)?;\n        self.file.sync_data()"),
    "start-unflushed": (LOG, "done.and_then(|()| self.file.sync_all()).map_err(about(&self.log()))?;", "done.map_err(about(&self.log()))?;"),
    "lock-first": (LOG, "        if !was_here.try_exists().map_err(about(&was_here))? {\n",
                   "        if !was_here.try_exists().map_err(about(&was_here))? {\n            lock(&path)?;\n"),
    "lock-early": (LOG, "            // Otherwise a power cut could leave the `lock` alone, and that would look as if the log was lost.\n"
                   "            flush(&path)?;\n", ""),
    "first-unflushed": (LOG, "        file.sync_all()?;\n        fs::rename(&draft", "        fs::rename(&draft"),
    # ---- databases.rs
    "log-goes-first": (DATABASES, """    remove(&folder.join("name"))?;
    remove(&folder.join("lock"))?;
    flush(folder)?;
    remove(&folder.join("log"))?;
    flush(folder)?;""", """    remove(&folder.join("log"))?;
    flush(folder)?;
    remove(&folder.join("name"))?;
    remove(&folder.join("lock"))?;
    flush(folder)?;"""),
    "log-goes-first-too": (DATABASES, """    remove(&folder.join("name"))?;
    remove(&folder.join("lock"))?;
    flush(folder)?;
    remove(&folder.join("log"))?;
    flush(folder)?;""", """    remove(&folder.join("log"))?;
    remove(&folder.join("name"))?;
    remove(&folder.join("lock"))?;
    flush(folder)?;"""),
    "name-before-log": (DATABASES, """        Folder::open(&folder)?;
        set_name(&folder, name)?;""", """        fs::create_dir_all(&folder)?;
        fs::write(folder.join("name"), format!("{name}\\n"))?;
        Folder::open(&folder)?;
        set_name(&folder, name)?;"""),
    "name-goes-first": (DATABASES, """        put(folder, &[], || Ok(()))?;
        flush(folder)?;
        remove(&folder.join("name"))?;
        flush(folder)?;""", """        remove(&folder.join("name"))?;
        flush(folder)?;
        put(folder, &[], || Ok(()))?;
        flush(folder)?;"""),
    "name-in-place": (DATABASES, """    let draft = folder.join("name.new");
    remove(&draft)?;
    create(&draft, &[name.as_bytes(), b"\\n"])?;
    fs::rename(&draft, folder.join("name")).map_err(about(&draft))?;""", """    remove(&folder.join("name"))?;
    create(&folder.join("name"), &[name.as_bytes(), b"\\n"])?;"""),
    "clear-unflushed": (DATABASES, """    remove(&folder.join("lock"))?;
    flush(folder)?;
""", """    remove(&folder.join("lock"))?;
"""),
    "drop-unflushed": (DATABASES, """    remove(&folder.join("log"))?;
    flush(folder)?;
""", """    remove(&folder.join("log"))?;
"""),
    # ---- store.rs: what is said, and when
    "readers-early": (STORE, "let (durable, next) = (progress.durable, 1 - progress.current);\n",
                      "let (durable, next) = (progress.durable, 1 - progress.current);\n        progress.current = next;\n"),
    "told-at-once": (STORE, "if self.end() > before {\n            self.rests.set(self.end());\n        }", ""),
}
if __name__ == "__main__" and MISTAKES[sys.argv[1]]:
    file, old, new = MISTAKES[sys.argv[1]]
    text = open(file).read()
    assert text.count(old) == 1, (file, text.count(old))
    open(file, "w").write(text.replace(old, new))
