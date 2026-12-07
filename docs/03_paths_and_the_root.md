# Chapter 03: Paths and the Root

Every rule of the C version carries over: decode `%XX` escapes, reject a decoded NUL or `/`, drop `.` and empty segments, let `..` remove the previous segment and refuse it at the root, then resolve symbolic links and check that the result is still inside the document root. What changes is the types.

## Paths are bytes

A Linux file name is a sequence of bytes, not text: it does not have to be valid UTF-8. A target like `/caf%E9.txt` decodes to the byte 0xE9, which is not valid UTF-8 on its own. So the cleaned path is a `Vec<u8>`, and it becomes a `Path` through `OsStr::from_bytes`, which takes bytes as they are:

```rust
pub fn target_to_path(target: &[u8]) -> Result<CleanPath, u16> {
    // Only origin-form targets ("/path") are served.
    if target.first() != Some(&b'/') {
        return Err(400);
    }
    let end = target
        .iter()
        .position(|&c| c == b'?' || c == b'#')
        .unwrap_or(target.len());
    let target = &target[..end];

    // Decode %XX first, then split into segments. A decoded "/" would let
    // "%2e%2e%2f" act like "../", so it is rejected rather than split on.
    let mut decoded = Vec::with_capacity(target.len());
    let mut i = 0;
    while i < target.len() {
        let mut c = target[i];
        if c == b'%' {
            let (Some(&hi), Some(&lo)) = (target.get(i + 1), target.get(i + 2)) else {
                return Err(400); // "%" or "%4" at the end of the target
            };
            let (Some(hi), Some(lo)) = (hex_value(hi), hex_value(lo)) else {
                return Err(400);
            };
            c = hi * 16 + lo;
            if c == 0 || c == b'/' {
                return Err(400);
            }
            i += 2;
        }
        if decoded.len() + 1 >= PATH_MAX {
            return Err(414);
        }
        decoded.push(c);
        i += 1;
    }

    // Keep a stack of segments: ".." pops one, and popping from an empty
    // stack would leave the root.
    let mut segments: Vec<&[u8]> = Vec::new();
    for seg in decoded.split(|&c| c == b'/') {
        match seg {
            b"" | b"." => {}
            b".." => {
                if segments.pop().is_none() {
                    return Err(403); // would leave the document root
                }
            }
            _ => segments.push(seg),
        }
    }
    let rel = segments.join(&b'/');
    if rel.len() + 1 > PATH_MAX {
        return Err(414);
    }
    // The root itself is a directory.
    let trailing_slash = decoded.last() == Some(&b'/') || rel.is_empty();
    Ok(CleanPath { rel, trailing_slash })
}
```

The stack of segments, a fixed array of offsets in C, is a `Vec<&[u8]>` of slices into the decoded bytes; `..` pops it, and popping an empty stack is the attempt to leave the root.

## Staying inside the root

```rust
    // canonicalize (realpath) resolves every symbolic link, so the
    // containment check sees where the file really is. Path::starts_with
    // compares whole components: "/srv/www2" does not start with "/srv/www".
    let mut resolved = fs::canonicalize(&joined).map_err(|e| status_for(&e))?;
    if !resolved.starts_with(root) {
        return Err(403);
```

`fs::canonicalize` is `realpath`. The containment check is simpler and safer than C's. The C version compares strings, and must then check that the next character is `/` or the end, or `/srv/www2/secret` would pass as being inside `/srv/www`. `Path::starts_with` compares whole components, so that mistake cannot be made.

Errors map to statuses through `io::ErrorKind` where the standard library has a kind, and through the raw error number where it does not (`ENOTDIR` and `ENAMETOOLONG` are 404, like a missing file):

```rust
fn status_for(e: &io::Error) -> u16 {
    const ENOTDIR: i32 = 20;
    const ENAMETOOLONG: i32 = 36;
    match (e.kind(), e.raw_os_error()) {
        (io::ErrorKind::NotFound, _) | (_, Some(ENOTDIR)) | (_, Some(ENAMETOOLONG)) => 404,
        _ => 403,
    }
}
```

The unit test builds a real document root with a symbolic link inside it and one pointing outside, and checks every outcome of `open_file`: a file, a directory with an index, a directory without one, a missing file, a file asked for as a directory, and both links.
