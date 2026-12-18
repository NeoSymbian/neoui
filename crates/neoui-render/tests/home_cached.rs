// SPDX-License-Identifier: Apache-2.0
// Own test binary (process): Slint's platform is a per-process singleton, so one renderer runs every check.
#[allow(dead_code)] // helpers shared with the snapshot tests
mod common;

/// (u-shell) A peek onto home starts from a cached picture of home: the first render draws nothing, the next ones a
/// band of at most 512 rows each, and once they are done the buffer is what a full redraw draws. Another screen in
/// between ends the bands with a whole redraw; `finish_bands` draws the rest at once.
#[test]
fn a_cached_home_is_drawn_again_in_bands() {
    let (w, h) = (1080, 2160);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0u32; (w * h) as usize];
    r.set_server_transitions(true); // as the shell: no Slint fades between screens
    r.show("home", "");
    common::frame(&mut r, &mut buf, w, "home");
    let home = buf.clone();
    r.show("menu", "");
    common::frame(&mut r, &mut buf, w, "menu");

    // the peek: home again, its cached picture (rows 900.. cleared: only the bands can bring them back)
    r.show("home", "");
    buf.copy_from_slice(&home);
    buf[900 * w as usize..].fill(0);
    r.render_cached();
    assert_eq!(
        r.render(&mut buf, w as usize).bounds().h,
        0,
        "the cached frame drew"
    );
    let mut frames = 0;
    while r.has_active_animations() {
        common::advance(17);
        let d = r.render(&mut buf, w as usize);
        assert!(
            d.bounds().h <= 512,
            "frame {frames}: a band drew {} rows",
            d.bounds().h
        );
        frames += 1;
        assert!(frames < 10, "the bands don't end");
    }
    assert!(frames >= 4, "home went in {frames} bands");
    let banded = buf.clone();
    buf.fill(0);
    r.repaint_all();
    r.render(&mut buf, w as usize);
    let wrong = (0..buf.len()).filter(|&i| buf[i] != banded[i]).count();
    assert_eq!(wrong, 0, "{wrong} px differ from a full redraw");

    // the rest at once
    r.render_cached();
    r.render(&mut buf, w as usize);
    buf[1500 * w as usize..].fill(0);
    r.finish_bands();
    assert_eq!(
        r.render(&mut buf, w as usize).bounds().h,
        h,
        "the rest wasn't drawn at once"
    );
    assert_eq!(buf, banded);

    // the screen changes under the bands: the next render draws all of it
    r.render_cached();
    r.render(&mut buf, w as usize);
    r.show("menu", "");
    buf.fill(0);
    r.render(&mut buf, w as usize);
    let menu = buf.clone();
    buf.fill(0);
    r.repaint_all();
    r.render(&mut buf, w as usize);
    assert_eq!(buf, menu, "the menu after the bands isn't whole");
}
