# Security

LemmaDB is a research preview. Nobody has audited it, no version is supported yet, and only `main` gets fixes. Don't
put it on a network, and don't keep data in it that you can't lose.

## Local passwords

`lemmadb serve shop --password-file users` reads one `user:password` per line at startup. Use a different printable
ASCII password for each user. Spaces count. The server refuses non-ASCII passwords because drivers can change them
during SASLprep. The file contains the passwords in plain text. Keep it outside the database folder, readable only
by the server's account (`chmod 600 users`). Restart the server to pick up changes.

SCRAM-SHA-256 checks the password before the client can open a database or learn its name. The password stays off
the wire. The server keeps a salt and two keys per user. Protect these too, since someone with the keys can try
passwords offline. Every user who gets in can read and change all databases. There is no TLS or channel binding.
Queries and results travel in plain text. The server accepts a password file only on a loopback address.

Without the file, anyone who can connect can read and change everything. Use `--anyone` only for a container
whose published port is limited to this machine. The shell reads the files directly and never asks for a password.

## Report a problem

Please report it in private: open the **Security** tab of this repository and choose **Report a
vulnerability**, or write to hello@lemmadb.com. Say what you did, what happened, and at which commit.

## What counts

- A connection can read or write what it shouldn't: memory, files, or rows of a transaction that hasn't
  committed.
- One statement or message ends the server, or stops it for good.
- A damaged or crafted log does more than be refused, such as making the program run without end.
- A released file isn't what this source builds, or a script here can be made to run something else.

What doesn't count, because it is known:

- Every accepted login has full database access. A session can use a local `NOLOGIN` role to limit
  reads and writes and can return to its original privileges with `RESET ROLE`. Only give trusted users a login.
  Connections still lack encryption.
- Whoever can write to a database's folder can change what is in it. The checksums find accidents, and not
  somebody who computes new ones.
- A large query can use up the memory. It can also take long, and everybody else waits until it has ended. There is no
  limit unless somebody sets `statement_timeout`, and `CREATE INDEX`, `DROP INDEX`, `VACUUM` and a key that `ALTER TABLE`
  adds have none at all.

A wrong answer, lost data, or a claim that says more than was checked is no secret. Please open an issue.
