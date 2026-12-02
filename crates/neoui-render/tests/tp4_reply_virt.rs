// SPDX-License-Identifier: Apache-2.0
#[allow(dead_code)]
mod common;

use neoui_proto::page::{action, style};
use neoui_render::Notification;

const NOW: u64 = 1_795_691_635_000;

/// The card of tp4_reply.rs (the kit's reply card too).
fn ava() -> Notification {
    Notification {
        id: 2,
        title: "Ava Lindqvist".into(),
        text: "Yes. 7 at the usual place?\nRunning late, see you at 7?".into(),
        style: style::CONVERSATION,
        channel: 1,
        initials: "AL".into(),
        tint: 0x22b46a,
        actions: vec!["Reply".into(), "Mark read".into(), "Call".into()],
        action_kinds: vec![action::REPLY, action::IN_PLACE],
        when: NOW,
        ..Notification::default()
    }
}

/// The inline reply at virt's screen (539 px wide, 1.497 px a dp; virt-taps' TP4 step taps these places): each of the
/// card's lines stays one line, as at 3 px a dp, so the quick replies and Send are where they are on the phone.
#[test]
fn inline_reply_at_a_fractional_scale() {
    let (w, h) = (539, 1079);
    let d = common::dp(w, h);
    let at = |x: f32, y: f32| ((x * d) as i32, (y * d) as i32);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0; (w * h) as usize];
    let ava = ava();
    let list: Vec<(&str, &Notification)> = vec![("messages", &ava)];
    r.show("home", "");
    r.set_reply_apps(&["messages"]);
    r.set_notes(&list, NOW, 0, true);
    r.set_banner(Some(("messages", 2)));
    common::frame(&mut r, &mut buf, w, "banner");
    let (x, y) = at(73.0, 133.0);
    common::tap(&mut r, x, y);
    common::frame(&mut r, &mut buf, w, "reply field");
    assert!(r.replying(), "the field is open");
    let (x, y) = at(120.0, 270.0);
    common::tap(&mut r, x, y);
    common::frame(&mut r, &mut buf, w, "quick reply");
    let (x, y) = at(316.0, 222.0);
    common::tap(&mut r, x, y);
    common::frame(&mut r, &mut buf, w, "sent");
    assert_eq!(
        r.take_replies(),
        vec![("messages".into(), 2, "On my way".into())]
    );
}
