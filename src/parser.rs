//! Parses one HTTP/1.1 request head from a byte buffer. A pure function: no
//! sockets, no allocation beyond the list of headers. The request it
//! returns borrows from the buffer, so the buffer cannot change while the
//! request is in use; the borrow checker enforces what the C version could
//! only document.

/// Request line and headers: 431.
pub const MAX_HEAD_BYTES: usize = 8192;
/// Request target length: 414.
pub const MAX_TARGET: usize = 2048;
/// Number of header fields: 431.
pub const MAX_HEADERS: usize = 64;
/// Content-Length we will read and discard: 413.
pub const MAX_BODY: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    /// A standard method this server does not allow: 405.
    Other,
    /// Not a method we recognise: 501.
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Header<'a> {
    pub name: &'a [u8],
    pub value: &'a [u8],
}

#[derive(Debug)]
pub struct Request<'a> {
    pub method: Method,
    pub method_name: &'a [u8],
    pub target: &'a [u8],
    /// 0 for HTTP/1.0, 1 for HTTP/1.1.
    pub minor_version: u8,
    pub headers: Vec<Header<'a>>,
    /// Bytes consumed, including the blank line.
    pub head_length: usize,
    /// Body bytes that follow the head.
    pub content_length: usize,
    /// Whether the client wants the connection kept.
    pub keep_alive: bool,
}

impl Request<'_> {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&Header<'_>> {
        self.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name.as_bytes()))
    }
}

#[derive(Debug)]
pub enum Parse<'a> {
    /// Need more bytes.
    Incomplete,
    /// A whole request head was parsed.
    Request(Request<'a>),
    /// Malformed or over a limit: the HTTP status to answer with.
    Error(u16),
}

/// RFC 9110 token characters: allowed in methods and header names.
fn is_tchar(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)
}

/// Removes spaces and tabs ("optional whitespace") from both ends. Not
/// `trim_ascii`, which would also strip form feeds and other controls that
/// must make the request invalid.
fn trim_ows(s: &[u8]) -> &[u8] {
    let start = s.iter().take_while(|&&c| c == b' ' || c == b'\t').count();
    let end = s.len()
        - s[start..]
            .iter()
            .rev()
            .take_while(|&&c| c == b' ' || c == b'\t')
            .count();
    &s[start..end]
}

/// Visible characters, space, and tab are allowed in header values.
fn is_field_char(c: u8) -> bool {
    c == b'\t' || (c >= 0x20 && c != 0x7f)
}

/// The offset just past the first "\r\n\r\n" in buf.
fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn classify_method(name: &[u8]) -> Method {
    const OTHERS: [&[u8]; 7] = [b"POST", b"PUT", b"DELETE", b"CONNECT", b"OPTIONS", b"TRACE", b"PATCH"];
    match name {
        b"GET" => Method::Get,
        b"HEAD" => Method::Head,
        _ if OTHERS.contains(&name) => Method::Other,
        _ => Method::Unknown,
    }
}

/// The parts of a request line: method, target, minor version.
type RequestLine<'a> = (&'a [u8], &'a [u8], u8);

/// "GET /path HTTP/1.1": exactly one space between the three parts.
fn parse_request_line(line: &[u8]) -> Result<RequestLine<'_>, u16> {
    let method_len = line.iter().take_while(|&&c| is_tchar(c)).count();
    if method_len == 0 || line.get(method_len) != Some(&b' ') {
        return Err(400);
    }
    let rest = &line[method_len + 1..];
    let target_len = rest.iter().take_while(|&&c| c != b' ').count();
    let target = &rest[..target_len];
    if target.is_empty() || target_len == rest.len() || target.iter().any(|&c| c <= 0x20 || c == 0x7f) {
        return Err(400);
    }
    if target.len() > MAX_TARGET {
        return Err(414);
    }
    let version = &rest[target_len + 1..];
    if version.len() != 8
        || &version[..5] != b"HTTP/"
        || version[6] != b'.'
        || !version[5].is_ascii_digit()
        || !version[7].is_ascii_digit()
    {
        return Err(400);
    }
    if version[5] != b'1' {
        return Err(505); // HTTP/2 and later use a different framing
    }
    Ok((&line[..method_len], target, version[7] - b'0'))
}

/// "Name: value": no space before the colon, optional spaces around the value.
fn parse_header_line(line: &[u8]) -> Result<Header<'_>, u16> {
    if matches!(line.first(), Some(b' ') | Some(b'\t')) {
        return Err(400); // obsolete line folding is rejected (RFC 9112 5.2)
    }
    let colon = line.iter().position(|&c| c == b':').ok_or(400u16)?;
    let name = &line[..colon];
    if name.is_empty() || !name.iter().all(|&c| is_tchar(c)) {
        return Err(400);
    }
    let value = trim_ows(&line[colon + 1..]);
    if !value.iter().all(|&c| is_field_char(c)) {
        return Err(400);
    }
    Ok(Header { name, value })
}

/// Does a comma-separated header value contain the token (case-insensitive)?
fn has_token(value: &[u8], token: &str) -> bool {
    value
        .split(|&c| c == b',')
        .any(|part| trim_ows(part).eq_ignore_ascii_case(token.as_bytes()))
}

/// Header rules that depend on more than one line.
fn check_semantics(req: &mut Request<'_>) -> Result<(), u16> {
    let mut hosts = 0;
    let mut length: Option<usize> = None;
    for h in &req.headers {
        if h.name.eq_ignore_ascii_case(b"Host") {
            hosts += 1;
        } else if h.name.eq_ignore_ascii_case(b"Transfer-Encoding") {
            return Err(501); // chunked request bodies are not supported
        } else if h.name.eq_ignore_ascii_case(b"Content-Length") {
            if h.value.is_empty() {
                return Err(400);
            }
            let mut value: usize = 0;
            for &c in h.value {
                if !c.is_ascii_digit() {
                    return Err(400);
                }
                if value > MAX_BODY {
                    return Err(413);
                }
                value = value * 10 + usize::from(c - b'0');
            }
            // Two Content-Length headers that disagree make the framing ambiguous.
            if length.is_some_and(|l| l != value) {
                return Err(400);
            }
            length = Some(value);
        }
    }
    if hosts > 1 || (req.minor_version >= 1 && hosts == 0) {
        return Err(400); // HTTP/1.1 requires exactly one Host (RFC 9112 3.2)
    }
    let length = length.unwrap_or(0);
    if length > MAX_BODY {
        return Err(413);
    }
    req.content_length = length;
    let connection = req.header("Connection").map(|h| h.value);
    req.keep_alive = if req.minor_version >= 1 {
        !connection.is_some_and(|v| has_token(v, "close"))
    } else {
        connection.is_some_and(|v| has_token(v, "keep-alive"))
    };
    Ok(())
}

/// Parses one request head from the start of buf. Returns `Incomplete`
/// until the blank line that ends the head has arrived.
pub fn parse_request(buf: &[u8]) -> Parse<'_> {
    match parse(buf) {
        Ok(Some(req)) => Parse::Request(req),
        Ok(None) => Parse::Incomplete,
        Err(status) => Parse::Error(status),
    }
}

fn parse(buf: &[u8]) -> Result<Option<Request<'_>>, u16> {
    // A server should ignore empty lines before a request (RFC 9112 2.2).
    let mut skip = 0;
    while buf[skip..].starts_with(b"\r\n") {
        skip += 2;
    }
    let start = &buf[skip..];

    let Some(head) = find_head_end(start) else {
        // Give up early on a request line that can never fit.
        if !start.contains(&b'\n') && start.len() > MAX_TARGET + 32 {
            return Err(414);
        }
        if start.len() >= MAX_HEAD_BYTES {
            return Err(431);
        }
        return Ok(None);
    };
    if head > MAX_HEAD_BYTES {
        return Err(431);
    }

    // Every line must end in CRLF; a bare CR or LF is an error. The final
    // CRLF ends the empty line, so it is not part of any line.
    let lines = &start[..head - 2];
    let mut req: Option<Request<'_>> = None;
    let mut p = 0;
    while p < lines.len() {
        let cr = lines[p..]
            .iter()
            .position(|&c| c == b'\r')
            .map(|i| p + i)
            .ok_or(400u16)?;
        if start[cr + 1] != b'\n' {
            return Err(400);
        }
        let line = &lines[p..cr];
        if line.contains(&b'\n') {
            return Err(400);
        }
        match req.as_mut() {
            None => {
                let (method_name, target, minor_version) = parse_request_line(line)?;
                req = Some(Request {
                    method: classify_method(method_name),
                    method_name,
                    target,
                    minor_version,
                    headers: Vec::new(),
                    head_length: skip + head,
                    content_length: 0,
                    keep_alive: false,
                });
            }
            Some(r) => {
                if r.headers.len() == MAX_HEADERS {
                    return Err(431);
                }
                r.headers.push(parse_header_line(line)?);
            }
        }
        p = cr + 2;
    }
    let mut req = req.ok_or(400u16)?;
    check_semantics(&mut req)?;
    Ok(Some(req))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(text: &str) -> Request<'_> {
        match parse_request(text.as_bytes()) {
            Parse::Request(r) => r,
            other => panic!("{text:?}: {other:?}"),
        }
    }

    fn error_of(text: &str) -> u16 {
        match parse_request(text.as_bytes()) {
            Parse::Error(status) => status,
            other => panic!("{text:?}: {other:?}"),
        }
    }

    #[test]
    fn simple_get() {
        let text = "GET /index.html HTTP/1.1\r\nHost: example.com\r\nAccept: */*\r\n\r\n";
        let req = parse_ok(text);
        assert_eq!(req.method, Method::Get);
        assert_eq!(req.target, b"/index.html");
        assert_eq!(req.minor_version, 1);
        assert_eq!(req.headers.len(), 2);
        assert_eq!(req.head_length, text.len());
        assert!(req.keep_alive);
        assert_eq!(req.header("accept").unwrap().value, b"*/*");
    }

    #[test]
    fn incomplete_until_the_blank_line() {
        let text = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
        for i in 0..text.len() {
            assert!(matches!(parse_request(&text[..i]), Parse::Incomplete), "{i} bytes");
        }
        assert!(matches!(parse_request(text), Parse::Request(_)));
    }

    #[test]
    fn pipelined_requests() {
        let text = "GET /a HTTP/1.1\r\nHost: x\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n";
        let first = parse_ok(text);
        assert_eq!(first.target, b"/a");
        let second = parse_ok(&text[first.head_length..]);
        assert_eq!(second.target, b"/b");
    }

    #[test]
    fn value_whitespace_is_trimmed() {
        let req = parse_ok("GET / HTTP/1.1\r\nHost:   spaced.example \t\r\n\r\n");
        assert_eq!(req.header("Host").unwrap().value, b"spaced.example");
    }

    #[test]
    fn keep_alive_rules() {
        assert!(!parse_ok("GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").keep_alive);
        assert!(!parse_ok("GET / HTTP/1.1\r\nHost: x\r\nConnection: Upgrade, CLOSE\r\n\r\n").keep_alive);
        assert!(!parse_ok("GET / HTTP/1.0\r\n\r\n").keep_alive);
        assert!(parse_ok("GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n").keep_alive);
    }

    #[test]
    fn methods() {
        assert_eq!(parse_ok("HEAD / HTTP/1.1\r\nHost: x\r\n\r\n").method, Method::Head);
        assert_eq!(parse_ok("POST / HTTP/1.1\r\nHost: x\r\n\r\n").method, Method::Other);
        assert_eq!(parse_ok("BREW / HTTP/1.1\r\nHost: x\r\n\r\n").method, Method::Unknown);
    }

    #[test]
    fn body_length() {
        assert_eq!(
            parse_ok("GET / HTTP/1.1\r\nHost: x\r\nContent-Length: 12\r\n\r\n").content_length,
            12
        );
        assert_eq!(
            error_of("GET / HTTP/1.1\r\nHost: x\r\nContent-Length: 12a\r\n\r\n"),
            400
        );
        assert_eq!(
            error_of("GET / HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n"),
            400
        );
        assert_eq!(
            error_of("GET / HTTP/1.1\r\nHost: x\r\nContent-Length: 99999999999999999999999\r\n\r\n"),
            413
        );
        assert_eq!(
            error_of("GET / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n"),
            501
        );
    }

    #[test]
    fn malformed() {
        assert_eq!(error_of("GET / HTTP/1.1\r\n\r\n"), 400); // no Host in 1.1
        assert_eq!(error_of("GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n"), 400);
        assert_eq!(error_of("GET  / HTTP/1.1\r\nHost: x\r\n\r\n"), 400); // double space
        assert_eq!(error_of("GET / HTTP/1.1 \r\nHost: x\r\n\r\n"), 400); // trailing space
        assert_eq!(error_of("GET / HTTX/1.1\r\nHost: x\r\n\r\n"), 400);
        assert_eq!(error_of("GET / HTTP/2.0\r\nHost: x\r\n\r\n"), 505);
        assert_eq!(error_of("GET / HTTP/1.1\r\nHost : x\r\n\r\n"), 400); // space before colon
        assert_eq!(error_of("GET / HTTP/1.1\r\nHost: x\r\n folded\r\n\r\n"), 400); // obs-fold
        assert_eq!(error_of("GET / HTTP/1.1\r\nHost: x\nX: y\r\n\r\n"), 400); // bare LF
        assert_eq!(error_of("GET / HTTP/1.1\r\nHost: a\x01b\r\n\r\n"), 400); // control character
    }

    #[test]
    fn limits() {
        // A target longer than the limit, before the request is even complete.
        let long_target = format!("GET /{}", "a".repeat(MAX_TARGET + 100));
        assert_eq!(error_of(&long_target), 414);
        // Headers that never end.
        let endless = format!("GET / HTTP/1.1\r\nHost: x\r\nX-Big: {}", "b".repeat(MAX_HEAD_BYTES));
        assert_eq!(error_of(&endless), 431);
        // Too many header fields.
        let many = format!("GET / HTTP/1.1\r\nHost: x\r\n{}\r\n", "X: y\r\n".repeat(MAX_HEADERS));
        assert_eq!(error_of(&many), 431);
    }

    #[test]
    fn leading_empty_lines_are_skipped() {
        let text = "\r\n\r\nGET / HTTP/1.1\r\nHost: x\r\n\r\n";
        assert_eq!(parse_ok(text).head_length, text.len());
    }
}
