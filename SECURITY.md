# Security

LemmaDB is a research preview. Nobody has audited it, no version is supported yet, and only `main` gets fixes. The
server has no passwords and no TLS, so it listens on your own machine only, unless you ask for more with `--anyone`.
Don't put it on a network, and don't keep data in it that you can't lose.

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

- There are no passwords, roles, permissions or encryption.
- Whoever can write to a database's folder can change what is in it. The checksums find accidents, and not
  somebody who computes new ones.
- A large query can use up the memory. It can also take long, and everybody else waits until it has ended. There is no
  limit unless somebody sets `statement_timeout`, and `CREATE INDEX`, `DROP INDEX`, `VACUUM` and a key that `ALTER TABLE`
  adds have none at all.

A wrong answer, lost data, or a claim that says more than was checked is no secret. Please open an issue.
