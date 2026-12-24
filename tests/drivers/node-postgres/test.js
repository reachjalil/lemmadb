// What an application does with node-postgres, against the database that DATABASE_URL names.
import assert from "node:assert/strict";
import pg from "pg";

const connectionString = process.env.DATABASE_URL;
const client = new pg.Client({ connectionString });
await client.connect();
await client.query("DROP TABLE IF EXISTS item");
await client.query(`
  CREATE TABLE item (
    id serial PRIMARY KEY, name text NOT NULL UNIQUE, count int NOT NULL DEFAULT 0, big bigint,
    price double precision, ok boolean, day date, made timestamptz, raw bytea, tag uuid, exact numeric(10, 2), data jsonb
  )`);

// This driver sends text without types, so the server has to see from the statement what each value is.
const made = new Date("2024-02-29T12:34:56.789Z");
const raw = Buffer.from([0, 1, 255]);
const tag = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
const data = { "it's": ['a "café"\n', 2.5, null], none: {} };
const inserted = await client.query(
  `INSERT INTO item (name, count, big, price, ok, day, made, raw, tag, exact, data)
   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING *`,
  ["lamp", 7, "9007199254740993", 19.5, true, "2024-02-29", made, raw, tag, "-12345678.9", data],
);
assert.equal(inserted.command, "INSERT");
assert.equal(inserted.rowCount, 1);
assert.deepEqual(inserted.rows, [
  { id: 1, name: "lamp", count: 7, big: "9007199254740993", price: 19.5, ok: true,
    day: new Date(2024, 1, 29), made, raw, tag, exact: "-12345678.90", data },
]);

// NULL, and a statement that is prepared once and used twice.
await client.query("INSERT INTO item (name, price, made) VALUES ($1, $2, $3)", ["it's a café", null, null]);
for (const [id, name] of [[1, "lamp"], [2, "it's a café"]]) {
  const found = await client.query({ name: "by-id", text: "SELECT name FROM item WHERE id = $1", values: [id] });
  assert.deepEqual(found.rows, [{ name }]);
}

// A list is an array.
const some = await client.query("SELECT id FROM item WHERE id = ANY ($1) ORDER BY id", [[2, 99, 1]]);
assert.deepEqual(some.rows, [{ id: 1 }, { id: 2 }]);
const words = ["two words", null, '"\\'];
assert.deepEqual((await client.query("SELECT $1::text[] AS words", [words])).rows, [{ words }]);

// An object is sent as JSON, and what is read is an object again, also in an array.
const sorts = await client.query(
  "SELECT data ->> $1 AS text, data::json AS json, ARRAY[data] AS list FROM item WHERE data @> $2",
  ["none", { none: {} }],
);
assert.deepEqual(sorts.rows, [{ text: "{}", json: data, list: [data] }]);

// An error ends the transaction, and ROLLBACK takes back what it did.
await client.query("BEGIN");
await client.query("UPDATE item SET count = count + $1 WHERE name = $2", [100, "lamp"]);
await assert.rejects(client.query("INSERT INTO item (name) VALUES ($1)", ["lamp"]), {
  code: "23505",
  message: 'duplicate key value violates unique constraint "item_name_key"',
  detail: "Key (name)=(lamp) already exists.",
  table: "item",
  constraint: "item_name_key",
});
await assert.rejects(client.query("SELECT 1"), { code: "25P02" });
await client.query("ROLLBACK");
assert.equal((await client.query("SELECT count FROM item WHERE id = 1")).rows[0].count, 7);

// Behind a savepoint it takes back only what came after that.
await client.query("BEGIN");
await client.query('SAVEPOINT "Before-1"');
await assert.rejects(client.query("INSERT INTO item (name) VALUES ($1)", ["lamp"]), { code: "23505" });
await client.query('ROLLBACK TO SAVEPOINT "Before-1"');
await client.query("INSERT INTO item (name) VALUES ($1)", ["chair"]);
await client.query("COMMIT");
assert.equal((await client.query("SELECT name FROM item WHERE name = 'chair'")).rowCount, 1);

// Several connections at once lose no update.
const pool = new pg.Pool({ connectionString, max: 4 });
await Promise.all(Array.from({ length: 40 }, () => pool.query("UPDATE item SET count = count + 1 WHERE id = $1", [1])));
assert.equal((await pool.query("SELECT count FROM item WHERE id = 1")).rows[0].count, 47);
await pool.end();

await client.query("DROP TABLE item");
await client.end();
console.log("node-postgres: fine");
