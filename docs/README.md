# http-server-rust Documentation

This guide ports the static file server from [http-server-c](https://github.com/implement-from-scratch/http-server-c) to Rust, with no dependencies. Read the C guide's chapters on HTTP first; these chapters cover what Rust changes.

## Part 1: The Pieces

1. [From C to Rust](./01_from_c_to_rust.md): what maps to what, no crates, and the same tests.
2. [Parsing with Borrowed Slices](./02_parsing_with_borrowed_slices.md): a request that borrows the buffer, and why the compiler then guards it (`src/parser.rs`).
3. [Paths and the Root](./03_paths_and_the_root.md): paths as bytes, `canonicalize`, and component-wise containment (`src/path.rs`).
4. [Dates Without a Library](./04_dates_without_a_library.md): the `Date` header from seconds since 1970 (`src/response.rs`).

## Part 2: The Server

5. [sendfile and the Connection](./05_sendfile_and_the_connection.md): `sendfile` through FFI, files that close themselves, and returning what to do next (`src/sys.rs`, `src/connection.rs`).
6. [The Event Loop and Timeouts](./06_the_event_loop_and_timeouts.md): a map that owns every connection, and monotonic time (`src/server.rs`).

## Part 3: Proving It Works

7. [Testing](./07_testing.md): ported unit tests, and the C version's integration tests run unchanged (`tests/`).
