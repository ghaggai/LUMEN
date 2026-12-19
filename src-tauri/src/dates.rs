//! Working out when a photo or video was taken.
//!
//! Files copied, downloaded or exported often lose their camera metadata, and then the file's
//! modified date is just "when it was copied". Many apps put the real date in the filename
//! (`IMG-20221222-WA0008.jpg`), so the order of trust is:
//!   1. the date stored inside the file (EXIF / video header),
//!   2. a date found in the filename,
//!   3. the file's modified date.
//! Dates are `YYYY-MM-DD HH:MM:SS` text, which sorts correctly as plain text.

use chrono::{DateTime, Datelike, NaiveDate, Utc};

/// Bump when the rules below change, so existing catalogues are recomputed on next launch.
pub const DATE_LOGIC_VERSION: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateSource { Metadata, Filename, Modified }

impl DateSource {
    pub fn as_str(self) -> &'static str {
        match self { Self::Metadata => "metadata", Self::Filename => "filename", Self::Modified => "modified" }
    }
}

fn plausible_year(year: i32) -> bool { year >= 1990 && year <= Utc::now().year() + 1 }

fn digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) { return None; }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn date(year: u32, month: u32, day: u32) -> Option<NaiveDate> {
    let year = i32::try_from(year).ok()?;
    if !plausible_year(year) { return None; }
    NaiveDate::from_ymd_opt(year, month, day)
}

fn format(date: NaiveDate, time: Option<(u32, u32, u32)>) -> String {
    let (h, m, s) = time.unwrap_or((0, 0, 0));
    format!("{} {:02}:{:02}:{:02}", date.format("%Y-%m-%d"), h, m, s)
}

fn valid_time(h: u32, m: u32, s: u32) -> Option<(u32, u32, u32)> { (h < 24 && m < 60 && s < 60).then_some((h, m, s)) }

/// Cleans up a date stored inside a file (`2022:12:22 14:30:22`, `2022-12-22T14:30:22Z`).
/// Rejects nonsense such as `0000:00:00` or a camera clock reset to 1970.
pub fn normalise_metadata_date(text: &str) -> Option<String> {
    let b = text.trim().as_bytes();
    if b.len() < 10 || !matches!(b[4], b'-' | b':' | b'/') || b[7] != b[4] { return None; }
    let day = date(digits(&b[0..4])?, digits(&b[5..7])?, digits(&b[8..10])?)?;
    let time = if b.len() >= 19 && matches!(b[10], b' ' | b'T') && b[13] == b':' && b[16] == b':' {
        valid_time(digits(&b[11..13])?, digits(&b[14..16])?, digits(&b[17..19])?)
    } else { None };
    Some(format(day, time))
}

/// A time of day directly after a date: `_143022`, `-143022123`, ` 14.30.22`, ` at 2.30.22 PM`.
fn time_after(b: &[u8], mut pos: usize) -> Option<(u32, u32, u32)> {
    let lower = |i: usize| b.get(i).map(u8::to_ascii_lowercase);
    if lower(pos) == Some(b' ') && lower(pos + 1) == Some(b'a') && lower(pos + 2) == Some(b't') && lower(pos + 3) == Some(b' ') {
        pos += 4;
    } else if matches!(b.get(pos), Some(b'-' | b'_' | b' ' | b'T' | b'.')) {
        pos += 1;
    } else { return None; }
    let run_end = |from: usize| { let mut i = from; while i < b.len() && b[i].is_ascii_digit() { i += 1; } i };

    let first_end = run_end(pos);
    match first_end - pos {
        // HHMMSS, or HHMMSSmmm as written by Pixel phones
        6 | 9 => return valid_time(digits(&b[pos..pos + 2])?, digits(&b[pos + 2..pos + 4])?, digits(&b[pos + 4..pos + 6])?),
        1 | 2 => {}
        _ => return None,
    }
    // H.MM.SS / HH:MM:SS, optionally followed by AM / PM (macOS screenshots)
    let sep = *b.get(first_end)?;
    if !matches!(sep, b'.' | b':' | b'-' | b'_') { return None; }
    let (min_end, sec_end) = (run_end(first_end + 1), run_end(first_end + 4));
    if min_end - (first_end + 1) != 2 || b.get(min_end) != Some(&sep) || sec_end - (min_end + 1) != 2 { return None; }
    let (mut h, m, s) = (digits(&b[pos..first_end])?, digits(&b[first_end + 1..min_end])?, digits(&b[min_end + 1..sec_end])?);
    let tail: Vec<u8> = b[sec_end..].iter().take(3).map(u8::to_ascii_lowercase).collect();
    if tail == b" pm" { if h < 12 { h += 12; } } else if tail == b" am" && h == 12 { h = 0; }
    valid_time(h, m, s)
}

/// Finds a taken-date in a filename, or `None` when there isn't a believable one.
pub fn date_from_filename(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() { i += 1; }
            runs.push((start, i));
        } else { i += 1; }
    }
    for (n, &(s, e)) in runs.iter().enumerate() {
        let found = match e - s {
            // 20221222, optionally with a time: IMG_20221222_143022, IMG-20221222-WA0008
            8 => date(digits(&b[s..s + 4])?, digits(&b[s + 4..s + 6])?, digits(&b[s + 6..s + 8])?)
                .map(|d| format(d, time_after(b, e))),
            // 20221222143022
            14 => date(digits(&b[s..s + 4])?, digits(&b[s + 4..s + 6])?, digits(&b[s + 6..s + 8])?)
                .and_then(|d| Some(format(d, Some(valid_time(digits(&b[s + 8..s + 10])?, digits(&b[s + 10..s + 12])?, digits(&b[s + 12..s + 14])?)?)))),
            // 1671712222000: milliseconds since 1970 (Facebook, some messengers)
            13 => {
                let ms: i64 = digits(&b[s..e]).map(i64::from).or_else(|| std::str::from_utf8(&b[s..e]).ok()?.parse().ok())?;
                let when = DateTime::from_timestamp_millis(ms)?;
                (plausible_year(when.year()) && when.year() >= 2001 && when <= Utc::now() + chrono::Duration::days(1))
                    .then(|| when.format("%Y-%m-%d %H:%M:%S").to_string())
            }
            // 2022-12-22, 2022_12_22, 2022.12.22
            4 => (|| {
                let sep = *b.get(e)?;
                if !matches!(sep, b'-' | b'_' | b'.') { return None; }
                let (&(ms, me), &(ds, de)) = (runs.get(n + 1)?, runs.get(n + 2)?);
                if ms != e + 1 || me - ms != 2 || b.get(me) != Some(&sep) || ds != me + 1 || de - ds != 2 { return None; }
                let day = date(digits(&b[s..e])?, digits(&b[ms..me])?, digits(&b[ds..de])?)?;
                Some(format(day, time_after(b, de)))
            })(),
            _ => None,
        };
        if found.is_some() { return found; }
    }
    None
}

/// The file's modified time (nanoseconds since 1970, as stored) as a date, if it is believable.
pub fn date_from_modified(nanos: &str) -> Option<String> {
    let when = DateTime::from_timestamp(nanos.parse::<i128>().ok()?.div_euclid(1_000_000_000).try_into().ok()?, 0)?;
    plausible_year(when.year()).then(|| when.format("%Y-%m-%d %H:%M:%S").to_string())
}

/// The best available answer to "when was this taken?", and where it came from.
pub fn effective_date(metadata: Option<&str>, filename: &str, modified_nanos: Option<&str>) -> Option<(String, DateSource)> {
    if let Some(d) = metadata.and_then(normalise_metadata_date) { return Some((d, DateSource::Metadata)); }
    if let Some(d) = date_from_filename(filename) { return Some((d, DateSource::Filename)); }
    modified_nanos.and_then(date_from_modified).map(|d| (d, DateSource::Modified))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_from_common_filename_styles() {
        let cases = [
            ("IMG-20221222-WA0008.jpg", "2022-12-22 00:00:00"),            // WhatsApp
            ("VID-20190305-WA0001.mp4", "2019-03-05 00:00:00"),
            ("IMG_20221222_143022.jpg", "2022-12-22 14:30:22"),            // Android camera
            ("VID_20230107_091500.mp4", "2023-01-07 09:15:00"),
            ("20221222_143022.jpg", "2022-12-22 14:30:22"),
            ("PXL_20221222_143022123.jpg", "2022-12-22 14:30:22"),         // Pixel
            ("PXL_20221222_143022123.MP.jpg", "2022-12-22 14:30:22"),
            ("Screenshot_20221222-143022.png", "2022-12-22 14:30:22"),
            ("Screenshot_20221222-143022_Chrome.jpg", "2022-12-22 14:30:22"),
            ("MVIMG_20200229_101010.jpg", "2020-02-29 10:10:10"),          // leap day
            ("signal-2022-12-22-143022.jpg", "2022-12-22 14:30:22"),
            ("signal-2022-12-22-143022-1.jpg", "2022-12-22 14:30:22"),
            ("Screenshot 2022-12-22 at 14.30.22.png", "2022-12-22 14:30:22"), // macOS
            ("Screenshot 2022-12-22 at 2.30.22 PM.png", "2022-12-22 14:30:22"),
            ("Screenshot 2022-12-22 at 12.05.00 AM.png", "2022-12-22 00:05:00"),
            ("WhatsApp Image 2022-12-22 at 14.30.22.jpeg", "2022-12-22 14:30:22"),
            ("WhatsApp Video 2021-06-01 at 09.01.02.mp4", "2021-06-01 09:01:02"),
            ("Photo 2022-12-22 14.30.22.jpg", "2022-12-22 14:30:22"),
            ("2022-12-22.jpg", "2022-12-22 00:00:00"),
            ("2022_12_22_holiday.jpg", "2022-12-22 00:00:00"),
            ("holiday 2022.12.22.jpg", "2022-12-22 00:00:00"),
            ("20221222143022.jpg", "2022-12-22 14:30:22"),
            ("FB_IMG_1671712222000.jpg", "2022-12-22 12:30:22"),           // epoch milliseconds
            ("Trip to Mombasa 20150814 final.jpg", "2015-08-14 00:00:00"),
        ];
        for (name, expected) in cases {
            assert_eq!(date_from_filename(name).as_deref(), Some(expected), "{name}");
        }
    }

    #[test]
    fn does_not_invent_dates_from_other_numbers() {
        for name in [
            "IMG_0042.jpg", "DSC01234.JPG", "IMG_1234.HEIC", "photo.jpg", "12345678.jpg",
            "IMG_20221322_101010.jpg",          // month 13
            "IMG_20220231.jpg",                 // 31 Feb
            "IMG_20221232.jpg",                 // day 32
            "IMG_18991231.jpg", "IMG_19000101.jpg", "IMG_20991231.jpg", // implausible years
            "IMG_123456789.jpg", "scan_00012345.jpg", "1234567890123456.jpg",
            "IMG_9999999999999.jpg",            // 13 digits, but in the year 2286
            "2022-13-01.jpg", "2022-12.jpg", "2022-12-2.jpg", "22-12-2022.jpg",
        ] {
            assert_eq!(date_from_filename(name), None, "{name}");
        }
    }

    #[test]
    fn a_bad_time_never_costs_us_the_day() {
        assert_eq!(date_from_filename("IMG_20221222_256099.jpg").as_deref(), Some("2022-12-22 00:00:00"));
        assert_eq!(date_from_filename("IMG_20221222_12.jpg").as_deref(), Some("2022-12-22 00:00:00"));
    }

    #[test]
    fn metadata_dates_are_cleaned_and_junk_is_refused() {
        assert_eq!(normalise_metadata_date("2022:12:22 14:30:22").as_deref(), Some("2022-12-22 14:30:22"));
        assert_eq!(normalise_metadata_date("2022-12-22 14:30:22").as_deref(), Some("2022-12-22 14:30:22"));
        assert_eq!(normalise_metadata_date("2022-12-22T14:30:22").as_deref(), Some("2022-12-22 14:30:22"));
        assert_eq!(normalise_metadata_date("2022-12-22").as_deref(), Some("2022-12-22 00:00:00"));
        for junk in ["", "0000:00:00 00:00:00", "1970-01-01 00:00:00", "2002-13-40 10:00:00", "garbage here!", "2999-01-01 00:00:00", "+022-12-22"] {
            assert_eq!(normalise_metadata_date(junk), None, "{junk}");
        }
    }

    #[test]
    fn trusts_metadata_then_filename_then_file_date() {
        let modified = Some("1796083200000000000"); // 2026-12-01
        assert_eq!(effective_date(Some("2019:05:01 10:00:00"), "IMG-20221222-WA0008.jpg", modified),
                   Some(("2019-05-01 10:00:00".into(), DateSource::Metadata)));
        assert_eq!(effective_date(None, "IMG-20221222-WA0008.jpg", modified),
                   Some(("2022-12-22 00:00:00".into(), DateSource::Filename)));
        assert_eq!(effective_date(Some("0000:00:00 00:00:00"), "IMG-20221222-WA0008.jpg", modified),
                   Some(("2022-12-22 00:00:00".into(), DateSource::Filename)), "junk metadata falls through");
        assert_eq!(effective_date(None, "IMG_0042.jpg", modified), Some(("2026-12-01 00:00:00".into(), DateSource::Modified)));
        assert_eq!(effective_date(None, "IMG_0042.jpg", Some("0")), None);
        assert_eq!(effective_date(None, "IMG_0042.jpg", None), None);
    }
}
