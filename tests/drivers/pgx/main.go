// What an application does with pgx, against the database that DATABASE_URL names.
package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"math/big"
	"os"
	"time"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgtype"
)

const table = `CREATE TABLE item (
	id serial PRIMARY KEY, name text NOT NULL UNIQUE, count int NOT NULL DEFAULT 0, big bigint,
	price double precision, ok boolean, day date, made timestamptz, raw bytea, tag uuid, exact numeric(10, 2), data jsonb
)`

type item struct {
	ID    int32
	Name  string
	Count int32
	Big   *int64
	Price *float64
	Ok    *bool
	Day   *time.Time
	Made  *time.Time
	Raw   []byte
	Tag   *string
	Exact pgtype.Numeric
	Data  map[string]any
}

func must(err error) {
	if err != nil {
		log.Fatal(err)
	}
}

func expect(what string, got, want any) {
	if got != want {
		log.Fatalf("%s is %v and not %v", what, got, want)
	}
}

func main() {
	ctx := context.Background()
	db, err := pgx.Connect(ctx, os.Getenv("DATABASE_URL"))
	must(err)
	for _, sql := range []string{"DROP TABLE IF EXISTS item", table} {
		_, err = db.Exec(ctx, sql)
		must(err)
	}

	// This driver asks the server for the types, and keeps each statement prepared.
	made := time.Date(2024, 2, 29, 12, 34, 56, 789000000, time.UTC)
	exact := pgtype.Numeric{Int: big.NewInt(-1234567890), Exp: -2, Valid: true}
	data := map[string]any{"it's": []any{"a \"café\"\n", 2.5, nil}, "none": map[string]any{}}
	rows, err := db.Query(ctx, `INSERT INTO item (name, count, big, price, ok, day, made, raw, tag, exact, data)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING *`, "lamp", 7, int64(1)<<60, 19.5, true,
		"2024-02-29", made, []byte{0, 1, 255}, "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", exact, data)
	must(err)
	lamp, err := pgx.CollectExactlyOneRow(rows, pgx.RowToStructByPos[item])
	must(err)
	expect("name", lamp.Name, "lamp")
	expect("count", lamp.Count, int32(7))
	expect("big", *lamp.Big, int64(1)<<60)
	expect("price", *lamp.Price, 19.5)
	expect("ok", *lamp.Ok, true)
	expect("day", lamp.Day.Format(time.DateOnly), "2024-02-29")
	expect("made", lamp.Made.UTC(), made)
	expect("raw", fmt.Sprint(lamp.Raw), "[0 1 255]")
	expect("tag", *lamp.Tag, "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")
	cents, err := lamp.Exact.MarshalJSON()
	must(err)
	expect("exact", string(cents), "-12345678.90")
	expect("data", fmt.Sprint(lamp.Data), fmt.Sprint(data))

	// NULL, and several statements that are sent before the first answer is read.
	batch := &pgx.Batch{}
	for n := range 20 {
		batch.Queue("INSERT INTO item (name, price) VALUES ($1, $2)", fmt.Sprintf("it's %d €", n), nil)
	}
	must(db.SendBatch(ctx, batch).Close())
	var count int64
	must(db.QueryRow(ctx, "SELECT count(*) FROM item WHERE price IS NULL AND id > $1", 1).Scan(&count))
	expect("rows without a price", count, int64(20))

	// A list is an array, in binary both ways.
	rows, err = db.Query(ctx, "SELECT id FROM item WHERE id = ANY ($1) ORDER BY id", []int32{2, 99, 1})
	must(err)
	some, err := pgx.CollectRows(rows, pgx.RowTo[int32])
	must(err)
	expect("some rows", fmt.Sprint(some), "[1 2]")
	var words []string
	must(db.QueryRow(ctx, "SELECT $1::text[]", []string{"two words", `"\`}).Scan(&words))
	expect("words", fmt.Sprintf("%q", words), `["two words" "\"\\"]`)

	// A map is sent as JSON, and what is read is a map again, also in an array.
	var text string
	var list []map[string]any
	must(db.QueryRow(ctx, "SELECT data ->> $1, ARRAY[data] FROM item WHERE data @> $2", "none",
		map[string]any{"none": map[string]any{}}).Scan(&text, &list))
	expect("text", text, "{}")
	expect("list", fmt.Sprint(list), fmt.Sprint([]any{data}))

	// An error ends the transaction, and nothing of it stays.
	err = pgx.BeginFunc(ctx, db, func(tx pgx.Tx) error {
		if _, err := tx.Exec(ctx, "UPDATE item SET count = count + $1 WHERE name = $2", 100, "lamp"); err != nil {
			return err
		}
		_, err := tx.Exec(ctx, "INSERT INTO item (name) VALUES ($1)", "lamp")
		return err
	})
	var refused *pgconn.PgError
	if !errors.As(err, &refused) {
		log.Fatalf("the name was taken, and the answer is %v", err)
	}
	expect("the code", refused.Code, "23505")
	expect("the message", refused.Message, `duplicate key value violates unique constraint "item_name_key"`)
	expect("the constraint", refused.ConstraintName, "item_name_key")
	must(db.QueryRow(ctx, "SELECT count FROM item WHERE id = 1").Scan(&lamp.Count))
	expect("count", lamp.Count, int32(7))

	// A transaction inside of another one is a savepoint, and an error there takes back nothing else.
	must(pgx.BeginFunc(ctx, db, func(tx pgx.Tx) error {
		for _, name := range []string{"lamp", "chair"} {
			err := pgx.BeginFunc(ctx, tx, func(inner pgx.Tx) error {
				if _, err := inner.Exec(ctx, "UPDATE item SET count = count + 1 WHERE id = 1"); err != nil {
					return err
				}
				_, err := inner.Exec(ctx, "INSERT INTO item (name) VALUES ($1)", name)
				return err
			})
			expect("whether the name "+name+" was taken", errors.As(err, &refused), name == "lamp")
		}
		return nil
	}))
	must(db.QueryRow(ctx, "SELECT count FROM item WHERE id = 1").Scan(&lamp.Count))
	expect("count", lamp.Count, int32(8))

	// A transaction can say that it only reads. Then nothing in it can write.
	reads := pgx.TxOptions{IsoLevel: pgx.RepeatableRead, AccessMode: pgx.ReadOnly}
	err = pgx.BeginTxFunc(ctx, db, reads, func(tx pgx.Tx) error {
		must(tx.QueryRow(ctx, "SELECT count(*) FROM item").Scan(&count))
		_, err := tx.Exec(ctx, "DELETE FROM item")
		return err
	})
	if !errors.As(err, &refused) || refused.Code != "25006" {
		log.Fatalf("it may not write, and the answer is %v", err)
	}

	// CopyFrom streams a binary row for each entry, with the types the server described.
	copied, err := db.CopyFrom(ctx, pgx.Identifier{"item"}, []string{"name", "count", "raw"},
		pgx.CopyFromRows([][]any{{"box", int32(9), []byte{0, 255}}, {"tray", int32(15), nil}}))
	must(err)
	expect("rows copied", copied, int64(2))
	var raw []byte
	must(db.QueryRow(ctx, "SELECT raw FROM item WHERE name='box'").Scan(&raw))
	expect("bytes copied", string(raw), string([]byte{0, 255}))

	other, err := pgx.Connect(ctx, os.Getenv("DATABASE_URL"))
	must(err)
	_, err = other.Exec(ctx, "LISTEN changes")
	must(err)
	_, err = db.Exec(ctx, "SELECT pg_notify('changes', $1)", "two rows")
	must(err)
	timeout, cancel := context.WithTimeout(ctx, 5*time.Second)
	event, err := other.WaitForNotification(timeout)
	cancel()
	must(err)
	expect("sender", event.PID, db.PgConn().PID())
	expect("channel", event.Channel, "changes")
	expect("message", event.Payload, "two rows")
	must(other.Close(ctx))

	_, err = db.Exec(ctx, "DROP TABLE item")
	must(err)
	must(db.Close(ctx))
	fmt.Println("pgx: fine")
}
