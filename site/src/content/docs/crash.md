---
title: What survives a crash
description: When a commit is safe, what a crash can take, and what to do about a full disk, a damaged log and a backup.
part: Understand it
order: 7
---

Once a commit has been answered, it is on the disk. So as long as the disk keeps what it has confirmed, a crash of the program, a `kill -9` or a power cut can only take what hasn't been answered yet.

## One commit

| The program stops | Was `COMMIT` answered? | After the restart |
|---|---|---|
| before the commit | No | Nothing of the transaction is there |
| while the commit is written | No | All of the transaction is there, or nothing of it |
| after the answer | Yes | All of the transaction is there |

In the second case you can't know which of the two it is without a look. That is so with every database: the commit may have been stored a moment before the answer got lost. So when a connection breaks in the middle of a commit, ask for the rows before you send the transaction again.

Try it on the log of four commits:

```figure-cut
4c 4d 57 31 …  commit 1, whole   →  its rows are there
4c 4d 57 31 …  commit 2, whole   →  its rows are there
4c 4d 57 31 …  commit 3, torn    →  cut off: nothing of it is there
               commit 4          →  never written
```

## Why an answer waits for the disk

A commit is one frame at the end of the log. LemmaDB writes the frame, and then asks the system to flush it to the disk itself. The answer leaves when the flush has come back. No setting turns this off: `SET synchronous_commit = off` is taken, and changes nothing.

- **Commits share a flush.** Those that arrive while the disk is busy go out together with the next flush. So a hundred sessions don't need a hundred flushes.
- **Reads don't wait for the disk.** A `SELECT` outside a transaction shows what is on the disk already, so nobody is told of something that a crash could take back. Inside a transaction that has written, or under `REPEATABLE READ`, it can see a commit that is still on its way. If its answer depends on that commit, it is held back until the commit is stored.

## What is proved about it, and what isn't

Four theorems say what recovery gives, for any database that calls of the engine can make:

- `durable`: from its whole log, you get exactly the committed rows.
- `crash`: if the log stops inside the frame of a commit, at whatever byte, you get what was committed before it. With the last byte of the frame, you get what is committed after it.
- `cut_was_there`: if the log is cut at any byte at all, you get the rows that were committed at some moment before, and never a mixture.
- `behind`: bytes behind the log change nothing, unless they begin with a frame that is whole and valid. Zeros never do.

Nobody had to think of the right byte to try, since a theorem holds for all of them. [Check the proofs yourself](/docs/proofs) shows how to run the proof checker on these.

They are about the design of the engine. {{proved code}}

The engine also decides which calls change the files: what to write, when to flush, and what comes next if a call fails. It decides what a start does with the file that it finds, too. Two more theorems say what a crash can leave of the files then:

- `acknowledged_rows`: if an answer has waited until a flush has confirmed all that it rests on, nothing of that is missing later, after any number of commits, starts, shorter logs and crashes. And no commit is there in part.
- `too_few`: if a part of the log is lost that is worth nothing without the rest, a start refuses the log.

In these theorems a crash can leave anything in the place of bytes that no flush has confirmed. They take for granted that the disk keeps what it has confirmed, that a file gets its new name in one step, and that nobody else writes to the files. Plain Rust makes the calls and holds back the answers. That it does so is tested, and not proved. Among the tests are a log that stops at each of its bytes, with zeros behind it and without, and programs that are killed while they write.

`crash` and `cut_was_there` need no checksum, since they speak of a log that ends too early. A killed program leaves just that, as long as no flush of the file has ever failed. Behind the last commit the file has one byte that marks the end, and behind it only zeros, as room for more. A start takes both away. What is left is the log and a first part of the commit that was being written.

A power cut can do worse. It can leave later bytes of the last write on the disk, with zeros in the place of earlier ones. Then it is the checksum that has to notice.

`cut_was_there` speaks of commits as they stand in the log. When LemmaDB [writes the log anew](/docs/architecture#the-log-gets-shorter), it puts all that is there into commits of up to 16 MiB, or of a single row if that is larger. So one transaction can be spread over several of them. The file says how many bytes belong together in this way, and LemmaDB refuses it if some of them are lost. That is what `too_few` is about.

The operating system and the disk are trusted. If a disk says that something is stored and then loses it, no database can help.

Nobody has tested LemmaDB by cutting the power of a real machine yet. A test does it on a simulated disk. It notes each write and each flush that the program asks Linux for. After each of them, it makes disks that have all that was flushed, and any part of the rest. The program has to open each of these, and find every row that it had confirmed. The same is tried while a client makes, renames and drops [databases](/docs/connect#several-databases).

A second test does this under real file systems. Linux writes ext4, XFS and Btrfs to a disk that is a part of the test. That notes each of their writes and flushes, makes disks as a power cut could have left them, and lets Linux mount them. On each of these, LemmaDB has to find all that its clients had been told. This says nothing about a disk that confirms a flush too early, nor about the file system of a Mac.

## A full disk

When a write to the log fails, nobody can know how much of it reached the disk. So LemmaDB doesn't guess and stops there. The commit gets an error which says that it is unknown whether the transaction was committed. Each statement after it gets an error too, with the code `53100` for a full disk and `58030` for other trouble. A server ends then, with status 1, so that whatever watches over it can start it again. Make room, and start the program again. All that had been answered is there. After a flush that failed, the system can go on showing bytes that the disk never got. So a start writes the end of the log again, up to 64 MiB of it, before it answers anybody.

A server ends in the same way if a mistake in LemmaDB breaks off a statement that writes, since that can leave a half-made change in memory. The other clients get the code `XX000` until then. The log has nothing of that change, so the next start finds what had been answered. If the mistake breaks off a statement that only reads, nothing has changed. Then only the connection of that client ends, its open transaction is rolled back, and all others go on.

The shorter log that LemmaDB writes from time to time is another matter. It needs room for a second log, and if there is none, the old one stays and the work goes on.

## A folder that was taken away

A running program holds the file `lock`, so that no other one opens the folder. Don't delete that file. Some things it can't prevent. Somebody can move or delete the folder of a running server. And a container and the Mac that it runs on don't see each other's locks, so both can open one folder that they share.

So before each commit, LemmaDB looks whether `lock` and `log` are still the files that it has opened, and whether its last commit is still the end of the log. After the flush it looks whether the new commit is still there, before it confirms it. If something is wrong, the commit gets an error that says why, and LemmaDB stops as it does after a failed write. A program that starts looks too, and gives up if somebody has written to the log since it began to read. Without all this, both programs would go on confirming commits, and many of them would be lost.

That makes a mistake loud. It doesn't make it safe. If a program is held up right after a look, another one can still commit in that moment, and on some shared drives a program sees for a while what a file had before. So stop LemmaDB before you move or delete its folder, and never open one folder from two sides at the same time.

## A disk that isn't mounted

An empty folder is a new database to LemmaDB. So if the folder is on a disk of its own, and that disk isn't mounted when the server starts, clients find no tables, and whatever they write goes to the wrong disk. Nothing is lost on the right one. Stop the server, mount the disk, and start again.

Better let the start wait for the disk. With systemd, this line under `[Unit]` does it, with the path of your folder:

```ini
RequiresMountsFor=/srv/lemmadb
```

## A damaged log

When a database is opened, LemmaDB reads the log from the start, up to the first byte that isn't part of a whole frame. If that is the end mark, all is well. Otherwise it cuts off everything from that byte on, keeps it in the file `log.cut-1`, and says how much it was. If damage has made a zero of the end mark itself, the last commit is cut off too if it ends with zeros, since nothing tells these from the room any more.

After a crash, those bytes are what was being written, which nobody had an answer for, and all is well. But if a byte in the middle has gone bad, every commit behind it is cut off too, since a later commit can rest on the lost one. So LemmaDB also looks for whole commits behind the damage. If it finds any, the message at the start says how many. Then go back to a backup.

It is a warning and no more, since a power cut can leave the same, though seldom. Commits that share a flush can reach the disk in any order, so a whole one can stand behind a hole. Nobody had an answer for either of them. A [backup](#backups) that was copied while the program ran can look the same too.

In five cases LemmaDB doesn't open the database at all. It says why, and takes no commit from the log:

- **The file doesn't begin like a log**, or its first 20 bytes are damaged. An empty file is refused too, since a copy that failed can leave one.
- **A part is lost that is worth nothing without the rest.** `VACUUM`, `DROP INDEX` and the automatic shortening write all rows anew, in one commit after the other. With some of these and not the others, money could have left one account and never arrived in the other. So the file says how many bytes were written in one piece, and all of them have to be there.
- **A newer version has written it**, and this one doesn't know all that is in it.
- **Its definitions don't fit its tables and indexes**, though all checksums are right. That is no accident. Somebody has changed the log, or another program has written it.
- **The log isn't there**, but the folder has the `lock` or the [name](/docs/connect#several-databases) of a database. A new log would hide that all is lost. Versions 0.1.0 and 0.2.0 can also leave such a folder if they were killed in the first moment of a new database. Then nothing was in it, and you can use another folder.

If something is lost, go to a backup. If you have none and the log is damaged, you can still look at what is left. Copy the log without its first 20 bytes into a folder of its own, and open that. It has every commit up to the damage:

```sh
mkdir left
tail -c +21 my-data/log > left/log
lemmadb left
```

Take from it what you need, but don't go on with it as if nothing had happened. It can have half of a transaction.

The checksum notices each change of a single byte in a commit's data. That is proved. Other damage goes unnoticed about once in 4 billion times. The checksum is no protection against a person who changes the log on purpose. LemmaDB refuses such a log if its definitions don't fit, but it can't know whether the rows are the ones that were once written.

## A log from an older version

Each version opens the databases of the versions before it, from 0.1.0 on. The tests have two logs that the program of 0.1.0 wrote. Every change to LemmaDB has to find in them what was stored: each row, the keys and the checks, the defaults, and the next number of each identity column. Before a release, the earlier programs also write databases with random statements, and the new one goes on with them.

## A log from a newer version

A newer LemmaDB can write commits that this one can't use. Such a commit is whole, so it is no damage, and nothing is cut off. LemmaDB refuses to open the database, says why, and leaves the log as it is. The version that wrote it can still open the folder. So you can always go back to an older version and see whether it can read your data.

0.1.0 and 0.2.0 don't know that a folder can have [several databases](/docs/connect#several-databases), and they don't say so either. There, every name leads to the first one. So a test run on `shop_test` empties `shop`, and the others are as if they weren't there. Each of them is a folder in `databases` that these versions can open by itself.

A type or another piece of SQL that only the newer version knows is a smaller matter. The database opens, and only a table that uses it gives an error. `VACUUM` and `DROP INDEX` write all tables anew, so they give the error too, and the log can't get shorter while that table is there.

## Backups

The log is the database, so a copy of the file `log` is a backup. You can make it while the program runs, with `cp` or any other tool that opens the file only once. The copy has every commit that was confirmed before the copying began, and of those that came meanwhile the first few or none. To use it, put it into an empty folder under the name `log`, and open that folder.

That start can report damage with whole commits behind it. For such a copy this is normal: the tool has read one part of the file before a commit and the next part after it.

A server with [several databases](/docs/connect#several-databases) has a log for each of them. So copy the whole folder, with `cp -R`. Each log in the copy is then a backup of its own database, and to use one you open the folder that it is in.

Some tools that upload a file open it again for each part. They can get parts of two logs, since a [shorter log](/docs/architecture#the-log-gets-shorter) takes the place of the old one from time to time. So make a copy with `cp` first, and upload that.

Keep the folder on a disk of the machine itself. On a network drive the lock and the flush may not do what they promise.
