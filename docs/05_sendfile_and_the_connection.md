# Chapter 05: sendfile and the Connection

## sendfile through FFI

The standard library has no `sendfile`, so it is declared like `epoll` in tcp-server-rust, and wrapped so that callers get an `io::Result`:

```rust
/// Copies up to `count` bytes of the file `file`, starting at `*offset`, to
/// the socket `out`, without passing them through this process: the kernel
/// moves them from the page cache to the socket. Advances `*offset` by the
/// number of bytes sent, which it returns.
pub fn send_file(out: RawFd, file: RawFd, offset: &mut u64, count: usize) -> io::Result<usize> {
    // off_t is 64 bits on 64-bit Linux.
    let mut off = *offset as i64;
    // SAFETY: `off` is a valid, live i64 for the whole call; the kernel only
    // reads and writes it.
    let n = unsafe { sendfile(out, file, &mut off, count) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    *offset = off as u64;
    Ok(n as usize)
}
```

## Owning the body file

In C, a connection holds a file descriptor `file_fd`, and every path that ends a response or a connection must close it: after the last chunk, after a `HEAD` request, on an error, in `conn_close`. In Rust, the connection holds an `Option<File>`. Setting it to `None`, or dropping the connection, closes the file; there is no path on which it stays open:

```rust
        if let Some(file) = &self.file {
            while self.file_remaining > 0 {
                let chunk = self.file_remaining.min(SENDFILE_CHUNK as u64) as usize;
                // sendfile advances file_offset itself, so a partial send
                // resumes at the right byte next time.
                match sys::send_file(self.stream.as_raw_fd(), file.as_raw_fd(), &mut self.file_offset, chunk) {
                    // The file got shorter after we sent its length.
                    Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                    Ok(n) => {
                        self.file_remaining -= n as u64;
                        self.last_active = Instant::now();
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(false),
                    Err(e) => return Err(e),
                }
            }
        }
        self.file = None; // dropping the File closes it
```

A `HEAD` request opens the file to learn its size and simply never stores it, so it closes at the end of `queue_file`.

## What happens next

`conn_handle` in C closes the connection itself when it is done with it, which means it needs the server and has to be careful not to touch the connection afterwards. The Rust `handle` returns what should happen instead, and the server acts on it:

```rust
pub enum Next {
    /// Keep it, and wait for these epoll events.
    Wait(u32),
    /// Close it.
    Close,
}
```

The rest of `handle` follows the C function line for line: flush the response, shut the write side for a lingering close, read, drop a request body, parse, and answer, looping while there is work that can be done without blocking.
