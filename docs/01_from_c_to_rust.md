# Chapter 01: From C to Rust

This guide ports the static file server from [http-server-c](https://github.com/implement-from-scratch/http-server-c) to Rust, the way [tcp-server-rust](https://github.com/implement-from-scratch/tcp-server-rust) ported the echo server it grew from. The design does not change: one thread, non-blocking sockets, edge-triggered `epoll`, a parser that works on a byte buffer, paths that cannot escape the document root, `sendfile` for the bodies, keep-alive, pipelining, and timeouts. What changes is how much the compiler checks.

Read the C guide first, or alongside: its chapters explain HTTP itself (the request format, the rules for paths, keep-alive and lingering close), and this one concentrates on what Rust does differently. The epoll and signal code comes from tcp-server-rust, whose chapters explain it.

## What maps to what

| C (http-server-c) | Rust (this repository) |
| :--- | :--- |
| `http_parser.c`: `http_request_t` with pointers into the buffer | `src/parser.rs`: `Request<'a>`, whose slices borrow the buffer |
| `http_path.c`: `realpath`, a string prefix check | `src/path.rs`: `fs::canonicalize`, `Path::starts_with` |
| `http_response.c`: `snprintf` into a fixed buffer, `gmtime_r`, `strftime` | `src/response.rs`: `format!`, and a date computed by hand |
| `server.c`: `connection_t`, `conn_handle` | `src/connection.rs`: `Connection`, `handle` returning what to do next |
| `server.c`: the epoll loop, a linked list for the timeout sweep | `src/server.rs`: a `HashMap` that owns every connection |
| `sendfile`, `epoll_*`, `sigaction` | `src/sys.rs`: declared with `extern "C"` |
| `close(fd)` and `close(file_fd)` on every exit path | `Drop`: sockets and files close when their owner goes away |

## No dependencies

As in tcp-server-rust, `Cargo.toml` has no dependencies. The standard library covers sockets, files, and paths; three system calls (`epoll`, `sendfile`, `signal`) are declared by hand, and the date in the `Date` header is computed by hand (chapter 4).

## The same tests

The strongest evidence that a port is faithful is that it passes the original's tests. `tests/integration.sh` and `tests/integration.py` are copied from http-server-c unchanged: they build a document root (with a 5 MiB file, a name that needs escaping, and a symbolic link that points outside), start the server, send it raw bytes, and check every answer. From this repository's CI:

```text
ok:   a symbolic link out of the root is refused
ok:   pipelined requests are answered in order
ok:   a request body is skipped, not read as the next request
ok:   a request sent one byte at a time
ok:   a 5 MiB file arrives intact (sendfile)
ok:   20 concurrent downloads are all intact
ok:   an unfinished request gets 408
...
All integration checks passed.
```

All 35 checks pass against the Rust binary. The unit tests are ported too, case for case, as `#[test]` functions next to the code they test.

## How the code is laid out

```text
+-----------+    +-------------+    +----------------------------------+
| main.rs   | -> | server.rs   | -> | connection.rs                    |
| options   |    | epoll loop, |    | read, parse, respond, sendfile,  |
| signals   |    | timeouts    |    | lingering close                  |
+-----------+    +-------------+    +----------------------------------+
                        |              |            |             |
                        v              v            v             v
                 +-----------+  +-----------+ +-----------+ +-------------+
                 | sys.rs    |  | parser.rs | | path.rs   | | response.rs |
                 | epoll,    |  | bytes to  | | target to | | heads, MIME,|
                 | sendfile  |  | Request   | | open file | | dates       |
                 +-----------+  +-----------+ +-----------+ +-------------+
```
