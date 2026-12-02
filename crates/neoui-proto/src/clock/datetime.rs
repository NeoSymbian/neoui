// SPDX-License-Identifier: Apache-2.0
//! Settings -> Date & time: the date formats (the shade's date), the time zone as the page shows it and steps it,
//! and the network time from an HTTP `Date:` header (docs/neoui-shell.md "Date & time").

use super::face::{LocalTime, MONTHS, date_line};
use super::world::{CATALOGUE, City, find};
use crate::i18n::{Lang, tr};
use alloc::format;
use alloc::string::String;

/// The date formats (`time.date_format`), as their sample on 13 November 2026.
pub const DATE_FORMATS: [&str; 4] = [
    "Friday, 13 November",
    "13.11.2026",
    "2026-11-13",
    "11/13/2026",
];

/// The date in format `format` (0..=3, see [`DATE_FORMATS`]; anything else is 0), the first in `lang`.
#[must_use]
pub fn date_text(lang: Lang, t: &LocalTime, format: i32) -> String {
    let (y, m, d) = (t.year, t.month.clamp(1, 12), t.day);
    match format {
        1 => format!("{d:02}.{m:02}.{y}"),
        2 => format!("{y}-{m:02}-{d:02}"),
        3 => format!("{m:02}/{d:02}/{y}"),
        _ => date_line(lang, t),
    }
}

/// "UTC+02:00 · Berlin (summer time)": the offset in force (seconds east of UTC) and the zone. `zone` (a catalogue
/// city, `time.zone`) is named when its rule gives that offset at `utc`; else the first city on that offset then.
#[must_use]
pub fn zone_text(lang: Lang, utc: i64, offset_s: i32, zone: &str) -> String {
    let sign = if offset_s < 0 { '-' } else { '+' };
    let m = offset_s.unsigned_abs() / 60;
    let text = format!("UTC{sign}{:02}:{:02}", m / 60, m % 60);
    let city = find(zone)
        .filter(|c| c.offset_at(utc) == offset_s)
        .or_else(|| CATALOGUE.iter().find(|c| c.offset_at(utc) == offset_s));
    match city {
        Some(c) if c.is_dst(utc) => {
            format!("{text} · {}", tr(lang, "{city} (summer time)")).replace("{city}", c.name)
        }
        Some(c) => format!("{text} · {}", c.name),
        None => text,
    }
}

/// The city after `zone` in the catalogue (a tap on the Time zone row), wrapping around. A zone that isn't a
/// catalogue city starts at the first city whose offset at `utc` is past `offset_s`.
#[must_use]
pub fn next_zone(zone: &str, offset_s: i32, utc: i64) -> &'static City {
    let next = match CATALOGUE.iter().position(|c| c.name == zone) {
        Some(i) => CATALOGUE.get(i + 1),
        None => CATALOGUE.iter().find(|c| c.offset_at(utc) > offset_s),
    };
    next.unwrap_or(&CATALOGUE[0])
}

/// What a network time should change, given the clock now (`(utc, offset)`): `Some((utc, offset))` when the time is
/// more than 2 s off or the zone differs, else `None`. `net_offset` = `None` keeps the current zone (an HTTP Date, or
/// the automatic zone off).
#[must_use]
pub fn correction(now: (i64, i32), net_utc: i64, net_offset: Option<i32>) -> Option<(i64, i32)> {
    let offset = net_offset.unwrap_or(now.1);
    ((net_utc - now.0).abs() > 2 || offset != now.1).then_some((net_utc, offset))
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's days_from_civil).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The UTC time (Unix seconds) in an HTTP response's `Date:` header, in its one standard form (RFC 9110 IMF-fixdate,
/// "Date: Thu, 12 Nov 2026 19:50:00 GMT"); `None` if there is no such header or it doesn't parse.
#[must_use]
pub fn http_date(head: &[u8]) -> Option<u64> {
    let text = core::str::from_utf8(head).ok()?;
    let value = text.split("\r\n").find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("date").then(|| value.trim())
    })?;
    let mut f = value.split_ascii_whitespace();
    let (_weekday, day, month, year, hms, zone) = (
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
    );
    if zone != "GMT" {
        return None;
    }
    let month = 1 + MONTHS.iter().position(|m| m.get(..3) == Some(month))? as i64;
    let (day, year): (i64, i64) = (day.parse().ok()?, year.parse().ok()?);
    let mut t = hms.split(':').map(|v| v.parse::<i64>().ok());
    let (h, m, s) = (t.next()??, t.next()??, t.next()??);
    if !(1..=31).contains(&day) || year < 2000 || h > 23 || m > 59 || s > 60 {
        return None;
    }
    let secs = days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + s;
    u64::try_from(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRI: LocalTime = LocalTime {
        year: 2026,
        month: 11,
        day: 13,
        weekday: 4,
        hour: 9,
        minute: 5,
    };

    #[test]
    fn date_formats_match_their_samples() {
        for (i, sample) in DATE_FORMATS.iter().enumerate() {
            assert_eq!(date_text(Lang::En, &FRI, i as i32), *sample);
        }
        assert_eq!(date_text(Lang::En, &FRI, 9), DATE_FORMATS[0]);
    }

    #[test]
    fn zones_show_and_step() {
        let winter = 1_794_513_000; // 2026-11-12
        let summer = 1_782_000_000; // 2026-06-21
        assert_eq!(
            zone_text(Lang::En, winter, 4 * 3600, ""),
            "UTC+04:00 · Dubai"
        );
        assert_eq!(
            zone_text(Lang::En, winter, 4 * 3600, "Yerevan"),
            "UTC+04:00 · Yerevan"
        );
        assert_eq!(
            zone_text(Lang::En, winter, -(3 * 3600 + 1800), ""),
            "UTC-03:30 · St. John's"
        );
        assert_eq!(
            zone_text(Lang::En, winter, -(2 * 3600 + 1800), ""),
            "UTC-02:30"
        );
        assert_eq!(
            zone_text(Lang::En, summer, 2 * 3600, "Berlin"),
            "UTC+02:00 · Berlin (summer time)"
        );
        assert_eq!(
            zone_text(Lang::En, winter, 3600, "Berlin"),
            "UTC+01:00 · Berlin"
        );
        // a zone whose rule disagrees with the clock (NITZ set another offset): the offset's own city
        assert_eq!(
            zone_text(Lang::En, winter, 5 * 3600 + 45 * 60, "Berlin"),
            "UTC+05:45 · Kathmandu"
        );
        assert_eq!(next_zone("Yerevan", 4 * 3600, winter).name, "Tbilisi");
        assert_eq!(
            next_zone("Kiritimati", 14 * 3600, winter).name,
            CATALOGUE[0].name
        ); // wraps
        assert_eq!(next_zone("", 4 * 3600, winter).name, "Kabul"); // past every +4 city
        assert_eq!(next_zone("Atlantis", 7 * 60, winter).name, "Lagos");
    }

    #[test]
    fn corrections() {
        let now = (1_794_513_000, 4 * 3600);
        assert_eq!(correction(now, 1_794_513_002, None), None); // within 2 s
        assert_eq!(correction(now, 1_794_513_002, Some(4 * 3600)), None);
        assert_eq!(
            correction(now, 1_794_513_010, None),
            Some((1_794_513_010, 4 * 3600))
        );
        assert_eq!(
            correction(now, 1_794_512_990, None),
            Some((1_794_512_990, 4 * 3600))
        );
        assert_eq!(
            correction(now, 1_794_513_000, Some(3 * 3600)),
            Some((1_794_513_000, 3 * 3600))
        );
    }

    #[test]
    fn http_dates() {
        let head = b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nDate: Thu, 12 Nov 2026 19:50:07 GMT\r\n\r\n";
        assert_eq!(http_date(head), Some(1_794_513_007));
        assert_eq!(
            http_date(b"HTTP/1.1 204\r\ndate: Thu, 01 Jan 1970 00:00:00 GMT\r\n"),
            None
        ); // before 2000
        assert_eq!(
            http_date(b"HTTP/1.1 204\r\ndate: Sat, 29 Feb 2028 23:59:59 GMT\r\n"),
            Some(1_835_481_599)
        );
        assert_eq!(http_date(b"HTTP/1.1 204\r\n\r\n"), None);
        assert_eq!(http_date(b"Date: Thu, 12 Nov 2026 19:50:07 PST\r\n"), None);
        assert_eq!(http_date(b"Date: Thu, 12 Foo 2026 19:50:07 GMT\r\n"), None);
        assert_eq!(http_date(b"Date: Thu, 12 Nov 2026 19:50 GMT\r\n"), None);
    }
}
