# Chapter 06: The Event Loop and Timeouts

The C server keeps an array of 4,096 connection pointers, indexed by descriptor, and a doubly linked list of the same connections for the timeout sweep. The Rust server keeps one `HashMap` from descriptor to `Connection`. The map owns the connections: removing one drops it, and dropping it closes its socket and its file.

All decisions about a connection's future go through one method:

```rust
    /// Applies what `handle` decided.
    fn settle(&mut self, fd: RawFd, next: Next) {
        let close = match next {
            Next::Wait(events) => self.epoll.modify(fd, events, fd as u64).is_err(),
            Next::Close => true,
        };
        if close {
            let _ = self.epoll.delete(fd);
            self.connections.remove(&fd);
```

## Timeouts

Once a second the loop sweeps every connection. A request head that has been arriving for longer than the timeout gets 408; a connection with no traffic for that long is closed. Times are `Instant`s, a monotonic clock that does not jump when the system time is set, where the C version uses `time(NULL)`:

```rust
    fn sweep_timeouts(&mut self) {
        let limit = self.config.timeout;
        let fds: Vec<RawFd> = self.connections.keys().copied().collect();
        for fd in fds {
            let conn = self.connections.get_mut(&fd).expect("listed above");
            if conn.slow_request(limit) {
                let next = conn.answer_timeout(&self.config.root);
                self.settle(fd, next);
            } else if conn.last_active.elapsed() >= limit {
                self.settle(fd, Next::Close);
            }
        }
    }
```

The sweep collects the descriptors first: a map cannot be changed while it is being iterated, and closing a connection removes it. In C, the same problem is solved by saving `c->next` before `conn_close` frees `c`; forgetting to would read freed memory, where Rust refuses to compile.
