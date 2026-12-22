/** A walk through the database in six steps. The page shows it with the answers that the database gave while the site was built. */
export interface Step {
  title: string;
  /** What to do, before it runs */
  asks: string;
  session: 0 | 1;
  sql: string[];
  /** Kill the program in the middle of the last commit, after the SQL */
  kills?: boolean;
  /** What to see, after it ran */
  shows: string;
}

const look = 'SELECT * FROM account ORDER BY name;';

export const steps: Step[] = [
  {
    title: 'Make two accounts',
    asks: 'Session A makes a table with a key and a rule, and puts two rows in it.',
    session: 0,
    sql: [
      `CREATE TABLE account (
  name text PRIMARY KEY,
  balance int NOT NULL CHECK (balance >= 0)
);`,
      `INSERT INTO account
VALUES ('Ada', 100), ('Bo', 0);`,
    ],
    shows: 'Each statement was a commit, and each commit added bytes to the log below.',
  },
  {
    title: 'Begin to read in session B',
    asks: 'Session B opens a transaction that is to read one state of the database, and looks.',
    session: 1,
    sql: ['BEGIN ISOLATION LEVEL REPEATABLE READ;', look],
    shows: 'Ada has 100. Session B leaves its transaction open.',
  },
  {
    title: 'Move 30 from Ada to Bo',
    asks: 'Meanwhile session A moves money and commits.',
    session: 0,
    sql: [
      'BEGIN;',
      `UPDATE account SET balance = balance - 30
WHERE name = 'Ada';`,
      `UPDATE account SET balance = balance + 30
WHERE name = 'Bo';`,
      'COMMIT;',
      look,
    ],
    shows: 'It is committed, and session A sees 70 and 30.',
  },
  {
    title: 'Look again in session B',
    asks: 'Session B reads the same rows once more, and then ends its transaction.',
    session: 1,
    sql: [look, 'COMMIT;', look],
    shows:
      'Within its transaction B still saw 100 and 0. It saw 70 and 30 only after it had ended. The theorem “repeatable” says that this holds for every such transaction, whatever the others do.',
  },
  {
    title: 'Kill it in the middle of a commit',
    asks: 'Session A empties an account. The program is killed when half of that commit is in the log.',
    session: 0,
    sql: [
      `UPDATE account SET balance = 0
WHERE name = 'Ada';`,
    ],
    kills: true,
    shows: 'Everything in memory is gone. A new program started from what was left of the log.',
  },
  {
    title: 'See what came back',
    asks: 'Session A looks at the accounts.',
    session: 0,
    sql: [look],
    shows:
      'Ada has 70 again. The commit that was being written is gone as a whole, and every commit before it is there. The theorem “crash” says so for every byte at which a program can stop.',
  },
];

/** A place inside the last commit */
export function middle(commits: number[]): number {
  const [before = 0, end = 0] = commits.slice(-2);
  return Math.floor((before + end) / 2);
}
