"""Random tables, rows and statements for random_sql.py.

SQL leaves some things open: the order of rows without ORDER BY, and which row or which part of a condition is
looked at first. So what is written here has one answer, whatever way a database takes to it:

- An expression either can't fail, or it is the only one of its statement that can.
- LIMIT comes with an ORDER BY of everything that is shown.
- A sum of doubles adds numbers that a double holds exactly.
"""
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
    "double precision": ["0", "0.5", "1.5", "-2.25", "100", "NaN", "Infinity", "-Infinity"],
    "text": ["", "a", "ab", "b", "B", "a ", "é", "%", "a_b", "it's", "日本", "NULL"],
    "varchar(4)": ["", "a", "ab", "b", "éé", "a  ", "abcd"],
    "name": ["", "a", "ab", "b", "B", "a ", "é"],
    "bytea": ["\\x", "\\x00", "\\x0001", "\\xff", "\\x6162"],
    "uuid": ["00000000-0000-0000-0000-000000000000", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
             "ffffffff-ffff-ffff-ffff-ffffffffffff"],
    "date": ["2024-02-29", "2000-01-01", "1999-12-31", "0001-01-01", "9999-12-31"],
    "timestamp": ["2024-02-29 12:34:56.789", "2000-01-01 00:00:00", "1999-12-31 23:59:59.999999"],
    "timestamptz": ["2024-02-29 12:34:56.789+00", "2000-01-01 00:00:00+00", "1999-12-31 23:59:59.999999+00"],
}
WHOLE = ["smallint", "integer", "bigint"]
SETS = [" UNION ", " UNION ALL "] * 2 + [" INTERSECT ", " INTERSECT ALL ", " EXCEPT ", " EXCEPT ALL "]
UNITS = ["year", "quarter", "month", "week", "day"]
PARTS = UNITS + ["isoyear", "dow", "isodow", "doy"]
FINER = ["hour", "minute", "second", "milliseconds", "microseconds"]
KINDS = list(VALUES) + ["integer"] * 4 + ["smallint", "bigint", "text", "double precision"]
COMPARED = ["=", "=", "<>", "<", "<=", ">", ">="]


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
        self.counted = set()  # Columns that the database numbers
        # Whether PostgreSQL still has the rows in the order in which they were inserted.
        self.in_order = True


class Writer:
    """Writes statements about its tables with one source of chance."""

    def __init__(self, rng):
        self.rng = rng
        self.tables = []
        self.indexes = 0
        self.scope = []  # Columns that an expression may name, with their types
        self.params = None
        self.can_ask = False  # Whether an expression may have a subquery, which no definition can

    def some(self, share):
        return self.rng.random() < share

    # ---- Values

    def value(self, kind):
        values = VALUES[kind]
        return self.rng.choice(values[:4] if self.some(0.7) else values)

    def literal(self, kind, null=0.1, settled=False):
        """A value as SQL. `settled` says that its place gives a parameter or a bare literal this type."""
        value = None if self.some(null) else self.value(kind)
        if self.params is not None and self.some(0.7):
            self.params.append((binary(kind, value) if self.some(0.5) else value, value))
            return f"?{len(self.params) - 1}?" + ("" if settled else f"::{kind}")
        if value is None:
            return "NULL" if settled else f"NULL::{kind}"
        if kind == "integer" and self.some(0.7):
            return value if value[0] != "-" else f"({value})"
        quoted = "'" + value.replace("'", "''") + "'"
        return quoted if settled and self.some(0.6) else f"{quoted}::{kind}"

    def column(self, kinds):
        names = [name for name, kind in self.scope if kind in kinds]
        return self.rng.choice(names) if names else None

    def atom(self, kind):
        name = self.column([kind])
        if self.can_ask and self.some(0.04):
            return self.subquery([kind], one=True)
        return name if name and self.some(0.8) else self.literal(kind)

    def subquery(self, kinds, one=False):
        """The values of a column with one of these types, or the first of them. No column around it is in it."""
        found = [(table, name) for table in self.tables for name, kind in table.columns if kind in kinds]
        if not found:
            return f"(SELECT {self.literal(self.rng.choice(kinds))})"
        if not one and self.some(0.15):
            return f"({self.values([self.rng.choice(kinds)])})"
        outer = self.scope
        table, name = self.rng.choice(found)
        self.scope = table.columns
        distinct, by = self.rng.choice([("", ""), ("", ""), ("DISTINCT ", ""), ("", f" GROUP BY {name}")])
        order = f" ORDER BY {name}{self.rng.choice(['', ' DESC'])}" if one or self.some(0.3) else ""
        limit = " LIMIT 1" if one else f" OFFSET {self.rng.randint(0, 2)}" if order else ""
        text = f"SELECT {distinct}{name} FROM {table.name}{self.filter(table)}{by}{order}{limit}"
        self.scope = outer
        if not one and self.some(0.2):
            text = f"({text}){self.rng.choice(SETS)}SELECT {self.literal(kinds[0])}"
        return f"({text})"

    def values(self, kinds, exact=False):
        """A VALUES with a column for each of these types, or for one that has room for it"""
        outer, self.scope = self.scope, []
        one = lambda kind: self.safe(kind, 1) if exact else self.beside(kind)
        rows = [", ".join(map(one, kinds)) for _ in range(self.rng.randint(1, 4))]
        self.scope = outer
        return f"VALUES ({'), ('.join(rows)})"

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
            "boolean": [lambda: f"({self.condition(depth)})"],
            "integer": [lambda: f"({some()} / 2)", lambda: f"({some()} % 7)", lambda: f"mod({some()}, 3)",
                        lambda: f"length({self.safe('text', depth - 1)})",
                        lambda: f"octet_length({self.safe(rng.choice(['text', 'bytea']), depth - 1)})",
                        lambda: f"strpos({self.safe('text', depth - 1)}, {self.atom('text')})",
                        lambda: f"extract({rng.choice(PARTS)} FROM {self.time(depth - 1)})::integer"],
            "bigint": [lambda: f"({self.atom('integer')}::bigint {rng.choice('+-*')} {self.atom('integer')})"],
            "double precision": [lambda: f"({some()} {rng.choice('+-')} {self.atom(kind)})",
                                 lambda: f"{self.safe('integer', depth - 1)}::double precision",
                                 lambda: f"{rng.choice(['floor', 'ceil', 'round', 'abs', 'trunc', 'sign'])}({some()})",
                                 lambda: f"sqrt(abs({some()}))",
                                 lambda: f"date_part('{rng.choice([*PARTS, *FINER, 'epoch'])}', {self.time(depth - 1)})"],
            "text": [lambda: f"({some()} || {some()})",
                     lambda: f"{rng.choice(['upper', 'lower', 'initcap', 'reverse'])}({some()})",
                     lambda: f"{any_kind()}::text", lambda: f"({some()} || {self.atom('integer')})",
                     lambda: f"concat({any_kind()}, {some()}, {any_kind()})",
                     lambda: f"concat_ws({self.atom(kind)}, {any_kind()}, {some()}, {any_kind()})",
                     lambda: f"{rng.choice(['left', 'right', 'lpad', 'rpad', 'repeat'])}({some()}, {rng.randint(-2, 3)})",
                     lambda: f"{rng.choice(['lpad', 'rpad'])}({some()}, {rng.randint(-1, 9)}, {self.atom(kind)})",
                     lambda: f"split_part({some()}, {self.atom(kind)}, {rng.choice([-2, -1, 1, 2, 3])})",
                     lambda: f"substr({some()}, {rng.randint(-1, 3)}, {rng.randint(0, 3)})",
                     lambda: f"replace({some()}, {self.atom(kind)}, {self.atom(kind)})",
                     lambda: f"{rng.choice(['btrim', 'ltrim', 'rtrim'])}({some()}, {self.atom(kind)})"],
            "name": [lambda: f"{any_kind()}::name"],
            "date": [lambda: f"({self.atom(kind)} + {rng.randrange(-9, 9)})",
                     lambda: f"{self.atom('timestamp')}::date"],
            "timestamp": [lambda: f"{self.atom('date')}::timestamp",
                          lambda: f"date_trunc('{rng.choice(UNITS + FINER)}', {some()})"],
            "timestamptz": [lambda: f"date_trunc('{rng.choice(UNITS + FINER)}', {rng.choice([some(), self.atom('date')])})"],
        }
        return rng.choice(ways + 2 * more.get(kind, []))()

    def time(self, depth):
        return self.safe(self.rng.choice(["date", "timestamp", "timestamptz"]), depth)

    def comparison(self, depth):
        rng = self.rng
        kind = rng.choice([kind for _, kind in self.scope] or list(VALUES))
        name = self.column([kind])
        left = name if name and self.some(0.7) else self.safe(kind, depth)
        # A bare literal takes its type from a column beside it.
        right = self.literal(kind, 0.05, settled=left == name) if self.some(0.6) else self.safe(kind, depth)
        if kind in WHOLE and self.some(0.2):
            right = self.safe(rng.choice(WHOLE + ["double precision"]), depth)
        ways = [
            lambda: f"{left} {rng.choice(COMPARED)} {right}",
            lambda: f"{left} IS {rng.choice(['', 'NOT '])}NULL",
            lambda: f"{left} IS {rng.choice(['', 'NOT '])}DISTINCT FROM {right}",
            lambda: f"{left} {rng.choice(['', 'NOT '])}IN ({right}, {self.literal(kind)}, {self.literal(kind, 0)})",
            lambda: f"{left} {rng.choice(['', 'NOT '])}BETWEEN {self.literal(kind)} AND {self.literal(kind)}",
        ]
        if kind in ("text", "varchar(4)", "name"):
            pattern = rng.choice(["a%", "%b", "_", "%a%", "A%", "\\%", "%\\_%", "", "a", "__%"])
            ways.append(lambda: f"{left} {rng.choice(['', 'NOT '])}{rng.choice(['LIKE', 'ILIKE'])} '{pattern}'")
        if kind == "boolean":
            ways += [lambda: left, lambda: f"{left} IS {rng.choice(['', 'NOT '])}{rng.choice(['TRUE', 'FALSE'])}"]
        if self.can_ask and self.some(0.1):
            same = WHOLE if kind in WHOLE else [kind]
            ways = [lambda: f"{left} {rng.choice(['', 'NOT '])}IN {self.subquery(same)}",
                    lambda: f"EXISTS {self.subquery(list(VALUES))}"]
        return rng.choice([ways[0], *ways])()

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
                f"abs({name})", f"- {name} - {other}", f"CASE WHEN {other} <> 0 THEN {name} / {other} END"]
        text = self.column(["text", "varchar(4)"])
        if text and self.some(0.15):
            return f"{text}::integer"
        double = self.column(["double precision"])
        if double and self.some(0.15):
            return f"{double}::bigint"
        if self.some(0.1):
            return f"{name}::smallint"
        return rng.choice(ways)

    # ---- Tables

    def create_table(self):
        rng = self.rng
        table = Table(f"t{len(self.tables)}")
        rest = ["b", "c", "d", "e"][: rng.randint(1, 4)]
        table.columns = [("a", "integer")] + [(name, rng.choice(KINDS)) for name in rest]
        first = rng.choice(["a integer PRIMARY KEY", "a integer PRIMARY KEY", "a serial PRIMARY KEY", "a integer",
                            "a integer NOT NULL", "a integer GENERATED BY DEFAULT AS IDENTITY"])
        if "PRIMARY" in first:
            table.keys.append(["a"])
        if "serial" in first or "IDENTITY" in first:
            table.counted.add("a")
        words = [first] + [self.column_words(table, name, kind) for name, kind in table.columns[1:]]
        words += self.table_words(table)
        self.tables.append(table)
        return Step(f"CREATE TABLE {table.name} ({', '.join(words)})")

    def column_words(self, table, name, kind):
        words = f"{name} {kind}"
        self.scope = []
        if self.some(0.25):
            words += f" DEFAULT {self.safe(kind, 1)}"
        self.scope = [(name, kind)]
        if self.some(0.15):
            words += " NOT NULL"
        if self.some(0.2):
            words += f" CHECK ({self.mild(name, kind)})"
        if self.some(0.15):
            table.keys.append([name])
            words += " UNIQUE"
        return words

    def table_words(self, table):
        words, names = [], [name for name, _ in table.columns]
        if len(names) > 2 and self.some(0.3):
            key = self.rng.sample(names, 2)
            table.keys.append(key)
            words.append(f"UNIQUE ({', '.join(key)})")
        if self.some(0.2):
            self.scope = table.columns
            words.append(f"{'CONSTRAINT rule ' if self.some(0.5) else ''}CHECK ({self.condition(1)} OR a > 3)")
        return words

    def mild(self, name, kind):
        """A check that most values pass, since a table without rows shows little."""
        return self.rng.choice([f"{name} <> {self.literal(kind, 0)}", f"{name} IS DISTINCT FROM {self.literal(kind)}",
                                f"NOT {name} IN ({self.literal(kind, 0)}, {self.literal(kind, 0)})"])

    def create_index(self):
        return self.create_index_on(self.rng.choice(self.tables), unique=self.some(0.25))

    def create_index_on(self, table, unique):
        names = [name for name, _ in table.columns]
        key = self.rng.sample(names, self.rng.randint(1, min(2, len(names))))
        # If this fails the key isn't there. Then the statements are only more careful than they need to be.
        (table.keys if unique else table.indexes).append(key)
        self.indexes += 1
        name = f"i{self.indexes} " if self.some(0.7) else ""
        return Step(f"CREATE {'UNIQUE ' if unique else ''}INDEX {name}ON {table.name} ({', '.join(key)})", loose=True)

    def drop_index(self):
        return Step(f"DROP INDEX IF EXISTS i{self.rng.randint(1, max(self.indexes, 1))}")

    def redefine(self):
        """A transaction that puts another table in the place of one. Nothing in it can fail, so what is there
        afterwards is known."""
        rng = self.rng
        place = rng.randrange(len(self.tables))
        old = self.tables[place]
        new = Table(old.name)
        new.columns = [("a", "integer")] + [(name, rng.choice(KINDS)) for name in "bcd"[: rng.randint(1, 3)]]
        columns = ", ".join(f"{name} {kind}" for name, kind in new.columns)
        steps = [Step("BEGIN"), Step(f"DROP TABLE {old.name}"), Step(f"CREATE TABLE {old.name} ({columns})")]
        self.tables[place] = new
        steps += [self.insert(new) for _ in range(rng.randint(0, 3))]
        if self.some(0.3):
            steps.append(self.create_index_on(new, unique=False))
        steps.append(self.everything(new))
        end = rng.choice([Step("COMMIT"), Step("COMMIT"), Step("ROLLBACK"), Step("", crash=True)])
        if end.sql != "COMMIT":
            self.tables[place] = old
        return steps + [end, self.everything(self.tables[place])]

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
        self.scope = table.columns
        return Step(f"INSERT INTO {table.name}{named} VALUES {rows}{self.conflict(table)}{self.returning()}")

    def cell(self, name, kind):
        if name == "a":
            return str(self.rng.randint(1, 15))
        if self.some(0.05):
            return "DEFAULT"
        return self.literal(kind, 0.15, settled=True) if self.some(0.8) else self.safe(kind, 1)

    def conflict(self, table):
        rng = self.rng
        if not table.keys or self.some(0.7):
            return ""
        key = rng.choice(table.keys)
        if self.some(0.5):
            return " ON CONFLICT DO NOTHING" if self.some(0.5) else f" ON CONFLICT ({', '.join(key)}) DO NOTHING"
        name, kind = rng.choice(table.columns)
        value = f"excluded.{name}" if self.some(0.6) else self.literal(kind, settled=True)
        table.in_order = False
        limit = f" WHERE {table.name}.a {rng.choice(COMPARED)} excluded.a" if self.some(0.3) else ""
        return f" ON CONFLICT ({', '.join(key)}) DO UPDATE SET {name} = {value}{limit}"

    def insert_select(self):
        rng = self.rng
        table, source = rng.choice(self.tables), rng.choice(self.tables)
        self.scope = source.columns
        columns = [c for c in table.columns if c[0] not in table.counted]
        items = ", ".join(self.safe(kind, 1) for _, kind in columns)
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
        values = [self.literal(kind, 0.03, settled=True) for _ in range(self.rng.choice([1, 1, 1, 2, 3]))]
        return f"{name} = {values[0]}" if len(values) == 1 else f"{name} IN ({', '.join(values)})"

    def update(self):
        rng = self.rng
        table = rng.choice(self.tables)
        self.scope = table.columns
        name, kind = rng.choice(table.columns)
        where = self.filter(table)
        unique = any(name in key for key in table.keys)
        if unique and not table.in_order and " WHERE a = " not in where:
            value = self.literal(kind, settled=True)  # The same for every row, so the order of the rows doesn't matter
        elif kind in WHOLE and self.some(0.4):
            value = self.risky()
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
        self.scope = table.columns
        step = Step(f"DELETE FROM {table.name}{self.filter(table)}{self.returning()}", loose=not table.in_order)
        table.in_order = False
        return step

    def order(self, count, everything=False):
        """ORDER BY of columns by their place, and which places those are."""
        places = self.rng.sample(range(count), count if everything else self.rng.randint(1, count))
        words = [f"{n + 1}{self.rng.choice(['', '', ' DESC', ' NULLS FIRST', ' DESC NULLS LAST'])}" for n in places]
        return f" ORDER BY {', '.join(words)}", tuple(places)

    def select(self):
        """One table, with one expression that can fail or with a LIMIT."""
        rng = self.rng
        table = rng.choice(self.tables)
        self.scope = table.columns
        items = [self.safe(rng.choice(table.columns)[1], rng.randint(0, 2)) for _ in range(rng.randint(1, 3))]
        where, order, keys, limit = self.filter(table), "", (), ""
        special = rng.choice(["", "limit", "limit", "item", "item", "where"])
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
        return Step(f"SELECT {distinct}{', '.join(items)} FROM {table.name}{where}{order}{limit}", keys=keys,
                    loose=not table.in_order)

    def select_range(self):
        """Columns as they are, between bounds and in an order that an index can give."""
        rng = self.rng
        table = rng.choice(self.tables)
        columns, down = self.indexed(table), self.some(0.5)
        words = []
        for name, _ in columns:
            words.append(name + (" DESC" if down != self.some(0.1) else ""))
            words[-1] += rng.choice(["", "", "", "", " NULLS FIRST", " NULLS LAST"])
        limit = f" LIMIT {rng.randint(0, 5)}" if self.some(0.7) else ""
        limit += f" OFFSET {rng.randint(0, 3)}" if self.some(0.2) else ""
        return Step(f"SELECT {', '.join(name for name, _ in columns)} FROM {table.name}{self.bounds(columns)}"
                    f" ORDER BY {', '.join(words)}{limit}", keys=tuple(range(len(columns))))

    def everything(self, table):
        return Step(f"SELECT * FROM {table.name}")

    def aggregate(self):
        rng = self.rng
        kind = rng.choice([kind for _, kind in self.scope])
        name = self.column([kind])
        ways = ["count(*)", f"count({name})", f"count(DISTINCT {name})"]
        if kind not in ("boolean", "uuid"):
            ways += [f"min({name})", f"max({name})"]
        if kind == "boolean":
            ways += [f"bool_and({name})", f"bool_or({name})"]
        if kind in ("smallint", "integer", "double precision"):
            ways += [f"sum({name})", f"sum({name})", f"sum(DISTINCT {name})"]
        if kind == "bigint":  # The sum of the whole ones could have more than 64 bits, and LemmaDB refuses that.
            ways += [f"sum({name} / 1000)"] * 2
        if kind == "double precision":
            ways += [f"avg({name})"]
        return rng.choice(ways)

    def select_groups(self):
        rng = self.rng
        table = rng.choice(self.tables)
        self.scope = table.columns
        groups = [self.safe(rng.choice(table.columns)[1], rng.randint(0, 1)) for _ in range(rng.randint(0, 2))]
        items = groups + [self.aggregate() for _ in range(rng.randint(1, 3))]
        ends = [name for name, kind in self.indexed(table) if kind not in ("boolean", "uuid")]
        if ends and not groups and self.some(0.5):  # An index may have these at its ends.
            items = [f"{rng.choice(['min', 'max'])}({rng.choice(ends)})" for _ in items]
        order, keys = self.order(len(items), everything=True) if self.some(0.5) else ("", ())
        by = f" GROUP BY {', '.join(str(n + 1) for n in range(len(groups)))}" if groups else ""
        having = f" HAVING {self.aggregate()} IS NOT NULL" if self.some(0.1) else ""
        having = having or (" HAVING count(*) > 1" if self.some(0.2) else "")
        limit = f" LIMIT {rng.randint(1, 4)}" if order and self.some(0.4) else ""
        return Step(f"SELECT {', '.join(items)} FROM {table.name}{self.filter(table)}{by}{having}{order}{limit}",
                    keys=keys)

    def select_join(self):
        rng = self.rng
        tables = [rng.choice(self.tables) for _ in range(rng.choice([2, 2, 3]))]
        text, everything = "", []
        for name, table in zip("xyz", tables):
            source, columns = self.source(table, name)
            here = [(f"{name}.{column}", kind) for column, kind in columns]
            way = rng.choice([" JOIN", " LEFT JOIN", " LEFT JOIN", " CROSS JOIN", ","]) if text else ""
            # JOIN goes before a comma, so ON sees nothing of what stands on the other side of one.
            before = [] if way in ("", ",") else self.scope
            self.scope = before + here
            everything += here
            text += f"{way} {source}"
            if way in (" JOIN", " LEFT JOIN"):
                text += f" ON {self.pair(before, here)}"
        self.scope = everything
        items = [rng.choice(self.scope)[0] for _ in range(rng.randint(1, 4))]
        order, keys = self.order(len(items), everything=True) if self.some(0.6) else ("", ())
        limit = f" LIMIT {rng.randint(1, 9)}" if order and self.some(0.4) else ""
        where = f" WHERE {self.condition(1)}" if self.some(0.5) else ""
        return Step(f"SELECT {', '.join(items)} FROM{text}{where}{order}{limit}", keys=keys)

    def source(self, table, alias):
        """A table, a subquery that gives some of its rows, or other rows of its kind. Its columns may get new names."""
        names, text, renamed = [name for name, _ in table.columns], table.name, 0
        kinds = [kind for _, kind in table.columns]
        if self.some(0.1):
            text, renamed = f"({self.values(kinds, exact=True)})", len(names)
        elif self.some(0.2):
            outer, self.scope = self.scope, table.columns
            text = f"SELECT * FROM {table.name}{self.filter(table)}"
            if self.some(0.4):
                text += f"{self.rng.choice(SETS)}SELECT * FROM {table.name}{self.filter(table)}"
            self.scope, text = outer, f"({text})"
        if self.some(0.15):
            renamed = max(renamed, self.rng.randint(1, len(names)))
        names[:renamed] = [f"{name}{name}" for name in names[:renamed]]
        words = f" ({', '.join(names[:renamed])})" if renamed else ""
        return f"{text} {alias}{words}", list(zip(names, kinds))

    def select_sets(self):
        """What UNION and the like make of some queries. Their columns can have types that have to become one."""
        rng = self.rng
        kinds = [rng.choice(list(VALUES)) for _ in range(rng.randint(1, 3))]
        text, items = "", None
        for _ in range(rng.choice([1, 2, 2, 3, 4])):
            text += rng.choice(SETS) if text else ""
            if self.some(0.15):
                text += self.values(kinds)
                continue
            if not items or self.some(0.6):  # Otherwise the same as before, so that two of them have rows in common
                table = rng.choice(self.tables)
                self.scope = table.columns
                items = [self.beside(kind) for kind in kinds]
            one = f"SELECT {', '.join(items)} FROM {table.name}{self.filter(table)}"
            text += f"({one})" if self.some(0.2) else one
        order, keys = self.order(len(kinds), everything=True) if self.some(0.5) else ("", ())
        limit = f" LIMIT {rng.randint(0, 9)}" if order and self.some(0.4) else ""
        return Step(f"{text}{order}{limit}", keys=keys)

    def beside(self, kind):
        """An expression that can stand in the same column as one of this type."""
        for alike in (WHOLE + ["double precision"], ["date", "timestamp", "timestamptz"], ["text", "varchar(4)"]):
            if kind in alike and self.some(0.3):
                kind = self.rng.choice(alike)
        name = self.column([kind])
        return name if name and self.some(0.7) else self.safe(kind, 1)

    def pair(self, before, here):
        """A condition between two sides of a join, most often that two columns are equal."""
        pairs = [(left, right) for left, a in before for right, b in here if a == b or (a in WHOLE and b in WHOLE)]
        if not pairs or self.some(0.1):
            return self.condition(1)
        if self.some(0.15):
            return self.equation(before, here)
        left, right = self.rng.choice(pairs)
        text = f"{left} {'=' if self.some(0.8) else self.rng.choice(COMPARED)} {right}"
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

    # ---- A script

    def statement(self):
        ways = [self.insert] * 6 + [self.insert_select] + [self.update] * 4 + [self.delete] + [self.select] * 6
        ways += [self.select_groups] * 3 + [self.select_join] * 3 + [self.select_range] * 3 + [self.select_sets] * 2
        extended = self.some(0.35)
        self.params = [] if extended else None
        self.can_ask = True
        step = self.rng.choice(ways)()
        self.can_ask = False
        if extended:
            self.number(step)
            step.binary = self.some(0.5)
        self.params = None
        return step

    def number(self, step):
        """Gives numbers to the parameters that are left in the text, and drops the others."""
        step.params, step.plain = [], []

        def next_number(place):
            sent, plain = self.params[int(place[1])]
            step.params.append(sent)
            step.plain.append(plain)
            return f"${len(step.params)}"

        step.sql = re.sub(r"\?(\d+)\?", next_number, step.sql)

    def script(self, size):
        steps = [self.create_table() for _ in range(self.rng.randint(1, 3))]
        steps += [self.insert(table) for table in self.tables for _ in range(6)]
        is_open = False
        while len(steps) < size:
            choice = self.rng.random()
            if choice < (0.2 if is_open else 0.06):
                level = self.rng.choice(["", "", " ISOLATION LEVEL REPEATABLE READ"])
                steps.append(Step(self.rng.choice(["COMMIT", "COMMIT", "ROLLBACK"]) if is_open else f"BEGIN{level}"))
                is_open = not is_open
            elif choice < 0.11 and not is_open:
                steps.append(self.create_index())
            elif choice < 0.12 and not is_open:
                steps += self.redefine() if self.some(0.6) else [self.drop_index()]
            elif choice < 0.14 and not is_open:
                steps.append(Step("VACUUM"))
                for table in self.tables:
                    table.in_order = False  # New rows can now take the places of dead ones
            elif choice < 0.16:
                steps.append(Step("", crash=True))
                steps += [self.everything(table) for table in self.tables]
                is_open = False
            else:
                steps.append(self.statement())
        steps += [Step("COMMIT")] * is_open + [self.everything(table) for table in self.tables]
        for step in steps:
            if step.params is None and self.some(0.3):
                step.params = []
        return steps


def binary(kind, value):
    """A value in the protocol's binary format."""
    if value is None:
        return None
    if kind in WHOLE:
        return struct.pack({"smallint": "!h", "integer": "!i", "bigint": "!q"}[kind], int(value))
    if kind == "double precision":
        return struct.pack("!d", float(value))
    if kind == "boolean":
        return b"\1" if value == "true" else b"\0"
    if kind == "bytea":
        return bytes.fromhex(value[2:])
    if kind == "uuid":
        return bytes.fromhex(value.replace("-", ""))
    if kind == "date":
        return struct.pack("!i", (datetime.date.fromisoformat(value) - datetime.date(2000, 1, 1)).days)
    if kind in ("timestamp", "timestamptz"):
        since = datetime.datetime.fromisoformat(value.removesuffix("+00")) - datetime.datetime(2000, 1, 1)
        return struct.pack("!q", since // datetime.timedelta(microseconds=1))
    return value.encode()
