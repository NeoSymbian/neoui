// SPDX-License-Identifier: Apache-2.0
// Own test binary (process): Slint's platform is a per-process singleton, so one renderer runs every check.
#[allow(dead_code)] // helpers shared with the snapshot tests
mod common;

/// (u-shell) A peek onto home starts from a cached picture of home: renders draw nothing while the peek runs, then
/// `finish_cached` has the next one draw the window whole, which is what a full redraw draws. Another screen in
/// between ends it with a whole redraw too.
#[test]
fn a_cached_home_is_drawn_again_once_the_peek_ends() {
    let (w, h) = (1080, 2160);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0u32; (w * h) as usize];
    r.set_server_transitions(true); // as the shell: no Slint fades between screens
    r.show("home", "");
    common::frame(&mut r, &mut buf, w, "home");
    let home = buf.clone();
    r.show("menu", "");
    common::frame(&mut r, &mut buf, w, "menu");

    // the peek: home again, its cached picture (rows 900.. cleared: only the final redraw can bring them back)
    r.show("home", "");
    buf.copy_from_slice(&home);
    buf[900 * w as usize..].fill(0);
    r.render_cached();
    for i in 0..5 {
        common::advance(17);
        let d = r.render(&mut buf, w as usize);
        assert_eq!(d.bounds().h, 0, "peek frame {i} drew");
        assert!(
            r.has_active_animations(),
            "frames stop while the picture shows"
        );
    }
    r.finish_cached();
    assert_eq!(
        r.render(&mut buf, w as usize).bounds().h,
        h,
        "the end of the peek didn't draw home whole"
    );
    let after = buf.clone();
    buf.fill(0);
    r.repaint_all();
    r.render(&mut buf, w as usize);
    assert_eq!(after, buf, "home after the peek isn't a full redraw");

    // the screen changes under the picture (the peek cancelled): the next render draws all of it
    r.render_cached();
    r.render(&mut buf, w as usize);
    r.show("menu", "");
    buf.fill(0);
    r.render(&mut buf, w as usize);
    let menu = buf.clone();
    buf.fill(0);
    r.repaint_all();
    r.render(&mut buf, w as usize);
    assert_eq!(buf, menu, "the menu after the picture isn't whole");
}
