#!/usr/bin/env python3
"""Run the driver programs and psql with a password, then check that each rejects a wrong one."""

import argparse
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time

from servers import ENVIRONMENT, free_port, lemmadb_program, postgres_program

HERE = Path(__file__).resolve().parent
GOOD = "the test password"
WRONG = "another test password"


def psql(psql_path, port, password, user="postgres", database="postgres"):
    cmd = [psql_path, "-X", "-Atw", "-h", "127.0.0.1", "-p", str(port), "-d", database, "-U", user,
           "-c", "SELECT 42"]
    return subprocess.run(cmd, env={**ENVIRONMENT, "PGPASSWORD": password}, capture_output=True, text=True, timeout=15)


def start(program, folder, passwords, port):
    cmd = [program, "serve", folder, "--listen", f"127.0.0.1:{port}", "--password-file", passwords]
    return subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def packet(stream, kind, code):
    assert stream.read(1) == kind
    length = int.from_bytes(stream.read(4), "big")
    body = stream.read(length - 4)
    if kind == b"R":
        assert int.from_bytes(body[:4], "big") == code
        return body[4:]
    return body


def login(port, user, oversized=0):
    def frame(body):
        return (len(body) + 4).to_bytes(4, "big") + body

    with socket.create_connection(("127.0.0.1", port), timeout=3) as client, client.makefile("rb") as stream:
        client.sendall(frame(b"\x00\x03\x00\x00user\0" + user + b"\0database\0missing\0\0"))
        assert packet(stream, b"R", 10) == b"SCRAM-SHA-256\0\0"
        if oversized == 1:
            client.sendall(b"p" + (10001).to_bytes(4, "big"))
            assert not stream.read(1)
            return
        first = b"n,,n=,r=client"
        client.sendall(b"p" + frame(b"SCRAM-SHA-256\0" + len(first).to_bytes(4, "big") + first))
        nonce, salt, count = packet(stream, b"R", 11).split(b",")
        assert nonce.startswith(b"r=client") and salt.startswith(b"s=") and count == b"i=4096"
        if oversized == 2:
            client.sendall(b"p" + (10001).to_bytes(4, "big"))
            assert not stream.read(1)
            return
        client.sendall(b"p" + frame(b"c=biws," + nonce + b",p=" + b"A" * 43 + b"="))
        error = packet(stream, b"E", None)
        assert b"C28P01\0" in error and b"missing" not in error
        assert b'Mpassword authentication failed for user "' + user + b'"\0' in error
        return nonce, salt, error.replace(user, b"USER")


def refused_logins(port):
    for reply in (1, 2):
        login(port, b"postgres", oversized=reply)
    known, unknown = (login(port, user) for user in (b"postgres", b"absent"))
    assert known[1] != unknown[1] and known[2] == unknown[2]
    for user, previous in [(b"postgres", known), (b"absent", unknown)]:
        again = login(port, user)
        assert previous[0] != again[0] and previous[1:] == again[1:]


def test(program, psql_path, folder, drivers):
    passwords = folder / "users"
    passwords.write_text(f"postgres:{GOOD}\n")
    port = free_port()
    passwords.chmod(0o600)
    server = start(program, folder / "db", passwords, port)
    try:
        for _ in range(200):
            if server.poll() is not None:
                raise AssertionError(server.stderr.read())
            answer = psql(psql_path, port, GOOD)
            if answer.returncode == 0:
                break
            if "refused" not in answer.stderr:
                raise AssertionError(answer.stderr)
            time.sleep(0.05)
        assert answer.stdout == "42\n", answer.stderr
        for user in ("postgres", "absent"):
            refused = psql(psql_path, port, WRONG, user, "does_not_exist")
            assert refused.returncode and "password authentication failed" in refused.stderr, refused.stderr
            assert "This server has" not in refused.stderr
        refused_logins(port)
        print("psql accepted the password and rejected wrong and unknown logins")
        if drivers:
            from drivers.run import COMMANDS
            for name, command in COMMANDS.items():
                for password, accept in [("the%20test%20password", True), ("wrong", False)]:
                    url = f"postgresql://postgres:{password}@127.0.0.1:{port}/postgres"
                    done = subprocess.run(command, cwd=HERE / "drivers" / name, env={**os.environ, "DATABASE_URL": url},
                                          text=True, capture_output=True, timeout=180)
                    assert (done.returncode == 0) == accept, (name, done.stderr)
                    if not accept:
                        assert "password authentication failed" in done.stderr or "28P01" in done.stderr, (name, done.stderr)
                print(f"{name} accepted the password and rejected a wrong one")
    finally:
        server.kill()
        server.wait()
    for extra in ([], ["--anyone"]):
        cmd = [program, "serve", folder / "public", "--listen", "0.0.0.0:0", "--password-file", passwords, *extra]
        refused = subprocess.run(cmd, capture_output=True, timeout=5)
        assert refused.returncode and not (folder / "public").exists()
    passwords.write_text("postgres:é\n")
    server = start(program, folder / "invalid", passwords, port)
    try:
        _, error = server.communicate(timeout=5)
        assert not (folder / "invalid").exists()
        assert server.returncode == 1 and "ASCII" in error and "é" not in error, error
    finally:
        server.kill()
        server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program")
    parser.add_argument("--drivers", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as home:
        test(lemmadb_program(args.program), postgres_program("psql"), Path(home), args.drivers)
