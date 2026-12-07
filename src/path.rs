//! From a request target to an open file, without ever leaving the
//! document root.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Longest decoded target, and longest path, accepted.
pub const PATH_MAX: usize = 4096;

/// A target turned into a clean path relative to the document root.
#[derive(Debug, PartialEq, Eq)]
pub struct CleanPath {
    /// "docs/a b.txt": no leading slash, no "." or "..", no empty segments.
    pub rel: Vec<u8>,
    /// The target names a directory ("/docs/").
    pub trailing_slash: bool,
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Turns a request target ("/docs/../a%20b.html?x=1") into a clean path
/// relative to the document root ("a b.html"):
///   - the query and fragment are dropped,
///   - %XX escapes are decoded (a decoded NUL or '/' is rejected),
///   - empty and "." segments are removed, ".." removes the previous segment.
///
/// Errors are the HTTP status to answer with: 400 for a malformed target,
/// 403 for one that climbs above the root, 414 if too long.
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

/// A file chosen to answer a request.
#[derive(Debug)]
pub struct OpenFile {
    pub file: File,
    pub size: u64,
    /// The resolved path, used to pick the MIME type.
    pub path: PathBuf,
}

fn status_for(e: &io::Error) -> u16 {
    const ENOTDIR: i32 = 20;
    const ENAMETOOLONG: i32 = 36;
    match (e.kind(), e.raw_os_error()) {
        (io::ErrorKind::NotFound, _) | (_, Some(ENOTDIR)) | (_, Some(ENAMETOOLONG)) => 404,
        _ => 403,
    }
}

/// Opens the file for a clean relative path under `root`, which must itself
/// be canonical. A directory serves its index.html. Errors are 301 when a
/// directory was asked for without a trailing slash, 403 when the file
/// resolves outside the root (for example through a symbolic link) or
/// cannot be read, and 404 when it does not exist.
pub fn open_file(root: &Path, rel: &[u8], trailing_slash: bool) -> Result<OpenFile, u16> {
    let joined = root.join(OsStr::from_bytes(rel));
    if joined.as_os_str().len() >= PATH_MAX {
        return Err(404);
    }
    // canonicalize (realpath) resolves every symbolic link, so the
    // containment check sees where the file really is. Path::starts_with
    // compares whole components: "/srv/www2" does not start with "/srv/www".
    let mut resolved = fs::canonicalize(&joined).map_err(|e| status_for(&e))?;
    if !resolved.starts_with(root) {
        return Err(403);
    }
    let mut meta = fs::metadata(&resolved).map_err(|e| status_for(&e))?;
    if meta.is_dir() {
        if !trailing_slash {
            return Err(301); // "/docs" -> "/docs/", so relative links resolve
        }
        resolved = fs::canonicalize(resolved.join("index.html")).map_err(|e| status_for(&e))?;
        if !resolved.starts_with(root) {
            return Err(403);
        }
        meta = fs::metadata(&resolved).map_err(|_| 403u16)?;
    } else if trailing_slash {
        return Err(404); // "/file.txt/" names a directory that does not exist
    }
    if !meta.is_file() {
        return Err(403);
    }
    let file = File::open(&resolved).map_err(|e| status_for(&e))?;
    // Size from the open file: it may have changed since the check above.
    let size = file.metadata().map_err(|_| 403u16)?.len();
    Ok(OpenFile {
        file,
        size,
        path: resolved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn expect_path(target: &str, rel: &str, trailing_slash: bool) {
        let got = target_to_path(target.as_bytes()).unwrap_or_else(|s| panic!("{target}: {s}"));
        assert_eq!(
            got,
            CleanPath {
                rel: rel.as_bytes().to_vec(),
                trailing_slash
            },
            "{target}"
        );
    }

    fn expect_status(target: &str, status: u16) {
        assert_eq!(target_to_path(target.as_bytes()).unwrap_err(), status, "{target}");
    }

    #[test]
    fn normalization() {
        expect_path("/", "", true);
        expect_path("/index.html", "index.html", false);
        expect_path("/docs/", "docs", true);
        expect_path("//docs///a.txt", "docs/a.txt", false);
        expect_path("/./docs/./a.txt", "docs/a.txt", false);
        expect_path("/docs/sub/../a.txt", "docs/a.txt", false);
        expect_path("/a%20b.txt", "a b.txt", false);
        expect_path("/a.txt?download=1#top", "a.txt", false);
        expect_path("/docs/..", "", true); // resolves to the root, a directory
    }

    #[test]
    fn rejections() {
        expect_status("index.html", 400); // not origin-form
        expect_status("", 400);
        expect_status("/..", 403); // above the root
        expect_status("/docs/../../etc/passwd", 403);
        expect_status("/%2e%2e/etc/passwd", 403); // encoded dots are still dots
        expect_status("/a%2fb", 400); // encoded slash
        expect_status("/a%00b", 400); // encoded NUL
        expect_status("/a%zz", 400); // bad escape
        expect_status("/a%4", 400); // truncated escape
        expect_status("/a%", 400);
    }

    /// A scratch document root, removed when dropped.
    struct TempRoot(PathBuf);

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn opening_files() {
        let base = std::env::temp_dir().join(format!("http-server-rust-test-{}", std::process::id()));
        let _cleanup = TempRoot(base.clone());
        let root = base.join("root");
        let outside = base.join("outside");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("hello.txt"), "hello\n").unwrap();
        fs::write(root.join("docs/index.html"), "<h1>docs</h1>\n").unwrap();
        fs::write(outside.join("secret.txt"), "secret\n").unwrap();
        symlink(outside.join("secret.txt"), root.join("escape.txt")).unwrap();
        symlink("hello.txt", root.join("alias.txt")).unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let open = |rel: &str, slash: bool| open_file(&root, rel.as_bytes(), slash).map(|f| f.size);

        assert_eq!(open("hello.txt", false), Ok(6));
        let docs = open_file(&root, b"docs", true).unwrap(); // serves docs/index.html
        assert!(docs.path.ends_with("docs/index.html"));
        assert_eq!(open("docs", false), Err(301)); // needs the trailing slash
        assert_eq!(open("missing.txt", false), Err(404));
        assert_eq!(open("hello.txt", true), Err(404)); // a file is not a directory
        assert_eq!(open("empty", true), Err(404)); // no index.html
        assert_eq!(open("escape.txt", false), Err(403)); // a link out of the root
        assert_eq!(open("alias.txt", false), Ok(6)); // a link inside it is fine
    }
}
