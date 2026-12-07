// SPDX-License-Identifier: Apache-2.0
//! (D13) Mobile data's words for the Settings app (set2-mobile, Access point names, Data usage, the details sheet):
//! the network modes, the APN editor's choices, the bearer as MODEMD reports it (NeoModem 2.11 `DataStatus`) and the
//! months NEONET counted (INFO 16, [`super::wire::MobileData`]). Pure: NEOSET passes MODEMD's numbers in.

use super::storage::size_text;
use super::wire::UsageMonth;
use crate::clock::face::DATE_MONTHS;
use crate::clock::next::day_month;
use crate::i18n::{Lang, tr};
use alloc::format;
use alloc::string::String;

/// `data.network_mode` (NeoModem `data::MODE_*`) as the chooser names them.
pub const MODES: [&str; 4] = ["Automatic", "LTE and 3G", "3G only", "2G only"];
/// What each mode lets the modem use (the chooser's second lines).
pub const MODE_HINTS: [&str; 4] = [
    "The best the network and the SIM offer",
    "Never 2G",
    "Saves battery where LTE is weak",
    "Calls and texts; data is slow",
];

/// The APN editor's authentication (NeoModem `data::AUTH_*` 0..=3).
pub const AUTHS: [&str; 4] = ["None", "PAP", "CHAP", "PAP or CHAP"];

/// The APN editor's IP types: NeoModem `data::IP_*` (QMI's PDP types) and their names.
pub const IP_TYPES: [(u8, &str); 3] = [(0, "IPv4"), (2, "IPv6"), (3, "IPv4 and IPv6")];

/// NeoModem 2.11 `data::{OFF, CONNECTING, UP, FAILED}`.
pub mod bearer {
    pub const OFF: u8 = 0;
    pub const CONNECTING: u8 = 1;
    pub const UP: u8 = 2;
    pub const FAILED: u8 = 3;
}

/// The position of IP type `ip` in [`IP_TYPES`] (IPv4 and IPv6 for an unknown one).
#[must_use]
pub fn ip_index(ip: u8) -> usize {
    IP_TYPES.iter().position(|(v, _)| *v == ip).unwrap_or(2)
}

/// The data connection as MODEMD reports it: "Connected · IPv4 and IPv6", "Connecting…", "Couldn't connect (code
/// 33)", "Not connected".
#[must_use]
pub fn bearer_text(lang: Lang, state: u8, v4: bool, v6: bool, reason: u16) -> String {
    match state {
        bearer::CONNECTING => tr(lang, "Connecting…").into(),
        bearer::UP => {
            let ip = match (v4, v6) {
                (true, true) => "IPv4 and IPv6",
                (false, true) => "IPv6",
                _ => "IPv4",
            };
            format!("{} · {}", tr(lang, "Connected"), tr(lang, ip))
        }
        bearer::FAILED if reason != 0 => {
            tr(lang, "Couldn't connect (code {code})").replace("{code}", &format!("{reason}"))
        }
        bearer::FAILED => tr(lang, "Couldn't connect").into(),
        _ => tr(lang, "Not connected").into(),
    }
}

/// "1 December": the local day a period began on.
#[must_use]
pub fn start_day(lang: Lang, m: &UsageMonth) -> String {
    let days = (m.start_utc + i64::from(m.offset)).div_euclid(86_400);
    let (d, month) = day_month(days);
    let month = usize::try_from(month - 1).unwrap_or(0).min(11);
    tr(lang, DATE_MONTHS[month]).replace("{d}", &format!("{d}"))
}

/// What a month used, both ways ("1.2 GB").
#[must_use]
pub fn used(lang: Lang, m: &UsageMonth) -> String {
    size_text(lang, m.rx.saturating_add(m.tx))
}

/// "Since 1 December", with " (partial)" when counting began after the period's start (the row model reads that
/// suffix as a partial reading).
#[must_use]
pub fn since(lang: Lang, m: &UsageMonth) -> String {
    let s = tr(lang, "Since {date}").replace("{date}", &start_day(lang, m));
    if m.partial {
        format!("{s} {}", tr(lang, "(partial)"))
    } else {
        s
    }
}

/// "Received 1.9 GB · Sent 340 MB".
#[must_use]
pub fn both_ways(lang: Lang, m: &UsageMonth) -> String {
    format!(
        "{} · {}",
        tr(lang, "Received {size}").replace("{size}", &size_text(lang, m.rx)),
        tr(lang, "Sent {size}").replace("{size}", &size_text(lang, m.tx))
    )
}

/// The Mobile data row's and the root's usage: "1.2 GB this month" ("" before NEONET counted anything).
#[must_use]
pub fn this_month(lang: Lang, months: &[UsageMonth]) -> String {
    months.first().map_or_else(String::new, |m| {
        tr(lang, "{size} this month").replace("{size}", &used(lang, m))
    })
}

/// Data usage's row (and its search value): [`this_month`], with " (partial)" in `lang` when counting began late
/// ([`is_partial`] reads it back).
#[must_use]
pub fn usage_row(lang: Lang, months: &[UsageMonth]) -> String {
    let t = this_month(lang, months);
    match months.first() {
        Some(m) if m.partial => format!("{t} {}", tr(lang, "(partial)")),
        _ => t,
    }
}

/// Whether a [`usage_row`] text in `lang` is a partial month's.
#[must_use]
pub fn is_partial(lang: Lang, text: &str) -> bool {
    text.strip_suffix(tr(lang, "(partial)"))
        .is_some_and(|t| t.ends_with(' '))
}

/// An address and its prefix: "10.1.2.3/30", "2001:db8::1/64" (RFC 5952: the longest run of zero groups, if more than
/// one, as `::`).
#[must_use]
pub fn v4_text(a: [u8; 4], prefix: u8) -> String {
    format!("{}.{}.{}.{}/{prefix}", a[0], a[1], a[2], a[3])
}

#[must_use]
pub fn v6_text(a: [u8; 16], prefix: u8) -> String {
    let g: [u16; 8] = core::array::from_fn(|i| u16::from_be_bytes([a[2 * i], a[2 * i + 1]]));
    // the longest run of zero groups (the first of equal ones), only if it is two or more
    let (mut best, mut run) = ((0, 0), (0, 0));
    for (i, v) in g.iter().enumerate() {
        if *v == 0 {
            run = if run.1 == 0 {
                (i, 1)
            } else {
                (run.0, run.1 + 1)
            };
            if run.1 > best.1 {
                best = run;
            }
        } else {
            run = (0, 0);
        }
    }
    let hex = |r: &[u16]| {
        r.iter()
            .map(|v| format!("{v:x}"))
            .collect::<alloc::vec::Vec<_>>()
            .join(":")
    };
    let text = if best.1 >= 2 {
        format!("{}::{}", hex(&g[..best.0]), hex(&g[best.0 + best.1..]))
    } else {
        hex(&g)
    };
    format!("{text}/{prefix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn month(partial: bool) -> UsageMonth {
        UsageMonth {
            // 2026-12-01 00:00 at UTC+04:00 is 2026-11-30 20:00 UTC
            start_utc: 1_796_068_800,
            offset: 4 * 3600,
            partial,
            rx: 1_000_000_000,
            tx: 300_000_000,
        }
    }

    #[test]
    fn months_read_in_the_zone_they_were_counted_in() {
        let m = month(false);
        assert_eq!(start_day(Lang::En, &m), "1 December");
        assert_eq!(since(Lang::En, &m), "Since 1 December");
        assert_eq!(since(Lang::En, &month(true)), "Since 1 December (partial)");
        assert_eq!(used(Lang::En, &m), "1.2 GB");
        assert_eq!(this_month(Lang::En, &[m]), "1.2 GB this month");
        assert_eq!(this_month(Lang::En, &[]), "");
        let row = usage_row(Lang::Ru, &[month(true)]);
        assert!(is_partial(Lang::Ru, &row) && !is_partial(Lang::Ru, &usage_row(Lang::Ru, &[m])));
        assert_eq!(both_ways(Lang::En, &m), "Received 954 MB · Sent 286 MB");
        // the same instant in UTC is still November
        let utc = UsageMonth { offset: 0, ..m };
        assert_eq!(start_day(Lang::En, &utc), "30 November");
        assert_eq!(start_day(Lang::Ru, &m), "1 декабря");
    }

    #[test]
    fn the_bearer_as_modemd_says() {
        let b = |s, v4, v6, r| bearer_text(Lang::En, s, v4, v6, r);
        assert_eq!(b(bearer::UP, true, true, 0), "Connected · IPv4 and IPv6");
        assert_eq!(b(bearer::UP, false, true, 0), "Connected · IPv6");
        assert_eq!(b(bearer::CONNECTING, false, false, 0), "Connecting…");
        assert_eq!(
            b(bearer::FAILED, false, false, 33),
            "Couldn't connect (code 33)"
        );
        assert_eq!(b(bearer::OFF, false, false, 0), "Not connected");
    }

    #[test]
    fn addresses() {
        assert_eq!(v4_text([10, 1, 2, 3], 30), "10.1.2.3/30");
        let mut a = [0u8; 16];
        a[..4].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8]);
        a[15] = 1;
        assert_eq!(v6_text(a, 64), "2001:db8::1/64");
        assert_eq!(v6_text([0; 16], 0), "::/0");
        let mut b = [0u8; 16];
        b[1] = 1; // 1:0:2:0:0:0:0:0 style: the longer run wins
        b[5] = 2;
        assert_eq!(v6_text(b, 128), "1:0:2::/128");
        assert_eq!(ip_index(3), 2);
        assert_eq!(ip_index(2), 1);
    }
}
