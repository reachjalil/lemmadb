//! What an application does with tokio-postgres, against the database that DATABASE_URL names.

use std::time::{Duration, UNIX_EPOCH};
use tokio_postgres::error::SqlState;
use tokio_postgres::{Error, NoTls};

const TABLE: &str = "
    DROP TABLE IF EXISTS item;
    CREATE TABLE item (
        id serial PRIMARY KEY, name text NOT NULL UNIQUE, count int NOT NULL DEFAULT 0, small smallint,
        big bigint, price double precision, ok boolean, made timestamptz, raw bytea
    )";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Error> {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL has to name a database");
    let (mut client, connection) = tokio_postgres::connect(&url, NoTls).await?;
    tokio::spawn(connection);
    client.batch_execute(TABLE).await?;

    // This driver asks the server for the type of each parameter, and sends and reads binary.
    let made = UNIX_EPOCH + Duration::from_micros(1_709_210_096_789_000);
    let insert = "INSERT INTO item (name, count, small, big, price, ok, made, raw)
                  VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING *";
    let row = client
        .query_one(insert, &[&"lamp", &7i32, &-3i16, &(1i64 << 60), &19.5f64, &true, &made, &vec![0u8, 1, 255]])
        .await?;
    assert_eq!((row.get::<_, i32>("id"), row.get::<_, &str>("name")), (1, "lamp"));
    assert_eq!((row.get::<_, i32>("count"), row.get::<_, i16>("small")), (7, -3));
    assert_eq!((row.get::<_, i64>("big"), row.get::<_, f64>("price")), (1 << 60, 19.5));
    assert_eq!((row.get::<_, bool>("ok"), row.get::<_, std::time::SystemTime>("made")), (true, made));
    assert_eq!(row.get::<_, &[u8]>("raw"), [0, 1, 255]);

    // NULL, and a statement that is prepared once and used twice.
    client.execute("INSERT INTO item (name, price) VALUES ($1, $2)", &[&"it's a café", &None::<f64>]).await?;
    let by_id = client.prepare("SELECT name, price FROM item WHERE id = $1").await?;
    assert_eq!(client.query_one(&by_id, &[&1i32]).await?.get::<_, Option<f64>>(1), Some(19.5));
    assert_eq!(client.query_one(&by_id, &[&2i32]).await?.get::<_, Option<f64>>(1), None);

    // A list is an array, in binary both ways.
    let some = client.query("SELECT id FROM item WHERE id = ANY ($1) ORDER BY id", &[&vec![2i32, 9, 1]]).await?;
    assert_eq!(some.iter().map(|row| row.get(0)).collect::<Vec<i32>>(), [1, 2]);
    let words = vec![Some("two words".to_string()), None, Some("\"\\".to_string())];
    let back = client.query_one("SELECT $1::text[], '{1,2}'::bigint[]", &[&words]).await?;
    assert_eq!((back.get::<_, Vec<Option<String>>>(0), back.get::<_, Vec<i64>>(1)), (words, vec![1, 2]));

    // An error ends the transaction, and nothing of it stays.
    let transaction = client.transaction().await?;
    let changed = transaction.execute("UPDATE item SET count = count + $1 WHERE id = 1", &[&100i32]).await?;
    assert_eq!(changed, 1);
    let taken = transaction.execute("INSERT INTO item (name) VALUES ($1)", &[&"lamp"]).await.unwrap_err();
    assert_eq!(taken.code(), Some(&SqlState::UNIQUE_VIOLATION));
    assert_eq!(taken.as_db_error().unwrap().constraint(), Some("item_name_key"));
    let after = transaction.query("SELECT 1", &[]).await.unwrap_err();
    assert_eq!(after.code(), Some(&SqlState::IN_FAILED_SQL_TRANSACTION));
    transaction.rollback().await?;
    assert_eq!(client.query_one("SELECT count FROM item WHERE id = 1", &[]).await?.get::<_, i32>(0), 7);

    // A transaction inside of another one is a savepoint, and an error there takes back nothing else.
    let mut transaction = client.transaction().await?;
    for name in ["lamp", "chair"] {
        let inner = transaction.transaction().await?;
        inner.execute("UPDATE item SET count = count + 1 WHERE id = 1", &[]).await?;
        match inner.execute("INSERT INTO item (name) VALUES ($1)", &[&name]).await {
            Ok(_) => inner.commit().await?,
            Err(_) => inner.rollback().await?,
        }
    }
    transaction.commit().await?;
    assert_eq!(client.query_one("SELECT count FROM item WHERE id = 1", &[]).await?.get::<_, i32>(0), 8);

    // A transaction can say that it only reads. Then nothing in it can write.
    let reader = client.build_transaction().read_only(true).start().await?;
    assert_eq!(reader.query_one("SELECT count FROM item WHERE id = 1", &[]).await?.get::<_, i32>(0), 8);
    let refused = reader.execute("DELETE FROM item", &[]).await.unwrap_err();
    assert_eq!(refused.code(), Some(&SqlState::READ_ONLY_SQL_TRANSACTION));
    reader.rollback().await?;

    client.batch_execute("DROP TABLE item").await?;
    println!("tokio-postgres: fine");
    Ok(())
}
