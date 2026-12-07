# Chapter 02: Parsing with Borrowed Slices

The C parser returns a struct of pointers into the input buffer, and its header warns: "the buffer must stay unchanged while the request is used." Nothing enforces that. In Rust, the warning becomes a type:

```rust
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
```

`'a` is the lifetime of the buffer. Every field that points into it is a slice `&'a [u8]`, and the compiler will not let the buffer be changed, moved, or freed while a `Request<'a>` still exists. The same parsing code, with the same zero copies, can no longer read a buffer that has been overwritten by the next `read`.

## The parser

The result is an enum with three outcomes, as in C, but the error status travels with the `Error` variant instead of in a separate field:

```rust
pub enum Parse<'a> {
    /// Need more bytes.
    Incomplete,
    /// A whole request head was parsed.
    Request(Request<'a>),
    /// Malformed or over a limit: the HTTP status to answer with.
    Error(u16),
}
```

The body of the parser uses `?` to return early with a status, the way the C version uses `return fail(req, 400)`:

```rust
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
```

Most of the C code's loops become iterator methods: `take_while(...).count()` to measure a token, `position` to find a byte, `windows(4)` to find the blank line. They also check their bounds, so a parser bug can produce a wrong answer but not a read past the buffer.

## A subtle difference, caught by reading the C

A first draft of the port trimmed header values with the standard `trim_ascii`. The C code trims only spaces and tabs, which is what HTTP calls optional whitespace. `trim_ascii` also removes form feeds, carriage returns, and newlines, so a value ending in a form feed would have been accepted by the Rust server and rejected (400) by the C one. Details like this are where ports go wrong, so the helper says exactly what it trims:

```rust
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
```

## Using a request after the buffer changes

The connection's handling loop parses a request, queues a response, and then removes the request's bytes from the buffer. In Rust, the last step cannot happen while the parsed request is alive. So the connection copies out the few fields it still needs, which are small, before the buffer changes:

```rust
                Parse::Request(req) => RequestSummary {
                    method: req.method,
                    method_name: String::from_utf8_lossy(req.method_name).into_owned(),
                    target: req.target.to_vec(),
                    keep_alive: req.keep_alive,
                    head_length: req.head_length,
                    content_length: req.content_length,
                },
```

The C version has the same order of operations, `queue_response` before `conn_consume`, and gets it right by care: if it removed the bytes first, `req.target` would point at the next request. Here, code that changed the buffer and then used the parsed request would not compile, because the request still borrows the buffer; copying the few fields out first is what lets the buffer change.
