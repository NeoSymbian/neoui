// SPDX-License-Identifier: Apache-2.0
#[allow(dead_code)]
mod common;

use neoui_proto::gesture::Gesture;
use neoui_proto::history::{History, why};
use neoui_proto::page::{NOTIFY_ONGOING, action, style};
use neoui_render::Notification;

const NOW: u64 = 1_795_691_635_000;

/// The UI kit's sample cards (symbian/apps/kit `samples`), as the shell keeps them once posted (`when` = now).
fn kit_cards() -> Vec<Notification> {
    let card = |id: u32, title: &str, text: &str| Notification {
        id,
        title: title.into(),
        text: text.into(),
        page: 4,
        when: NOW,
        ..Notification::default()
    };
    let chat = |id, who: &str, initials: &str, tint, text: &str| Notification {
        style: style::CONVERSATION,
        group: "chat".into(),
        initials: initials.into(),
        tint,
        actions: vec!["Reply".into(), "Mark read".into()],
        action_kinds: vec![action::REPLY, action::IN_PLACE],
        ..card(id, who, text)
    };
    vec![
        chat(1, "Grace Nakamura", "GN", 0xe5_484d, "Lunch tomorrow?"),
        chat(
            2,
            "Ben Okafor",
            "BO",
            0x3d_8bfd,
            "The build passed on the phone!",
        ),
        Notification {
            actions: vec!["Cancel".into()],
            action_kinds: vec![action::DANGER],
            style: style::PROGRESS,
            progress: Some(64),
            ..card(3, "Copying 48 photos", "768 MB of 1.2 GB")
        },
        card(4, "Lunch with Ben in 15 min", "13:00 · Harbour Café"),
        chat(
            5,
            "Ava Lindqvist",
            "AL",
            0x22_b46a,
            "Running late, see you at 7?",
        ),
        Notification {
            flags: NOTIFY_ONGOING,
            style: style::CALL,
            initials: "KT".into(),
            tint: 0x86_56e8,
            ..card(
                6,
                "Kit demo in progress",
                "An ongoing card: no swipe, no Clear all",
            )
        },
    ]
}

/// TP10 on virt's 539x1079 screen, as the virt-taps step runs it: the kit's cards with card 4 swiped away (TP2a),
/// See all, Clear all (which moved left for History), See all again over the ongoing card, History; a row opens its
/// card, the sheet's Clear all empties it, Back closes it. With no cards the first stop offers History itself.
/// Snapshots `tp10-*-virt.png`.
#[test]
fn history_from_the_shade_on_virt() {
    let (w, h) = (539, 1079);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0; (w * h) as usize];
    let cards = kit_cards();
    let by_id = |id: u32| &cards[id as usize - 1];
    // the shell's list, newest first, after the swipe on card 4
    let list: Vec<(&str, &Notification)> =
        [6, 5, 3, 2, 1].iter().map(|i| ("kit", by_id(*i))).collect();
    let mut hist = History::default();
    hist.record("kit", "UI kit", by_id(4), NOW, why::SWIPED);
    r.show("home", "");
    r.set_notes(&list, NOW, 0, true);
    r.set_history(&hist, NOW, 0, true);
    common::frame(&mut r, &mut buf, w, "home");
    common::tap(&mut r, 270, 12);
    common::frame(&mut r, &mut buf, w, "first stop");
    common::tap(&mut r, 476, 340);
    common::frame(&mut r, &mut buf, w, "all");
    common::write_png("tp10-shade-all-virt.png", &buf, w, h);
    // Clear all (virt-taps' TP2a and TP10)
    common::tap(&mut r, CLEAR_ALL.0, CLEAR_ALL.1);
    common::frame(&mut r, &mut buf, w, "cleared");
    assert!(
        r.take_notes_cleared(),
        "virt-taps' Clear all {CLEAR_ALL:?} missed"
    );
    for i in [1, 2, 3, 5] {
        hist.record("kit", "UI kit", by_id(i), NOW, why::CLEARED);
    }
    let left = [("kit", by_id(6))];
    r.set_notes(&left, NOW, 0, true);
    r.set_history(&hist, NOW, 0, true);
    // See all again: the ongoing card, then the footer
    common::tap(&mut r, 476, 340);
    common::frame(&mut r, &mut buf, w, "all, ongoing only");
    common::write_png("tp10-shade-ongoing-virt.png", &buf, w, h);
    assert!(!r.history_open());
    common::tap(&mut r, HISTORY.0, HISTORY.1);
    common::frame(&mut r, &mut buf, w, "history");
    common::write_png("tp10-history-virt.png", &buf, w, h);
    assert!(r.history_open(), "virt-taps' History {HISTORY:?} missed");
    // its first row: the newest card cleared (Ava, 5)
    common::tap(&mut r, 270, FIRST_ROW_Y);
    assert_eq!(r.take_history_opened(), vec![("kit".to_string(), 5, NOW)]);
    // Back closes the sheet, the shade stays
    r.gesture(Gesture::Back);
    common::frame(&mut r, &mut buf, w, "back");
    assert!(
        !r.history_open() && r.overlay_open(),
        "Back closes the sheet only"
    );

    // no cards: History under the first stop's controls, only when there is a history
    r.close_shade();
    r.set_notes(&[], NOW, 0, true);
    r.set_history(&History::default(), NOW, 0, true);
    common::tap(&mut r, 270, 12);
    common::frame(&mut r, &mut buf, w, "empty shade");
    let bare = buf.clone();
    r.set_history(&hist, NOW, 0, true);
    common::frame(&mut r, &mut buf, w, "empty shade with a history");
    common::write_png("tp10-shade-empty-virt.png", &buf, w, h);
    assert_ne!(buf, bare, "History shows with a history");
    common::tap(&mut r, EMPTY_HISTORY.0, EMPTY_HISTORY.1);
    common::frame(&mut r, &mut buf, w, "history again");
    assert!(
        r.history_open(),
        "the empty shade's History {EMPTY_HISTORY:?} missed"
    );
    // the sheet's Clear all
    common::tap(&mut r, 270, SHEET_CLEAR_Y);
    assert!(r.take_history_cleared(), "the sheet's Clear all");
}

// virt pixels, measured from the snapshots
const CLEAR_ALL: (i32, i32) = (127, 840);
const HISTORY: (i32, i32) = (414, 356);
const FIRST_ROW_Y: i32 = 230;
const EMPTY_HISTORY: (i32, i32) = (270, 375);
const SHEET_CLEAR_Y: i32 = 1030;
