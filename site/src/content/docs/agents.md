---
title: Extend it with an agent
description: How to add what you need with a coding agent, which judges check its work, what it may not do, and what can still go wrong.
part: Change it
order: 9
---

LemmaDB lacks most of what PostgreSQL has. When you need something that isn't there, ask a coding agent to add it. This page says how, and why you don't have to take the agent's word for the result.

## Why a small core suits an agent

An agent can write a thousand lines while you get a coffee. For a database, writing them was never the hard part. The hard part is to know that they are right: for each input, in each order of events, after each crash. So a database that agents extend needs two things.

**It has to be small.** The engine has {{lines of Rattle}} lines, contracts included. They fit in one conversation. An agent that changes how a snapshot works can see each place that depends on it. You can read the same lines in an afternoon.

**It needs judges that aren't people.** A judge is a program that looks at a change and says yes or no. PostgreSQL decided long ago what each statement gives, so a test can ask it. A theorem says what has to hold for every input, so a proof checker can ask that. The agent can go to these judges as often as it likes.

```figure-loop
You say what you want: the statement, and what is special about it
  |
The agent reads the core, writes the tests, and then the change   <----+
  |                                                                    |
The judges                                                             |
  PostgreSQL: does it give the same answer?                            | one says no,
  The proof checker: does each theorem still follow?                   | and why
  A crash at any byte: is each commit there, and whole?                |
  Planted bugs: would the tests notice one?                       -----+
  |
  | all say yes
  |
You read the change, and what its tests and theorems say
```

## Give it a good task

Compare these two:

> Add support for XML.

> Add `factorial(number)`. It takes a `bigint` and gives the product of all whole numbers from 1 to it as a `numeric`, and 1 for 0. A number below 0, and one whose product is too long for a `numeric`, are errors with PostgreSQL's code and words. `NULL` gives `NULL`. The engine stays as it is. You are done when `./check` and `./check postgres` pass.

The first one hides a hundred decisions, and the agent will make them without you. The second is one thing, with its edges, its limits and its end. A task like that answers four questions:

- **What does PostgreSQL do?** Give the statement. You don't have to know the answer, since the agent can ask a real PostgreSQL.
- **What are the edges?** `NULL`, no rows, the largest number, two sessions at once, a crash in the middle.
- **What stays as it is?** Most features don't need a change in the engine. If yours doesn't, say so.
- **When is it done?** Name the checks that have to pass. [Contributing](/docs/contributing#run-the-checks) has the list.

## Tasks that are ready

These come from [`PROMPTS.md`](https://github.com/reachjalil/lemmadb/blob/main/PROMPTS.md) in the repository. Nine of them are gaps of LemmaDB, each cut to a size that an agent can finish. The tenth is a search for wrong answers that nobody knows yet, and needs the least from you. Each says what is hard about it, because an agent that doesn't know gives an answer that looks right.

First see that the checks pass on your machine before anything has changed:

```console
$ git clone https://github.com/reachjalil/lemmadb
$ cd lemmadb
$ ./check
```

Then start your agent in this folder and paste one of these:

```figure-prompts
```

## What an agent may not do

- **Write down PostgreSQL's answer from memory.** Each expected answer is recorded from a real server.
- **Make a test or a theorem weaker so that it passes.** If one stands in the way of a feature, that is a question for you.
- **Leave a hole in a proof.** The checker lists each axiom and each hole, and one of them is enough to fail the check.
- **Say "proved" of something that was tested.**

[`AGENTS.md`](https://github.com/reachjalil/lemmadb/blob/main/AGENTS.md), at the top of the repository, tells the agent the same, and the folder [`skills`](https://github.com/reachjalil/lemmadb/tree/main/skills) shows the usual changes step by step. But an agent can overlook a rule. So look at the changes to tests and definitions first, and at the rest afterwards.

## What can still go wrong

- **A theorem can say less than you think.** The checker makes sure that a theorem follows from its definitions. It can't know whether the theorem says what you meant. When a change brings a new theorem or touches a definition, read that part slowly.
- **The code can differ from the design.** The theorems are about the design. Only the Rattle compiler can say that the code follows it, and few machines can run that compiler. After a change to the engine its last answer is old. Until it has seen your change, only tests compare the two, and a rare case can slip through.
- **A judge can be wrong.** Rattle's proof checker and its compiler are a research preview, and their authors say that both have known holes. An agent that writes many proofs could fall into one by accident. The checker has a second kernel, which reads every theorem again on GitHub's machine, so such a proof has to get past both.
- **Nobody may have asked the question.** A test finds a wrong answer only if somebody asked. PostgreSQL has more corners than any set of tests.
- **No theorem is about the code around the engine.** SQL, the protocol and the calls to the operating system are ordinary code with tests.
- **It can get slow, or large.** None of these judges says no to that.
- **An agent runs commands.** Give it a container or a machine with nothing on it that you would miss.
