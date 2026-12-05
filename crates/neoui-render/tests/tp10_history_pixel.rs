// SPDX-License-Identifier: Apache-2.0
#[allow(dead_code)]
mod common;

use neoui_proto::history::{History, why};
use neoui_proto::page::NOTIFY_PRIVATE;
use neoui_render::Notification;

const NOW: u64 = 1_795_691_635_000;

/// The sheet at the Pixel's size (board nt-history): Today and Earlier, a private card without its content.
/// Snapshot `tp10-history-pixel.png`.
#[test]
fn the_sheet_by_day_with_a_private_card() {
    let (w, h) = (1080, 2160);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0; (w * h) as usize];
    let card = |id: u32, title: &str, text: &str, ago: u64| Notification {
        id,
        title: title.into(),
        text: text.into(),
        when: NOW - ago,
        ..Notification::default()
    };
    let mut hist = History::default();
    // oldest first (each goes in front)
    hist.record(
        "clock",
        "Clock",
        &card(1, "Alarm", "07:00 · Wake up", 16 * 3_600_000),
        NOW - 16 * 3_600_000,
        why::SWIPED,
    );
    hist.record(
        "files",
        "Files",
        &card(2, "Copy done", "48 photos to SD card", 5 * 3_600_000),
        NOW - 5 * 3_600_000,
        why::CLEARED,
    );
    let mut secret = card(3, "Ava Lindqvist", "The code is 4417", 30 * 60_000);
    secret.flags = NOTIFY_PRIVATE;
    hist.record(
        "messages",
        "Messages",
        &secret,
        NOW - 20 * 60_000,
        why::SWIPED,
    );
    hist.record(
        "phone",
        "Phone",
        &card(4, "Missed call", "Ben Okafor", 3 * 60_000),
        NOW - 60_000,
        why::CLEARED,
    );
    r.show("home", "");
    r.set_history(&hist, NOW, 14_400, true);
    r.open_history();
    common::frame(&mut r, &mut buf, w, "sheet");
    common::write_png("tp10-history-pixel.png", &buf, w, h);
    assert!(r.history_open());
}
