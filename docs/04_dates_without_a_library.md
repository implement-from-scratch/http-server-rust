# Chapter 04: Dates Without a Library

Every response carries a `Date` header in the format of RFC 9110: `Tue, 02 Jan 2024 03:04:05 GMT`. The C version gets it from `gmtime_r` and `strftime`. Rust's standard library has `SystemTime`, the number of seconds since 1970, and no calendar. A crate such as `chrono` or `time` would provide one; instead, the calendar arithmetic is done by hand, because it is short:

```rust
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
```

Hours, minutes, and seconds are remainders. The weekday is the day count modulo 7, starting from Thursday, the weekday of 1 January 1970. The hard part is turning a day count into a year, month, and day, with leap years every 4 years, except every 100, except every 400:

```rust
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
```

The trick, from Howard Hinnant's well-known date algorithms, is to start the year in March. Then February, with its leap day, is the last month of the year, and months have a regular pattern of lengths (31, 30, 31, 30, 31, 31, 30, 31, 30, 31, 31, then whatever February has) that `(153 * mp + 2) / 5` computes without a table. Whole 400-year eras repeat exactly, with 146,097 days each, so dividing by that reduces any date to one era.

The tests check the epoch, the date from the C version's own test, a leap day in a year divisible by 400 (2000), and 1 March 2100, the day after a 28th of February in a year divisible by 100 but not 400:

```rust
    fn dates() {
        let at = |secs| http_date(UNIX_EPOCH + Duration::from_secs(secs));
        assert_eq!(at(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(at(1_704_164_645), "Tue, 02 Jan 2024 03:04:05 GMT");
        assert_eq!(at(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT"); // a leap day in a year divisible by 400
        assert_eq!(at(4_107_542_400), "Mon, 01 Mar 2100 00:00:00 GMT"); // 2100 is not a leap year
    }
```
