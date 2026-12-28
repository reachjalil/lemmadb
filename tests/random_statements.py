"""Random tables, rows and statements for random_sql.py.

SQL leaves some things open: the order of rows without ORDER BY, and which row or which part of a condition is
looked at first. So what is written here has one answer, whatever way a database takes to it:

- An expression either can't fail, or it is the only one of its statement that can.
- LIMIT comes with an ORDER BY of everything that is shown.
- A sum of doubles adds numbers that a double holds exactly, and one of reals is rounded.
- 1.5 and 1.50 are equal, and only one of them is shown for a group. So where it could be either, `even` rounds it.
  The same goes for a bpchar with and without a blank at its end, which gets a width there.
"""
import copy
import datetime
import re
import struct
from dataclasses import dataclass

# A few values of each type, so that they often meet. The first are the likelier ones.
VALUES = {
    "boolean": ["true", "false"],
    "smallint": ["0", "1", "2", "3", "-1", "32767", "-32768"],
    "integer": ["0", "1", "2", "3", "-1", "7", "2147483647", "-2147483648"],
    "bigint": ["0", "1", "2", "3", "-1", "3000000000", "9223372036854775807", "-9223372036854775808"],
    "numeric": ["0", "1.5", "1.50", "-2.25", "100", "0.0001", "12345678901234567890.5", "NaN", "Infinity", "-Infinity"],
    "numeric(8,3)": ["0", "1.5", "-2.25", "100", "0.001", "-0.0005", "99999.999", "NaN"],
    "real": ["0", "0.1", "1.5", "-2.25", "100", "NaN", "Infinity", "-Infinity"],
    "double precision": ["0", "0.5", "1.5", "-2.25", "100", "NaN", "Infinity", "-Infinity"],
    "text": ["", "a", "ab", "b", "B", "a ", "é", "%", "a_b", "it's", "日本", "NULL"],
    "varchar(4)": ["", "a", "ab", "b", "éé", "a  ", "abcd"],
    "character(4)": ["", "a", "ab", "b", "éé", "a  ", "abcd"],
    "bpchar": ["", "a", "a ", "b", "ab", "a  ", "B"],
    "name": ["", "a", "ab", "b", "B", "a ", "é"],
    "bytea": ["\\x", "\\x00", "\\x0001", "\\xff", "\\x6162"],
    "uuid": ["00000000-0000-0000-0000-000000000000", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
             "ffffffff-ffff-ffff-ffff-ffffffffffff"],
    "date": ["2024-02-29", "2000-01-01", "1999-12-31", "0001-01-01", "9999-12-31"],
    "time": ["00:00:00", "10:00:00", "12:34:56.789", "23:59:59.999999", "24:00:00"],
    "time(1)": ["00:00:00", "12:34:56.789", "12:34:56.8", "23:59:59.950000"],
    "timestamp": ["2024-02-29 12:34:56.789", "2000-01-01 00:00:00", "1999-12-31 23:59:59.999999",
                  "2024-03-10 02:30:00"],
    "timestamp(3)": ["2024-02-29 12:34:56.789500", "2000-01-01 00:00:00", "1999-12-31 23:59:59.999500"],
    "timestamptz": ["2024-02-29 12:34:56.789+00", "2000-01-01 00:00:00+00", "1999-12-31 23:59:59.999999+00",
                    "2024-11-03 06:30:00+00"],
    "timestamptz(0)": ["2024-02-29 12:34:56.500000+00", "2000-01-01 00:00:00+00", "1999-12-31 23:59:59.500000+00"],
    "interval": ["1 day", "24:00:00", "-1 mon", "00:00:00", "30 days", "1 mon", "1 year 2 mons 3 days 04:05:06.789",
                 "-1 2:03:04.000001"],
    # No number in these has a zero at its end, so equal ones look the same.
    "jsonb": ["{}", '{"a": 1}', "null", '{"a": {"b": [1, null, "x"]}, "c": "a"}', "[]", '["a", "b", {"a": -2.5}]', "1.5",
              '"a"', "true", '[[1, 2], [], {"b": "\\u00e9\\n"}]', '"1"', '{"": false, "é": 10000000000000000000000}'],
    "int4range": ["empty", "(,)", "[-8,-2)", "[0,3)", "(,5)", "[3,)"],
    "int8range": ["empty", "[-9223372036854775808,9)", "[0,5)"],
    "daterange": ["empty", "[2024-02-29,2024-03-02)", "(,2000-01-01)"],
    "numrange": ["empty", "[1.0,2.50)", "(,0)", "(2.5,)"],
    "int4multirange": ["{}", "{(,)}", "{[0,4),[5,7)}"],
    "integer[]": ["{}", "{1}", "{1,2}", "{NULL}", "{1,NULL,3}", "[0:1]={1,2}", "{{1,2},{3,4}}", "{2147483647}"],
    "text[]": ["{}", "{a}", "{a,b}", "{NULL}", '{"a b","NULL",""}', '{"\\"","\\\\"}', "{é,日本}", "{{a},{b}}"],
    "numeric[]": ["{}", "{1.5}", "{1.50,2}", "{NULL}", "{1.5,2.0}", "{NaN,-0.25}"],
}
WHOLE = ["smallint", "integer", "bigint"]
EXACT = ["numeric", "numeric(8,3)"]
FLOATS = ["real", "double precision"]
NUMBERS = WHOLE + EXACT + FLOATS
PADDED = ["character(4)", "bpchar"]
TEXTS = ["text", "varchar(4)", "name"] + PADDED
TIMES = ["date", "timestamp", "timestamp(3)", "timestamptz", "timestamptz(0)"]
CLOCKS = ["time", "time(1)"]
# Their equal values can differ in what is shown, and so no index holds them.
LOOSE = ["numrange", "numeric", "bpchar", "interval", "numeric[]", "jsonb"]
# There is no min or max of these.
UNORDERED = ["int4range", "int8range", "numrange", "daterange", "int4multirange", "boolean", "uuid", "jsonb"]
ARRAYS = ["integer[]", "text[]", "numeric[]"]
SETS = [" UNION ", " UNION ALL "] * 2 + [" INTERSECT ", " INTERSECT ALL ", " EXCEPT ", " EXCEPT ALL "]
UNITS = ["year", "quarter", "month", "week", "day"]
PARTS = UNITS + ["isoyear", "dow", "isodow", "doy"]
FINER = ["hour", "minute", "second", "milliseconds", "microseconds"]
OF_ZONE = ["timezone", "timezone_hour", "timezone_minute"]
# Clocks change in the first two, and not in the others.
ZONES = ["America/New_York", "europe/dublin", "Asia/Kolkata", "EST", "+03:30", "UTC"]
KINDS = list(VALUES) + ["integer"] * 4 + ["smallint", "bigint", "text", "numeric(8,3)", "double precision"]
COMPARED = ["=", "=", "<>", "<", "<=", ">", ">="]
CURVES = ["sin", "cos", "tan", "cot", "atan", "cbrt", "degrees", "radians"]
ENCODINGS = ["hex", "base64", "escape"]
# Settings with some values, as SET takes them.
SETTINGS = {
    "application_name": ["a", "'it''s'", "é", "''"],
    "work_mem": ["8192", "'8MB'", "much"],
    "DateStyle": ["ISO, DMY", "ymd", "ISO"],
    "TimeZone": ["utc", "'Etc/GMT'", "'america/new_york'", "'Europe/Dublin'", "'Asia/Kolkata'", "'-3.5'", "'+00:00'"],
    "IntervalStyle": ["postgres_verbose", "'SQL_standard'", "iso_8601", "postgres"],
    "search_path": ["public", '"$user", public', "PUBLIC, pg_catalog", "DEFAULT"],
    "row_security": ["off", "'yes'", "0", "DEFAULT"],
    "xmloption": ["document", "'Content'", "text"],
    "plan_cache_mode": ["auto", "force_generic_plan", "'force_custom_plan'"],
    "default_tablespace": ["''", "pg_default", "other"],
    "default_transaction_read_only": ["on", "'No'", "DEFAULT"],
    "transaction_read_only": ["on", "off"],
    "role": ["postgres", "'none'", "other"],
    # Nobody knows these two before the first SET.
    "shop.customer": ["7", "'it''s'", "Ada", "DEFAULT"],
    "shop.town": ["''", "'é \"x\"'", "DEFAULT"],
}
# The columns of a key in its own order. Their numbers aren't the same after DROP COLUMN.
KEY = """ARRAY(SELECT attname FROM unnest({}) WITH ORDINALITY k (number, place)
    JOIN pg_attribute ON attrelid = {} AND attnum = number ORDER BY place)"""
# Questions about all tables, as tools ask them
CATALOG = [
    # PostgreSQL keeps the old name of a column in the rows of its indexes, and has no number of dimensions, `attndims`, for an
    # array that CREATE TABLE AS makes.
    """SELECT c.relname, c.relkind, c.relchecks, CASE WHEN c.relkind = 'i' THEN a.attnum::text ELSE a.attname END,
    format_type(a.atttypid, a.atttypmod), a.attnotnull,
    a.atthasdef, a.attidentity, a.attlen, a.attbyval, a.attalign, a.attstorage, a.attcollation
    FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid
    WHERE c.relnamespace = 'public'::regnamespace AND a.attnum > 0 AND NOT a.attisdropped
    AND (c.relkind <> 'i' OR a.atttypid NOT IN ('name'::regtype, 2275))""",
    f"""SELECT i.relname, i.oid::regclass::text, x.indrelid::regclass::text, x.indisunique, x.indisprimary, x.indnkeyatts,
    x.indoption, x.indclass, x.indcollation, {KEY.format("indkey", "indrelid")}, pg_get_indexdef(i.oid),
    pg_get_indexdef(i.oid, 1, true)
    FROM pg_index x JOIN pg_class i ON i.oid = x.indexrelid WHERE i.relnamespace = 'public'::regnamespace""",
    f"""SELECT c.relname, CASE WHEN contype <> 'n' THEN conname END, contype, conindid::regclass::text,
    CASE WHEN contype <> 'c' THEN {KEY.format("conkey", "conrelid")} END, cardinality(conkey),
    CASE WHEN contype <> 'c' THEN pg_get_constraintdef(o.oid) END
    FROM pg_constraint o LEFT JOIN pg_class c ON c.oid = o.conrelid WHERE connamespace = 'public'::regnamespace""",
    """SELECT t.oid, t.typname, t.typlen, t.typelem, t.typarray, t.typinput, t.typcategory, e.typname
    FROM pg_type t LEFT JOIN pg_type e ON e.oid = t.typelem WHERE t.oid IN (SELECT atttypid FROM pg_attribute
    WHERE attnum > 0 AND attrelid IN (SELECT oid FROM pg_class WHERE relkind = 'r' AND relnamespace = 'public'::regnamespace))""",
    """SELECT seqrelid::regclass::text, seqtypid::regtype::text, seqstart, seqincrement, seqmax, seqmin, seqcycle, deptype,
    refobjid::regclass::text, attname FROM pg_sequence LEFT JOIN pg_depend ON classid = 'pg_class'::regclass
    AND objid = seqrelid AND refobjsubid > 0 LEFT JOIN pg_attribute ON attrelid = refobjid AND attnum = refobjsubid""",
    """SELECT i.relname, o.conname, deptype FROM pg_depend JOIN pg_class i ON i.oid = objid JOIN pg_constraint o ON o.oid = refobjid
    WHERE classid = 'pg_class'::regclass AND refclassid = 'pg_constraint'::regclass AND conrelid >= 16384""",
    "SELECT * FROM pg_indexes WHERE schemaname = 'public'",
    """SELECT table_name, column_name, is_nullable, data_type, udt_name, character_maximum_length, numeric_precision,
    numeric_scale, datetime_precision, identity_generation, identity_start, identity_increment, identity_maximum, identity_minimum
    FROM information_schema.columns WHERE table_schema = 'public'""",
    """SELECT c.table_name, c.constraint_name, constraint_type, column_name, ordinal_position
    FROM information_schema.table_constraints c
    LEFT JOIN information_schema.key_column_usage k ON k.constraint_name = c.constraint_name AND k.table_name = c.table_name
    WHERE c.table_schema = 'public' AND constraint_type <> 'CHECK'""",
    "SELECT * FROM information_schema.sequences WHERE sequence_schema = 'public'",
    "SELECT * FROM pg_sequences WHERE schemaname = 'public'",
    """SELECT relname, attname, pg_get_serial_sequence(attrelid::regclass::text, attname) FROM pg_class c JOIN pg_attribute
    ON attrelid = c.oid WHERE relkind = 'r' AND relnamespace = 'public'::regnamespace AND attnum > 0 AND NOT attisdropped""",
    "SELECT schemaname, tablename, tableowner, rowsecurity FROM pg_tables WHERE schemaname NOT LIKE '%\\_%'",
    "SELECT schemaname, viewname, viewowner, definition IS NULL FROM pg_views WHERE schemaname = 'public'",
]
# What a column can become whatever depends on it. A check that has a date in it may fit no timestamp.
WIDER = {"smallint": ["integer", "bigint"], "integer": ["bigint"], "varchar(4)": ["text"]}


@dataclass
class Step:
    sql: str
    params: list | None = None  # Sent through the extended protocol, unless it is None
    plain: list | None = None  # The parameters as text, however they are sent
    binary: bool = False
    keys: tuple = ()  # The columns of the answer that have an order, from the first on
    loose: bool = False  # Several rows can fail, and any of them may be the first
    crash: bool = False  # Kill LemmaDB instead, and start it again


class Table:
    def __init__(self, name):
        self.name = name
        self.columns = []  # Pairs of a name and a type
        self.keys = []  # Lists of the columns that are unique together
        self.indexes = []  # The same for the other indexes
        self.counted = set()  # Columns that the database numbers, or that own a sequence
        self.checked = set()  # Columns that are in a check
        # Whether PostgreSQL still has the rows in the order in which they were inserted.
        self.in_order = True

    @property
    def full(self):
        return f"public.{self.name.removeprefix('public.')}"


class Writer:
    """Writes statements about its tables with one source of chance."""

    def __init__(self, rng):
        self.rng = rng
        self.tables = []
        self.queries = []  # Those of the WITH before a statement, which it can read like tables
        self.views = []  # Those that are there, which every query can read like tables
        self.viewed = 0  # How many there have been, since each has a name of its own
        self.sequences = []  # Every name that one has had. Some are gone, and then both databases say so.
        self.indexes = 0
        self.renames = 0
        self.scope = []  # Columns that an expression may name, with their types
        self.params = None
        self.prepared = []  # Statements that PREPARE has given a name, each with the types of its parameters
        self.names = 0  # How many it has given, since each is used only once
        self.can_ask = False  # Whether an expression may have a subquery, which no definition can

    def some(self, share):
        return self.rng.random() < share

    # ---- Values

    def value(self, kind):
        if kind not in VALUES:  # An array of values of another type
            quoted = lambda text: '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'
            some = [self.value(kind[:-2]) for _ in range(self.rng.randint(0, 4))]
            return f"{{{','.join('NULL' if self.some(0.1) else quoted(value) for value in some)}}}"
        values = VALUES[kind]
        return self.rng.choice(values[:4] if self.some(0.7) else values)

    def literal(self, kind, null=0.1, settled=False):
        """A value as SQL. `settled` says that its place gives a parameter or a bare literal this type."""
        value = None if self.some(null) else self.value(kind)
        if self.params is not None and self.some(0.7):
            self.params.append((binary(kind, value) if self.some(0.5) else value, value, kind))
            return f"?{len(self.params) - 1}?" + ("" if settled else f"::{kind}")
        return self.written(kind, value, settled)

    def written(self, kind, value, settled=False):
        if value is None:
            return "NULL" if settled else f"NULL::{kind}"
        if kind in ("integer", "numeric") and value[-1].isdigit() and self.some(0.7):
            # Without a point it would be an integer.
            value = value if kind == "integer" or "." in value else f"{value}."
            return value if value[0] != "-" else f"({value})"
        value = said(self.rng, value) if kind in TIMES + CLOCKS and self.some(0.3) else value
        quoted = "'" + value.replace("'", "''") + "'"
        return quoted if settled and self.some(0.6) else f"{quoted}::{kind}"

    def decimal(self):
        """Any digits, since the number of those in a quotient depends on both of its operands"""
        before, behind = (str(self.rng.randrange(10 ** self.rng.randint(0, 25))) for _ in range(2))
        return f"{before}.{behind.zfill(self.rng.randint(0, 30))}"

    def column(self, kinds):
        names = [name for name, kind in self.scope if kind in kinds]
        return self.rng.choice(names) if names else None

    def named(self, table):
        """The columns of a table without an alias, some with its name in front of theirs or its schema too"""
        fronts = ["", "", "", f"{table.name}.", f"{table.full}."]
        front = self.rng.choice(fronts[:4] if table in self.queries else fronts)
        return [(front + name, kind) for name, kind in table.columns]

    def atom(self, kind):
        name = self.column([kind])
        if self.can_ask and self.some(0.04):
            return self.subquery([kind], one=True)
        if self.can_ask and kind == "text" and self.some(0.04):
            return f"current_setting('{self.rng.choice(list(SETTINGS))}', true)"
        return name if name and self.some(0.8) else self.literal(kind)

    def readable(self):
        """A table for FROM"""
        return self.rng.choice(self.queries if self.queries and self.some(0.6) else self.tables + self.views)

    def subquery(self, kinds, one=False):
        """The values of a column with one of these types, or the first of them. Some depend on the columns around it."""
        tables = self.tables + self.views + self.queries
        found = [(table, name, kind) for table in tables for name, kind in table.columns if kind in kinds]
        if not found:
            return f"(SELECT {self.literal(self.rng.choice(kinds))})"
        if not one and self.some(0.15):
            return f"({self.values([self.rng.choice(kinds)], self.beside)})"
        outer = self.scope
        table, name, kind = self.rng.choice(found)
        if outer and self.some(0.6):
            return self.correlated(table, name, kind, one)
        name = self.even(kind, name) if one else name
        self.scope = self.named(table)
        distinct, by = self.rng.choice([("", ""), ("", ""), ("DISTINCT ", ""), ("", f" GROUP BY {name}")])
        order = f" ORDER BY {name}{self.rng.choice(['', ' DESC'])}" if one or self.some(0.3) else ""
        limit = " LIMIT 1" if one else f" OFFSET {self.rng.randint(0, 2)}" if order else ""
        text = f"SELECT {distinct}{name} FROM {table.name}{self.filter(table)}{by}{order}{limit}"
        self.scope = outer
        if not one and self.some(0.2):
            text = f"({text}){self.rng.choice(SETS)}SELECT {self.literal(kinds[0])}"
        return f"({text})"

    def correlated(self, table, name, kind, one):
        """A subquery whose own columns have an i before their names, or one more than those around it"""
        outer, rng = self.scope, self.rng
        own = "i" * (1 + max(len(known) - len(known.lstrip("i")) for known, _ in outer))
        text, columns = self.derived(table) if self.some(0.3) else (table.name, table.columns)
        if name not in dict(columns):
            text, columns = table.name, table.columns
        here = [(own + column, kind) for column, kind in columns]
        name = self.even(kind, own + name) if one else own + name
        self.scope = outer + here
        words = f" FROM {text} {own} ({', '.join(column for column, _ in here)}) WHERE {self.pair(outer, here)}"
        self.scope = outer
        if one and kind == "bigint" and self.some(0.7):
            return f"(SELECT count({rng.choice(['*', name])}){words})"
        if one and kind == "text" and self.some(0.4):
            return f"(SELECT {self.texts(name)}{words})"
        if one and kind not in UNORDERED and self.some(0.4):
            return f"(SELECT {rng.choice(['min', 'max'])}({name}){words})"
        order = f" ORDER BY {name}{rng.choice(['', ' DESC'])} LIMIT 1" if one else ""
        return f"(SELECT {name if one or self.some(0.8) else 'DISTINCT ' + name}{words}{order})"

    def values(self, kinds, one):
        """A VALUES with a column for each of these types, whose values this gives"""
        outer, self.scope = self.scope, []
        rows = [", ".join(map(one, kinds)) for _ in range(self.rng.randint(1, 4))]
        self.scope = outer
        return f"VALUES ({'), ('.join(rows)})"

    def even(self, kind, text):
        """An expression that shows equal values alike"""
        ways = {"numeric": f"round({text}, 3)", "bpchar": f"CAST({text} AS character(4))",
                "interval": f"justify_interval({text})", "numeric[]": f"CAST({text} AS numeric(12, 3)[])"}
        return ways.get(kind, text)

    # ---- Expressions that can't fail

    def safe(self, kind, depth=2):
        rng = self.rng
        if depth == 0 or self.some(0.35):
            return self.atom(kind)
        some = lambda: self.safe(kind, depth - 1)
        other = rng.choice(list(VALUES))
        any_kind = lambda: self.safe(other, depth - 1)
        ways = [
            lambda: f"coalesce({some()}, {some()})",
            lambda: f"CASE WHEN {self.condition(depth - 1)} THEN {some()} ELSE {some()} END",
            lambda: f"CASE WHEN {self.condition(depth - 1)} THEN {some()} END",
            lambda: f"CASE {any_kind()} WHEN {any_kind()} THEN {some()} ELSE {some()} END",
            lambda: f"nullif({some()}, {some()})",
            lambda: f"{rng.choice(['greatest', 'least'])}({some()}, {some()})",
        ]
        more = {
            "boolean": [lambda: f"({self.condition(depth)})",
                        lambda: f"({self.safe('jsonb', depth - 1)} ? '{rng.choice('abc')}')",
                        lambda: f"({self.safe('jsonb', depth - 1)} {rng.choice(['?|', '?&'])} {self.safe('text[]', depth - 1)})"],
            "integer": [lambda: f"({some()} / 2)", lambda: f"({some()} % 7)", lambda: f"mod({some()}, 3)",
                        lambda: f"jsonb_array_length('[]' || {self.safe('jsonb', depth - 1)})",
                        lambda: f"length({self.safe(rng.choice(TEXTS), depth - 1)})",
                        lambda: f"{rng.choice(['octet', 'bit'])}_length({self.safe(rng.choice(['bytea', *TEXTS]), depth - 1)})",
                        lambda: f"{rng.choice(['ascii', 'hashtext'])}({self.safe(rng.choice(TEXTS), depth - 1)})",
                        lambda: f"strpos({self.safe('text', depth - 1)}, {self.atom('text')})",
                        lambda: f"position({self.atom('bytea')} IN {self.safe('bytea', depth - 1)})",
                        lambda: f"get_byte({self.safe('bytea', depth - 1)} || '\\x41', 0)",
                        lambda: f"get_bit({self.safe('bytea', depth - 1)} || '\\x41', {rng.randint(0, 7)})",
                        lambda: f"extract({rng.choice(PARTS)} FROM {self.time(depth - 1)})::integer",
                        lambda: self.about_array(depth - 1)],
            "bigint": [lambda: f"({self.atom('integer')}::bigint {rng.choice('+-*')} {self.atom('integer')})"],
            # None of these makes a number larger or gives it more and more digits, however often it is stored again.
            "numeric": [lambda: f"(({some()} {rng.choice('+-')} {self.atom(kind)}) / 2)", lambda: f"({some()} % 7)",
                        lambda: f"{self.safe(rng.choice(NUMBERS), depth - 1)}::numeric", lambda: f"-({some()})",
                        lambda: f"{rng.choice(['floor', 'ceil', 'round', 'abs', 'trunc', 'sign'])}({some()})",
                        lambda: f"{rng.choice(['round', 'trunc'])}({some()}, {rng.randint(-2, 4)})",
                        lambda: f"{rng.choice(['sqrt', 'ln', 'log'])}(abs({some()}) + 1)",
                        lambda: f"exp({some()} % 7)", lambda: f"power(abs({some()}), {rng.choice(['0', '0.5', '1.'])})",
                        lambda: f"(abs({some()}) ^ {rng.choice(['0', '0.5', '1.'])})",
                        lambda: f"extract({rng.choice([*PARTS, 'epoch'])} FROM {self.time(depth - 1)})"],
            "numeric(8,3)": [lambda: f"(({some()} + {self.atom(kind)}) / 2)::{kind}",
                             lambda: f"({some()} * {rng.choice(['0.1', '0.999', '-1'])})::{kind}",
                             lambda: f"({self.atom('integer')} / 100000.0)::{kind}"],
            "real": [lambda: f"({some()} {rng.choice('+-')} {self.atom(kind)})", lambda: f"abs({some()})",
                     lambda: f"{self.safe(rng.choice(['integer', *EXACT, 'double precision']), depth - 1)}::real"],
            "double precision": [lambda: f"({some()} {rng.choice('+-')} {self.atom(rng.choice(FLOATS))})",
                                 lambda: f"{self.safe(rng.choice(EXACT), depth - 1)}::double precision",
                                 lambda: f"{self.safe('integer', depth - 1)}::double precision",
                                 lambda: f"{rng.choice(['floor', 'ceil', 'round', 'abs', 'trunc', 'sign'])}({some()})",
                                 lambda: f"sqrt(abs({some()}))", lambda: f"round(atan({some()}) * 1000)",
                                 lambda: f"(sqrt(abs({some()})) ^ {rng.randint(0, 2)})",
                                 lambda: f"({self.atom(rng.choice(WHOLE))} ^ {rng.randint(0, 2)})",
                                 lambda: f"date_part('{rng.choice([*PARTS, *FINER, 'epoch'])}', {self.time(depth - 1)})",
                                 lambda: f"date_part('{rng.choice(OF_ZONE)}', {self.safe('timestamptz', depth - 1)})",
                                 lambda: f"date_part('{rng.choice([*FINER, 'epoch'])}', {self.clock(depth - 1)})",
                                 lambda: f"date_part('{rng.choice([*UNITS, *FINER, 'epoch'])}', {self.safe('interval', depth - 1)})"],
            "jsonb": [lambda: f"({some()} {self.step()})", lambda: f"({some()} || {some()})",
                      lambda: f"({some()})[{rng.choice([0, -1, 1])}]", lambda: f"({some()})['{rng.choice('abc')}']",
                      lambda: f"('[]' || {some()}) - {self.safe(rng.choice(['text', 'text[]', 'smallint']), depth - 1)}",
                      lambda: f"('[]' || {some()}) - {rng.randint(-2, 3)}", lambda: f"{some()}::json::jsonb",
                      lambda: f"('[0]' || {some()}) #- '{{{rng.randint(-3, 3)}}}'", lambda: f"to_jsonb({any_kind()}::{other})",
                      lambda: f"jsonb_build_array({any_kind()}, {any_kind()})",
                      lambda: f"jsonb_build_object('a', {any_kind()}, coalesce({self.safe('text', depth - 1)}, ''), {some()})",
                      lambda: f"{rng.choice(['jsonb_set', 'jsonb_insert'])}('[]' || {some()}, '{{{rng.randint(-3, 3)}}}', {some()}{self.flag()})",
                      lambda: f"jsonb_set(jsonb_build_object('a', {some()}), '{{{rng.choice('ab')}}}', {some()}{self.flag()})",
                      lambda: f"jsonb_strip_nulls({some()}{self.flag()})", lambda: f"json_strip_nulls({some()}::json{self.flag()})::jsonb",
                      lambda: f"jsonb_extract_path({some()}, '{rng.choice('ab')}', '{rng.choice('01a')}')"],
            "text": [lambda: f"({some()} || {self.safe(rng.choice(['text', *PADDED]), depth - 1)})",
                     lambda: f"({self.safe('jsonb', depth - 1)}{rng.choice(['', '::json'])} {self.step('>')})",
                     lambda: f"{rng.choice(['upper', 'lower', 'initcap', 'reverse'])}"
                             f"({self.safe(rng.choice(['text', *PADDED]), depth - 1)})",
                     lambda: f"{any_kind()}::text", lambda: f"({some()} || {self.atom('integer')})",
                     lambda: f"to_json({any_kind()}::{other})::text", lambda: f"jsonb_pretty({self.safe('jsonb', depth - 1)})",
                     lambda: f"jsonb_typeof({self.safe('jsonb', depth - 1)})",
                     lambda: f"json_extract_path_text({self.safe('jsonb', depth - 1)}::json, '{rng.choice('ab')}')",
                     lambda: f"json_build_object(coalesce({some()}, ''), {any_kind()}, 1, json_build_array({any_kind()}))::text",
                     lambda: f"concat({any_kind()}, {some()}, {any_kind()})",
                     lambda: f"concat_ws({self.atom(kind)}, {any_kind()}, {some()}, {any_kind()})",
                     lambda: f"{rng.choice(['left', 'right', 'lpad', 'rpad', 'repeat'])}({some()}, {rng.randint(-2, 3)})",
                     lambda: f"{rng.choice(['lpad', 'rpad'])}({some()}, {rng.randint(-1, 9)}, {self.atom(kind)})",
                     lambda: f"chr({rng.choice([32, 65, 233, 128512])})",
                     lambda: f"split_part({some()}, {self.atom(kind)}, {rng.choice([-2, -1, 1, 2, 3])})",
                     lambda: f"substr({some()}, {rng.randint(-1, 3)}, {rng.randint(0, 3)})",
                     lambda: f"replace({some()}, {self.atom(kind)}, {self.atom(kind)})",
                     lambda: f"{rng.choice(['btrim', 'ltrim', 'rtrim'])}({some()}, {self.atom(kind)})",
                     lambda: f"translate({some()}, {self.atom(kind)}, {self.atom(kind)})",
                     lambda: f"overlay({some()} PLACING {self.atom(kind)} FROM {rng.randint(1, 4)}"
                             f"{rng.choice(['', ' FOR 0', ' FOR 2', ' FOR -1'])})",
                     lambda: f"quote_{rng.choice(['literal', 'nullable'])}({any_kind()})", lambda: f"quote_ident({some()})",
                     lambda: f"format('{self.place()}{self.place()}%%', {any_kind()}, {some()}, {any_kind()})",
                     lambda: f"md5({self.safe(rng.choice(['bytea', 'text']), depth - 1)})",
                     lambda: f"to_hex({self.safe(rng.choice(WHOLE[1:]), depth - 1)})",
                     lambda: f"encode({self.safe('bytea', depth - 1)}, '{rng.choice(ENCODINGS)}')",
                     lambda: f"convert_from(convert_to({some()}, 'UTF8'), 'utf-8')",
                     lambda: f"array_to_string({self.safe(rng.choice(ARRAYS), depth - 1)}, {self.atom(kind)}"
                             f"{rng.choice(['', ', ' + self.atom(kind)])})"],
            "bytea": [lambda: f"sha{rng.choice([224, 256, 384, 512])}({some()})",
                      lambda: f"decode(md5({self.safe('text', depth - 1)}), '{rng.choice(ENCODINGS)}')",
                      lambda: f"convert_to({self.safe('text', depth - 1)}, 'UTF8')", lambda: f"reverse({some()})",
                      lambda: f"({some()} || {self.atom(kind)})",
                      lambda: f"substring({some()}, {rng.randint(-1, 3)}, {rng.randint(0, 3)})",
                      lambda: f"{rng.choice(['btrim', 'ltrim', 'rtrim'])}({some()}, {self.atom(kind)})",
                      lambda: f"overlay({some()} PLACING {self.atom(kind)} FROM {rng.randint(1, 3)}"
                              f"{rng.choice(['', ' FOR 1'])})",
                      lambda: f"set_byte({some()} || '\\x41', 0, {self.atom('integer')})",
                      lambda: f"set_bit({some()} || '\\x41', {rng.randint(0, 7)}, {rng.randint(0, 1)})"],
            "name": [lambda: f"{any_kind()}::name"],
            "character(4)": [lambda: f"{any_kind()}::{kind}"],
            "bpchar": [lambda: f"{any_kind()}::bpchar",
                       lambda: f"{rng.choice(['coalesce', 'greatest', 'least', 'nullif'])}({self.safe(PADDED[0], depth - 1)}, "
                               f"{self.safe(rng.choice(['varchar(4)', *PADDED]), depth - 1)})"],
            "date": [lambda: f"({self.atom(kind)} + {rng.randrange(-9, 9)})",
                     lambda: f"{self.atom('timestamp')}::date"],
            "time": [lambda: f"{self.safe(rng.choice([*TIMES[1:], 'interval']), depth - 1)}::time",
                     lambda: f"({some()} {rng.choice('+-')} {self.safe('interval', depth - 1)})",
                     lambda: f"({self.safe('interval', depth - 1)} + {some()})"],
            "time(1)": [lambda: f"{self.clock(depth - 1)}::{kind}"],
            "timestamp": [lambda: f"{self.atom('date')}::timestamp",
                          lambda: f"({self.atom('date')} {rng.choice('+-')} {self.clock(depth - 1)})",
                          lambda: f"({self.safe(rng.choice(TIMES[3:]), depth - 1)} AT TIME ZONE '{rng.choice(ZONES)}')",
                          lambda: f"date_trunc('{rng.choice(UNITS + FINER)}', {some()})",
                          lambda: f"({self.atom(rng.choice(['date', kind]))} {rng.choice('+-')} {self.safe('interval', depth - 1)})"],
            "timestamptz": [lambda: f"date_trunc('{rng.choice(UNITS + FINER)}', {rng.choice([some(), self.atom('date')])})",
                            lambda: f"date_trunc('{rng.choice(UNITS + FINER)}', {some()}, '{rng.choice(ZONES)}')",
                            lambda: f"({self.safe(rng.choice(TIMES[1:3]), depth - 1)} AT TIME ZONE '{rng.choice(ZONES)}')",
                            lambda: f"({self.atom(kind)} {rng.choice('+-')} {self.safe('interval', depth - 1)})"],
            # None of these is much longer than what is in it.
            "interval": [lambda: f"({some()} {rng.choice('+-')} {self.atom(kind)})", lambda: f"-({some()})",
                         lambda: f"({some()} {rng.choice(['* 0.5', '* -1', '/ 3', '/ 0.9'])})",
                         lambda: f"justify_{rng.choice(['days', 'hours', 'interval'])}({some()})",
                         lambda: f"date_trunc('{rng.choice(['year', 'quarter', 'month', 'day', *FINER])}', {some()})",
                         lambda: f"({self.time(depth - 1)} - {self.safe(rng.choice(TIMES[1:]), depth - 1)})",
                         lambda: f"({self.clock(depth - 1)} - {self.clock(depth - 1)})",
                         lambda: f"({self.clock(depth - 1)} {rng.choice(['* 0.5', '/ 3'])})",
                         lambda: f"age({self.time(depth - 1)}, {self.time(depth - 1)})",
                         lambda: f"make_interval({rng.choice(['days => ', 'months => ', '1, 2, '])}{self.atom('smallint')})"],
            "timestamp(3)": [lambda: f"{self.time(depth - 1)}::{kind}"],
            "timestamptz(0)": [lambda: f"{self.time(depth - 1)}::{kind}"],
        }
        if kind in ARRAYS:
            more[kind] = self.array_ways(kind, depth - 1)
        elif f"{kind}[]" in ARRAYS:
            more[kind].append(lambda: f"({self.safe(f'{kind}[]', depth - 1)})[{rng.randint(0, 3)}]")
        if kind in WHOLE:
            ways += [lambda: f"({some()} {rng.choice('&|#')} {some()})", lambda: f"(~{some()})",
                     lambda: f"({some()} {rng.choice(['<<', '>>'])} {self.safe(rng.choice(WHOLE[:2]), depth - 1)})"]
        return rng.choice(ways + 2 * more.get(kind, []))()

    def step(self, more=""):
        """What takes a part out of a JSON, as a text if there is another > behind the operator"""
        ways = [f"-> '{self.rng.choice('abc')}'", f"-> {self.rng.randint(-2, 2)}",
                f"#> '{{{self.rng.choice(['a', 'a,b', 'a,b,0', '0', '-1,a', '0,1', '', 'NULL'])}}}'"]
        return self.rng.choice(ways).replace(">", f">{more}", 1)

    def flag(self):
        """The last argument of functions that work without it too"""
        return self.rng.choice(["", ", true", ", false"])

    def place(self):
        """One value for format, which has three of them and gets two of these"""
        rng = self.rng
        return f"%{rng.choice(['', '1$', '2$'])}{rng.choice(['', '-'])}{rng.choice(['', '', '4'])}{rng.choice('sL')}"

    def array_ways(self, kind, depth):
        """Arrays that are made of others or of their entries"""
        rng = self.rng
        # A numeric of any length may not fit into what `even` makes of it.
        single = "numeric(8,3)" if kind == "numeric[]" else kind[:-2]
        one, some = lambda: self.safe(single, depth), lambda: self.safe(kind, depth)
        flat = lambda: self.flat(single, depth)
        bound = lambda: rng.choice(["", -1, 0, 1, 2, 3])
        ways = [lambda: f"({some()})[{bound()}:{bound()}]", lambda: f"{flat()}::{kind}",
                lambda: f"({one()} || {flat()} || {one()})", lambda: f"({flat()} || {flat()})",
                lambda: f"array_append({flat()}, {one()})", lambda: f"array_prepend({one()}, {flat()})",
                lambda: f"array_cat({flat()}, {flat()})", lambda: f"array_remove({flat()}, {one()})",
                lambda: f"array_replace({some()}, {one()}, {one()})"]
        if kind == "integer[]":
            other = rng.choice(ARRAYS)[:-2]
            ways.append(lambda: f"array_positions({self.flat(other, depth)}, {self.atom(other)})")
        if kind == "text[]":
            ways.append(lambda: f"string_to_array({one()}, {one()}{rng.choice(['', ', ' + one()])})")
        if self.can_ask:
            ways.append(lambda: f"ARRAY(SELECT x FROM {self.subquery([single])} AS x (x) ORDER BY x)::{kind}")
        return ways

    def flat(self, kind, depth):
        """An array of one dimension. Those of a column can have more, and then they don't fit to any other."""
        rng = self.rng
        one = lambda: self.safe(kind, depth)
        fill = f"array_fill({one()}, ARRAY[{rng.randint(0, 3)}]{rng.choice(['', ', ARRAY[2]'])})"
        return rng.choice([f"ARRAY[{one()}]", f"ARRAY[{one()}, {one()}]", fill])

    def about_array(self, depth):
        """A number that says something about an array"""
        rng = self.rng
        kind = rng.choice(ARRAYS)
        ways = ["cardinality({})", "array_ndims({})",
                f"array_{rng.choice(['length', 'lower', 'upper'])}({{}}, {rng.randint(0, 2)})"]
        if self.some(0.3):
            return f"array_position({self.flat(kind[:-2], depth)}, {self.atom(kind[:-2])})"
        return rng.choice(ways).format(self.safe(kind, depth))

    def time(self, depth):
        return self.safe(self.rng.choice(TIMES), depth)

    def clock(self, depth):
        return self.safe(self.rng.choice(CLOCKS), depth)

    def comparison(self, depth):
        rng = self.rng
        kind = rng.choice([kind for _, kind in self.scope] or list(VALUES))
        name = self.column([kind])
        left = name if name and self.some(0.7) else self.safe(kind, depth)
        # A bare literal takes its type from a column beside it.
        right = self.literal(kind, 0.05, settled=left == name) if self.some(0.6) else self.safe(kind, depth)
        family = next((kinds for kinds in (NUMBERS, TEXTS, TIMES, CLOCKS) if kind in kinds), [kind])
        if self.some(0.2):
            right = self.safe(rng.choice(family), depth)
        ways = [
            lambda: f"{left} {rng.choice(COMPARED)} {right}",
            lambda: f"{left} IS {rng.choice(['', 'NOT '])}NULL",
            lambda: f"{left} IS {rng.choice(['', 'NOT '])}DISTINCT FROM {right}",
            lambda: f"{left} {rng.choice(['', 'NOT '])}IN ({right}, {self.literal(kind)}, {self.literal(kind, 0)})",
            lambda: f"{left} {rng.choice(['', 'NOT '])}BETWEEN {self.literal(kind)} AND {self.literal(kind)}",
        ]
        if kind in [*TEXTS, "bytea"]:
            # A bytea is written with backslashes of its own, and it has no ILIKE.
            more, signs, like = ([], "!a%_", ["LIKE"]) if kind == "bytea" else (["\\%", "%\\_%"], "!a%_\\", ["LIKE", "ILIKE"])
            typed = "::bytea" if kind == "bytea" else ""
            pattern = rng.choice(["a%", "%b", "_", "%a%", "A%", "", "a", "__%", "a!%", "!_%", "!!%", *more])
            # A pattern can fail if its last sign has nothing behind it.
            signs = [sign for sign in signs if sign not in re.sub(re.escape(sign) + ".", "", pattern)]
            escape = rng.choice(["", "", " ESCAPE ''"] + [f" ESCAPE '{sign}'" for sign in signs])
            ways.append(lambda: f"{left} {rng.choice(['', 'NOT '])}{rng.choice(like)} '{pattern}'{typed}{escape}")
            ways.append(lambda: f"{left} {rng.choice(['', '!'])}{rng.choice(['~~', '~~*'][:len(like)])} '{pattern}'")
        if left == name:  # The type of a parameter only shows where one is sent.
            lists = [lambda: f"{left} {rng.choice(['', 'NOT '])}IN ({self.bare(kind, family)})"]
            ways += lists if self.params is None else 4 * lists
        if kind == "boolean":
            ways += [lambda: left, lambda: f"{left} IS {rng.choice(['', 'NOT '])}{rng.choice(['TRUE', 'FALSE'])}"]
        if kind == "jsonb":
            ways += 3 * [lambda: f"{left} {rng.choice(['@>', '<@'])} {right}"]
        if kind in ARRAYS:
            ways += 2 * [lambda: f"{self.atom(kind[:-2])} {rng.choice(COMPARED)} {rng.choice(['ANY', 'ALL'])} ({left})",
                         lambda: f"{left} {rng.choice(['@>', '<@', '&&'])} {right}"]
        else:
            other = rng.choice(family)
            ways += [lambda: f"{left} {rng.choice(COMPARED)} {rng.choice(['ANY', 'ALL'])} "
                             f"({self.literal(f'{kind}[]', 0.03, settled=True)})",
                     lambda: f"{left} {rng.choice(COMPARED)} {rng.choice(['ANY', 'ALL'])} ({self.literal(f'{other}[]')})"]
        if self.can_ask and self.some(0.1):
            ways = [lambda: f"{left} {rng.choice(['', 'NOT '])}IN {self.subquery(family)}",
                    lambda: f"{left} {rng.choice(COMPARED)} {rng.choice(['ANY', 'ALL'])} {self.subquery(family)}",
                    lambda: f"EXISTS {self.subquery(list(VALUES))}"]
        return rng.choice([ways[0], *ways])()

    def bare(self, kind, family):
        """Values for a list behind a column of this kind. Another column in the list doesn't change their type."""
        values = [self.literal(kind, settled=True) for _ in range(self.rng.randint(1, 3))]
        other = self.column([other for other in family if other != kind]) if self.some(0.7) else None
        values.insert(self.rng.randint(0, len(values)), other or values[0])
        return ", ".join(values)

    def condition(self, depth=2):
        """Some of these have no parentheses, so that both have to agree on what binds more tightly."""
        rng = self.rng
        if depth == 0 or self.some(0.4):
            return self.comparison(max(depth - 1, 0))
        text = ""
        for _ in range(rng.randint(2, 4)):
            text += f" {rng.choice(['AND', 'OR'])} " if text else ""
            text += "NOT " if self.some(0.15) else ""
            text += f"({self.condition(depth - 1)})" if self.some(0.3) else self.comparison(0)
        return text

    # ---- Expressions that can

    def risky(self):
        """A number that may be too large. It names a column, since PostgreSQL works out constants without any row."""
        rng = self.rng
        kind = rng.choice(["integer", "integer", "smallint", "bigint"])
        name = self.column([kind])
        if not name:
            return self.safe("integer")
        other = self.column([kind]) if self.some(0.4) else self.rng.choice(["0", "2", self.literal(kind, 0)])
        flat = f"{name} {rng.choice('+-*/%')} {other} {rng.choice('+-*')} {name}"
        ways = [f"{name} {rng.choice('+-*/%')} {other}", f"{name} {rng.choice('/%')} {other}", flat, f"-{name}",
                f"abs({name})", f"- {name} - {other}", f"CASE WHEN {other} <> 0 THEN {name} / {other} END",
                f"date_part('doy', make_timestamp({name}::integer, 2, {rng.randint(1, 29)}, 23, 59, 59.9999995))"]
        text = self.column(["text", "varchar(4)", *PADDED])
        if text and self.some(0.15):
            return rng.choice([f"{text}::integer", f"length(decode({text}, '{rng.choice(ENCODINGS)}'))",
                               f"length(format({text}, {name}))", f"ascii(chr({name}::integer))",
                               f"length(overlay({text} PLACING 'xy' FROM {name}::integer))"])
        broken = self.column(["double precision", "numeric"])
        if broken and self.some(0.3):
            bounds = rng.choice(["-2, 3", "3, -2", "-2.25, 1.5", "0, 100"])
            return rng.choice([f"{broken}::bigint", f"round({rng.choice([*CURVES, 'asin', 'acos'])}({broken}) * 1000)::text",
                               f"width_bucket({broken}, {bounds}, {rng.randint(1, 9)})",
                               f"date_part('month', to_timestamp({broken}))"])
        exact = self.column(EXACT)
        if exact and self.some(0.3):
            other = self.column(EXACT) if self.some(0.4) else rng.choice([self.literal("numeric", 0), self.decimal()])
            return rng.choice([f"{exact} {rng.choice('+-*/%')} {other}", f"div({exact}, {other})", f"sqrt({exact})",
                               f"({exact} * {other} * 999)::numeric(8,3)", f"ln({exact})", f"power({exact}, 1.5)"])
        array = self.column(["integer[]"])
        if array and self.some(0.4):
            both = [array, self.literal("integer[]", 0)]
            rng.shuffle(both)
            if self.some(0.3):
                return f"array_position({array}, {name}::integer)"
            return rng.choice([f"({' || '.join(both)})", f"(ARRAY[{', '.join(both)}])[1]", f"({name} || {array})",
                               f"(array_remove({array}, {name}))", f"(array_append({array}, {name}))"]) + "[1]"
        document = self.column(["jsonb"])
        if document and self.some(0.4):
            path = rng.choice(["{a,b,0}", "{0,a}", "{a}", "{1}"])
            less = rng.choice([f"- {rng.randint(-2, 3)}", f"- '{rng.choice('abc')}'", f"#- '{path}'"])
            new = f"jsonb_{rng.choice(['set', 'insert'])}({document}, '{path}', '[1.50]'{self.flag()})"
            return rng.choice([f"length(({document} {less})::text)", f"length({new}::text)", f"jsonb_array_length({document})"])
        if self.some(0.1):
            return f"{name}::smallint"
        return rng.choice(ways)

    def calculate(self):
        """Numbers of any length, since each numeric has as many digits as a rule of PostgreSQL says. None can fail."""
        rng = self.rng
        some = self.decimal
        less = lambda: f"{rng.randrange(20)}.{rng.randrange(10 ** rng.randint(0, 20))}"
        ways = [
            lambda: f"{some()} {rng.choice('+-*')} {some()}", lambda: f"{some()} {rng.choice('/%')} {some()}1",
            lambda: f"div({some()}, {some()}1)", lambda: f"{rng.choice(['round', 'trunc'])}({some()}, {rng.randint(-5, 25)})",
            lambda: f"{rng.choice(['sqrt', 'ln', 'log'])}({some()}1)", lambda: f"log({some()}2, {some()}1)",
            lambda: f"exp({rng.choice(['', '-'])}{less()})", lambda: f"power({less()}1, {rng.choice(['', '-'])}{less()})",
            lambda: f"power({less()}1, {rng.randint(-99, 99)})",
            lambda: f"width_bucket({some()}, {some()}, {some()}1, {rng.randint(1, 99)})",
            # The C library decides the last digits.
            lambda: f"round({rng.choice(CURVES)}({rng.choice(['', '-'])}{less()}) * 1e6)",
        ]
        return Step(f"SELECT {', '.join(rng.choice(ways)() for _ in range(5))}")

    # ---- Tables

    def create_table(self):
        rng = self.rng
        table = Table(f"t{len(self.tables)}")
        rest = ["b", "c", "d", "e"][: rng.randint(1, 4)]
        table.columns = [("a", "integer")] + [(name, rng.choice(KINDS)) for name in rest]
        first = rng.choice(["a integer PRIMARY KEY", "a integer PRIMARY KEY", "a serial PRIMARY KEY", "a integer",
                            "a integer NOT NULL", "a integer GENERATED BY DEFAULT AS IDENTITY",
                            "a integer GENERATED BY DEFAULT AS IDENTITY (START WITH 3 INCREMENT BY 2)"])
        if "PRIMARY" in first:
            table.keys.append(["a"])
        if "serial" in first or "IDENTITY" in first:
            table.counted.add("a")
            self.sequences.append(f"{table.name}_a_seq")
        words = [first] + [self.column_words(table, name, kind) for name, kind in table.columns[1:]]
        words += self.table_words(table)
        self.tables.append(table)
        return Step(f"CREATE TABLE {table.name} ({', '.join(words)})")

    def column_words(self, table, name, kind):
        words = f"{name} {kind}"
        self.scope = []
        if kind in WHOLE and self.sequences and table.in_order and self.some(0.2):
            words += f" DEFAULT {self.next()}"
            table.counted.add(name)
        elif self.some(0.25):
            words += f" DEFAULT {self.safe(kind, 1)}"
        self.scope = [(name, kind)]
        if self.some(0.15):
            words += " NOT NULL"
        if self.some(0.2):
            words += f" CHECK ({self.mild(name, kind)})"
            table.checked.add(name)
        if self.some(0.15) and kind not in LOOSE:
            table.keys.append([name])
            words += " UNIQUE"
        return words

    def table_words(self, table):
        words, names = [], self.keyed(table)
        if len(names) > 2 and self.some(0.3):
            key = self.rng.sample(names, 2)
            table.keys.append(key)
            words.append(f"UNIQUE ({', '.join(key)})")
        if self.some(0.2):
            words.append(self.check(table))
        return words

    def check(self, table):
        self.scope = self.named(table)
        text = self.condition(1)
        table.checked |= {name for name, _ in table.columns if re.search(rf"\b{name}\b", text)}
        return f"{'CONSTRAINT rule ' if self.some(0.5) else ''}CHECK ({text} OR a > 3)"

    def keyed(self, table):
        """The columns that an index can have"""
        return [name for name, kind in table.columns if kind not in LOOSE]

    def mild(self, name, kind):
        """A check that most values pass, since a table without rows shows little."""
        return self.rng.choice([f"{name} <> {self.literal(kind, 0)}", f"{name} IS DISTINCT FROM {self.literal(kind)}",
                                f"NOT {name} IN ({self.literal(kind, 0)}, {self.literal(kind, 0)})"])

    def create_index(self):
        return self.create_index_on(self.rng.choice(self.tables), unique=self.some(0.25))

    def create_index_on(self, table, unique):
        names = self.keyed(table)
        key = self.rng.sample(names, self.rng.randint(1, min(2, len(names))))
        # If this fails the key isn't there. Then the statements are only more careful than they need to be.
        (table.keys if unique else table.indexes).append(key)
        self.indexes += 1
        name = f"i{self.indexes} " if self.some(0.7) else ""
        return Step(f"CREATE {'UNIQUE ' if unique else ''}INDEX {name}ON {table.name} ({', '.join(key)})", loose=True)

    def drop_index(self):
        return Step(f"DROP INDEX IF EXISTS i{self.rng.randint(1, max(self.indexes, 1))}")

    def redefine(self):
        """A transaction that changes a table, or puts another one in its place. Nothing in it can fail, so what is there
        afterwards is known."""
        rng = self.rng
        place = rng.randrange(len(self.tables))
        old, steps = self.tables[place], [Step("BEGIN")]
        for _ in range(rng.choice([1, 1, 2, 3])):
            before, is_undone = self.tables[place], self.some(0.4)
            steps += [Step("SAVEPOINT s")] * is_undone + self.other_table(place)
            if self.views and not cascades(steps):
                steps.append(self.everything(rng.choice(self.views)))
            if is_undone:
                self.tables[place] = before
                steps += [Step("ROLLBACK TO s"), self.everything(before)]
        end = rng.choice([[Step("COMMIT")], [Step("COMMIT")], [Step("ROLLBACK")], self.crash(True)])
        if end[0].sql != "COMMIT":
            self.tables[place] = old
        return steps + [*end, self.everything(self.tables[place])]

    def other_table(self, place):
        """Changes the table at this place, or puts another one there."""
        rng, old = self.rng, self.tables[place]
        if self.some(0.6):
            new = copy.deepcopy(old)
            steps = [self.change(new) for _ in range(rng.randint(1, 3))]
        else:
            new = Table(old.name)
            new.columns = [("a", "integer")] + [(name, rng.choice(KINDS)) for name in "bcd"[: rng.randint(1, 3)]]
            others = [table for table in self.tables if table is not old]
            make = self.create_as(new, rng.choice(others)) if others and self.some(0.5) else self.create_bare(new)
            steps = [Step(f"DROP TABLE {old.name} CASCADE"), make]
            steps += [self.insert(new) for _ in range(rng.randint(0, 3))]
        self.tables[place] = new
        if self.some(0.3):
            steps.append(self.create_index_on(new, unique=False))
        if self.some(0.2):
            steps.append(self.drop_index())
        return [*steps, self.everything(new)]

    def crash(self, is_open):
        """After a crash the numbers of a transaction that was open can come again. So if it can have some, it ends before."""
        return [Step("ROLLBACK")] * (is_open and bool(self.sequences)) + [Step("", crash=True)]

    def start_anew(self):
        """Drops everything with its schema and makes other tables, as tools do. A ROLLBACK or a crash gives all of it
        back."""
        before, self.tables, self.sequences, self.views = (self.tables, self.sequences, self.views), [], [], []
        steps = [Step("BEGIN"), Step("DROP SCHEMA public CASCADE"), Step("CREATE SCHEMA public")]
        steps += [self.create_table() for _ in range(self.rng.randint(1, 3))]
        end = self.rng.choice([Step("COMMIT"), Step("COMMIT"), Step("ROLLBACK"), Step("", crash=True)])
        rows = [self.insert(table) for table in self.tables for _ in range(4)] if end.sql == "COMMIT" else []
        if end.sql != "COMMIT":
            self.tables, self.sequences, self.views = before
        return [*steps, end, *rows, *(self.everything(table) for table in self.tables)]

    def create_bare(self, table):
        return Step(f"CREATE TABLE {table.name} ({', '.join(f'{name} {kind}' for name, kind in table.columns)})")

    def create_as(self, table, source):
        """The table with its columns, made of the rows of another one"""
        self.scope, table.in_order = source.columns, source.in_order
        names = ", ".join(name for name, _ in table.columns)
        items = ", ".join(f"{self.safe(kind, 1)}::{kind}" for _, kind in table.columns)
        end = self.rng.choice(["", "", " WITH DATA", " WITH NO DATA"])
        return Step(f"CREATE TABLE {table.name} ({names}) AS SELECT {items} FROM {source.name}"
                    f" WHERE {self.condition(1)}{end}")

    # ---- ALTER TABLE

    def alter(self):
        table = self.rng.choice(self.tables)
        if self.some(0.5):
            return [self.change(table), self.everything(table)]
        if self.some(0.7):
            return [self.constrain(table), self.everything(table)]
        # This can fail, so the new column goes away again.
        name, kind, keys = self.new_name(table), self.rng.choice(KINDS), list(table.keys)
        add = Step(f"ALTER TABLE {table.name} ADD COLUMN {self.column_words(table, name, kind)}", loose=True)
        table.keys = keys
        return [add, self.everything(table), Step(f"ALTER TABLE {table.name} DROP COLUMN IF EXISTS {name}")]

    def new_name(self, table):
        return self.rng.choice(sorted(set("bcdefghijklmnop") - {name for name, _ in table.columns}))

    def change(self, table):
        """An ALTER TABLE or a TRUNCATE that can't fail, so that the columns are known afterwards"""
        rng, name = self.rng, table.name
        if self.some(0.1):
            return Step(f"TRUNCATE {name}{rng.choice(['', ' CONTINUE IDENTITY', ' RESTART IDENTITY'])}")
        if self.some(0.1):
            self.renames += 1
            table.name = f"r{self.renames}"
            return Step(f"ALTER TABLE {name} RENAME TO {table.name}")
        rest = [column for column in table.columns if column[0] != "a"]
        if rest and self.some(0.2):
            old, new = rng.choice(rest)[0], self.new_name(table)
            renamed = lambda names: [new if it == old else it for it in names]
            table.columns = [(new if it == old else it, kind) for it, kind in table.columns]
            table.keys, table.indexes = list(map(renamed, table.keys)), list(map(renamed, table.indexes))
            table.counted, table.checked = set(renamed(table.counted)), set(renamed(table.checked))
            return Step(f"ALTER TABLE {name} RENAME {rng.choice(['', 'COLUMN '])}{old} TO {new}")
        before, actions = list(table.columns), []
        # No column gets two of these, since the text doesn't say in which order they are done.
        for old, kind in rng.sample(rest, min(len(rest), rng.randint(0, 2))):
            actions.append(self.change_column(table, before, old, kind))
        if self.some(0.5) or not actions:
            actions.append(self.add_column(table))
        rng.shuffle(actions)
        return Step(f"ALTER TABLE {name} {', '.join(actions)}")

    def change_column(self, table, before, name, kind):
        rng = self.rng
        is_in = lambda lists: any(name in names for names in lists)
        place = table.columns.index((name, kind))
        wider = WIDER.get(kind)
        self.scope = []
        if self.some(0.3) and name not in table.counted:
            return f"ALTER {name} {rng.choice(['DROP DEFAULT', f'SET DEFAULT {self.safe(kind, 1)}'])}"
        # No column gets another type while a view reads it.
        if wider and name not in table.counted and not self.views and self.some(0.5):
            table.columns[place] = (name, rng.choice(wider))
            return f"ALTER COLUMN {name} TYPE {table.columns[place][1]}"
        if self.some(0.5) and name not in table.counted | table.checked and not is_in(table.keys) and not self.views:
            kind = rng.choice([kind for kind in KINDS if kind not in LOOSE or not is_in(table.indexes)])
            table.columns[place], self.scope = (name, kind), before
            words = ["DROP DEFAULT", "DROP NOT NULL", f"SET DATA TYPE {kind} USING {self.safe(kind, 1)}"]
            return ", ".join(f"ALTER {name} {word}" for word in words)
        del table.columns[place]
        table.keys, table.indexes = ([key for key in keys if name not in key] for keys in (table.keys, table.indexes))
        # Another table can have a default with the sequence of this column, and a view can read it.
        ends = [" CASCADE"] if name in table.counted or self.views else ["", " CASCADE", " RESTRICT"]
        table.counted.discard(name)
        return f"DROP {rng.choice(['', 'COLUMN ', 'COLUMN IF EXISTS '])}{name}{rng.choice(ends)}"

    def add_column(self, table):
        name, kind = self.new_name(table), self.rng.choice(KINDS)
        self.scope = []
        ways = ["", f" DEFAULT {self.safe(kind, 1)}", f" NOT NULL DEFAULT {self.literal(kind, 0)}"]
        words = kind + self.rng.choice(ways)
        # The rows get their numbers in the order in which they stand.
        if table.in_order and self.some(0.2):
            words, kind = "serial", "integer"
            table.counted.add(name)
            self.sequences.append(f"{table.name}_{name}_seq")
        table.columns = [*table.columns, (name, kind)]
        return f"ADD {self.rng.choice(['', 'COLUMN ', 'COLUMN IF NOT EXISTS '])}{name} {words}"

    def constrain(self, table):
        """An ALTER TABLE that can fail, and leaves the columns as they are"""
        rng, names = self.rng, self.keyed(table)
        name, kind = rng.choice(table.columns)
        key = rng.sample(names, min(rng.choice([1, 1, 2]), len(names)))
        of = rng.choice([f"{name}_check", f"{name}_key", "pkey", f"{'_'.join(key)}_key", "check"])
        self.scope = table.columns
        number = self.column(WHOLE)
        ways = {
            f"ADD {rng.choice(['UNIQUE', 'PRIMARY KEY'])} ({', '.join(key)})": True,
            f"ADD {self.check(table)}": False,
            f"ALTER {name} SET NOT NULL": False,
            f"DROP CONSTRAINT {rng.choice(['', 'IF EXISTS '])}{table.name}_{of}": False,
            f"ALTER {number} TYPE {dict(table.columns)[number]} USING {self.risky()}": True,
        }
        if name not in table.counted:
            ways[f"ALTER {name} DROP NOT NULL"] = False
        actions = rng.sample(sorted(ways), rng.choice([1, 1, 2, 3]))
        if len(actions) > 1:
            # PostgreSQL looks for equal keys before it sees that the name of a check is taken.
            actions = [action.replace("CONSTRAINT rule ", "") for action in actions]
        table.keys += [key] * any("UNIQUE" in action or "PRIMARY" in action for action in actions)
        loose = any(ways.get(action) for action in actions) or not table.in_order
        return Step(f"ALTER TABLE {table.name} {', '.join(actions)}", loose=loose)

    # ---- Views

    def rows_of_view(self):
        """A query for a view, and the columns that it has. A join has only some rows, since others can join the view."""
        rng = self.rng
        self.can_ask = True
        if self.some(0.3):
            table = self.readable()
            self.scope, columns = self.named(table), table.columns
            text = f"SELECT * FROM {table.name}{self.filter(table)}"
        else:
            columns = [("a", "integer")] + [(name, rng.choice(KINDS)) for name in "bcd"[: rng.randint(0, 3)]]
            kinds = [kind for _, kind in columns]
            if self.some(0.5):
                text = "".join(rng.choice(SETS) * (n > 0) + self.rows(kinds) for n in range(rng.choice([1, 1, 2])))
            else:
                self.free = list("tuvwxyz") + [table.full for table in self.tables]
                text, self.scope, _ = self.joined(rng.choices(self.tables, k=2), [])
                items, numbers = ", ".join(self.exact(kind) for kind in kinds), range(1, len(kinds) + 1)
                text = f"SELECT {items} FROM {text} ORDER BY {', '.join(map(str, numbers))} LIMIT {rng.randint(3, 20)}"
        self.can_ask = False
        return text, columns

    def create_view(self):
        """Makes a view, or gives one another query with the same columns and maybe one more."""
        rng = self.rng
        if self.views and self.some(0.3):
            # The new query doesn't read a view, since that could read this one.
            view, others, self.views = rng.choice(self.views), self.views, []
            view.columns = view.columns + [(self.new_name(view), rng.choice(KINDS))] * self.some(0.4)
            text, self.views = self.rows([kind for _, kind in view.columns]), others
            how = "OR REPLACE VIEW"
        else:
            self.viewed += 1
            view, how = Table(f"v{self.viewed}"), "VIEW"
            text, view.columns = self.rows_of_view()
            view.in_order = False
            self.views.append(view)
        return Step(f"CREATE {how} {view.name} ({', '.join(name for name, _ in view.columns)}) AS {text}")

    def beside_views(self, change):
        """Changes a table that views may read. They go before that, or they stay. Then only those can go that lose a
        column, and who that is, only the databases know."""
        names = ", ".join(view.name for view in self.views)
        if self.views and self.some(0.4):
            self.views = []
            return [Step(f"DROP VIEW {names} CASCADE"), *change()]
        steps = change()
        steps += [self.everything(view) for view in self.views]
        if self.views and cascades(steps):
            self.views = []
            steps.append(Step(f"DROP VIEW IF EXISTS {names} CASCADE"))
        return steps

    # ---- Sequences. An earlier release refuses each of these, so that upgrade.py can put them aside.

    def next(self):
        return f"nextval('{self.rng.choice(self.sequences)}')"

    def counting(self, before=" "):
        """What a sequence is told, each with this in front. It may not take that."""
        rng = self.rng
        ways = [f"START WITH {rng.randint(1, 9)}", f"INCREMENT BY {rng.choice([2, 5, -1])}", "CYCLE", "AS smallint",
                f"MINVALUE {rng.randint(-5, 3)}", f"MAXVALUE {rng.randint(9, 30)}", "NO MAXVALUE"]
        told = rng.sample(ways[:-1] if self.some(0.5) else ways[:-2] + ways[-1:], rng.choice([0, 1, 1, 2, 3]))
        return "".join(before + one for one in told)

    def define_sequence(self):
        """Makes a sequence, changes one, or drops it. Any of this can fail."""
        rng, new = self.rng, f"s{len(self.sequences)}"
        if not self.sequences or self.some(0.3):
            self.sequences.append(new)
            return Step(f"CREATE SEQUENCE {new}{self.counting()}")
        name, table = rng.choice(self.sequences), rng.choice(self.tables)
        column, kind = rng.choice(table.columns)
        if self.some(0.15):
            return Step(f"DROP SEQUENCE {rng.choice(['', 'IF EXISTS '])}{name}{rng.choice(['', ' CASCADE'])}")
        if self.some(0.2):
            self.sequences.append(new)
            return Step(f"ALTER SEQUENCE {name} RENAME TO {new}")
        if self.some(0.2):
            table.counted.add(column)
            return Step(f"ALTER SEQUENCE {name} OWNED BY {table.name}.{column}")
        if self.some(0.3) and kind in WHOLE and column not in table.counted:
            table.counted.add(column)
            return Step(f"ALTER TABLE {table.name} ALTER {column} SET DEFAULT {self.next()}")
        restart = rng.choice(["", " RESTART", f" RESTART WITH {rng.randint(1, 30)}"])
        return Step(f"ALTER SEQUENCE {name}{(restart + self.counting()) or ' RESTART'}")

    def identify(self):
        """Makes a column an identity, tells it how to count, or makes it a plain one again. Any of this can fail."""
        rng, table = self.rng, self.rng.choice(self.tables)
        name, _ = rng.choice([column for column in table.columns if column[1] in WHOLE])
        start = lambda: rng.choice(["", " RESTART", f" RESTART {rng.randint(1, 30)}"])
        # With AS an identity is refused in any case, and each database can find another mistake before that.
        options = (start() + self.counting().replace(" AS smallint", "")).strip()
        ways = {f"ADD GENERATED BY DEFAULT AS IDENTITY{options and f' ({options})'}": 4, "DROP IDENTITY": 1,
                "DROP IDENTITY IF EXISTS": 1, f"SET GENERATED BY DEFAULT{start()}{self.counting(' SET ')}": 2}
        change = rng.choices(list(ways), ways.values())[0]
        if change.startswith("ADD"):
            table.counted.add(name)
            self.sequences.append(f"{table.name}_{name}_seq")
            change = f"{rng.choice(['DROP DEFAULT', 'SET NOT NULL'])}, ALTER {name} {change}" if self.some(0.7) else change
        steps = [Step(f"ALTER TABLE {table.name} ALTER {name} {change}")]
        if self.some(0.3):
            always = f"ALTER TABLE {table.name} ALTER {name} SET GENERATED"
            steps += [Step(f"{always} ALWAYS"), self.insert(table), self.insert(table), Step(f"{always} BY DEFAULT")]
        return steps

    def count(self):
        """What a session asks of a sequence"""
        rng, name, table = self.rng, self.rng.choice(self.sequences), self.rng.choice(self.tables)
        self.scope = self.named(table)
        number, is_called = rng.randint(-1, 30), rng.choice(["", ", true", ", false"])
        column, kind = rng.choice(table.columns)
        owner = f"pg_get_serial_sequence('{table.name}', '{column}')"
        # LemmaDB refuses a query that takes numbers beside a default that takes them from the same sequence. And it works
        # out all rows of a query first, so it has used more numbers than PostgreSQL if the first row can't be stored.
        if not table.counted - {"a"} and self.some(0.15):
            return Step(f"INSERT INTO {table.name} (a) SELECT {self.next()} RETURNING a")
        if kind in WHOLE and table.in_order and self.some(0.15):
            table.in_order = False
            return Step(f"UPDATE {table.name} SET {column} = {self.next()} WHERE a > {number} RETURNING {column}")
        return Step(rng.choice([
            f"SELECT {self.next()}, {self.next()}", f"SELECT {self.next()}, currval('{name}'), {self.next()}, lastval()",
            f"SELECT currval('{name}')", "SELECT lastval()", f"SELECT setval('{name}', {number}{is_called})",
            f"SELECT setval('{name}', max(a){is_called}), count(*) FROM {table.name}",
            f"SELECT {owner}, (SELECT last_value FROM {name}), (SELECT is_called FROM {name})",
            f"SELECT {self.next()} FROM {table.name}{self.filter(table)}{rng.choice(['', ' LIMIT 2 OFFSET 1'])}",
        ]))

    # ---- Statements

    def returning(self):
        if self.some(0.6):
            return ""
        if self.some(0.3):
            return " RETURNING *"
        return f" RETURNING {self.safe(self.rng.choice(self.scope)[1], 1)}, a"

    def insert(self, table=None):
        rng = self.rng
        # The first rows come one by one, so that one bad row doesn't take the others with it.
        count = 1 if table else rng.choice([1, 1, 2, 4])
        table = table or rng.choice(self.tables)
        columns = [c for c in table.columns if c[0] not in table.counted or self.some(0.2)]
        if len(columns) > 1 and self.some(0.2):
            columns = rng.sample(columns, len(columns) - 1)
        named = f" ({', '.join(name for name, _ in columns)})" if columns != table.columns or self.some(0.3) else ""
        self.scope = []
        rows = ", ".join(f"({', '.join(self.cell(name, kind) for name, kind in columns)})" for _ in range(count))
        self.scope = self.named(table)
        named += f" OVERRIDING {rng.choice(['SYSTEM', 'USER'])} VALUE" if self.some(0.05) else ""
        return Step(f"INSERT INTO {table.name}{named} VALUES {rows}{self.conflict(table)}{self.returning()}")

    def cell(self, name, kind):
        if name == "a":
            return str(self.rng.randint(1, 15))
        if self.some(0.05):
            return "DEFAULT"
        if self.some(0.01):
            return self.broken(kind)
        if kind in WHOLE and self.sequences and self.some(0.05):
            return self.next()
        return self.literal(kind, 0.15, settled=True) if self.some(0.8) else self.safe(kind, 1)

    def broken(self, kind):
        """A value that fails without any row. Then nothing else is wrong yet, and no sequence has counted."""
        return f"(1 / 0)::text::{kind}"

    def conflict(self, table):
        rng = self.rng
        if not table.keys or self.some(0.7):
            return ""
        key = rng.choice(table.keys)
        if self.some(0.5):
            return " ON CONFLICT DO NOTHING" if self.some(0.5) else f" ON CONFLICT ({', '.join(key)}) DO NOTHING"
        name, kind = rng.choice(table.columns)
        value = f"excluded.{name}" if self.some(0.6) else self.literal(kind, settled=True)
        if self.some(0.03):
            value = self.broken(kind)
        elif self.some(0.2):
            outer, sides = self.scope, (table.name, table.full, "excluded")
            self.scope = [(f"{side}.{column}", kind) for side in sides for column, kind in table.columns]
            value, self.scope = self.safe(kind, 1), outer
        table.in_order = False
        limit = f" WHERE {table.name}.a {rng.choice(COMPARED)} excluded.a" if self.some(0.3) else ""
        return f" ON CONFLICT ({', '.join(key)}) DO UPDATE SET {name} = {value}{limit}"

    def insert_select(self):
        rng = self.rng
        table, source = rng.choice(self.tables), self.readable()
        self.scope = self.named(source)
        columns = [c for c in table.columns if c[0] not in table.counted]
        items = ", ".join(self.even(kind, self.safe(kind, 1)) for _, kind in columns)
        order = ", ".join(str(n + 1) for n in range(len(columns)))
        return Step(f"INSERT INTO {table.name} ({', '.join(name for name, _ in columns)}) SELECT {items}"
                    f" FROM {source.name} WHERE {self.condition(1)} ORDER BY {order}")

    def filter(self, table):
        if self.some(0.3):
            return f" WHERE a = {self.rng.randint(1, 15)}"
        if self.some(0.3):
            return self.bounds(self.indexed(table))
        return f" WHERE {self.condition()}" if self.some(0.8) else ""

    def indexed(self, table):
        """The columns of an index, or any others."""
        indexes = table.keys + table.indexes
        if not indexes or self.some(0.2):
            return self.rng.sample(table.columns, min(2, len(table.columns)))
        kinds = dict(table.columns)
        return [(name, kinds[name]) for name in self.rng.choice(indexes)]

    def bounds(self, columns):
        """What an index over these columns can look up: values for each of the first, and then a range."""
        rng = self.rng
        fixed = rng.randint(0, len(columns))
        parts = [self.equal(name, kind) for name, kind in columns[:fixed]]
        if fixed and self.some(0.2):  # Another index may find what has the other value.
            parts[0] = f"({parts[0]} OR {self.equal(*rng.choice(columns))})"
        for name, kind in columns[fixed:fixed + 1]:
            signs = rng.sample(["<", "<=", ">", ">="], rng.randint(0, 2))
            parts += [f"{name} {sign} {self.literal(kind, 0.03, settled=True)}" for sign in signs]
        return f" WHERE {' AND '.join(parts)}" if parts else ""

    def equal(self, name, kind):
        if kind not in ARRAYS and self.some(0.15):
            return f"{name} = ANY ({self.literal(f'{kind}[]', 0.03, settled=True)})"
        values = [self.literal(kind, 0.03, settled=True) for _ in range(self.rng.choice([1, 1, 1, 2, 3]))]
        return f"{name} = {values[0]}" if len(values) == 1 else f"{name} IN ({', '.join(values)})"

    def update(self):
        rng = self.rng
        table = rng.choice(self.tables)
        self.scope = self.named(table)
        name, kind = rng.choice(table.columns)
        where = self.filter(table)
        unique = any(name in key for key in table.keys)
        if unique and not table.in_order and not re.fullmatch(r" WHERE a = \d+", where):
            value = self.literal(kind, settled=True)  # The same for every row, so the order of the rows doesn't matter
        elif kind in WHOLE and self.some(0.4):
            value = self.risky()
        elif self.some(0.03):
            value = self.broken(kind)
        else:
            value = "DEFAULT" if self.some(0.1) and name not in table.counted else self.safe(kind, 1)
        free = [c for c in table.columns if c[0] != name and not any(c[0] in key for key in table.keys)]
        if free and self.some(0.3):  # Both see the old row.
            other, kind = rng.choice(free)
            value += f", {other} = {self.safe(kind, 1)}"
        step = Step(f"UPDATE {table.name} SET {name} = {value}{where}{self.returning()}", loose=not table.in_order)
        table.in_order = False
        return step

    def delete(self):
        table = self.rng.choice(self.tables)
        self.scope = self.named(table)
        step = Step(f"DELETE FROM {table.name}{self.filter(table)}{self.returning()}", loose=not table.in_order)
        table.in_order = False
        return step

    def order(self, count, everything=False):
        """ORDER BY of columns by their place, and which places those are."""
        places = self.rng.sample(range(count), count if everything else self.rng.randint(1, count))
        words = [f"{n + 1}{self.rng.choice(['', '', ' DESC', ' NULLS FIRST', ' DESC NULLS LAST'])}" for n in places]
        return f" ORDER BY {', '.join(words)}", tuple(places)

    def first_of(self, places):
        """DISTINCT ON with the first of these places, which ORDER BY names. As those are all places, it's clear which
        row of a group is the first."""
        numbers = [str(place + 1) for place in places[: self.rng.randint(1, len(places))]]
        return f"DISTINCT ON ({', '.join(self.rng.sample(numbers, len(numbers)))}) "

    def select(self):
        """One table, with one expression that can fail or with a LIMIT."""
        rng = self.rng
        table = self.readable()
        self.scope = self.named(table)
        kinds = [rng.choice(table.columns)[1] for _ in range(rng.randint(1, 3))]
        items = [self.even(kind, self.safe(kind, rng.randint(0, 2))) for kind in kinds]
        where, order, keys, limit = self.filter(table), "", (), ""
        # PostgreSQL works out some values of a WITH or a view while it plans, and then they fail also if there is no row.
        is_query = table in self.queries + self.views
        special = rng.choice(["", "limit"] if is_query else ["", "limit", "limit", "item", "item", "where"])
        if special == "item":
            items.append(self.risky())
        if special == "where":
            where = f" WHERE {self.risky()} > 1"
        if special == "limit" or self.some(0.5):
            order, keys = self.order(len(items), everything=special == "limit")
        if special == "limit":
            limit = f" LIMIT {rng.randint(0, 6)}" + (f" OFFSET {rng.randint(0, 3)}" if self.some(0.3) else "")
        # If all rows are the same, PostgreSQL may stop at the first, and never see one that can fail.
        distinct = "DISTINCT " if special != "where" and self.some(0.15) else ""
        if special == "limit" and self.some(0.2):
            distinct = self.first_of(keys)
        return Step(f"SELECT {distinct}{', '.join(items)} FROM {table.name}{where}{order}{limit}", keys=keys,
                    loose=not table.in_order)

    def select_window(self):
        """Ties share a RANGE frame. A unique order keeps ROWS and offsets deterministic."""
        rng = self.rng
        rows = [f"({i}, {rng.choice(['NULL', '0', '1', '1', '3', '7'])}::int)" for i in range(rng.randint(2, 12))]
        source = f"(VALUES {', '.join(rows)}) AS scores(id, points)"
        mode = rng.choice(["ROWS", "RANGE"])
        key = "id" if mode == "ROWS" else "points"
        order = rng.choice(["ASC", "DESC"]) + rng.choice([" NULLS FIRST", " NULLS LAST"])
        partition = rng.choice(["", "PARTITION BY id % 2 "])
        start = rng.choice(["UNBOUNDED PRECEDING", "CURRENT ROW", f"{rng.randrange(4)} PRECEDING"])
        end = rng.choice(["UNBOUNDED FOLLOWING", "CURRENT ROW", f"{rng.randrange(4)} FOLLOWING"])
        spec = f"{partition}ORDER BY {key} {order} {mode} BETWEEN {start} AND {end}"
        value = rng.choice(["sum(points)", "rank()", "last_value(points)", "count(*) FILTER (WHERE points > 0)"])
        if mode == "ROWS" and self.some(0.5):
            value = rng.choice(["row_number()", "lag(points, 2, -1)", "lead(id)", "ntile(3)", "nth_value(id, 2)"])
        return Step(f"SELECT id, {value} OVER w FROM {source} WINDOW w AS ({spec}) ORDER BY id", keys=(0,))

    def select_range(self):
        """Columns as they are, between bounds and in an order that an index can give."""
        rng = self.rng
        table = self.readable()
        columns, down = self.indexed(table), self.some(0.5)
        words = []
        for name, _ in columns:
            words.append(name + (" DESC" if down != self.some(0.1) else ""))
            words[-1] += rng.choice(["", "", "", "", " NULLS FIRST", " NULLS LAST"])
        limit = f" LIMIT {rng.randint(0, 5)}" if self.some(0.7) else ""
        limit += f" OFFSET {rng.randint(0, 3)}" if self.some(0.2) else ""
        items = [self.even(kind, name) for name, kind in columns]
        return Step(f"SELECT {', '.join(items)} FROM {table.name}{self.bounds(columns)}"
                    f" ORDER BY {', '.join(words)}{limit}", keys=tuple(range(len(columns))))

    def everything(self, table):
        """All rows, now and then as JSON"""
        maker = self.rng.choice(["to_json", "to_jsonb", "row_to_json"])
        return Step(f"SELECT {f'{maker}({table.name})' if self.some(0.15) else '*'} FROM {table.name}")

    def aggregate(self):
        rng = self.rng
        kind = rng.choice([kind for _, kind in self.scope])
        name = self.column([kind])
        some = f" FILTER (WHERE {self.condition(1)})" if self.some(0.3) else ""
        if self.some(0.25):
            return self.texts(f"{name}::text") + some
        if self.some(0.2):
            return self.document(self.even(kind, name)) + some
        ways = [f"count(*){some}", f"count({name}){some}", f"count(DISTINCT {name}){some}"]
        if kind not in UNORDERED:
            ways += [self.even(kind, f"min({name}){some}"), self.even(kind, f"max({name}){some}")]
        if kind == "boolean":
            ways += [f"bool_and({name}){some}", f"bool_or({name}){some}"]
        if kind not in ARRAYS:
            entry = self.even(kind, name)
            order = f" ORDER BY {entry}{self.end()}"
            ways.append(f"array_agg({rng.choice([entry + order, 'DISTINCT ' + entry, f'DISTINCT {entry}{order}'])}){some}")
        if kind in WHOLE:
            ways += [f"{rng.choice(['bit_and', 'bit_or', 'bit_xor'])}({rng.choice(['', 'DISTINCT '])}{name}){some}"]
        if kind in [*TEXTS, "bytea"]:
            ways += [f"string_agg(DISTINCT {name}, ',')" + some]  # To find equal ones, they are sorted.
        if kind in CLOCKS:
            ways += [f"{rng.choice(['sum', 'avg'])}({rng.choice(['', 'DISTINCT '])}{name}){some}"]
        if kind == "interval":
            ways += [f"sum({name}){some}", f"avg({name}){some}", self.even(kind, f"sum(DISTINCT {name}){some}"),
                     f"{rng.choice(['min', 'max'])}({name} ORDER BY {name}{self.end()}, {name}::text){some}"]
        if kind in NUMBERS:
            distinct = f"{rng.choice(['sum', 'avg'])}(DISTINCT {name}){some}"
            sums = [f"sum({name}){some}", f"avg({name}){some}", self.even(kind, distinct)]
            spread = [f"{rng.choice(['stddev', 'stddev_pop', 'variance', 'var_pop'])}({name}){some}"]
            # The last digit of these depends on the order of the rows.
            most = lambda sums: [f"round({it}::numeric, 3)" for it in sums]
            ways += (most(sums) if kind == "real" else sums) + (most(spread) if kind in FLOATS else spread)
            # Of equal numbers, the last one is the least and the greatest.
            ordered = ["min", "max"] if kind == "numeric" else ["sum", "avg", "stddev"]
            ways.append(f"{rng.choice(ordered)}({name} ORDER BY {name}{self.end()}, {name}::text){some}")
        return rng.choice(ways)

    def end(self):
        return self.rng.choice(["", " DESC", " NULLS FIRST", " DESC NULLS LAST"])

    def texts(self, text):
        """All texts of a group behind each other, in an order in which only equal ones can tie"""
        rng = self.rng
        if self.some(0.3):
            return f"string_agg(DISTINCT {text}, ', ' ORDER BY {text}{self.end()})"
        between = self.safe("text", 1) if self.some(0.3) else "', '"
        kinds = [kind for _, kind in rng.choices(self.scope, k=rng.randint(1, 2))]
        keys = [f"{self.safe(kind, rng.choice([0, 0, 1]))}{self.end()}" for kind in kinds]
        return f"string_agg({text}, {between} ORDER BY {', '.join([*keys, text + self.end(), between])})"

    def document(self, value):
        """All values of a group in one JSON, in an order in which only equal ones can tie"""
        rng = self.rng
        order = f" ORDER BY {value}{self.end()}"
        if self.some(0.3):
            return f"json{rng.choice(['', 'b'])}_object_agg(coalesce({value}::text, ''), {value}{order})"
        entry = rng.choice([value, value, f"json_build_array({value}, {value})", f"json_build_object('a', {value})"])
        distinct = [f"DISTINCT {value}", f"DISTINCT {value}{order}"]
        return f"json{rng.choice(['', 'b'])}_agg({rng.choice([entry + order, entry + order, *distinct])})"

    def select_groups(self):
        rng = self.rng
        table = self.readable()
        self.scope = self.named(table)
        groups = [self.even(kind, self.safe(kind, rng.randint(0, 1)))
                  for _, kind in rng.choices(table.columns, k=rng.randint(0, 2))]
        loose = [(kind, name) for name, kind in self.scope if kind in ("numeric", "interval")]
        by = [str(n + 1) for n in range(len(groups))]
        if loose and self.some(0.5):
            kind, name = rng.choice(loose)
            groups, by = [self.even(kind, name), *groups], [name, *(str(n + 2) for n in range(len(groups)))]
        items = groups + [self.aggregate() for _ in range(rng.randint(1, 3))]
        ends = [name for name, kind in self.indexed(table) if kind not in [*UNORDERED, "bpchar"]]
        if ends and not groups and self.some(0.5):  # An index may have these at its ends.
            items = [f"{rng.choice(['min', 'max'])}({rng.choice(ends)})" for _ in items]
        order, keys = self.order(len(items), everything=True) if self.some(0.5) else ("", ())
        by = f" GROUP BY {', '.join(by)}" if groups else ""
        having = f" HAVING {self.aggregate()} IS NOT NULL" if self.some(0.1) else ""
        having = having or (" HAVING count(*) > 1" if self.some(0.2) else "")
        limit = f" LIMIT {rng.randint(1, 4)}" if order and self.some(0.4) else ""
        first = self.first_of(keys) if order and self.some(0.1) else ""
        # An aggregate shows more if it has many rows.
        where = self.filter(table) if self.some(0.6) else ""
        return Step(f"SELECT {first}{', '.join(items)} FROM {table.name}{where}{by}{having}{order}{limit}", keys=keys)

    def select_join(self):
        rng = self.rng
        # A WITH can have so many rows that no more than two of them can be joined soon.
        tables = [self.readable(), self.readable(), rng.choice(self.tables)][: rng.choice([2, 2, 3])]
        self.free = list("tuvwxyz") + [table.full for table in self.tables]
        comma = rng.choice([len(tables), len(tables), rng.randint(1, len(tables))])
        parts = [self.joined(tables[:comma], [])]
        parts += [self.joined(tables[comma:], parts[0][1])] if tables[comma:] else []
        shown = [column for part in parts for column in part[2]]
        names = [name for name, _ in shown]
        self.scope = [column for part in parts for column in part[1]]
        self.scope += [(name, kind) for name, kind in shown if names.count(name) == 1]
        if self.some(0.3) and not any(kind in LOOSE for _, kind in shown):
            items = "*"
        else:
            shown = rng.choices(self.scope, k=rng.randint(1, 4))
            items = ", ".join(self.even(kind, name) for name, kind in shown)
        order, keys = self.order(len(shown), everything=True) if self.some(0.6) else ("", ())
        limit = f" LIMIT {rng.randint(1, 9)}" if order and self.some(0.4) else ""
        where = f" WHERE {self.condition(1)}" if self.some(0.5) else ""
        first = self.first_of(keys) if order and self.some(0.2) else ""
        return Step(f"SELECT {first}{items} FROM {', '.join(part[0] for part in parts)}{where}{order}{limit}",
                    keys=keys)

    def joined(self, tables, before):
        """Some tables that are joined, with the columns that the name of a table leads to, and those that * shows.
        Behind LATERAL, they can use the columns before them."""
        rng = self.rng
        if len(tables) == 1:
            [table], name = tables, tables[0].full
            if name in self.free and self.some(0.15):
                self.free.remove(name)
                return name, [(f"{name}.{column}", kind) for column, kind in table.columns], table.columns
            name = self.free.pop(0)
            if self.some(0.15):
                outer, self.scope = self.scope, before
                text, columns = self.function(name)
                self.scope = outer
            else:
                text, columns = self.lateral(table, name, before) if before and self.some(0.2) else self.source(table, name)
            return text, [(f"{name}.{column}", kind) for column, kind in columns], columns
        cut = rng.randint(1, len(tables) - 1)
        way = rng.choice(["JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL JOIN", "CROSS JOIN"])
        left = self.joined(tables[:cut], before)
        left = self.grouped(*left) if cut > 1 and self.some(0.5) else left
        right = self.joined(tables[cut:], before if way in ("RIGHT JOIN", "FULL JOIN") else before + left[1])
        right = self.grouped(*right) if cut < len(tables) - 1 else right
        text, self.scope, shown = f"{left[0]} {way} {right[0]}", left[1] + right[1], left[2] + right[2]
        if way == "CROSS JOIN":
            return text, self.scope, shown
        names = [name for name, _ in shown]
        kinds = lambda name: {kind for column, kind in shown if column == name}
        merges = lambda name: names.count(name) == 2 and (len(kinds(name)) == 1 or kinds(name) <= set(WHOLE))
        both = [name for name, _ in left[2] if name in dict(right[2])]
        if both and all(map(merges, both)) and self.some(0.15):
            text = f"{left[0]} NATURAL {way} {right[0]}"
        elif any(map(merges, both)) and self.some(0.3):
            both = [name for name in both if merges(name)]
            both = rng.sample(both, rng.randint(1, len(both)))
            text += f" USING ({', '.join(both)})"
        else:
            return f"{text} ON {self.pair(left[1], right[1], way == 'FULL JOIN')}", self.scope, shown
        # The common type is the largest of the whole numbers.
        merged = [(name, max(kinds(name), key=(WHOLE + KINDS).index)) for name in both]
        return text, self.scope, merged + [(name, kind) for name, kind in shown if name not in both]

    def grouped(self, text, named, shown):
        """The same in parentheses, where an alias can hide the names inside"""
        if self.some(0.5):
            return f"({text})", named, shown
        name = self.free.pop(0)
        shown = [(f"{name}{place}", kind) for place, (_, kind) in enumerate(shown)]
        words = f"({text}) {name} ({', '.join(column for column, _ in shown)})"
        return words, [(f"{name}.{column}", kind) for column, kind in shown], shown

    def lateral(self, table, alias, before):
        """What a subquery gives for each row of the tables before it"""
        outer, here = self.scope, self.named(table)
        self.scope = before + here
        words = f" FROM {table.name} WHERE {self.pair(before, here)}"
        self.scope = outer
        if self.some(0.3):
            return f"LATERAL (SELECT count(*) AS n{words}) {alias}", [("n", "bigint")]
        if self.some(0.5) and not any(kind in LOOSE for _, kind in here):
            words += f"{self.order(len(here), everything=True)[0]} LIMIT {self.rng.randint(1, 2)}"
        return f"LATERAL (SELECT *{words}) {alias}", table.columns

    def giving(self, most=2):
        """A function that gives rows, and the types of its columns"""
        rng = self.rng
        if self.some(0.45):
            return f"generate_series({rng.randint(0, 2)}, {self.atom('integer')} % 5)", ["integer"]
        if self.some(0.25):
            # It has no end if the first one is infinite.
            kind = rng.choice(TIMES[1:3])
            first = rng.choice([value for value in VALUES[kind] if "infinity" not in value])
            first, step = f"'{first}'::{kind}", f"interval '{rng.choice(['1 day', '1 mon', '-1 year', '90 min'])}'"
            return f"generate_series({first}, {first} + {rng.randint(-1, 3)} * {step}, {step})", [kind]
        if self.some(0.8):
            arrays = rng.choices(ARRAYS, k=rng.choice([1, 1, most]))
            return f"unnest({', '.join(self.safe(array, 1) for array in arrays)})", [kind[:-2] for kind in arrays]
        return f"generate_subscripts({self.safe(rng.choice(ARRAYS), 1)}, {rng.randint(1, 2)})", ["integer"]

    def function(self, alias):
        """A function in FROM, which can use what stands on its left"""
        if self.some(0.05):
            return self.parts(alias)
        kinds = [self.rng.choice(["integer", "bigint", "numeric", "text", "date", "boolean"])]
        text = f"coalesce({self.safe(kinds[0], 1)}, {self.literal(kinds[0])})"
        if self.some(0.9):
            text, kinds = self.giving()
        columns = [(alias, kinds[0])]
        if len(kinds) > 1 or self.some(0.3):
            columns = list(zip("vw", kinds))
            alias += f" ({', '.join(name for name, _ in columns)})"
        if self.some(0.3):
            text += " WITH ORDINALITY"
            columns.append(("ordinality", "bigint"))
        return f"{text} {alias}", columns

    def select_listed(self):
        """Functions that give rows in the list. They come in step, for each row of a table."""
        rng = self.rng
        table = self.readable()
        self.scope = self.named(table)
        calls = [self.giving(1) for _ in range(rng.choice([1, 1, 2]))]
        items = [self.even(kind, text) for text, (kind,) in calls]
        items = [item if self.some(0.8) else f"concat({item}, '.')" for item in items]
        if self.some(0.3):
            by = f" GROUP BY {', '.join(str(place + 1) for place in range(len(items)))}"
            return Step(f"SELECT {', '.join(items)}, count(*) FROM {table.name}{self.filter(table)}{by}")
        items += [self.even(kind, self.safe(kind, 1)) for _, kind in rng.choices(table.columns, k=rng.randint(0, 2))]
        order, keys = self.order(len(items), everything=True) if self.some(0.6) else ("", ())
        order += f" LIMIT {rng.randint(1, 6)}" if order and self.some(0.5) else ""
        distinct = "DISTINCT " if self.some(0.15) else ""
        text = f"SELECT {distinct}{', '.join(items)} FROM {table.name}{self.filter(table)}{order}"
        if self.some(0.2):
            names = [f"c{place}" for place in range(len(items))]
            text = f"SELECT * FROM ({text}) s ({', '.join(names)}) WHERE {rng.choice(names)} IS NOT NULL"
            keys = ()
        return Step(text, keys=keys)

    def parts(self, alias):
        """The entries of a JSON in FROM"""
        value = self.safe("jsonb", 1)
        kind, ending, given = self.rng.choice([("json", "_text", "text"), ("jsonb", "_text", "text"), ("jsonb", "", "jsonb")])
        if self.some(0.4):
            return f"{kind}_array_elements{ending}(('[]' || {value})::{kind}) {alias}", [("value", given)]
        if self.some(0.4):
            return self.records(alias)
        # Only one that is an object, or else a NULL
        value = f"CASE jsonb_typeof({value}) WHEN 'object' THEN {value} END::{kind}"
        if self.some(0.3):
            return f"{kind}_object_keys({value}) {alias}", [(alias, "text")]
        return f"{kind}_each{ending}({value}) {alias}", [("key", "text"), ("value", given)]

    def records(self, alias):
        """The rows of a JSON whose columns have types. All values of a column are of that type already."""
        kind, kinds = self.rng.choice(["json", "jsonb"]), self.rng.choices([*NUMBERS, "text", "date", "boolean", "jsonb", *ARRAYS], k=2)
        rows = [f"{kind}_build_object('v', {self.safe(kinds[0], 1)}, '{self.rng.choice('wx')}', {self.safe(kinds[1], 1)})"
                for _ in range(self.rng.randint(1, 3))]
        columns = list(zip("vw", kinds))
        names = ", ".join(f"{name} {given}" for name, given in columns)
        if self.some(0.3):
            return f"{kind}_to_record({rows[0]}) AS {alias} ({names})", columns
        return f"{kind}_to_recordset({kind}_build_array({', '.join(rows)})) AS {alias} ({names})", columns

    def source(self, table, alias):
        """A table, a subquery that gives some of its rows, or other rows of its kind. Its columns may get new names."""
        columns, text, renamed = table.columns, table.name, 0
        if self.some(0.1):
            text = f"({self.values([kind for _, kind in columns], lambda kind: self.safe(kind, 1))})"
            renamed = len(columns)
        elif self.some(0.3):
            text, columns = self.derived(table)
        names, kinds = [name for name, _ in columns], [kind for _, kind in columns]
        if self.some(0.15):
            renamed = max(renamed, self.rng.randint(1, len(names)))
        names[:renamed] = [f"{name}{name}" for name in names[:renamed]]
        words = f" ({', '.join(names[:renamed])})" if renamed else ""
        return f"{text} {alias}{words}", list(zip(names, kinds))

    def derived(self, table):
        """A subquery in FROM: all columns of a table, or some that may be worked out, of all rows or of the first ones"""
        outer, self.scope = self.scope, self.named(table)
        columns, items = table.columns, "*"
        if self.some(0.5):
            columns = self.rng.sample(columns, self.rng.randint(1, len(columns)))
            item = lambda name, kind: name if self.some(0.7) else f"{self.safe(kind, 1)} AS {name}"
            items = ", ".join(item(name, kind) for name, kind in columns)
        text = f"SELECT {items} FROM {table.name}{self.filter(table)}"
        if self.some(0.3):
            text += f"{self.rng.choice(SETS)}SELECT {items} FROM {table.name}{self.filter(table)}"
        if self.some(0.4) and not any(kind in LOOSE for _, kind in columns):
            text += self.order(len(columns), everything=True)[0]
            text += f" LIMIT {self.rng.randint(1, 5)}" if self.some(0.5) else ""
        self.scope = outer
        return f"({text})", columns

    def select_sets(self):
        """What UNION and the like make of some queries. Their columns can have types that have to become one."""
        rng = self.rng
        kinds = [rng.choice(list(VALUES)) for _ in range(rng.randint(1, 3))]
        one = lambda kind: self.even(kind, self.beside(kind))
        text, items = "", None
        for _ in range(rng.choice([1, 2, 2, 3, 4])):
            text += rng.choice(SETS) if text else ""
            if self.some(0.15):
                text += self.values(kinds, one)
                continue
            if not items or self.some(0.6):  # Otherwise the same as before, so that two of them have rows in common
                table = self.readable()
                self.scope = self.named(table)
                items = [one(kind) for kind in kinds]
            select = f"SELECT {', '.join(items)} FROM {table.name}{self.filter(table)}"
            text += f"({select})" if self.some(0.2) else select
        order, keys = self.order(len(kinds), everything=True) if self.some(0.5) else ("", ())
        limit = f" LIMIT {rng.randint(0, 9)}" if order and self.some(0.4) else ""
        return Step(f"{text}{order}{limit}", keys=keys)

    def beside(self, kind):
        """An expression that can stand in the same column as one of this type."""
        kind = "character(4)" if kind == "bpchar" else kind  # So that equal values have the same width
        for alike in (WHOLE + FLOATS, TIMES, CLOCKS, ["text", "varchar(4)"]):
            if kind in alike and self.some(0.3):
                kind = self.rng.choice(alike)
        name = self.column([kind])
        return name if name and self.some(0.7) else self.safe(kind, 1)

    def pair(self, before, here, is_full=False):
        """A condition between two sides of a join, most often that two columns are equal. A FULL JOIN needs that, and
        in PostgreSQL a date and a timestamp aren't enough for it."""
        families = (NUMBERS, TEXTS, CLOCKS) if is_full else (NUMBERS, TEXTS, CLOCKS, TIMES)
        alike = lambda a, b: a == b or any(a in kinds and b in kinds for kinds in families)
        pairs = [(left, right) for left, a in before for right, b in here if alike(a, b)]
        if is_full and not pairs:
            return self.rng.choice(["true", "false"])
        if not pairs or not is_full and self.some(0.1):
            return self.condition(1)
        if not is_full and self.some(0.15):
            return self.equation(before, here)
        left, right = self.rng.choice(pairs)
        text = f"{left} {'=' if is_full or self.some(0.8) else self.rng.choice(COMPARED)} {right}"
        while self.some(0.3):
            left, right = self.rng.choice(pairs)
            text += f" AND {right} = {left}"
        return text + (f" AND {self.comparison(0)}" if self.some(0.3) else "")

    def equation(self, before, here):
        """An expression over the tables before that has to be equal to one over this table."""
        both, sides = self.scope, []
        kind = self.rng.choice(here)[1]
        for self.scope in (before, here):
            sides.append(self.safe(kind, 1))
        self.scope = both
        return " = ".join(sides)

    def with_queries(self):
        """A WITH, whose names the statement behind it can read"""
        rng, queries, is_recursive = self.rng, [], self.some(0.5)
        for _ in range(rng.choice([1, 1, 2])):
            table = Table(f"w{len(self.queries)}")
            table.columns = [("a", "integer")] + [(name, rng.choice(KINDS)) for name in "bc"[:rng.randint(0, 2)]]
            table.in_order = False
            kinds = [kind for _, kind in table.columns]
            if is_recursive and self.some(0.7):
                table.columns.append(("m", "integer"))
                query = self.recursion(table, kinds)
            else:
                query = "".join(self.rng.choice(SETS) * (n > 0) + self.rows(kinds) for n in range(rng.choice([1, 1, 2])))
            how = rng.choice(["", "", "MATERIALIZED ", "NOT MATERIALIZED "])
            queries.append(f"{table.name} ({', '.join(name for name, _ in table.columns)}) AS {how}({query})")
            self.queries.append(table)
        return f"WITH {'RECURSIVE ' if is_recursive else ''}{', '.join(queries)} "

    def rows(self, kinds, more=""):
        """A query that has columns of exactly these types"""
        table = self.readable()
        self.scope = table.columns
        items = ", ".join(self.exact(kind) for kind in kinds)
        return f"SELECT {items}{more} FROM {table.name}{self.filter(table)}"

    def exact(self, kind):
        """In PostgreSQL, a text also has the collation of the names that it was made of, and a recursion can't change it."""
        return f"{self.even(kind, self.atom(kind) if kind in TEXTS else self.safe(kind, 1))}::{kind}"

    def recursion(self, own, kinds):
        """Rows, and a few times what a table has beside them"""
        rng, table = self.rng, self.rng.choice(self.tables)
        first = self.rows(kinds, ", 0")
        words = [f"{own.name} x", f"{table.name} y"]
        way = rng.choice(["JOIN", "JOIN", ",", "LEFT JOIN", "RIGHT JOIN"])
        if way == "RIGHT JOIN" or way != "LEFT JOIN" and self.some(0.5):
            words.reverse()
        self.scope = [(f"{side}.{name}", kind) for side, it in (("x", own), ("y", table)) for name, kind in it.columns]
        on = f"y.a = x.a {rng.choice(['+ 1::bigint', '- 1::bigint', '+ 0'])}" + (f" AND ({self.condition(1)})" if self.some(0.3) else "")
        items = ", ".join(self.exact(kind) for kind in kinds)
        where = " AND " if way == "," else " WHERE "
        return (f"{first} UNION {rng.choice(['', 'ALL '])}SELECT {items}, m + 1 FROM {f' {way} '.join(words)}"
                f" {'WHERE' if way == ',' else 'ON'} {on}{where}m < {rng.randint(1, 3)}")

    # ---- A script

    def aside(self):
        """Something about the session, or a statement that finds nothing to do"""
        name = self.rng.choice(list(SETTINGS))
        value = self.rng.choice(SETTINGS[name])
        text = "NULL" if value == "DEFAULT" else value if value[0] == "'" else f"'{value}'"
        local, is_local = self.rng.choice([("", "false"), ("LOCAL ", "true")])
        ways = [f"SHOW {name}", f"RESET {name}", *[f"SET {local}{name} TO {value}"] * 3, "SELECT current_schema()", "RESET ALL",
                f"SELECT current_setting('{name}'), set_config('{name}', {text}, {is_local}), current_setting('{name}')",
                f"SELECT set_config('{name}', {text}, {is_local}), (SELECT current_setting('{name}', true))",
                f"SELECT (SELECT set_config('{name}', {text}, NULL)) FROM generate_series(1, {self.rng.randint(0, 2)})",
                f"SELECT current_setting('{name}', true) IS NULL", f"SELECT set_config('{name}', {text}, {is_local})",
                "CREATE SCHEMA IF NOT EXISTS public", "DROP SCHEMA IF EXISTS other CASCADE", "DROP SCHEMA other",
                self.misspelled()]
        return Step(self.rng.choice(ways))

    def misspelled(self):
        """A column of one or two tables with another letter in its name, for the hint which one was meant"""
        tables = list(zip("xy", self.rng.choices(self.tables, k=self.rng.randint(1, 2))))
        name = self.rng.choice([name for _, table in tables for name, _ in table.columns])
        at = self.rng.randint(0, len(name))
        name = name[:at] + self.rng.choice("abcdem") + name[at + self.rng.randint(0, 1):]
        front = self.rng.choice(["", "", *(f"{alias}." for alias, _ in tables)])
        return f"SELECT {front}{name} FROM {', '.join(f'{table.name} {alias}' for alias, table in tables)} LIMIT 0"

    def catalog(self):
        """What the catalog says about all tables. The numbers there differ between two databases, a dropped column keeps
        its number in PostgreSQL, and the name of a NOT NULL stays there if the column gets another one. An index
        has a name as a cstring there."""
        return Step(self.rng.choice(CATALOG))

    def hidden(self):
        """A statement while a table is only found if its schema is in front of its name"""
        for table in self.tables + self.views:
            table.name = table.full if self.some(0.8) else table.name
        steps = [Step("SET search_path TO ''"), *self.statement(), Step("RESET search_path")]
        for table in self.tables + self.views:
            table.name = table.name.removeprefix("public.")
        return steps

    def statement(self):
        ways = [self.insert] * 6 + [self.insert_select] + [self.update] * 4 + [self.delete] + [self.select] * 6
        ways += [self.select_groups] * 4 + [self.select_join] * 3 + [self.select_range] * 3 + [self.select_sets] * 2
        ways += [self.calculate, self.select_listed, self.select_window] + [self.count] * 3 * bool(self.sequences)
        extended = self.some(0.35)
        self.params = [] if extended else None
        self.can_ask = True
        before = self.with_queries() if self.some(0.15) else ""
        step = self.rng.choice(ways)()
        # The name of the database can stand in front of any schema.
        step.sql = re.sub(r"\bpublic\.", lambda _: "postgres." * self.some(0.1) + "public.", before + step.sql)
        self.can_ask, self.queries = False, []
        steps = [step]
        if extended:
            kinds = self.number(step)
            step.binary = self.some(0.5)
            steps = self.prepare(step, kinds) if self.some(0.3) else steps
        self.params = None
        return steps

    def number(self, step):
        """Gives numbers to the parameters that are left in the text, and drops the others. The result is their types.

        Now and then one of them stands in two places, also if these want two types. Then a cast can become one from the
        first type to the second, so the value has to be good for both."""
        step.params, step.plain, kinds = [], [], []

        def is_good(before, other, kind):
            if other == kind:
                return not isinstance(before, bytes)
            return before in (None, "0", "1", "2", "3") and {other, kind} <= {*NUMBERS, *TEXTS}

        def next_number(place):
            sent, plain, kind = self.params[int(place[1])]
            shared = [number for number, (before, other) in enumerate(zip(step.params, kinds), 1)
                      if is_good(before, other, kind)]
            if shared and self.some(0.1):
                return f"${self.rng.choice(shared)}"
            step.params.append(sent)
            step.plain.append(plain)
            kinds.append(kind)
            return f"${len(step.params)}"

        step.sql = re.sub(r"\?(\d+)\?", next_number, step.sql)
        return kinds

    def prepare(self, step, kinds):
        """The same in SQL alone: PREPARE gives the statement a name, and EXECUTE has the values."""
        self.names += 1
        name = f"p{self.names}"
        types = f" ({', '.join(kinds)})" if kinds and self.some(0.4) else ""
        steps = [Step(f"PREPARE {name}{types} AS {step.sql}"), self.execute(name, step, zip(kinds, step.plain))]
        # What an UPDATE or a DELETE does later on can depend on the order of the rows.
        if re.match(r"(WITH .*\) )?(UPDATE|DELETE)", step.sql):
            return steps + [Step(f"DEALLOCATE {name}")] * self.some(0.5)
        self.prepared.append((name, step, kinds))
        return steps

    def execute(self, name, step, values):
        args = ", ".join(self.written(kind, value, settled=self.some(0.6)) for kind, value in values)
        return Step(f"EXECUTE {name}{args and f'({args})'}", keys=step.keys, loose=True)

    def execute_again(self):
        """A statement that was prepared before, with other values"""
        name, step, kinds = self.rng.choice(self.prepared)
        return self.execute(name, step, [(kind, None if self.some(0.1) else self.value(kind)) for kind in kinds])

    def forget(self):
        self.prepared = []
        return Step(self.rng.choice(["DEALLOCATE ALL", "DISCARD ALL"]))

    def foreign_keys(self):
        actions = ["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"]
        delete, update = (self.rng.choice(actions) for _ in range(2))
        default = self.rng.choice(["NULL", "0", "1", "4"])
        parent = self.rng.choice(["NULL", "0", "1", "2", "3"])
        return [
            Step("CREATE TABLE fk_parent (id int PRIMARY KEY)"),
            Step("CREATE TABLE fk_child (id int PRIMARY KEY, ref int DEFAULT " + default + ")"),
            Step("INSERT INTO fk_parent VALUES (0), (1), (2)"),
            Step("INSERT INTO fk_child VALUES (1, 1), (2, 2), (3, NULL)"),
            Step("ALTER TABLE fk_child ADD CONSTRAINT link FOREIGN KEY (ref) REFERENCES fk_parent "
                 f"ON UPDATE {update} ON DELETE {delete}"),
            Step(f"INSERT INTO fk_child VALUES (4, {parent})"),
            Step("UPDATE fk_parent SET id = 5 WHERE id = 1"),
            Step("DELETE FROM fk_parent WHERE id = 2"),
            Step("SELECT * FROM fk_child ORDER BY id"),
            Step("ALTER TABLE fk_child DROP CONSTRAINT link"),
            Step("DELETE FROM fk_parent"),
            Step("SELECT * FROM fk_child ORDER BY id"),
        ]

    def script(self, size):
        steps = [self.create_table() for _ in range(self.rng.randint(1, 3))]
        steps += [self.insert(table) for table in self.tables for _ in range(6)]
        is_open, names, level = False, [], ""
        while len(steps) < size:
            if is_open and self.some(0.2):
                steps.append(Step(saving(self.rng, names)))
                continue
            choice = self.rng.random()
            if choice < (0.15 if is_open else 0.06):
                level = self.rng.choice(["", "", "ISOLATION LEVEL REPEATABLE READ"])
                end = self.rng.choice(["COMMIT", "COMMIT", "ROLLBACK"])
                steps.append(Step(end if is_open else beginning(self.rng, level)))
                is_open, names = not is_open, []
            elif choice < 0.11 and not is_open:
                steps.append(self.create_index())
            elif choice < 0.12 and not is_open:
                # A statement that was prepared for a table can't be used for another one.
                ways = [self.redefine, self.redefine, self.redefine, self.start_anew, self.drop_index]
                way = self.rng.choice(ways)
                steps += [self.drop_index()] if way == self.drop_index else [self.forget(), *self.beside_views(way)]
            elif choice < 0.15 and not is_open:
                steps += [self.forget(), *self.beside_views(self.alter)]
            elif choice < 0.17 and not (is_open and level):
                # Under REPEATABLE READ LemmaDB refuses another definition of what the transaction has changed.
                steps += [self.forget(), *([self.define_sequence()] if self.some(0.6) else self.identify())]
            elif choice < 0.19 and not is_open:
                steps.append(Step("VACUUM"))
                for table in self.tables:
                    table.in_order = False  # New rows can now take the places of dead ones
            elif choice < 0.21:
                steps += self.crash(is_open)
                steps += [self.everything(table) for table in self.tables + self.views]
                is_open, self.prepared = False, []
            elif choice < 0.22 and self.prepared:
                steps.append(self.execute_again())
            elif choice < 0.22 or is_open and self.some(0.06):
                steps.append(self.aside())
            elif choice < 0.23:
                steps += self.hidden()
            elif choice < 0.25:
                steps.append(self.catalog())
            elif choice < 0.27 and not is_open:
                steps.append(self.create_view())
            else:
                steps += self.statement()
        steps += [Step("COMMIT")] * is_open + [self.everything(table) for table in self.tables + self.views]
        steps.append(self.catalog())
        for step in steps:
            if step.params is None and self.some(0.3):
                step.params = []
        if self.some(0.25):
            steps += self.foreign_keys()
        return steps


def cascades(steps):
    return any("CASCADE" in step.sql for step in steps)


def beginning(rng, level):
    """A BEGIN with this level, if it isn't empty. A few say too whether the transaction may write."""
    modes = [level, rng.choice(["", "", "", "", "", "", "READ ONLY", "READ WRITE"]), rng.choice(["", "", "", "NOT DEFERRABLE"])]
    modes = [mode for mode in rng.sample(modes, 3) if mode]
    return f"{rng.choice(['BEGIN', 'START TRANSACTION'])} {rng.choice([' ', ', ']).join(modes)}".rstrip()


def saving(rng, names):
    """A savepoint, or what becomes of one. `names` are those that the session has by now, if nothing failed."""
    if not names or rng.random() < 0.4:
        names.append(rng.choice("ab"))
        return f"SAVEPOINT {names[-1]}"
    name, is_undone = rng.choice(names), rng.random() < 0.75
    while names[-1] != name:
        names.pop()
    if is_undone:
        return f"ROLLBACK TO {name}"
    names.pop()
    return f"RELEASE {name}"


def said(rng, value):
    """The same date or time of day in another form, which no DateStyle reads otherwise"""
    if value[2] == ":":
        compact = value.replace(":", "")
        return rng.choice([compact, f"T{compact}", f"{value}+02", f"{value} UTC", f"2024-02-29 {value} europe/dublin"])
    year, month, day, clock = value[:4], value[5:7], value[8:10], value[10:]
    name = "January February March April May June July August September October November December".split()[int(month) - 1]
    compact = f"{year}{month}{day}{clock.replace(' ', rng.choice(['T', ' ']))}"
    named = [f"{day} {name[:3]} {year}{clock}", f"{name} {day}, {year}{clock}", f"{year}-{name[:3]}-{day}{clock}"]
    return rng.choice([compact, *named])


def binary(kind, value):
    """A value in the protocol's binary format."""
    if value is None:
        return None
    if kind in WHOLE:
        return struct.pack({"smallint": "!h", "integer": "!i", "bigint": "!q"}[kind], int(value))
    if kind in EXACT:
        return groups(value)
    if kind in FLOATS:
        return struct.pack("!f" if kind == "real" else "!d", float(value))
    if kind == "boolean":
        return b"\1" if value == "true" else b"\0"
    if kind == "bytea":
        return bytes.fromhex(value[2:])
    if kind == "int4multirange":
        parts = value[1:-1].replace("),", ") ").split()
        ranges = [binary("int4range", part) for part in parts]
        return struct.pack("!i", len(parts)) + b"".join(struct.pack("!i", len(part)) + part for part in ranges)
    if kind.endswith("range"):
        if value == "empty":
            return bytes([1])
        subtype = {"int4range": "integer", "int8range": "bigint", "numrange": "numeric", "daterange": "date"}[kind]
        a, b = value[1:-1].split(",")
        flags = (2 * (value[0] == "[") if a else 8) | (4 * (value[-1] == "]") if b else 16)
        bounds = [binary(subtype, bound) for bound in (a, b) if bound]
        return bytes([flags]) + b"".join(struct.pack("!i", len(part)) + part for part in bounds)
    if kind == "uuid":
        return bytes.fromhex(value.replace("-", ""))
    if kind == "jsonb":
        return b"\1" + value.encode()
    if kind == "date":
        return struct.pack("!i", (datetime.date.fromisoformat(value) - datetime.date(2000, 1, 1)).days)
    if kind == "interval" or kind.endswith("[]"):
        return value  # As a text. The tests of the types send these in binary.
    if kind in CLOCKS:
        hours, minutes, seconds = value.split(":")
        return struct.pack("!q", (int(hours) * 60 + int(minutes)) * 60_000_000 + round(float(seconds) * 1_000_000))
    if kind in TIMES:
        since = datetime.datetime.fromisoformat(value.removesuffix("+00")) - datetime.datetime(2000, 1, 1)
        return struct.pack("!q", since // datetime.timedelta(microseconds=1))
    return value.encode()


def groups(value):
    """A numeric in the binary format: how many groups of four digits there are, the power of 10,000 that the first
    one counts, the sign, how many digits are behind the point, and the groups. Zeros can stand at both ends."""
    others = {"NaN": 0xC000, "Infinity": 0xD000, "-Infinity": 0xF000}
    if value in others:
        return struct.pack("!hhHh", 0, 0, others[value], 0)
    whole, _, places = value.lstrip("-").partition(".")
    digits = "0" * (-len(whole) % 4) + whole + places + "0" * (-len(places) % 4)
    parts = [int(digits[at:at + 4]) for at in range(0, len(digits), 4)]
    head = (len(parts), (len(whole) + 3) // 4 - 1, 0x4000 if value[0] == "-" else 0, len(places))
    return struct.pack(f"!hhHh{len(parts)}h", *head, *parts)
