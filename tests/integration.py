"""Integration tests for http_server, over raw sockets.

Raw sockets rather than an HTTP library, so the tests can send exactly the
bytes they want: malformed requests, pipelined requests, requests split
into single bytes, and requests that never finish.

Usage: python3 tests/integration.py PORT ROOT
"""
import hashlib
import os
import socket
import sys
import threading
import time

PORT = int(sys.argv[1])
ROOT = sys.argv[2]
failures = []


def connect(timeout=10.0):
    sock = socket.create_connection(("127.0.0.1", PORT), timeout=timeout)
    return sock


class Response:
    def __init__(self, status, headers, body):
        self.status = status
        self.headers = headers
        self.body = body


def read_response(sock, buf, head_request=False):
    """Reads one response from sock. buf is a bytearray of unread bytes."""
    while b"\r\n\r\n" not in buf:
        chunk = sock.recv(65536)
        if not chunk:
            raise ConnectionError("connection closed before the response head")
        buf += chunk
    head, _, rest = bytes(buf).partition(b"\r\n\r\n")
    del buf[: len(head) + 4]
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split(" ")[1])
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        headers[name.strip().lower()] = value.strip()
    length = 0 if head_request else int(headers.get("content-length", "0"))
    while len(buf) < length:
        chunk = sock.recv(1 << 20)
        if not chunk:
            raise ConnectionError("connection closed in the middle of the body")
        buf += chunk
    body = bytes(buf[:length])
    del buf[:length]
    return Response(status, headers, body)


def request(raw, head_request=False):
    """Sends raw bytes on a new connection and returns the first response."""
    with connect() as sock:
        sock.sendall(raw)
        return read_response(sock, bytearray(), head_request)


def closed_by_server(sock, buf):
    """True if the server closes the connection (EOF) within the timeout."""
    sock.settimeout(5)
    try:
        while True:
            chunk = sock.recv(4096)
            if not chunk:
                return True
            buf += chunk
    except (socket.timeout, ConnectionResetError):
        return False


def check(name, condition, detail=""):
    print(("ok:   " if condition else "FAIL: ") + name + ("" if condition else f"  ({detail})"))
    if not condition:
        failures.append(name)


def get(path, extra=""):
    return f"GET {path} HTTP/1.1\r\nHost: test\r\n{extra}\r\n".encode()


def test_static_files():
    r = request(get("/hello.txt"))
    check("GET a file", r.status == 200 and r.body == b"hello\n", r.status)
    check("Content-Type from the extension", r.headers.get("content-type", "").startswith("text/plain"))
    check("Content-Length matches the file", r.headers.get("content-length") == "6")
    check("Date header present", "GMT" in r.headers.get("date", ""))

    r = request(f"HEAD /hello.txt HTTP/1.1\r\nHost: test\r\n\r\n".encode(), head_request=True)
    check("HEAD sends headers only", r.status == 200 and r.body == b"" and r.headers.get("content-length") == "6")

    r = request(get("/"))
    check("/ serves index.html", r.status == 200 and r.body == b"<h1>home</h1>\n", r.status)
    r = request(get("/docs/"))
    check("a directory serves its index.html", r.status == 200 and r.body == b"<h1>docs</h1>\n", r.status)
    r = request(get("/docs?x=1"))
    check("a directory without / redirects", r.status == 301 and r.headers.get("location") == "/docs/?x=1",
          (r.status, r.headers.get("location")))
    r = request(get("/a%20b.txt"))
    check("percent-escapes are decoded", r.status == 200 and r.body == b"spaced\n", r.status)
    r = request(get("/missing.html"))
    check("missing file is 404", r.status == 404 and r.body.startswith(b"404"), r.status)


def test_path_safety():
    for path in ["/../etc/passwd", "/docs/../../etc/passwd", "/%2e%2e/etc/passwd"]:
        r = request(get(path))
        check(f"{path} is refused with 403", r.status == 403, r.status)
    r = request(get("/escape.txt"))
    check("a symbolic link out of the root is refused", r.status == 403 and b"secret" not in r.body, r.status)
    r = request(get("/a%2f..%2fhello.txt"))
    check("an encoded slash is a bad request", r.status == 400, r.status)


def test_methods_and_errors():
    r = request(b"POST /hello.txt HTTP/1.1\r\nHost: test\r\nContent-Length: 0\r\n\r\n")
    check("POST is 405 with Allow", r.status == 405 and r.headers.get("allow") == "GET, HEAD", r.status)
    r = request(b"BREW /pot HTTP/1.1\r\nHost: test\r\n\r\n")
    check("an unknown method is 501", r.status == 501, r.status)
    r = request(b"GET /hello.txt HTTP/1.1\r\n\r\n")
    check("HTTP/1.1 without Host is 400", r.status == 400, r.status)
    r = request(b"GET /hello.txt HTTP/3.0\r\nHost: test\r\n\r\n")
    check("an unsupported version is 505", r.status == 505, r.status)
    r = request(b"GET /" + b"a" * 3000 + b" HTTP/1.1\r\nHost: test\r\n\r\n")
    check("a 3000-byte target is 414", r.status == 414, r.status)
    r = request(b"GET / HTTP/1.1\r\nHost: test\r\nX-Big: " + b"b" * 9000 + b"\r\n\r\n")
    check("9000 bytes of headers is 431", r.status == 431, r.status)

    with connect() as sock:
        sock.sendall(b"GET / HTTP/1.1\r\nHost : test\r\n\r\n")
        buf = bytearray()
        r = read_response(sock, buf)
        check("a malformed header is 400", r.status == 400, r.status)
        check("the server closes after a bad request", closed_by_server(sock, buf))


def test_keep_alive_and_pipelining():
    with connect() as sock:
        buf = bytearray()
        sock.sendall(get("/hello.txt"))
        first = read_response(sock, buf)
        sock.sendall(get("/docs/"))
        second = read_response(sock, buf)
        check("two requests on one connection", first.status == 200 and second.status == 200
              and second.body == b"<h1>docs</h1>\n")

    with connect() as sock:
        buf = bytearray()
        sock.sendall(get("/hello.txt") + get("/missing") + get("/"))
        statuses = [read_response(sock, buf).status for _ in range(3)]
        check("pipelined requests are answered in order", statuses == [200, 404, 200], statuses)

    with connect() as sock:
        buf = bytearray()
        sock.sendall(b"GET /hello.txt HTTP/1.1\r\nHost: test\r\nContent-Length: 5\r\n\r\nhello" + get("/"))
        a = read_response(sock, buf)
        b = read_response(sock, buf)
        check("a request body is skipped, not read as the next request",
              a.status == 200 and b.status == 200 and b.body == b"<h1>home</h1>\n", (a.status, b.status))

    with connect() as sock:
        buf = bytearray()
        sock.sendall(get("/hello.txt", "Connection: close\r\n"))
        r = read_response(sock, buf)
        check("Connection: close is honoured", r.headers.get("connection") == "close" and closed_by_server(sock, buf))

    with connect() as sock:
        buf = bytearray()
        sock.sendall(b"GET /hello.txt HTTP/1.0\r\n\r\n")
        r = read_response(sock, buf)
        check("HTTP/1.0 closes by default", r.status == 200 and closed_by_server(sock, buf))

    with connect() as sock:
        raw = get("/hello.txt")
        for i in range(len(raw)):
            sock.sendall(raw[i : i + 1])
            time.sleep(0.002)
        r = read_response(sock, bytearray())
        check("a request sent one byte at a time", r.status == 200 and r.body == b"hello\n")


def test_large_file():
    with open(os.path.join(ROOT, "big.bin"), "rb") as f:
        expected = hashlib.sha256(f.read()).hexdigest()

    r = request(get("/big.bin"))
    check("a 5 MiB file arrives intact (sendfile)", r.status == 200 and hashlib.sha256(r.body).hexdigest() == expected)

    # A slow reader forces partial sendfile() calls and EPOLLOUT waits: the
    # server fills the socket buffers, then must wait until we drain them.
    # (Shrinking SO_RCVBUF below the loopback segment size would instead make
    # TCP stall on its persist timer, which the idle timeout rightly ends.)
    with connect(timeout=20) as sock:
        sock.sendall(get("/big.bin"))
        time.sleep(1.0)
        buf = bytearray()
        while len(buf) < 2 * 1024 * 1024:
            chunk = sock.recv(16384)
            if not chunk:
                break
            buf += chunk
            time.sleep(0.001)
        r = read_response(sock, buf)
        check("a slow reader gets the whole file", hashlib.sha256(r.body).hexdigest() == expected)

    results = []

    def fetch():
        try:
            resp = request(get("/big.bin"))
            results.append(resp.status == 200 and hashlib.sha256(resp.body).hexdigest() == expected)
        except Exception as exc:  # noqa: BLE001 - report any failure as a failed fetch
            results.append(False)
            print("    fetch error:", exc)

    threads = [threading.Thread(target=fetch) for _ in range(20)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    check("20 concurrent downloads are all intact", results.count(True) == 20, results.count(True))


def test_timeouts():
    # The test server runs with -t 2.
    with connect() as sock:
        sock.sendall(b"GET /hello.txt HTTP/1.1\r\nHost: test\r\n")  # never finished
        buf = bytearray()
        sock.settimeout(8)
        r = read_response(sock, buf)
        check("an unfinished request gets 408", r.status == 408, r.status)
        check("and the connection is closed", closed_by_server(sock, buf))

    with connect() as sock:
        start = time.time()
        closed = closed_by_server(sock, bytearray())
        check("an idle connection is closed", closed and time.time() - start < 6, time.time() - start)


def main():
    for test in [test_static_files, test_path_safety, test_methods_and_errors,
                 test_keep_alive_and_pipelining, test_large_file, test_timeouts]:
        try:
            test()
        except Exception as exc:  # noqa: BLE001 - a crash in one test should not hide the rest
            check(test.__name__, False, repr(exc))
    if failures:
        print(f"{len(failures)} integration check(s) failed.")
        sys.exit(1)
    print("All integration checks passed.")


if __name__ == "__main__":
    main()
