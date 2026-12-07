//! The event loop: one thread, non-blocking sockets, edge-triggered epoll,
//! and a sweep for timeouts once a second.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Write};
use std::net::TcpListener;
use std::os::unix::io::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::time::Duration;

use crate::connection::{Connection, Next};
use crate::sys::{self, Epoll, EpollEvent, EPOLLERR, EPOLLET, EPOLLIN};

const MAX_EVENTS: usize = 128;
/// The listening socket's token. Client tokens are their descriptors,
/// which are never this large.
const LISTENER: u64 = u64::MAX;

pub struct Config {
    pub port: u16,
    /// Canonical: every served path is checked against it.
    pub root: PathBuf,
    pub timeout: Duration,
}

struct Server {
    config: Config,
    epoll: Epoll,
    /// Every open connection. Removing one drops it, which closes the socket.
    connections: HashMap<RawFd, Connection>,
}

impl Server {
    /// Applies what `handle` decided.
    fn settle(&mut self, fd: RawFd, next: Next) {
        let close = match next {
            Next::Wait(events) => self.epoll.modify(fd, events, fd as u64).is_err(),
            Next::Close => true,
        };
        if close {
            let _ = self.epoll.delete(fd);
            self.connections.remove(&fd);
        }
    }

    fn accept_all(&mut self, listener: &TcpListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_err() {
                        continue; // dropping `stream` closes it
                    }
                    let fd = stream.as_raw_fd();
                    if self.epoll.add(fd, EPOLLIN | EPOLLET, fd as u64).is_err() {
                        continue;
                    }
                    let mut conn = Connection::new(stream);
                    // Data may have arrived with the connection; edge-triggered
                    // epoll would not report it again.
                    let next = conn.handle(&self.config.root);
                    self.connections.insert(fd, conn);
                    self.settle(fd, next);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    eprintln!("accept: {e}");
                    return;
                }
            }
        }
    }

    fn handle_client(&mut self, fd: RawFd, flags: u32) {
        let Some(conn) = self.connections.get_mut(&fd) else {
            return;
        };
        let next = if flags & EPOLLERR != 0 {
            Next::Close
        } else {
            conn.handle(&self.config.root)
        };
        self.settle(fd, next);
    }

    /// Closes idle connections and answers slow request heads with 408.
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
}

/// Serves files until SIGINT or SIGTERM.
pub fn run(config: Config) -> io::Result<()> {
    // std sets SO_REUSEADDR on Unix, so a restart does not wait for old
    // connections in TIME_WAIT, and uses a backlog of 128.
    let listener = TcpListener::bind(("0.0.0.0", config.port))?;
    listener.set_nonblocking(true)?;
    let epoll = Epoll::new()?;
    epoll.add(listener.as_raw_fd(), EPOLLIN | EPOLLET, LISTENER)?;

    println!("Serving {} on port {}", config.root.display(), config.port);
    io::stdout().flush()?;

    let mut server = Server {
        config,
        epoll,
        connections: HashMap::new(),
    };
    let mut events = [EpollEvent::zeroed(); MAX_EVENTS];
    while sys::running() {
        // Wake at least once a second to enforce timeouts.
        let n = match server.epoll.wait(&mut events, 1000) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        for event in &events[..n] {
            // Copy the fields out: references into a packed struct are not allowed.
            let (token, flags) = (event.data, event.events);
            if token == LISTENER {
                server.accept_all(&listener);
            } else {
                server.handle_client(token as RawFd, flags);
            }
        }
        server.sweep_timeouts();
    }
    println!("Shutting down");
    Ok(())
}
