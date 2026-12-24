"""Only on the branch try-blocks: plants one mistake in the program. usage: blocks_plant.py NAME"""
import sys

LOG, STORE, DATABASES = (f"crates/lemmadb/src/{it}.rs" for it in ("log", "store", "databases"))
FLUSH = "let done = at.and_then(|_| self.file.write_all(&all)).and_then(|()| self.file.sync_data());"


def early(wait):
    """The answer doesn't wait for the flush, which another thread begins right then."""
    return (LOG, FLUSH, """static BEFORE: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);
        let done = at.and_then(|_| self.file.write_all(&all)).and_then(|()| {
            let mut before = BEFORE.lock().unwrap();
            if let Some(it) = before.take() { let _ = it.join(); }
            let file = self.file.try_clone()?;
            *before = Some(std::thread::spawn(move || { let _ = file.sync_data(); }));
            WAIT
            Ok(())
        });""".replace("WAIT", f"std::thread::sleep(std::time::Duration::from_micros({wait}));" if wait else ""))


MISTAKES = {
    "none": None,
    "early": early(0), "early-200": early(200), "early-500": early(500), "early-1000": early(1000),
    "no-flush": (LOG, FLUSH, "let done = at.and_then(|_| self.file.write_all(&all));"),
}
if __name__ == "__main__" and MISTAKES[sys.argv[1]]:
    file, old, new = MISTAKES[sys.argv[1]]
    text = open(file).read()
    assert text.count(old) == 1, (file, text.count(old))
    open(file, "w").write(text.replace(old, new))
