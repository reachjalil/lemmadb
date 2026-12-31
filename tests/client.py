"""A small client for PostgreSQL's protocol, so that the tests need no driver.

https://www.postgresql.org/docs/18/protocol-message-formats.html
"""
import select
import socket
import struct
import time
from dataclasses import dataclass, field


class Lost(Exception):
    """The server closed the connection, or never answered. `error` has the letters of what it said before, if any."""

    def __init__(self, why, error=None):
        super().__init__(why)
        self.error = error


@dataclass
class Answer:
    """What one statement gave: rows and a tag, or an error."""
    tag: str = ""
    columns: list | None = None  # A name, the number of a type, and whether it is a column of a table
    rows: list = field(default_factory=list)  # Tuples of str, or of bytes in the binary format
    error: dict | None = None  # By the protocol's letters, such as C for the SQLSTATE and M for the message

    @property
    def outcome(self):
        return self.error["C"] if self.error else "fine"


class Client:
    """One session. `send` doesn't wait, so that a test can look whether a statement has to."""

    def __init__(self, port, user="postgres", database="postgres", seconds=30):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=seconds)
        self.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.unread = b""
        self.notifications = []
        self.settings = {}
        self.process = None  # The number that pg_stat_activity knows the session by
        self.status = None  # I for idle, T in a transaction, E in one that failed
        self._expect()
        words = ["user", user, "database", database, "client_encoding", "UTF8", ""]
        start = struct.pack("!i", 3 << 16) + b"".join(word.encode() + b"\0" for word in words)
        self.socket.sendall(struct.pack("!i", len(start) + 4) + start)
        self.answers(seconds)

    def close(self):
        try:
            self._send((b"X", b""))
        except OSError:
            pass
        self.socket.close()

    # ---- Asking

    def send(self, sql):
        """Sends text that may have several statements."""
        self._expect()
        self._send((b"Q", sql.encode() + b"\0"))

    def send_bound(self, sql, params=(), binary=False):
        """Sends one statement in one packet, as drivers do. Parameters go as text, or as they are if they are bytes."""
        self._expect()
        formats = [int(isinstance(value, bytes)) for value in params]
        bind = b"\0\0" + struct.pack(f"!h{len(params)}h", len(params), *formats) + struct.pack("!h", len(params))
        for value in params:
            data = value if value is None or isinstance(value, bytes) else str(value).encode()
            bind += struct.pack("!i", -1) if data is None else struct.pack("!i", len(data)) + data
        parse = b"\0" + sql.encode() + b"\0" + struct.pack("!h", 0)
        self._send((b"P", parse), (b"B", bind + struct.pack("!hh", 1, int(binary))), (b"D", b"P\0"),
                   (b"E", b"\0" + struct.pack("!i", 0)), (b"S", b""))

    def ask(self, sql, params=None, binary=False, *, stdin=None):
        """Sends a text, or one statement with parameters, and gives its answers."""
        if params is None:
            self.send(sql)
            self.stdin = stdin
        else:
            self.send_bound(sql, params, binary)
        return self.answers()

    def rows(self, sql):
        """The rows of the last statement in the text, which has to succeed."""
        answers = self.ask(sql)
        for answer in answers:
            if answer.error:
                raise RuntimeError(f"{answer.error['C']} {answer.error['M']}: {sql}")
        return answers[-1].rows

    # ---- Listening

    def answered(self, seconds=0.0):
        """Whether the whole answer is here, after waiting at most this long for it."""
        until = time.monotonic() + seconds
        while not self.done:
            left = max(0, until - time.monotonic())
            if not select.select([self.socket], [], [], left)[0]:
                return False
            self._read()
        return True

    def answers(self, seconds=60):
        if not self.answered(seconds):
            raise Lost(f"no answer after {seconds} s")
        return self.found

    def take_notifications(self, count, seconds=5):
        """Read notifications even when there is no query in progress."""
        until = time.monotonic() + seconds
        while len(self.notifications) < count:
            if not select.select([self.socket], [], [], max(0, until - time.monotonic()))[0]:
                break
            self._read()
        found, self.notifications = self.notifications, []
        return found

    def farewell(self):
        """The error with which the server ends this session, which it says without being asked"""
        self._expect()
        try:
            self.answers()
        except Lost as lost:
            return lost.error or {"M": str(lost)}

    def _expect(self):
        self.copy_format = None
        self.stdin, self.stdout = None, bytearray()
        self.found, self.notices, self.done, self.open = [], [], False, None

    def _send(self, *messages):
        self.socket.sendall(b"".join(kind + struct.pack("!i", len(body) + 4) + body for kind, body in messages))

    def _read(self):
        data = self.socket.recv(1 << 16)
        if not data:
            error = self.found[-1].error if self.found else None
            raise Lost(error["M"] if error else "the server closed the connection", error)
        self.unread += data
        at = 0
        while len(self.unread) - at >= 5:
            size = struct.unpack_from("!i", self.unread, at + 1)[0]
            if len(self.unread) - at < size + 1:
                break
            self._message(self.unread[at:at + 1], self.unread[at + 5:at + 1 + size])
            at += size + 1
        self.unread = self.unread[at:]

    def _message(self, kind, body):
        if kind in (b"G", b"H"):
            self.copy_format = body
        if kind == b"G":
            if self.stdin is None:
                self._send((b"f", b"missing COPY input\0"))
            else:
                data = self.stdin.encode() if isinstance(self.stdin, str) else self.stdin
                self._send((b"d", data), (b"c", b""))
        elif kind == b"d":
            self.stdout.extend(body)
        elif kind == b"T":
            self.open = Answer(columns=_columns(body))
            self.binary = body[-2:] == b"\0\1"
        elif kind == b"D":
            self.open.rows.append(_row(body, self.binary))
        elif kind in b"CI":
            answer = self.open or Answer()
            answer.tag = body[:-1].decode()
            self.found.append(answer)
            self.open = None
        elif kind == b"E":
            self.found.append(Answer(error=_fields(body)))
            self.open = None
        elif kind == b"N":
            self.notices.append(_fields(body))
        elif kind == b"S":
            name, value = body[:-1].decode().split("\0")
            self.settings[name] = value
        elif kind == b"A":
            channel, payload = body[4:-1].decode().split("\0")
            self.notifications.append((struct.unpack_from("!i", body)[0], channel, payload))
        elif kind == b"K":
            self.process = struct.unpack_from("!i", body)[0]
        elif kind == b"R" and body[:4] != b"\0\0\0\0":
            raise Lost("the server wants a password")
        elif kind == b"Z":
            self.status = body.decode()
            self.done = True


def _columns(body):
    columns, at = [], 2
    for _ in range(struct.unpack_from("!h", body)[0]):
        end = body.index(b"\0", at)
        table, _, kind = struct.unpack_from("!ihi", body, end + 1)
        columns.append((body[at:end].decode(), kind, table != 0))
        at = end + 19
    return columns


def _row(body, binary):
    row, at = [], 2
    for _ in range(struct.unpack_from("!h", body)[0]):
        size = struct.unpack_from("!i", body, at)[0]
        value = None if size < 0 else body[at + 4:at + 4 + size]
        row.append(value if binary or value is None else value.decode())
        at += 4 + max(size, 0)
    return tuple(row)


def _fields(body):
    return {part[:1].decode(): part[1:].decode() for part in body.split(b"\0") if part}
