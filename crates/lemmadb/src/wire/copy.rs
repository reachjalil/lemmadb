//! Text and CSV COPY in a single simple-query message. Only the client supplies or receives bytes.
//! Parameters keep the contents of a field out of the SQL parser.
use super::{Body, ENOUGH, LARGEST, Session, Stop, message, put_tag, violation};
use crate::sql::CopyStep;
use crate::sql::lex::{self, Kind, Word};
use crate::sql::types::check_text;
use crate::{Column, Error, Value};

#[derive(Default)]
struct Options {
    csv: bool,
    header: bool,
    force: bool,
    delimiter: u8,
    quote: u8,
    escape: u8,
    null: String,
}

fn unknown() -> Error {
    Error::unsupported("COPY with these options")
}

struct Words<'a, 'b> {
    sql: &'a str,
    words: &'b [Word<'a>],
}

impl Words<'_, '_> {
    fn eat(&mut self, s: &str) -> bool {
        if self.words.first().is_some_and(|w| matches!(w.kind, Kind::Word | Kind::Sign) && w.text == s) {
            self.words = &self.words[1..];
            true
        } else {
            false
        }
    }
    fn need(&mut self, s: &str) -> Result<(), Error> {
        if self.eat(s) { Ok(()) } else { Err(unknown()) }
    }
    fn name(&mut self) -> Result<String, Error> {
        let (w, tail) = self.words.split_first().ok_or_else(unknown)?;
        if !matches!(w.kind, Kind::Quoted | Kind::Word) {
            return Err(unknown());
        }
        self.words = tail;
        Ok(format!("\"{}\"", w.text.replace('"', "\"\"")))
    }
    fn literal(&mut self) -> Result<String, Error> {
        let (w, tail) = self.words.split_first().ok_or_else(unknown)?;
        if w.kind != Kind::Text {
            return Err(unknown());
        }
        self.words = tail;
        Ok(w.text.to_string())
    }
    fn byte(&mut self) -> Result<u8, Error> {
        match self.literal()?.as_bytes() {
            [b] if b.is_ascii() && !matches!(*b, 0 | b'\r' | b'\n') => Ok(*b),
            _ => Err(unknown()),
        }
    }
    fn source(&mut self) -> Result<(String, Option<String>), Error> {
        if self.eat("(") {
            let first = self.words.first().ok_or_else(unknown)?;
            if first.kind != Kind::Word || first.text != "select" {
                return Err(unknown());
            }
            let mut depth = 1;
            while let Some((word, tail)) = self.words.split_first() {
                self.words = tail;
                if word.kind != Kind::Sign {
                    continue;
                }
                match word.text.as_ref() {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    ";" => return Err(unknown()),
                    _ => {}
                }
                if depth == 0 {
                    return Ok((self.sql[first.at..word.at].to_string(), None));
                }
            }
            return Err(unknown());
        }
        let mut table = self.name()?;
        if self.eat(".") {
            table.push('.');
            table.push_str(&self.name()?);
        }
        let mut insert = format!("INSERT INTO {table}");
        let columns = if self.eat("(") {
            let mut names = vec![self.name()?];
            while self.eat(",") {
                names.push(self.name()?);
            }
            self.need(")")?;
            let list = names.join(",");
            insert.push_str(&format!(" ({list})"));
            list
        } else {
            "*".to_string()
        };
        Ok((format!("SELECT {columns} FROM {table}"), Some(insert)))
    }
    fn options(&mut self, input: bool) -> Result<Options, Error> {
        self.eat("with");
        let paren = self.eat("(");
        let mut options = Options::default();
        let mut null = None;
        let mut seen = std::collections::HashSet::new();
        while let Some(word) = self.words.first() {
            if matches!(word.kind, Kind::Sign | Kind::End) {
                break;
            }
            if !seen.insert(word.text.as_ref()) {
                return Err(unknown());
            }
            if self.eat("format") {
                if self.eat("csv") {
                    options.csv = true;
                } else {
                    self.need("text")?;
                }
            } else if self.eat("csv") {
                options.csv = true;
            } else if self.eat("header") {
                options.header = !self.eat("false");
                if options.header {
                    self.eat("true");
                }
            } else if self.eat("delimiter") {
                self.eat("as");
                options.delimiter = self.byte()?;
            } else if self.eat("null") {
                self.eat("as");
                null = Some(self.literal()?);
            } else if self.eat("quote") {
                options.quote = self.byte()?;
            } else if self.eat("escape") {
                options.escape = self.byte()?;
            } else if !input && self.eat("force_quote") {
                self.need("*")?;
                options.force = true;
            } else {
                return Err(unknown());
            }
            if paren && !self.eat(",") {
                break;
            }
        }
        if paren {
            self.need(")")?;
        }
        self.eat(";");
        if !matches!(self.words,[w] if w.kind==Kind::End) {
            return Err(unknown());
        }
        if options.delimiter == 0 {
            options.delimiter = if options.csv { b',' } else { b'\t' };
        }
        if !options.csv && (options.force || options.quote != 0 || options.escape != 0 || options.delimiter == b'\\') {
            return Err(unknown());
        }
        if options.quote == 0 {
            options.quote = b'"';
        }
        if options.escape == 0 {
            options.escape = options.quote;
        }
        options.null = null.unwrap_or_else(|| if options.csv { String::new() } else { r"\N".into() });
        if options.null.contains(['\n', '\r', options.delimiter as char])
            || options.csv && (options.delimiter == options.quote || options.null.as_bytes().contains(&options.quote))
        {
            return Err(unknown());
        }
        Ok(options)
    }
}

fn unescape(rest: &mut &[u8]) -> Result<u8, Error> {
    let Some(&byte) = rest.split_off_first() else {
        return Err(Error::new("22P04", "end-of-copy marker corrupt"));
    };
    Ok(match byte {
        b'b' => 8,
        b'f' => 12,
        b'n' => 10,
        b'r' => 13,
        b't' => 9,
        b'v' => 11,
        b'0'..=b'7' | b'x' => {
            let hex = byte == b'x';
            let base = if hex { 16 } else { 8 };
            let mut value = if hex { 0 } else { byte - b'0' };
            for i in 0..2 {
                let Some(d) = rest.first().and_then(|c| (*c as char).to_digit(base)) else {
                    if i == 0 && hex {
                        return Ok(byte);
                    }
                    break;
                };
                value = value.wrapping_mul(base as u8).wrapping_add(d as u8);
                *rest = &rest[1..];
            }
            value
        }
        b => b,
    })
}

impl Options {
    fn field(&self, rest: &mut &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let start = *rest;
        let (mut quoted, mut inside) = (false, false);
        let mut field = Vec::new();
        while let Some(&b) = rest.first() {
            if !inside && (b == self.delimiter || matches!(b, b'\n' | b'\r')) {
                break;
            }
            *rest = &rest[1..];
            if self.csv
                && inside
                && b == self.escape
                && rest.first().is_some_and(|c| *c == self.quote || *c == self.escape)
            {
                field.push(rest[0]);
                *rest = &rest[1..];
            } else if self.csv && b == self.quote {
                quoted = true;
                inside = !inside;
            } else if !self.csv && b == b'\\' {
                field.push(unescape(rest)?);
            } else {
                field.push(b);
            }
        }
        if inside {
            return Err(Error::new("22P04", "unterminated CSV quoted field"));
        }
        let raw = &start[..start.len() - rest.len()];
        Ok((quoted || raw != self.null.as_bytes()).then_some(field))
    }

    fn row(&self, rest: &mut &[u8], columns: &[Column], header: bool) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut fields = vec![];
        loop {
            if !header && fields.len() >= columns.len() {
                return Err(Error::new("22P04", "extra data after last expected column"));
            }
            let field = self.field(rest)?;
            if !header {
                fields.push(field);
            }
            match rest.split_off_first() {
                Some(&b) if b == self.delimiter => continue,
                Some(b'\r') if rest.starts_with(b"\n") => *rest = &rest[1..],
                _ => {}
            }
            break;
        }
        if !header && let Some(missing) = columns.get(fields.len()) {
            return Err(Error::new("22P04", format!("missing data for column \"{}\"", missing.name)));
        }
        Ok(fields)
    }

    fn output(&self, out: &mut Vec<u8>, value: Option<&str>, header: bool, single: bool) {
        let Some(text) = value else {
            out.extend(self.null.as_bytes());
            return;
        };
        let quoted = self.csv
            && ((self.force && !header)
                || text == self.null
                || single && text == r"\."
                || text.contains([self.delimiter as char, self.quote as char, '\r', '\n']));
        if quoted {
            out.push(self.quote);
        }
        for b in text.bytes() {
            if self.csv {
                if quoted && (b == self.quote || b == self.escape) {
                    out.push(self.escape);
                }
                out.push(b);
            } else {
                match b {
                    8 => out.extend(b"\\b"),
                    12 => out.extend(b"\\f"),
                    b'\n' => out.extend(b"\\n"),
                    b'\r' => out.extend(b"\\r"),
                    b'\t' => out.extend(b"\\t"),
                    11 => out.extend(b"\\v"),
                    _ if b == self.delimiter || b == b'\\' => out.extend([b'\\', b]),
                    _ => out.push(b),
                }
            }
        }
        if quoted {
            out.push(self.quote);
        }
    }
}

impl Session<'_> {
    pub(super) fn copy(&mut self, sql: &str) -> Result<bool, Stop> {
        let (tokens, problem) = lex::words(sql);
        let mut words = Words { sql, words: &tokens };
        if !words.eat("copy") {
            return Ok(false);
        }
        if let Some(error) = problem {
            return Err(error.into());
        }
        let (select, insert) = words.source()?;
        let input = words.eat("from");
        if input {
            words.need("stdin")?;
        } else {
            words.need("to")?;
            words.need("stdout")?;
        }
        let options = words.options(input)?;
        let query = self.sql.prepare(&select, &[]).map_err(Stop::Sql)?;
        let columns = query.columns.as_deref().ok_or_else(unknown)?;
        if !query.params.is_empty() || columns.is_empty() || columns.len() > i16::MAX as usize {
            return Err(unknown().into());
        }
        let count = if input {
            self.copy_in(insert.ok_or_else(unknown)?, columns, &options)?
        } else {
            let answer = self.sql.execute_and_sync(&query, &[]).map_err(Stop::Sql)?;
            self.copy_start(b'H', columns.len());
            if options.header {
                self.copy_row(&options, columns.iter().map(|col| Some(col.name.clone())), true)?;
            }
            for row in &answer.rows {
                let data = columns.iter().zip(row).map(|(col, v)| col.kind.print_in(v, answer.style));
                self.copy_row(&options, data, false)?;
            }
            message(&mut self.client.out, b'c', |_| {});
            answer.rows.len()
        };
        put_tag(&mut self.client.out, &format!("COPY {count}"));
        Ok(true)
    }

    fn copy_start(&mut self, tag: u8, count: usize) {
        message(&mut self.client.out, tag, |out| {
            out.push(0);
            out.extend((count as i16).to_be_bytes());
            out.resize(out.len() + count * 2, 0);
        });
    }

    fn copy_row(
        &mut self,
        opts: &Options,
        row: impl ExactSizeIterator<Item = Option<String>>,
        header: bool,
    ) -> Result<(), Stop> {
        let single = row.len() == 1;
        let mut line = vec![];
        for (i, value) in row.enumerate() {
            if i > 0 {
                line.push(opts.delimiter);
            }
            opts.output(&mut line, value.as_deref(), header, single);
        }
        line.push(b'\n');
        message(&mut self.client.out, b'd', |out| out.extend(line));
        if self.client.out.len() >= ENOUGH {
            self.client.flush()?;
        }
        Ok(())
    }

    fn copy_data(&mut self) -> Result<Vec<u8>, Stop> {
        self.client.flush()?;
        let mut data = Vec::new();
        loop {
            let (kind, body) = self.client.message(self.sql.patience())?;
            self.check_seat()?;
            match kind {
                b'd' => {
                    if data.len() + body.len() > LARGEST {
                        return Err(Error::new("54000", "COPY input exceeds 64 MiB").into());
                    }
                    data.extend(body);
                }
                b'c' if body.is_empty() => return Ok(data),
                b'f' => {
                    return Err(
                        Error::new("57014", format!("COPY from stdin failed: {}", Body(&body).string()?)).into()
                    );
                }
                b'H' | b'S' if body.is_empty() => {}
                b'X' => return Err(Stop::Gone(std::io::ErrorKind::UnexpectedEof.into())),
                _ => return Err(Stop::Fatal(violation("unexpected message during COPY from stdin"))),
            }
        }
    }

    fn copy_in(&mut self, insert: String, columns: &[Column], opts: &Options) -> Result<usize, Stop> {
        let places = (1..=columns.len()).map(|i| format!("${i}")).collect::<Vec<_>>().join(",");
        let params = columns.iter().map(|c| Some(c.kind)).collect::<Vec<_>>();
        let mut write = self.sql.prepare(&format!("{insert} VALUES ({places})"), &params).map_err(Stop::Sql)?;
        self.copy_start(b'G', columns.len());
        let data = self.copy_data()?;
        check_text(&data)?;
        let mut tail = data.as_slice();
        if opts.header && !tail.is_empty() {
            opts.row(&mut tail, columns, true)?;
        }
        let style = self.sql.style();
        let mut count = 0;
        let empty = columns.iter().map(|_| Value::Null).collect::<Vec<_>>();
        write.copy = Some(CopyStep::Before);
        let before = self.sql.execute(&write, &empty).map_err(Stop::Sql)?;
        super::put_notices(&mut self.client.out, &before.notices);
        write.copy = Some(CopyStep::Row);
        while !tail.is_empty() {
            if !opts.csv && [b"\\.".as_slice(), b"\\.\n", b"\\.\r", b"\\.\r\n"].contains(&tail) {
                break;
            }
            let fields = opts.row(&mut tail, columns, false)?;
            let mut row = Vec::with_capacity(columns.len());
            for (field, kind) in fields.iter().zip(&write.params) {
                row.push(match field {
                    None => Value::Null,
                    Some(bytes) => kind.outside().parse_in(check_text(bytes)?, style)?,
                });
            }
            self.sql.execute(&write, &row).map_err(Stop::Sql)?;
            count += 1;
        }
        write.copy = Some(CopyStep::After);
        let after = self.sql.execute(&write, &empty).map_err(Stop::Sql)?;
        super::put_notices(&mut self.client.out, &after.notices);
        self.sql.sync().map_err(Stop::Sql)?;
        Ok(count)
    }
}
