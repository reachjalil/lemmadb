"""What an application does with psycopg 3, against the database that DATABASE_URL names."""
import datetime
import os
import uuid
from decimal import Decimal

import psycopg
from psycopg import errors
from psycopg.rows import dict_row
from psycopg.types.json import JsonbBinaryDumper, JsonbDumper

URL = os.environ["DATABASE_URL"]
ITEM = {
    "name": "lamp", "count": 7, "big": 2**53 + 1, "price": 19.5, "ok": True, "day": datetime.date(2024, 2, 29),
    "made": datetime.datetime(2024, 2, 29, 12, 34, 56, 789000, datetime.timezone.utc), "raw": b"\0\1\xff",
    "tag": uuid.UUID("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"), "exact": Decimal("-12345678.90"),
    "data": {"it's": ['a "café"\n', 2.5, None], "none": {}},
}
INSERT = f"INSERT INTO item ({', '.join(ITEM)}) VALUES ({', '.join(f'%({name})s' for name in ITEM)}) RETURNING *"

with psycopg.connect(URL, autocommit=True, row_factory=dict_row) as connection:
    # A dict is a jsonb from here on, in the text and in the binary format.
    for dumper in (JsonbBinaryDumper, JsonbDumper):
        connection.adapters.register_dumper(dict, dumper)
    connection.execute("DROP TABLE IF EXISTS item")
    connection.execute("""
        CREATE TABLE item (
            id serial PRIMARY KEY, name text NOT NULL UNIQUE, count int NOT NULL DEFAULT 0, big bigint,
            price double precision, ok boolean, day date, made timestamptz, raw bytea, tag uuid, exact numeric(10, 2), data jsonb
        )""")

    # This driver sends the types of most values, and the smallest integer type that a number fits.
    assert connection.execute(INSERT, ITEM).fetchone() == {"id": 1, **ITEM}
    with connection.cursor(binary=True) as binary:
        assert binary.execute("SELECT * FROM item WHERE id = %s", [1]).fetchone() == {"id": 1, **ITEM}
        next_one = binary.execute("SELECT exact + %b AS it FROM item", [Decimal("0.0100")]).fetchone()["it"]
        assert str(next_one) == "-12345678.8900"

    # NULL, many rows in one go, and a statement that is prepared once it has been used a few times.
    with connection.cursor() as cursor:
        cursor.executemany("INSERT INTO item (name, price) VALUES (%s, %s)", [(f"it's {n} €", None) for n in range(20)])
        for n in range(20):
            cursor.execute("SELECT name, price FROM item WHERE id = %s", [n + 2])
            assert cursor.fetchone() == {"name": f"it's {n} €", "price": None}

    # A list is an array. This one has the smallest integer type that its numbers fit.
    some = connection.execute("SELECT id FROM item WHERE id = ANY(%s) ORDER BY id", [[2, 99, 1]]).fetchall()
    assert some == [{"id": 1}, {"id": 2}]
    lists = {"words": ["two words", None, '"\\'], "numbers": [[1, 2**40], [None, 3]], "exact": [Decimal("1.50")],
             "data": [ITEM["data"], None]}
    for is_binary in (False, True):
        with connection.cursor(binary=is_binary) as cursor:
            sql = "SELECT %(words)s::text[] AS words, %(numbers)s AS numbers, %(exact)s AS exact, %(data)s AS data"
            assert cursor.execute(sql, lists).fetchone() == lists
            assert cursor.execute("SELECT id FROM item WHERE name = ANY(%s)", [["lamp", "x"]]).fetchall() == [{"id": 1}]
            found = cursor.execute("SELECT data ->> %s AS text FROM item WHERE data @> %b", ["none", {"none": {}}])
            assert found.fetchall() == [{"text": "{}"}]

    # An error ends the transaction, and nothing of it stays.
    try:
        with connection.transaction():
            connection.execute("UPDATE item SET count = count + %s WHERE name = %s", [100, "lamp"])
            connection.execute("INSERT INTO item (name) VALUES (%s)", ["lamp"])
        raise AssertionError("the name was taken")
    except errors.UniqueViolation as error:
        assert error.diag.message_primary == 'duplicate key value violates unique constraint "item_name_key"'
        assert error.diag.message_detail == "Key (name)=(lamp) already exists."
        assert (error.diag.table_name, error.diag.constraint_name) == ("item", "item_name_key")
    assert connection.execute("SELECT count FROM item WHERE id = 1").fetchone() == {"count": 7}

    # Of two transactions that change the same row from the same snapshot, the second has to try again.
    with psycopg.connect(URL, row_factory=dict_row) as other:
        other.isolation_level = psycopg.IsolationLevel.REPEATABLE_READ
        assert other.execute("SELECT count FROM item WHERE id = 1").fetchone() == {"count": 7}
        connection.execute("UPDATE item SET count = count + 1 WHERE id = 1")
        try:
            other.execute("UPDATE item SET count = count + 1 WHERE id = 1")
            raise AssertionError("an update was lost")
        except errors.SerializationFailure:
            other.rollback()
        # A transaction can also say that it only reads. Then nothing in it can write.
        other.read_only = True
        assert other.execute("SELECT count FROM item WHERE id = 1").fetchone() == {"count": 8}
        try:
            other.execute("DELETE FROM item")
            raise AssertionError("it wrote")
        except errors.ReadOnlySqlTransaction:
            other.rollback()

    # A transaction inside of another one is a savepoint, and an error there takes back nothing else.
    with connection.transaction():
        connection.execute("UPDATE item SET count = 10 WHERE id = 1")
        for name in ("lamp", "chair"):
            try:
                with connection.transaction():
                    connection.execute("UPDATE item SET count = count + 1 WHERE id = 1")
                    connection.execute("INSERT INTO item (name) VALUES (%s)", [name])
            except errors.UniqueViolation:
                assert name == "lamp"
    assert connection.execute("SELECT count FROM item WHERE id = 1").fetchone() == {"count": 11}

    with connection.cursor() as cursor:
        with cursor.copy("COPY item(name, count, raw) FROM STDIN (FORMAT binary)") as copy:
            copy.set_types(["text", "int4", "bytea"])
            copy.write_row(("box", 9, b"\x00\xff"))
            copy.write_row(("tray", 15, None))
        with cursor.copy("COPY (SELECT name, count, raw FROM item WHERE name IN ('box','tray') ORDER BY name) "
                         "TO STDOUT (FORMAT binary)") as copy:
            copy.set_types(["text", "int4", "bytea"])
            assert list(copy.rows()) == [("box", 9, b"\x00\xff"), ("tray", 15, None)]

    with psycopg.connect(URL, autocommit=True) as listener:
        listener.execute("LISTEN changes")
        connection.execute("SELECT pg_notify('changes', %s)", ["two rows"])
        event, = listener.notifies(timeout=5, stop_after=1)
        assert (event.channel, event.payload, event.pid) == ("changes", "two rows", connection.info.backend_pid)

    # Once a table is gone, this driver forgets what it has prepared, and says so with DEALLOCATE ALL.
    connection.execute("SELECT count(*) FROM item", prepare=True)
    connection.execute("DROP TABLE item")
print("psycopg: fine")
