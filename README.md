# HTTP/1.1 Server in Rust

The static file server of [http-server-c](https://github.com/implement-from-scratch/http-server-c), ported to Rust with no crates: one thread, edge-triggered `epoll` and `sendfile` declared with `extern "C"`, a parser whose request borrows the input buffer, and paths that cannot leave the document root. It passes http-server-c's integration tests unchanged. It is an educational implementation, not meant for production use.

```text
$ ./http_server -p 8080 -r ./site
Serving /home/me/site on port 8080
GET / 200
GET /docs 301
GET /../etc/passwd 403
```

## Architecture Overview

```text
+-----------+    +-------------+    +----------------------------------+
| main.rs   | -> | server.rs   | -> | connection.rs                    |
| options,  |    | epoll loop, |    | read, parse, respond, sendfile,  |
| signals   |    | timeouts    |    | lingering close                  |
+-----------+    +-------------+    +----------------------------------+
                        |              |            |             |
                        v              v            v             v
                 +-----------+  +-----------+ +-----------+ +-------------+
                 | sys.rs    |  | parser.rs | | path.rs   | | response.rs |
                 +-----------+  +-----------+ +-----------+ +-------------+
```

- **`src/parser.rs`**: one request head from a byte buffer: `Incomplete`, a `Request<'a>` borrowing the buffer, or an error status (400, 413, 414, 431, 501, 505).
- **`src/path.rs`**: target to clean path (escapes, `.` and `..`, refusing to climb above the root), then `canonicalize` and a component-wise containment check, so symbolic links cannot escape.
- **`src/response.rs`**: status lines and headers, MIME types, and the `Date` header computed from seconds since 1970.
- **`src/connection.rs`**: the per-connection state machine: keep-alive, pipelining, skipping request bodies, `sendfile`, lingering close.
- **`src/server.rs`**, **`src/sys.rs`**, **`src/main.rs`**: the epoll loop and timeout sweep, the system calls, and the command line.

## Memory Layout

```text
HashMap<RawFd, Connection>   (the map owns every connection)
   5 -> Connection
        +---------------------------------------------------------+
        | stream: TcpStream            closed when dropped        |
        | input: Box<[u8; 12288]>      [ request | next | free ]  |
        |         in_len -------------------------------^         |
        | out: Vec<u8>, out_pos        the response head          |
        | file: Option<File>           the body; closed when None |
        | file_offset, file_remaining  where sendfile resumes     |
        | discard                      request body bytes to skip |
        | responding, keep_alive, closing, peer_closed            |
        | last_active: Instant, request_started: Option<Instant>  |
        +---------------------------------------------------------+

Request<'a> (while parsing; borrows input)
   method, method_name: &'a [u8], target: &'a [u8], headers: Vec<Header<'a>>,
   head_length, content_length, keep_alive
```

The input buffer is fixed, so a connection's memory does not grow with what a client sends. File bodies go from the page cache to the socket with `sendfile` and never pass through the process.

## How it Works

1. **Accept**: new connections are made non-blocking, registered with `epoll` (edge-triggered), and handled at once in case data came with them.
2. **Read** until the socket would block, into the fixed input buffer.
3. **Parse**: incomplete (wait), an error (answer and close), or a request, whose few needed fields are copied out before the buffer changes.
4. **Resolve** the target to a file inside the root; directories serve `index.html` or redirect to add the slash.
5. **Respond**: the head from `out`, then the file with `sendfile`, resuming on `EPOLLOUT`.
6. **Next**: drop the request's bytes and parse again (pipelining), or shut the write side and drain (lingering close).
7. **Timeouts**: once a second, idle connections close and unfinished requests get 408.

## Building and Testing

Linux. Requires a Rust toolchain (stable) and, for the integration tests, Python 3.

```bash
make build              # ./http_server (release)
./http_server -p 8080 -r .
make test               # unit tests (cargo test)
make integration-test   # http-server-c's integration tests against ./http_server
make check              # fmt-check, clippy -D warnings, docs-check, unit and integration tests
make docker-check       # check inside the Dockerfile's image
```

## Documentation

The guide in [docs/](docs/README.md) covers what changes from C to Rust:

1. [From C to Rust](docs/01_from_c_to_rust.md)
2. [Parsing with Borrowed Slices](docs/02_parsing_with_borrowed_slices.md)
3. [Paths and the Root](docs/03_paths_and_the_root.md)
4. [Dates Without a Library](docs/04_dates_without_a_library.md)
5. [sendfile and the Connection](docs/05_sendfile_and_the_connection.md)
6. [The Event Loop and Timeouts](docs/06_the_event_loop_and_timeouts.md)
7. [Testing](docs/07_testing.md)

## Limitations

As in http-server-c: `GET` and `HEAD` only, no request bodies beyond skipping them (no chunked encoding), no `Range` or conditional requests, no TLS, no directory listings. Linux only (`epoll`, `sendfile`).

## License

MIT. See [LICENSE](LICENSE).
