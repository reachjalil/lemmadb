//! What is expected here is what `psql` 18 printed for the same rows and errors.

use super::*;
use lemmadb::sql::ast::Statement;
use lemmadb::{Column, Database, Value};
use std::time::Duration;

fn answer(columns: &[(&str, Type)], rows: &[&[Option<&str>]]) -> Answer {
    let columns: Vec<Column> =
        columns.iter().map(|(name, kind)| Column { name: name.to_string(), kind: *kind }).collect();
    let value = |(cell, column): (&Option<&str>, &Column)| match cell {
        Some(text) => column.kind.parse(text).unwrap(),
        None => Value::Null,
    };
    let rows = rows.iter().map(|row| row.iter().zip(&columns).map(value).collect()).collect();
    Answer { tag: "SELECT".to_string(), columns: Some(columns), rows, notices: vec![] }
}

#[test]
fn names_are_centered_and_numbers_are_on_the_right() {
    let columns = [("id", Type::Int4), ("a longer name", Type::Text), ("nothing", Type::Int4), ("yes", Type::Bool)];
    let shown = show(&answer(&columns, &[&[Some("10"), Some("ab"), None, Some("t")], &[Some("2"), None, None, None]]));
    assert_eq!(
        shown,
        " id | a longer name | nothing | yes \n\
         ----+---------------+---------+-----\n \
         10 | ab            |         | t\n  \
         2 |               |         | \n\
         (2 rows)\n\n"
    );
}

#[test]
fn a_value_can_have_several_lines() {
    let columns = [("x", Type::Text), ("y", Type::Int4), ("z", Type::Text)];
    assert_eq!(
        show(&answer(&columns, &[&[Some("a\nbcd"), Some("1"), Some("p\nq\nr")]])),
        "  x  | y | z \n\
         -----+---+---\n \
         a  +| 1 | p+\n \
         bcd |   | q+\n     \
         |   | r\n\
         (1 row)\n\n"
    );
    assert_eq!(
        show(&answer(&columns[..2], &[&[Some("a\nbcd"), Some("1")]])),
        "  x  | y \n-----+---\n a  +| 1\n bcd | \n(1 row)\n\n"
    );
}

#[test]
fn control_characters_are_written_out() {
    let shown = show(&answer(&[("control", Type::Text)], &[&[Some("tab\there\rand \x01 \x7f")]]));
    assert_eq!(
        shown,
        "           control           \n-----------------------------\n tab     here\\rand \\x01 \\x7F\n(1 row)\n\n"
    );
}

#[test]
fn wide_letters_take_two_places() {
    let columns = [("漢字 name", Type::Text), ("b", Type::Text)];
    let shown = show(&answer(&columns, &[&[Some("日本"), Some("x")], &[Some("abc"), Some("é")]]));
    assert_eq!(shown, " 漢字 name | b \n-----------+---\n 日本      | x\n abc       | é\n(2 rows)\n\n");
}

#[test]
fn a_change_shows_what_it_did() {
    let mut inserted = answer(&[("id", Type::Int4)], &[&[Some("1")]]);
    inserted.tag = "INSERT 0 1".to_string();
    assert_eq!(show(&inserted), " id \n----\n  1\n(1 row)\n\nINSERT 0 1\n");
    inserted.columns = None;
    assert_eq!(show(&inserted), "INSERT 0 1\n");
}

#[test]
fn rows_can_have_no_columns() {
    assert_eq!(show(&answer(&[], &[&[], &[]])), "--\n(2 rows)\n\n");
}

/// Points at the word `nothing`, or at the end if there is none.
fn pointed(text: &str) -> String {
    let error = Error::new("42703", "wrong").at(text.find("nothing").unwrap_or(text.len()));
    let shown = problem("ERROR", &error, text);
    shown.strip_prefix("ERROR:  wrong\n").unwrap().to_string()
}

#[test]
fn an_error_points_at_its_place() {
    assert_eq!(pointed("select nothing from t;"), "LINE 1: select nothing from t;\n               ^\n");
    assert_eq!(pointed("select\t1,\tnothing"), "LINE 1: select 1, nothing\n                  ^\n");
    assert_eq!(pointed("select 1,\n   2,\r\n nothing\nfrom t;"), "LINE 3:  nothing\n         ^\n");
    assert_eq!(pointed("select 1"), "LINE 1: select 1\n                ^\n");
}

#[test]
fn a_long_line_is_cut_around_the_place() {
    let numbers = |count| vec!["1111111111"; count].join(", ");
    assert_eq!(
        pointed(&format!("select nothing, {} from t;", numbers(7))),
        "LINE 1: select nothing, 1111111111, 1111111111, 1111111111, 11111111...\n               ^\n"
    );
    let marked = format!("{}^\n", " ".repeat(61));
    assert_eq!(
        pointed(&format!("select {}, nothing, {} from t;", numbers(5), numbers(2))),
        "LINE 1: ..., 1111111111, 1111111111, 1111111111, 1111111111, nothing, 1...\n".to_string() + &marked
    );
    assert_eq!(
        pointed(&format!("select {}, nothing from t;", numbers(7))),
        "LINE 1: ..., 1111111111, 1111111111, 1111111111, 1111111111, nothing fr...\n".to_string() + &marked
    );
    // Letters that take two places
    let wide = "日本".repeat(17);
    assert_eq!(
        pointed(&format!("select '{wide}', nothing, '日本日本日本日本' from t;")),
        format!("LINE 1: ...{}', nothing, '...\n{}^\n", "本日".repeat(11) + "本", " ".repeat(60))
    );
}

#[test]
fn details_and_hints_follow() {
    let error = Error::new("23505", "wrong").detail("Key (id)=(1) already exists.").hint("Take another.");
    assert_eq!(
        problem("ERROR", &error, "insert"),
        "ERROR:  wrong\nDETAIL:  Key (id)=(1) already exists.\nHINT:  Take another.\n"
    );
}

/// An arrow key types some. A terminal obeys them, and then nobody can read the error.
#[test]
fn an_error_has_its_control_characters_written_out() {
    let error = Error::new("42601", "at \"\x1b\"").at(11).detail("a\x07\nb").hint("c\x7f");
    assert_eq!(
        problem("ERROR", &error, "\x1b[A\tselect x\x1b[B"),
        "ERROR:  at \"\\x1B\"\nLINE 1: \\x1B[A select x\\x1B[B\n                      ^\n\
         DETAIL:  a\\x07\nb\nHINT:  c\\x7F\n"
    );
}

/// The statements of a text, as the shell cuts it.
fn split(mut text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    while let Some(end) = Ending::default().find(text) {
        parts.push(text[..end].trim());
        text = &text[end..];
    }
    parts
}

#[test]
fn a_semicolon_in_quotes_or_comments_ends_nothing() {
    for one in [
        "select ';';",
        "select ';'';';",
        "select \";\"\";\";",
        "select E'\\';', 1;",
        "select e'\\\\';",
        "select 1 -- ; '\n;",
        "select /* ; /* ; */ ; */ 1;",
        "select $$;$$, $a$;$$;$a$;",
        "select ';\n;\n' as a;",
        "select 5 - -1, 6 / 2, a$b;",
    ] {
        assert_eq!(split(one), [one]);
    }
    assert_eq!(
        split("select 1; select '\\'; select $1; select U&'\\';"),
        ["select 1;", "select '\\';", "select $1;", "select U&'\\';"]
    );
    for open in ["select 'open; select 1;\n", "/* ; ", "$a$ ;", "\"; ", "-- ;", ""] {
        assert_eq!(split(open), Vec::<&str>::new());
    }
    // What the parser will refuse still has an end.
    assert_eq!(
        split("select 1a; B'1'; U&\"x\"; \\; é; $1x;"),
        ["select 1a;", "B'1';", "U&\"x\";", "\\;", "é;", "$1x;"]
    );
}

/// Where the first statement of a text ends for a shell that gets one line after another
fn end_by_lines(text: &str) -> Option<usize> {
    let mut ending = Ending::default();
    let ends = text.match_indices('\n').map(|(at, _)| at + 1);
    ends.into_iter().find_map(|end| ending.find(&text[..end]))
}

#[test]
fn a_statement_ends_at_the_same_place_if_it_comes_line_by_line() {
    let pieces =
        ["'", "''", "\"", "$$", "$a$", "/*", "*/", "--", "\n", "\n", ";", ";", "E'", "\\", " ", "x", "1a", "$1", "é"];
    let mut seed = 1_u64;
    let mut found = 0;
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..12 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            text += pieces[(seed >> 33) as usize % pieces.len()];
        }
        text += "\n";
        let end = Ending::default().find(&text);
        assert_eq!(end_by_lines(&text), end, "{text:?}");
        found += usize::from(end.is_some());
    }
    assert!((5_000..15_000).contains(&found), "{found} texts have a whole statement");
}

/// Each line has a semicolon that ends nothing, so the shell looks for the end of the statement at each of them. Some
/// also have what looks like the end of the text that they are in.
#[test]
fn a_statement_can_have_many_lines_with_semicolons() {
    for (before, line, behind) in [
        ("INSERT INTO t VALUES\n", "('one; two'),\n", "('last');\n"),
        ("INSERT INTO t VALUES ('\n", "it''s one; two\n", "');\n"),
        ("SELECT E'\n", "it\\'s one; two\n", "';\n"),
        ("SELECT 1 AS \"\n", "a \"\"b\"\"; c\n", "\";\n"),
        ("SELECT $a$\n", "$1; $b$\n", "$a$;\n"),
        ("SELECT /*\n", "1 / 2; 3 * 4\n", "*/ 1;\n"),
    ] {
        let text = format!("{before}{}{behind}", line.repeat(20_000));
        let start = Instant::now();
        assert_eq!(end_by_lines(&text), Some(text.len() - 1), "{line}");
        assert!(start.elapsed() < Duration::from_secs(10), "{line} took {:?}", start.elapsed());
    }
}

#[test]
fn some_words_are_commands_if_they_are_alone_on_a_line() {
    for (line, command) in [
        ("exit\n", Some("\\q")),
        ("QUIT ; \n", Some("\\q")),
        ("help;", Some("\\?")),
        (" exit\n", None),
        ("quit;;\n", None),
        ("help me\n", None),
    ] {
        assert_eq!(command_for(line), command, "{line:?}");
    }
}

/// Runs this as if somebody types it, and gives what is in the table `t` then.
fn typed(input: &[u8]) -> String {
    let db = Database::memory();
    assert!(Shell::new(db.connect(), Some("db".to_string())).run(input).unwrap());
    let rows = &db.connect().run("SELECT a FROM t ORDER BY a").unwrap()[0];
    let texts: Vec<String> = (0..rows.rows.len()).filter_map(|row| rows.text(row, 0)).collect();
    texts.join(" ")
}

#[test]
fn exit_ends_the_shell_between_statements_only() {
    let statements =
        "CREATE TABLE t (a text);\nINSERT INTO t VALUES ('one\nexit\n');\nexit\n; INSERT INTO t VALUES ('two');\n";
    assert_eq!(typed(statements.as_bytes()), "one\nexit\n");
}

/// In PostgreSQL too, the mark is a letter like others in any other place.
#[test]
fn a_mark_at_the_start_of_a_file_is_skipped() {
    let input = "\u{feff}CREATE TABLE t (a text);
        INSERT INTO t VALUES ('one\u{feff}');\n\u{feff}INSERT INTO t VALUES ('two');\n";
    assert_eq!(typed(input.as_bytes()), "one\u{feff}");
}

/// Otherwise the lines behind the wrong one could do something else without it.
#[test]
fn a_statement_with_wrong_bytes_is_refused_as_a_whole() {
    let input = b"CREATE TABLE t (a text);
        INSERT INTO t VALUES ('one'); INSERT INTO t VALUES ('\xff');
        INSERT INTO t VALUES ('\xff
        '); INSERT INTO t VALUES ('two');
        -- \xff
        INSERT INTO t VALUES ('three');
        BEGIN; INSERT INTO t VALUES ('four');
        SELECT '\xff';
        COMMIT;";
    assert_eq!(typed(input), "three");
}

/// `psql` shows the same, and also a bracket that is open.
#[test]
fn the_prompt_shows_what_is_open() {
    for (text, prompt) in [
        ("", "db=> "),
        ("SELECT\n", "db-> "),
        ("SELECT 'a\n", "db'> "),
        ("SELECT 'a;\n;\n", "db'> "),
        ("SELECT 'a;\n;\n'\n", "db-> "),
        ("SELECT 'a;\n;\n';\n", "db=> "),
        ("SELECT E'\\';\n", "db'> "),
        ("SELECT 1 AS \"a\n", "db\"> "),
        ("SELECT $a$\n$$\n", "db$> "),
        ("SELECT /* 1\n", "db*> "),
        ("SELECT /* 1\n*/ 1\n", "db-> "),
        ("BEGIN;\n", "db=*> "),
        ("BEGIN; SELECT '\n", "db'*> "),
        ("BEGIN; SELECT x;\n", "db=!> "),
    ] {
        let mut shell = Shell::new(Database::memory().connect(), Some("db".to_string()));
        let mut begun = Begun::default();
        for line in text.split_inclusive('\n') {
            shell.go_on(&mut begun, line).unwrap();
        }
        assert_eq!(shell.prompt(&begun), prompt, "{text}");
    }
}

/// What `\d` shows for a table that these statements make.
fn described(sql: &str) -> String {
    let (mut table, mut indexes) = (None, Vec::new());
    for (_, statement) in parse(sql).unwrap() {
        match statement {
            Statement::CreateTable(create) => table = Some(create),
            Statement::CreateIndex(create) => indexes.push(create),
            _ => panic!("{sql}"),
        }
    }
    describe(&table.unwrap(), &indexes)
}

/// As in `psql`, but without the schema and the collation, which LemmaDB doesn't have
#[test]
fn a_table_is_described() {
    let shown = described(
        "CREATE TABLE accounts (id serial PRIMARY KEY, owner text NOT NULL UNIQUE,
             balance bigint NOT NULL DEFAULT 0 CHECK (balance >= 0), kind varchar(9) DEFAULT 'x', UNIQUE (kind, id));
         CREATE INDEX accounts_balance_idx ON accounts (balance);
         CREATE UNIQUE INDEX accounts_a ON accounts (id, balance)",
    );
    let expected = r#"
                               Table "accounts"
 Column  |         Type         | Nullable |             Default              
---------+----------------------+----------+----------------------------------
 id      | integer              | not null | generated by default as identity
 owner   | text                 | not null | 
 balance | bigint               | not null | 0
 kind    | character varying(9) |          | 'x'
Indexes:
    "accounts_pkey" PRIMARY KEY, btree (id)
    "accounts_a" UNIQUE, btree (id, balance)
    "accounts_balance_idx" btree (balance)
    "accounts_kind_id_key" UNIQUE CONSTRAINT, btree (kind, id)
    "accounts_owner_key" UNIQUE CONSTRAINT, btree (owner)
Check constraints:
    "accounts_balance_check" CHECK (balance >= 0)

"#;
    assert_eq!(shown, expected[1..]);
    let bare = "             Table \"bare\"\n Column |  Type   | Nullable | Default \n\
                --------+---------+----------+---------\n n      | integer |          | \n\n";
    assert_eq!(described("CREATE TABLE bare (n int)"), bare);
}
