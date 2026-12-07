# Chapter 07: Testing

```bash
make test               # unit tests (cargo test)
make integration-test   # http-server-c's integration tests against ./http_server
make check              # fmt, clippy -D warnings, docs-check, both of the above
```

## Unit tests

The unit tests of http-server-c are ported case for case as `#[test]` functions inside the modules they test, so they can reach private helpers. 17 in all, from CI:

```text
test result: ok. 17 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

They cover the parser (a simple request, incomplete input at every length, pipelining, keep-alive rules, methods, body lengths, ten malformed requests, the three limits, empty leading lines), paths (normalization, rejections, and opening files in a real directory with symbolic links), and responses (reason phrases, MIME types, dates, and heads).

## The C version's integration tests

`tests/integration.sh` and `tests/integration.py` are byte for byte the ones in http-server-c. They speak raw bytes over sockets, so they can send what a polite client never would: malformed requests, requests one byte at a time, pipelined requests, request bodies to skip, and requests that never finish. They check status codes, headers, file contents (with SHA-256), redirects, refusals of paths that climb out of the root, and that the server closes connections when it should. Then they stop the server with SIGINT and require a clean exit.

Running another implementation's test suite is a cheap and strong check on a port: it found nothing to fix here, which says more about the port than any number of new tests written for it would, since those would share its assumptions.

## Where to go from here

The C guide's suggestions apply unchanged: `Range` requests, conditional requests with `If-Modified-Since`, directory listings, and gzip. A Rust-specific one: make `Connection` generic over the stream, as tcp-server-rust does, so that its state machine can be unit tested with a scripted fake socket instead of only through the real one.
