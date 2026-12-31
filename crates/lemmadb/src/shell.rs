//! The shell: it reads statements and commands, and prints what `psql` would.

use lemmadb::sql::ast::{ColumnDef, CreateIndex, CreateTable, Expr, Identity, Name};
use lemmadb::sql::parse::{Ending, parse};
use lemmadb::{Answer, Connection, Error, Status, Type};
use std::io::{self, BufRead, Write};
use std::mem;
use std::time::Instant;

const HELP: &str = "\
\\q             quit
\\d or \\dt      list the tables
\\d TABLE       describe a table
\\timing        show how long each statement takes, or stop that
\\?             show this help

A statement ends with a semicolon and may take several lines.
Ctrl-C ends the shell at once. What was committed stays, and an open transaction is undone.
With the program rlwrap, the arrow keys work too: `rlwrap lemmadb FOLDER`.
";

pub struct Shell {
    sql: Connection,
    /// What the prompt starts with. Without a name nobody is watching, and the first error ends it all.
    name: Option<String>,
    timing: bool,
}

/// A statement whose end hasn't come yet
#[derive(Default)]
struct Begun {
    text: String,
    ending: Ending,
    /// Why it can't run, whatever comes behind this
    wrong: Option<Error>,
}

impl Shell {
    pub fn new(sql: Connection, name: Option<String>) -> Shell {
        Shell { sql, name, timing: false }
    }

    /// Runs all of the input. Gives `false` if it stopped at an error.
    pub fn run(&mut self, mut input: impl BufRead) -> io::Result<bool> {
        let is_watched = self.name.is_some();
        let mut begun = Begun::default();
        // Some editors begin a file with this mark, which `psql` skips too.
        let mut mark = "\u{feff}".as_bytes();
        loop {
            let is_new = begun.text.is_empty();
            if is_watched {
                write!(io::stdout(), "{}", self.prompt(&begun))?;
                io::stdout().flush()?;
            }
            let mut bytes = Vec::new();
            if input.read_until(b'\n', &mut bytes)? == 0 {
                break;
            }
            let bytes = bytes.strip_prefix(mem::take(&mut mark)).unwrap_or(&bytes);
            let mut line = String::from_utf8_lossy(bytes);
            match command_for(&line).filter(|_| is_watched) {
                Some(command) if is_new => line = command.into(),
                Some("\\q") => writeln!(io::stdout(), "Use \\q to quit.")?,
                Some(_) => writeln!(
                    io::stdout(),
                    "The statement goes on until a semicolon outside of quotes and comments. Use \\q to quit."
                )?,
                None => {}
            }
            // Commands go between statements. Only `\q` also gets someone out of a statement.
            if line.trim() == "\\q" && (is_new || is_watched) {
                return Ok(true);
            }
            let is_fine = if is_new && line.starts_with('\\') {
                self.command(line.trim())?
            } else {
                // Bytes that aren't UTF-8 have another letter in their place now, so nothing on this line may run.
                begun.wrong = begun.wrong.take().or(Type::Text.receive(bytes).err());
                self.go_on(&mut begun, &line)?
            };
            if !is_fine && !is_watched {
                return Ok(false);
            }
        }
        if is_watched {
            writeln!(io::stdout())?;
            return Ok(true);
        }
        // The last statement of a file may do without its semicolon.
        self.statement(begun.text.trim_start(), &begun.wrong)
    }

    /// Adds a line, and runs each statement that ends in it. Gives `false` if one fails and nobody is watching.
    fn go_on(&mut self, begun: &mut Begun, line: &str) -> io::Result<bool> {
        let Begun { text, ending, wrong } = begun;
        let (is_new, mut start) = (text.is_empty(), 0);
        *text += line;
        // The prompt shows what is open at the end of each line. Without one, only a semicolon matters.
        while (self.name.is_some() || line.contains(';'))
            && let Some(end) = ending.find(&text[start..])
        {
            if !self.statement(text[start..start + end].trim_start(), wrong)? && self.name.is_none() {
                return Ok(false);
            }
            (start, *ending) = (start + end, Ending::default());
        }
        // Spaces and comments between statements belong to none.
        if (is_new || start > 0) && parse(&text[start..]).is_ok_and(|all| all.is_empty()) {
            *begun = Begun::default();
        } else {
            text.drain(..start);
        }
        Ok(true)
    }

    /// `bank=> `, or `bank-> ` inside a statement and `bank'> ` inside its quotes, with `*` in a transaction and `!`
    /// in a failed one
    fn prompt(&self, begun: &Begun) -> String {
        let status = match self.sql.status() {
            Status::Idle => "",
            Status::Open => "*",
            Status::Failed => "!",
        };
        let sign = if begun.text.is_empty() { '=' } else { begun.ending.sign(&begun.text) };
        format!("{}{sign}{status}> ", self.name.as_deref().unwrap_or_default())
    }

    /// Runs a statement and prints its answer. Gives `false` after an error.
    fn statement(&mut self, text: &str, wrong: &Option<Error>) -> io::Result<bool> {
        let start = Instant::now();
        let mut answers = Vec::new();
        let done = match wrong {
            Some(error) => self.sql.fail().and(Err(error.clone())),
            None => self.sql.run_each(text, &mut |answer| answers.push(answer)),
        };
        let time = start.elapsed();
        for answer in &answers {
            for notice in &answer.notices {
                io::stderr().write_all(problem(notice.severity(), notice, text).as_bytes())?;
            }
            io::stdout().write_all(show(answer).as_bytes())?;
        }
        if let Err(error) = &done {
            io::stderr().write_all(problem("ERROR", error, text).as_bytes())?;
        }
        if self.timing {
            writeln!(io::stdout(), "Time: {:.3} ms", time.as_secs_f64() * 1000.0)?;
        }
        Ok(done.is_ok())
    }

    /// Runs a command such as `\timing`. Gives `false` if there is no such command, or no such table.
    fn command(&mut self, line: &str) -> io::Result<bool> {
        let (command, word) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let shown = match command {
            "\\?" => Ok(HELP.to_string()),
            "\\d" => self.tables(word.trim().trim_end_matches(';')),
            "\\dt" => self.tables(""),
            "\\timing" => {
                self.timing = if word.is_empty() { !self.timing } else { word.trim() == "on" };
                Ok(format!("Timing is {}.\n", if self.timing { "on" } else { "off" }))
            }
            _ => Err(format!("invalid command {command}\nTry \\? for help.\n")),
        };
        match &shown {
            Ok(text) => io::stdout().write_all(text.as_bytes())?,
            Err(text) => io::stderr().write_all(written_out(text).as_bytes())?,
        }
        Ok(shown.is_ok())
    }

    /// The names of all tables, or what is in the one with this name.
    fn tables(&mut self, name: &str) -> Result<String, String> {
        let tables = self.sql.tables().map_err(|error| problem("ERROR", &error, ""))?;
        if tables.is_empty() && name.is_empty() {
            return Err("Did not find any tables.\n".to_string());
        }
        if name.is_empty() {
            let rows: Vec<_> = tables.iter().map(|(table, _)| vec![table.name.text.clone()]).collect();
            return Ok(table("List of tables", &[("Name", false)], &rows) + &count(rows.len()));
        }
        // As in SQL, a name is in lower case unless it is in quotes.
        let is_it =
            |text: &str| text == name.to_ascii_lowercase() || format!("\"{}\"", text.replace('"', "\"\"")) == name;
        let found = tables.iter().find(|(table, _)| is_it(&table.name.text));
        let (table, indexes) = found.ok_or_else(|| format!("Did not find any table named \"{name}\".\n"))?;
        Ok(describe(table, indexes))
    }
}

/// The command for `exit`, `quit` or `help` alone on a line, as in `psql`. Whoever types them can't know it yet.
fn command_for(line: &str) -> Option<&'static str> {
    let word = line.trim_end();
    match word.strip_suffix(';').unwrap_or(word).trim_end().to_ascii_lowercase().as_str() {
        "exit" | "quit" => Some("\\q"),
        "help" => Some("\\?"),
        _ => None,
    }
}

// ---- Printing

/// An answer as `psql` shows it: the rows, or what was done, or both for a change with RETURNING.
fn show(answer: &Answer) -> String {
    let Some(columns) = &answer.columns else {
        return format!("{}\n", answer.tag);
    };
    let heads: Vec<_> = columns.iter().map(|column| (column.name.as_str(), column.kind.is_number())).collect();
    let cell = |row, column| answer.text(row, column).unwrap_or_default();
    let row = |row| (0..columns.len()).map(|column| cell(row, column)).collect();
    let rows: Vec<Vec<String>> = (0..answer.rows.len()).map(row).collect();
    let is_change = ["INSERT", "UPDATE", "DELETE"].iter().any(|word| answer.tag.starts_with(word));
    let tag = if is_change { format!("{}\n", answer.tag) } else { String::new() };
    table("", &heads, &rows) + &count(rows.len()) + &tag
}

fn count(rows: usize) -> String {
    format!("({rows} row{})\n\n", if rows == 1 { "" } else { "s" })
}

/// A table as `\d` shows it: its columns, its indexes with the primary key first, and its checks.
fn describe(table: &CreateTable, indexes: &[CreateIndex]) -> String {
    let names = |names: &[Name]| names.iter().map(Name::to_string).collect::<Vec<_>>().join(", ");
    let default = |column: &ColumnDef| match column.identity {
        Some(Identity::Always) => "generated always as identity".to_string(),
        Some(Identity::ByDefault) => "generated by default as identity".to_string(),
        Some(Identity::Serial) => {
            column.sequence(&table.name.text).map_or(String::new(), |name| format!("nextval('{name}')"))
        }
        None => column.default.as_ref().map_or(String::new(), Expr::to_string),
    };
    let row = |column: &ColumnDef| {
        let nullable = if column.not_null { "not null" } else { "" };
        vec![column.name.text.clone(), column.kind.to_string(), nullable.to_string(), default(column)]
    };
    let rows: Vec<_> = table.columns.iter().map(row).collect();
    let heads = ["Column", "Type", "Nullable", "Default"].map(|head| (head, false));
    let mut found = Vec::new();
    for key in &table.keys {
        let kind = if key.primary {
            "PRIMARY KEY"
        } else if key.exclusion {
            "EXCLUDE"
        } else if key.nulls_equal {
            "UNIQUE NULLS NOT DISTINCT"
        } else {
            "UNIQUE CONSTRAINT"
        };
        found.push((!key.primary, &key.name.text, format!("{kind}, btree ({})", names(&key.columns))));
    }
    for index in indexes {
        let unique = if index.unique { "UNIQUE, " } else { "" };
        let name = index.name.as_ref().map_or(&index.table.text, |name| &name.text);
        let keys = names(&index.columns);
        let keys = match index.key.function() {
            Some(function) => format!("{}({keys})", function.name()),
            None => keys,
        };
        let include =
            if index.include.is_empty() { String::new() } else { format!(" INCLUDE ({})", names(&index.include)) };
        found.push((true, name, format!("{unique}btree ({keys}){include}")));
    }
    let mut checks: Vec<_> =
        table.checks.iter().map(|check| (true, &check.name.text, format!("CHECK ({})", check.expr))).collect();
    let mut out = self::table(&format!("Table \"{}\"", table.name.text), &heads, &rows);
    for (title, parts) in [("Indexes:\n", &mut found), ("Check constraints:\n", &mut checks)] {
        parts.sort_unstable();
        out += if parts.is_empty() { "" } else { title };
        parts.iter().for_each(|(_, name, what)| out += &format!("    \"{name}\" {what}\n"));
    }
    out + "\n"
}

/// Aligned columns under their names. The flag puts a column to the right.
fn table(title: &str, heads: &[(&str, bool)], rows: &[Vec<String>]) -> String {
    if heads.is_empty() {
        // `SELECT FROM t` gives rows without columns.
        return "--\n".to_string();
    }
    let heads: Vec<(String, bool)> = heads.iter().map(|(head, right)| (lines(head).join(" "), *right)).collect();
    let rows: Vec<Vec<Vec<String>>> = rows.iter().map(|row| row.iter().map(|cell| lines(cell)).collect()).collect();
    let mut widths: Vec<usize> = heads.iter().map(|(head, _)| width(head)).collect();
    for cell in rows.iter().flat_map(|row| row.iter().enumerate()) {
        widths[cell.0] = cell.1.iter().map(|line| width(line)).fold(widths[cell.0], usize::max);
    }
    let mut out = String::new();
    if !title.is_empty() {
        let total = widths.iter().map(|wide| wide + 3).sum::<usize>().saturating_sub(1);
        out += &format!("{}{title}\n", " ".repeat(total.saturating_sub(width(title)) / 2));
    }
    let centered = heads.iter().zip(&widths).map(|((head, _), wide)| {
        let room = wide - width(head);
        format!(" {}{head}{} ", " ".repeat(room / 2), " ".repeat(room.div_ceil(2)))
    });
    out += &(centered.collect::<Vec<_>>().join("|") + "\n");
    out += &(widths.iter().map(|wide| "-".repeat(wide + 2)).collect::<Vec<_>>().join("+") + "\n");
    for row in &rows {
        for i in 0..row.iter().map(Vec::len).max().unwrap_or(1) {
            for (column, cell) in row.iter().enumerate() {
                let is_last = column + 1 == row.len();
                out += if column == 0 { " " } else { "| " };
                out += &part(cell, i, widths[column], heads[column].1, is_last);
            }
            out.push('\n');
        }
    }
    out
}

/// One line of a cell. A `+` says that the cell goes on. After the last column nothing is filled up.
fn part(cell: &[String], i: usize, wide: usize, right: bool, is_last: bool) -> String {
    let line = cell.get(i).map_or("", String::as_str);
    let room = " ".repeat(wide - width(line));
    let goes_on = i + 1 < cell.len();
    if is_last && !goes_on {
        return if right && i < cell.len() { room + line } else { line.to_string() };
    }
    let text = if right { room + line } else { line.to_string() + &room };
    text + if goes_on { "+" } else { " " }
}

/// The lines of a value. Control characters are written out, so that a value can't drive the terminal.
pub fn lines(text: &str) -> Vec<String> {
    let mut lines = vec![];
    let (mut line, mut at) = (String::new(), 0);
    for next in text.chars() {
        let shown = match next {
            '\n' => {
                lines.push(std::mem::take(&mut line));
                at = 0;
                continue;
            }
            '\r' => "\\r".to_string(),
            '\t' => " ".repeat(8 - at % 8),
            '\0'..='\x7f' if next.is_control() => format!("\\x{:02X}", next as u32),
            _ if next.is_control() => format!("\\u{:04X}", next as u32),
            _ => next.to_string(),
        };
        at += width(&shown);
        line += &shown;
    }
    lines.push(line);
    lines
}

/// The same for what an error repeats, which goes to the terminal too.
fn written_out(text: &str) -> String {
    lines(text).join("\n")
}

/// How many places a text takes on the screen
fn width(text: &str) -> usize {
    text.chars().map(places).sum()
}

fn places(letter: char) -> usize {
    match letter as u32 {
        // Marks that go onto the letter before them
        0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
        // East Asian letters and emoji
        0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f => 2,
        0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1f64f | 0x1f900..=0x1f9ff | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

/// An error or a notice, with the place that it points at.
fn problem(severity: &str, error: &Error, text: &str) -> String {
    let mut out = format!("{severity}:  {}\n", written_out(&error.message));
    if let Some(at) = error.at.filter(|at| text.is_char_boundary(*at)) {
        out += &point(text, at);
    }
    if let Some(detail) = &error.detail {
        out += &format!("DETAIL:  {}\n", written_out(detail));
    }
    if let Some(hint) = &error.hint {
        out += &format!("HINT:  {}\n", written_out(hint));
    }
    if let Some(context) = &error.context {
        out += &format!("CONTEXT:  {}\n", written_out(context));
    }
    out
}

/// The line of the text that has this place, with a mark under it. PostgreSQL's clients show 60 columns
/// of the line, and try to show 10 after the place.
fn point(text: &str, at: usize) -> String {
    let is_end = |letter| letter == '\n' || letter == '\r';
    let start = text[..at].rfind(is_end).map_or(0, |end| end + 1);
    let end = text[at..].find(is_end).map_or(text.len(), |end| at + end);
    let number = 1 + text[..start].replace("\r\n", "\n").matches(is_end).count();
    let letters = |part: &str| written_out(&part.replace('\t', " ")).chars().collect::<Vec<char>>();
    let mut line = letters(&text[start..at]);
    let mark = line.len();
    line.extend(letters(&text[at..end]));
    // Where each letter starts on the screen
    let mut places_to = vec![0];
    for letter in &line {
        places_to.push(places_to[places_to.len() - 1] + places(*letter).max(1));
    }
    let (mut from, mut to) = (0, line.len());
    if places_to[to] > 60 && 60 >= places_to[mark] + 10 {
        to = places_to.partition_point(|place| *place <= 60) - 1;
    } else if places_to[to] > 60 {
        to = places_to.partition_point(|place| *place <= places_to[mark] + 10) - 1;
        from = places_to.partition_point(|place| *place + 60 < places_to[to]);
    }
    let shown: String = line[from..to].iter().collect();
    let head = format!("LINE {number}: {}", if from > 0 { "..." } else { "" });
    let tail = if to < line.len() { "..." } else { "" };
    let room = " ".repeat(head.len() + places_to[mark] - places_to[from]);
    format!("{head}{shown}{tail}\n{room}^\n")
}

#[cfg(test)]
mod tests;
