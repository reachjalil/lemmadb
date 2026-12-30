"""Compare the bits of cube roots against a local PostgreSQL 19 on the same host."""
from contextlib import closing
from random import Random
from struct import pack
import argparse

from servers import LemmaDB, Postgres, lemmadb_program


def arguments():
    yield from (2.25, -2.25, -1.5, 0.0, -0.0, 1.0, -1.0, 8.0, 27.0, -27.0, float("inf"), float("-inf"))
    yield from (float.fromhex(x) for x in ("0x1p-1074", "-0x1.fffffffffffffp1023", "0x1p-1022"))
    # Vary the mantissa and cover every exponent, including the subnormal range.
    rng = Random(71)
    for exponent in range(-1074, 1024):
        yield (1 + rng.random()) * 2.0 ** exponent * rng.choice([-1, 1])


def root(client, x):
    answer, = client.ask("SELECT cbrt($1::float8)", [pack("!d", x)], binary=True)
    if answer.error:
        raise RuntimeError(answer.error)
    (value,), = answer.rows
    return value


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program")
    args = parser.parse_args()
    with LemmaDB(lemmadb_program(args.program)) as lemma, Postgres() as postgres:
        with closing(lemma.connect()) as ours, closing(postgres.connect()) as theirs:
            for count, x in enumerate(arguments(), 1):
                got, expected = root(ours, x), root(theirs, x)
                if got != expected:
                    raise SystemExit(f"cbrt({x}) gave {got.hex()}, PostgreSQL gave {expected.hex()}")
            print(f"{count} binary cube roots match PostgreSQL")
