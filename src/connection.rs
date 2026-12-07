//! One client connection: the state machine that reads requests, answers
//! them, and decides when the connection is over.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::time::{Instant, SystemTime};

use crate::parser::{self, Method, Parse, MAX_HEAD_BYTES};
use crate::path;
use crate::response::{format_head, http_date, mime_type, reason_phrase};
use crate::sys::{self, EPOLLET, EPOLLIN, EPOLLOUT};

/// Room for a full request head plus the start of the next pipelined one.
pub const IN_BUF_SIZE: usize = MAX_HEAD_BYTES + 4096;
const SENDFILE_CHUNK: usize = 1 << 20;

/// What the server should do with the connection after handling an event.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Keep it, and wait for these epoll events.
    Wait(u32),
    /// Close it.
    Close,
}

pub struct Connection {
    stream: TcpStream,
    /// Bytes received and not yet used: `input[..in_len]`.
    input: Box<[u8; IN_BUF_SIZE]>,
    in_len: usize,
    /// The response head, `out[out_pos..]` still to send.
    out: Vec<u8>,
    out_pos: usize,
    /// The body file, and how far into it we are.
    file: Option<File>,
    file_offset: u64,
    file_remaining: u64,
    /// Request body bytes still to be read and dropped.
    discard: usize,
    /// A response is queued or being written.
    responding: bool,
    /// Keep the connection after this response.
    keep_alive: bool,
    /// Response sent, write side shut, draining input.
    closing: bool,
    /// The client sent EOF.
    peer_closed: bool,
    /// The last time any byte moved.
    pub last_active: Instant,
    /// When the current partial request began.
    request_started: Option<Instant>,
}

/// The parts of a parsed request that outlive the input buffer: the
/// request itself borrows from it, and the buffer changes before the
/// response is sent.
struct RequestSummary {
    method: Method,
    method_name: String,
    target: Vec<u8>,
    keep_alive: bool,
    head_length: usize,
    content_length: usize,
}

impl Connection {
    pub fn new(stream: TcpStream) -> Connection {
        Connection {
            stream,
            input: Box::new([0; IN_BUF_SIZE]),
            in_len: 0,
            out: Vec::new(),
            out_pos: 0,
            file: None,
            file_offset: 0,
            file_remaining: 0,
            discard: 0,
            responding: false,
            keep_alive: false,
            closing: false,
            peer_closed: false,
            last_active: Instant::now(),
            request_started: None,
        }
    }

    /// Edge-triggered: re-arming the descriptor also reports data that is
    /// already waiting, so nothing is missed after we stopped reading.
    fn interest(&self) -> u32 {
        EPOLLIN | EPOLLET | if self.responding { EPOLLOUT } else { 0 }
    }

    /// Reads until the socket would block, the buffer is full, or EOF.
    fn read_input(&mut self) -> std::io::Result<()> {
        while self.in_len < IN_BUF_SIZE {
            match self.stream.read(&mut self.input[self.in_len..]) {
                Ok(0) => {
                    self.peer_closed = true;
                    break;
                }
                Ok(n) => {
                    self.in_len += n;
                    self.last_active = Instant::now();
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn consume(&mut self, n: usize) {
        self.input.copy_within(n..self.in_len, 0);
        self.in_len -= n;
    }

    /// Sends the queued head, then the file body with sendfile. Returns
    /// Ok(true) when the whole response is out, Ok(false) if the socket is
    /// full.
    fn flush(&mut self) -> std::io::Result<bool> {
        while self.out_pos < self.out.len() {
            match self.stream.write(&self.out[self.out_pos..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.out_pos += n;
                    self.last_active = Instant::now();
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        }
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
        Ok(true)
    }

    /// Queues a short text/plain response for a status code.
    fn queue_error(&mut self, status: u16, keep_alive: bool, with_body: bool, extra: &str) {
        let body = format!("{status} {}\n", reason_phrase(status));
        let date = http_date(SystemTime::now());
        self.out = format_head(
            status,
            "text/plain; charset=utf-8",
            body.len() as u64,
            keep_alive,
            extra,
            &date,
        );
        if with_body {
            self.out.extend_from_slice(body.as_bytes());
        }
        self.out_pos = 0;
        self.keep_alive = keep_alive;
        self.responding = true;
    }

    fn queue_response(&mut self, root: &Path, req: &RequestSummary) {
        let head_only = req.method == Method::Head;
        let status = match req.method {
            Method::Unknown => {
                self.queue_error(501, req.keep_alive, true, "");
                501
            }
            Method::Other => {
                self.queue_error(405, req.keep_alive, true, "Allow: GET, HEAD\r\n");
                405
            }
            Method::Get | Method::Head => self.queue_file(root, req, head_only),
        };
        log_request(req, status);
    }

    fn queue_file(&mut self, root: &Path, req: &RequestSummary, head_only: bool) -> u16 {
        let opened = path::target_to_path(&req.target).and_then(|p| path::open_file(root, &p.rel, p.trailing_slash));
        match opened {
            Err(301) => {
                // Redirect "/docs" to "/docs/", keeping any query string.
                let path_len = req.target.iter().position(|&c| c == b'?').unwrap_or(req.target.len());
                let (path, query) = req.target.split_at(path_len);
                let location = format!(
                    "Location: {}/{}\r\n",
                    String::from_utf8_lossy(path),
                    String::from_utf8_lossy(query)
                );
                self.queue_error(301, req.keep_alive, !head_only, &location);
                301
            }
            Err(status) => {
                self.queue_error(status, req.keep_alive, !head_only, "");
                status
            }
            Ok(file) => {
                let date = http_date(SystemTime::now());
                self.out = format_head(200, mime_type(&file.path), file.size, req.keep_alive, "", &date);
                self.out_pos = 0;
                self.keep_alive = req.keep_alive;
                self.responding = true;
                if !head_only {
                    self.file_offset = 0;
                    self.file_remaining = file.size;
                    self.file = Some(file.file);
                }
                200
            }
        }
    }

    /// Moves the connection forward as far as it can go without blocking:
    /// finish the current response, then read, drop any request body, and
    /// parse and answer the next request (possibly one already buffered:
    /// pipelining).
    pub fn handle(&mut self, root: &Path) -> Next {
        loop {
            if self.responding {
                match self.flush() {
                    Err(_) => return Next::Close,
                    Ok(false) => break, // wait for EPOLLOUT
                    Ok(true) => {}
                }
                self.responding = false;
                if !self.keep_alive {
                    // Lingering close: stop sending, but keep reading until
                    // the client closes. Closing with unread input would make
                    // the kernel send a reset, which can destroy the response
                    // we just sent before the client has read it.
                    let _ = self.stream.shutdown(Shutdown::Write);
                    self.closing = true;
                }
            }

            if !self.peer_closed && self.read_input().is_err() {
                return Next::Close;
            }

            if self.closing {
                self.in_len = 0; // drop whatever the client still sends
                if self.peer_closed {
                    return Next::Close;
                }
                break;
            }

            if self.discard > 0 {
                let n = self.discard.min(self.in_len);
                self.consume(n);
                self.discard -= n;
                if self.discard > 0 {
                    if self.peer_closed {
                        return Next::Close;
                    }
                    if self.in_len == 0 {
                        break;
                    }
                    continue;
                }
            }

            if self.in_len == 0 {
                self.request_started = None;
                if self.peer_closed {
                    return Next::Close;
                }
                break;
            }

            let summary = match parser::parse_request(&self.input[..self.in_len]) {
                Parse::Incomplete => {
                    self.request_started.get_or_insert_with(Instant::now);
                    if self.peer_closed {
                        return Next::Close; // the client gave up mid-request
                    }
                    break;
                }
                Parse::Error(status) => {
                    // Framing is lost after a bad request: answer and close.
                    println!("- - {status}");
                    self.request_started = None;
                    self.queue_error(status, false, true, "");
                    self.in_len = 0;
                    continue;
                }
                Parse::Request(req) => RequestSummary {
                    method: req.method,
                    method_name: String::from_utf8_lossy(req.method_name).into_owned(),
                    target: req.target.to_vec(),
                    keep_alive: req.keep_alive,
                    head_length: req.head_length,
                    content_length: req.content_length,
                },
            };
            self.request_started = None;
            self.queue_response(root, &summary);
            self.consume(summary.head_length);
            self.discard = summary.content_length;
        }
        Next::Wait(self.interest())
    }

    /// For the timeout sweep: a request head has been arriving for longer
    /// than `limit`. Answers it with 408 and closes after.
    pub fn slow_request(&self, limit: std::time::Duration) -> bool {
        !self.responding && !self.closing && self.request_started.is_some_and(|t| t.elapsed() >= limit)
    }

    pub fn answer_timeout(&mut self, root: &Path) -> Next {
        println!("- - 408");
        self.queue_error(408, false, true, "");
        self.in_len = 0;
        self.handle(root)
    }
}

fn log_request(req: &RequestSummary, status: u16) {
    println!(
        "{} {} {}",
        req.method_name,
        String::from_utf8_lossy(&req.target),
        status
    );
}
