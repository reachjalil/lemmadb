# Security

LemmaDB is a research preview. Nobody has audited it, no version is supported yet, and only `main` gets fixes. Don't
put it on a network, and don't keep data in it that you can't lose.

## Local passwords

`lemmadb serve shop --password-file users` reads one `user:password` per line at startup. Use a different printable
ASCII password for each user. Spaces count. The server refuses non-ASCII passwords because drivers can change them
during SASLprep. The file contains the passwords in plain text. Keep it outside the database folder, readable only
by the server's account (`chmod 600 users`). Restart the server to pick up changes.

SCRAM-SHA-256 checks the password before the client can run SQL. The login exchange sends a proof of
the password. The server keeps a salt and two keys per user. Protect these too, since someone with the keys can try
passwords offline. There is no TLS or channel binding.
Queries and results travel in plain text. The server accepts a password file only on a loopback address.

For separate login privileges, start with `lemmadb serve shop --password-file users --login-roles`.
Include `postgres` in the file. This account has full access. Use it to create a `LOGIN` role for each
other user in each database they need. The server reads the database catalog to look up that role's
password before completing login. A role without an SQL password setting uses the file entry, if any.
An SQL password takes precedence over the file. `PASSWORD NULL` disables password login even if the
name remains in the file. Changes take effect at commit. Existing sessions stay open.

Keep password changes on a trusted local connection. A literal in `ALTER ROLE` or `CREATE USER`
travels as plain SQL and can end up in client history. The database log stores a salted SCRAM verifier.
Protect the log and its backups. SQL dumps replace these passwords with `PASSWORD NULL`, so set new
passwords after restoring. Roles with an SQL password setting require `--login-roles` to sign in.

Without `--login-roles`, a name absent from the database's role catalog gets full access.
This includes a dropped role whose name remains in the password file. Only use that mode with trusted clients.

Without the file, anyone who can connect can choose an unrestricted name. Use `--anyone` only for a container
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

- Connections lack encryption. Without `--login-roles`, names outside the SQL catalog have full access.
  Login roles and grants cover a subset of PostgreSQL privileges. Keep this preview on a trusted machine.
- Whoever can write to a database's folder can change what is in it. The checksums find accidents, and not
  somebody who computes new ones.
- A large query can use up the memory. It can also take long, and everybody else waits until it has ended. There is no
  limit unless somebody sets `statement_timeout`, and `CREATE INDEX`, `DROP INDEX`, `VACUUM` and a key that `ALTER TABLE`
  adds have none at all.

A wrong answer, lost data, or a claim that says more than was checked is no secret. Please open an issue.
