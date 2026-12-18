// SPDX-License-Identifier: Apache-2.0
// Own test binary (process): Slint's platform is a per-process singleton, so one renderer runs every check.
#[allow(dead_code)] // helpers shared with the snapshot tests
mod common;

use neoui_proto::{InputEvent, TouchPhase};

/// smooth-ui S2d: a list dragged on the Pixel's screen is drawn by shifting the pixels it showed and letting Slint
/// draw only the uncovered rows; once it stops, (GX8) a band a frame draws it again, and the result must match what a
/// full redraw draws.
#[test]
fn a_scrolled_list_shifts_and_matches_a_full_redraw() {
    let (w, h) = (1080, 2160);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0u32; (w * h) as usize];
    r.set_server_transitions(true);
    // Open apps with a dozen cards: taller than the screen
    r.set_running(&[
        "clock", "terminal", "files", "devtools", "kit", "legacy", "phone", "contacts", "messages",
        "browser", "settings", "camera",
    ]);
    r.show("switcher", "");
    common::frame(&mut r, &mut buf, w, "switcher");

    let x = 540;
    let touch = |r: &mut neoui_render::Renderer, y, phase| {
        r.dispatch(InputEvent::Touch { id: 0, x, y, phase })
    };
    touch(&mut r, 1700, TouchPhase::Down);
    let mut shifted = 0;
    for i in 1..=12 {
        common::advance(17);
        // (GX8 round 6) one frame with no move mid-drag (the finger's events and the frames don't line up): the
        // repair waits for a second still frame, so this one draws nothing
        if i == 6 {
            let damage = r.render(&mut buf, w as usize);
            assert_eq!(r.take_shifts(), 0);
            assert_eq!(
                damage.bounds().h,
                0,
                "a still frame mid-drag drew a repair band"
            );
            continue;
        }
        touch(&mut r, 1700 - i * 40, TouchPhase::Move);
        r.render(&mut buf, w as usize);
        shifted += r.take_shifts();
    }
    assert!(
        shifted >= 8,
        "the drag went through the shift path ({shifted} of 11 frames)"
    );

    // the finger rests: nothing scrolls, so the renderer draws the list again, (GX8) a band of at most 512 rows a
    // frame, until it is done
    // rows inside the list cleared: only the repair's bands can bring them back
    buf[400 * w as usize..1600 * w as usize].fill(0);
    let mut frames = 0;
    loop {
        common::advance(17);
        touch(&mut r, 1700 - 12 * 40, TouchPhase::Move);
        let damage = r.render(&mut buf, w as usize);
        assert_eq!(r.take_shifts(), 0);
        frames += 1;
        assert!(
            damage.bounds().h <= 512,
            "frame {frames} of the repair drew {} rows",
            damage.bounds().h
        );
        if !r.has_active_animations() {
            break;
        }
        assert!(frames < 10, "the repair doesn't end");
    }
    assert!(frames >= 3, "the repair took {frames} frames");
    let repaired = buf.clone();
    // the same frame drawn whole, into a cleared buffer (so a missing redraw can't pass)
    buf.fill(0);
    r.repaint_all();
    r.render(&mut buf, w as usize);
    let wrong = (0..buf.len()).filter(|&i| buf[i] != repaired[i]).count();
    assert_eq!(wrong, 0, "{wrong} px differ from a full redraw");
    touch(&mut r, 1220, TouchPhase::Up);

    // (GX8 round 7) the last move and the lift in one frame move the list twice: still one list, shifted (it was
    // counted as two, and Slint drew the whole list: a 14-21 ms frame on the Pixel at the end of every drag); and
    // once the flick ends, the renderer asks for the still frame that starts the repair
    r.show("menu", "");
    common::frame(&mut r, &mut buf, w, "menu");
    touch(&mut r, 1700, TouchPhase::Down);
    // the events come in, the frame is drawn later (on the Pixel, at the next frame's start): the flick that the
    // lift starts has moved the list again by then
    for i in 1..=6 {
        touch(&mut r, 1700 - i * 40, TouchPhase::Move);
        if i < 6 {
            common::advance(17);
            r.render(&mut buf, w as usize);
            r.take_shifts();
        }
    }
    touch(&mut r, 1460, TouchPhase::Up);
    common::advance(17);
    r.render(&mut buf, w as usize);
    assert_eq!(r.take_shifts(), 1, "the frame with the lift wasn't shifted");
    let mut frames = 0;
    while r.has_active_animations() {
        common::advance(17);
        r.render(&mut buf, w as usize);
        frames += 1;
        assert!(frames < 200, "the flick and its repair don't end");
    }
    let repaired = buf.clone();
    buf.fill(0);
    r.repaint_all();
    r.render(&mut buf, w as usize);
    let wrong = (0..buf.len()).filter(|&i| buf[i] != repaired[i]).count();
    assert_eq!(
        wrong, 0,
        "{wrong} px differ from a full redraw after the flick"
    );
}
