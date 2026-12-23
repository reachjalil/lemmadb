"""When two answers are the same, and how to show one."""
from dataclasses import dataclass


# What can go wrong with one row, while the next one can go wrong otherwise
ROW_ERRORS = {"21000", "22001", "22003", "22007", "22008", "22012", "22P02", "23502", "23505", "23514"}
# If a row was changed and then deleted, PostgreSQL names the first of these, and LemmaDB the second.
GONE = tuple(f"could not serialize access due to concurrent {what}" for what in ("update", "delete"))


@dataclass
class Difference:
    """Where a script gave two answers, and how each side took it: an SQLSTATE, `fine` or `waits`."""
    step: int
    theirs: str
    ours: str
    text: str


def same(step, theirs, ours):
    """Whether the answers to a step are the same, as far as SQL promises them."""
    return len(theirs) == len(ours) and all(same_answer(step, *pair) for pair in zip(theirs, ours))


def same_answer(step, theirs, ours):
    if theirs.error or ours.error:
        if not (theirs.error and ours.error):
            return False
        if step.loose and theirs.error["C"] in ROW_ERRORS and ours.error["C"] in ROW_ERRORS:
            return True
        if (theirs.error["M"], ours.error["M"]) == GONE:
            return True
        return said(theirs.error) == said(ours.error)
    if (theirs.tag, theirs.columns) != (ours.tag, ours.columns):
        return False
    keys = [[[row[place] for place in step.keys] for row in answer.rows] for answer in (theirs, ours)]
    return keys[0] == keys[1] and sorted(map(repr, theirs.rows)) == sorted(map(repr, ours.rows))


def said(error):
    """The parts of an error that have to be the same. The detail of a deadlock has the numbers of processes."""
    return [error.get(letter) for letter in ("CM" if error["C"] == "40P01" else "CMDHPstcdn")]


def text(answers):
    """Answers for a person to read."""
    lines = []
    for answer in answers:
        if answer.error:
            parts = [("ERROR", "C"), ("", "M"), ("DETAIL", "D"), ("HINT", "H"), ("AT", "P"), ("TABLE", "t"),
                     ("COLUMN", "c"), ("CONSTRAINT", "n")]
            lines.append(" ".join(f"{name} {answer.error[letter]}" for name, letter in parts if letter in answer.error))
            continue
        if answer.columns is not None:
            lines.append(" | ".join(f"{name}:{kind}" for name, kind in answer.columns))
            lines += [" | ".join("NULL" if value is None else str(value) for value in row) for row in answer.rows]
        lines.append(answer.tag)
    return "\n".join("    " + line for line in lines)
