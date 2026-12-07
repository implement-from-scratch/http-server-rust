//! Status lines, headers, MIME types, and the date format HTTP uses.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// "Not Found" for 404, and so on. "Unknown" for codes this server never sends.
pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        301 => "Moved Permanently",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Content Too Large",
        414 => "URI Too Long",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        505 => "HTTP Version Not Supported",
        _ => "Unknown",
    }
}

/// Content-Type for a file name, from its extension.
pub fn mime_type(path: &Path) -> &'static str {
    const TYPES: [(&str, &str); 18] = [
        ("html", "text/html; charset=utf-8"),
        ("htm", "text/html; charset=utf-8"),
        ("css", "text/css; charset=utf-8"),
        ("js", "text/javascript; charset=utf-8"),
        ("json", "application/json"),
        ("txt", "text/plain; charset=utf-8"),
        ("md", "text/markdown; charset=utf-8"),
        ("xml", "application/xml"),
        ("svg", "image/svg+xml"),
        ("png", "image/png"),
        ("jpg", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        ("gif", "image/gif"),
        ("webp", "image/webp"),
        ("ico", "image/x-icon"),
        ("pdf", "application/pdf"),
        ("wasm", "application/wasm"),
        ("woff2", "font/woff2"),
    ];
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    TYPES
        .iter()
        .find(|(e, _)| e.eq_ignore_ascii_case(ext))
        .map_or("application/octet-stream", |(_, t)| t)
}

/// A date in the IMF-fixdate format of RFC 9110 5.6.7, always GMT:
/// "Tue, 02 Jan 2024 03:04:05 GMT". Computed by hand: the standard library
/// has no calendar, and this is the only date the server needs.
pub fn http_date(time: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]; // 1970-01-01 was a Thursday
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = secs / 86_400;
    let (h, m, s) = (secs % 86_400 / 3600, secs % 3600 / 60, secs % 60);
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        h,
        m,
        s
    )
}

/// Year, month (1-12), and day (1-31) of the day `z` days after 1970-01-01,
/// in the proleptic Gregorian calendar. Howard Hinnant's algorithm: it
/// counts in 400-year eras (146,097 days each), with years starting in
/// March so that the leap day falls at the end.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468; // days from 0000-03-01 to 1970-01-01
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // day of the era, 0 to 146,096
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // year of the era
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of the year, from March 1
    let mp = (5 * doy + 2) / 153; // month, March = 0
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A status line and headers, ending with the blank line. `extra_headers`
/// is "" or complete "Name: value\r\n" lines.
pub fn format_head(
    status: u16,
    content_type: &str,
    content_length: u64,
    keep_alive: bool,
    extra_headers: &str,
    date: &str,
) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} {}\r\n\
         Date: {date}\r\n\
         Server: http-server-rust\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {content_length}\r\n\
         Connection: {}\r\n\
         {extra_headers}\r\n",
        reason_phrase(status),
        if keep_alive { "keep-alive" } else { "close" },
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reason_phrases() {
        assert_eq!(reason_phrase(200), "OK");
        assert_eq!(reason_phrase(404), "Not Found");
        assert_eq!(reason_phrase(431), "Request Header Fields Too Large");
        assert_eq!(reason_phrase(299), "Unknown");
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_type(Path::new("/srv/index.html")), "text/html; charset=utf-8");
        assert_eq!(mime_type(Path::new("photo.JPG")), "image/jpeg");
        assert_eq!(mime_type(Path::new("app.wasm")), "application/wasm");
        assert_eq!(mime_type(Path::new("README")), "application/octet-stream");
        assert_eq!(mime_type(Path::new("/dir.d/file")), "application/octet-stream");
        assert_eq!(mime_type(Path::new("trailing.")), "application/octet-stream");
    }

    #[test]
    fn dates() {
        let at = |secs| http_date(UNIX_EPOCH + Duration::from_secs(secs));
        assert_eq!(at(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(at(1_704_164_645), "Tue, 02 Jan 2024 03:04:05 GMT");
        assert_eq!(at(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT"); // a leap day in a year divisible by 400
        assert_eq!(at(4_107_542_400), "Mon, 01 Mar 2100 00:00:00 GMT"); // 2100 is not a leap year
    }

    #[test]
    fn heads() {
        let head = String::from_utf8(format_head(200, "text/html", 42, true, "", "DATE")).unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains("Date: DATE\r\n"));
        assert!(head.contains("Content-Length: 42\r\n"));
        assert!(head.contains("Connection: keep-alive\r\n"));
        assert!(head.ends_with("\r\n\r\n"));
        let head = String::from_utf8(format_head(405, "text/plain", 0, false, "Allow: GET, HEAD\r\n", "D")).unwrap();
        assert!(head.contains("HTTP/1.1 405 Method Not Allowed\r\n"));
        assert!(head.contains("Allow: GET, HEAD\r\n\r\n"));
        assert!(head.contains("Connection: close\r\n"));
    }
}
