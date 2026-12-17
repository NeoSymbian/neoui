// SPDX-License-Identifier: Apache-2.0
//! Animation frames composed from snapshots ("layers") instead of Slint renders (smooth-ui S2): a screen is drawn
//! once, then a transition only blends or shifts pixels that are already there. Plain integer code (the compiler may
//! vectorise it with NEON on the ARMv8 user side).

/// Blend two XRGB8888 rows into `dst`: each channel `(a * (256 - t) + b * t) >> 8`, `t` in 0..=256 (0 = all `a`,
/// 256 = all `b`). Red and blue share one multiply: each lane's product stays under 0x10000, so nothing carries.
pub fn blend_row(dst: &mut [u32], a: &[u32], b: &[u32], t: u32) {
    let t = t.min(256);
    let s = 256 - t;
    for ((d, &a), &b) in dst.iter_mut().zip(a).zip(b) {
        let rb = ((a & 0x00ff_00ff) * s + (b & 0x00ff_00ff) * t) >> 8 & 0x00ff_00ff;
        let g = ((a & 0x0000_ff00) * s + (b & 0x0000_ff00) * t) >> 8 & 0x0000_ff00;
        *d = 0xff00_0000 | rb | g;
    }
}

/// Ease-out-quad (Slint's `ease-out-quad`) on a 0..=256 scale: fast start, gentle stop.
pub fn ease_out_quad(x: u32) -> u32 {
    let r = 256 - x.min(256);
    256 - r * r / 256
}

/// A running animation: its eased progress (0..=256) at a given time, `None` once it is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    start_ms: u64,
    duration_ms: u32,
}

impl Transition {
    pub fn new(start_ms: u64, duration_ms: u32) -> Self {
        Self {
            start_ms,
            duration_ms: duration_ms.max(1),
        }
    }

    pub fn progress(&self, now_ms: u64) -> Option<u32> {
        let dt = now_ms.saturating_sub(self.start_ms);
        if dt >= u64::from(self.duration_ms) {
            return None;
        }
        Some(ease_out_quad(
            (dt * 256 / u64::from(self.duration_ms)) as u32,
        ))
    }
}

/// A row of two pages side by side (smooth-ui S2c): `cur` shifted right by `offset` px, the gap it leaves filled
/// from `next` (the page to the right when `offset` < 0, to the left when > 0). All three rows are as long.
pub fn slide_row(out: &mut [u32], cur: &[u32], next: &[u32], offset: i32) {
    let w = out.len();
    let s = offset.unsigned_abs() as usize;
    if s >= w {
        out.copy_from_slice(next);
    } else if offset <= 0 {
        out[..w - s].copy_from_slice(&cur[s..]);
        out[w - s..].copy_from_slice(&next[..s]);
    } else {
        out[..s].copy_from_slice(&next[w - s..]);
        out[s..].copy_from_slice(&cur[..w - s]);
    }
}

/// The home page swipe as the UI server runs it (smooth-ui S2c): the current page follows the finger 1:1 toward one
/// neighbour (`dir` -1 = the next page, coming in from the right; 1 = the previous one), then settles onto it or back.
#[derive(Clone, Copy, Debug)]
pub struct Slide {
    dir: i32,
    width: i32,
    /// offset minus the finger's x
    base: i32,
    /// where the current page is drawn now (px; 0 = in place, `dir * width` = the neighbour in place)
    pub offset: i32,
    settle: Option<(Transition, i32, i32)>,
}

impl Slide {
    /// Start at `offset` (what is on screen) with the finger at `x`.
    pub fn start(dir: i32, width: i32, x: i32, offset: i32) -> Self {
        Self {
            dir: dir.signum(),
            width,
            base: offset - x,
            offset,
            settle: None,
        }
    }

    pub fn dir(&self) -> i32 {
        self.dir
    }

    pub fn drag(&mut self, x: i32) {
        let o = self.base + x;
        self.offset = if self.dir < 0 {
            o.clamp(-self.width, 0)
        } else {
            o.clamp(0, self.width)
        };
    }

    /// The finger lifted: settle onto the neighbour (`commit`) or back, over `ms`.
    pub fn release(&mut self, now_ms: u64, commit: bool, ms: u32) {
        let to = if commit { self.dir * self.width } else { 0 };
        self.settle = Some((Transition::new(now_ms, ms), self.offset, to));
    }

    pub fn committed(&self) -> bool {
        self.settle.is_some_and(|(_, _, to)| to != 0)
    }

    /// Move the settling page on; true while the finger is down or the page settles, false once it has settled.
    pub fn step(&mut self, now_ms: u64) -> bool {
        let Some((tr, from, to)) = self.settle else {
            return true;
        };
        match tr.progress(now_ms) {
            Some(e) => {
                self.offset = from + (to - from) * e as i32 / 256;
                true
            }
            None => {
                self.offset = to;
                false
            }
        }
    }
}

/// (G3) An Open apps thumbnail: the top `h` rows (`w` wide, `stride` per row) of an XRGB8888 surface, each `k` × `k`
/// block averaged into one pixel (`w / k` × `h / k`, the edge's leftover pixels dropped).
#[must_use]
pub fn downsample(
    src: &[u32],
    stride: usize,
    w: usize,
    h: usize,
    k: usize,
) -> (usize, usize, alloc::vec::Vec<u32>) {
    let k = k.max(1);
    let (tw, th) = (w / k, h.min(src.len() / stride.max(1)) / k);
    let n = (k * k) as u32;
    let mut out = alloc::vec::Vec::with_capacity(tw * th);
    for ty in 0..th {
        for tx in 0..tw {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for y in ty * k..ty * k + k {
                for &p in &src[y * stride + tx * k..][..k] {
                    r += p >> 16 & 0xff;
                    g += p >> 8 & 0xff;
                    b += p & 0xff;
                }
            }
            out.push(0xff00_0000 | ((r / n) << 16) | ((g / n) << 8) | (b / n));
        }
    }
    (tw, th, out)
}

/// One plane of a transition on the display processor (DP4, docs hardware/display.md): the screen on display
/// (`top: false`) or the incoming one (`top: true`), its crop `src`, where that goes (`x`, `y`) and its alpha. Plane 0
/// of a stack is always the screen on display, whole: the incoming screen's planes go over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plane {
    pub top: bool,
    pub src: neoui_proto::Rect,
    pub x: i32,
    pub y: i32,
    pub alpha: u8,
}

/// A stack of at most four planes, bottom first; `len` of them are used.
#[derive(Clone, Copy, Debug)]
pub struct Planes {
    pub planes: [Plane; 4],
    pub len: usize,
}

impl Planes {
    fn base(w: usize, h: usize) -> Self {
        let p = Plane {
            top: false,
            src: neoui_proto::Rect::new(0, 0, w as u32, h as u32),
            x: 0,
            y: 0,
            alpha: 255,
        };
        Self {
            planes: [p; 4],
            len: 1,
        }
    }

    /// Add the crop `(sx, sy, cw, ch)` of a layer at `(x, y)`; an empty one is left out.
    fn add(
        &mut self,
        top: bool,
        (sx, sy, cw, ch): (usize, usize, usize, usize),
        (x, y): (usize, usize),
        alpha: u8,
    ) {
        if cw > 0 && ch > 0 && self.len < 4 {
            self.planes[self.len] = Plane {
                top,
                src: neoui_proto::Rect::new(sx as i32, sy as i32, cw as u32, ch as u32),
                x: x as i32,
                y: y as i32,
                alpha,
            };
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[Plane] {
        &self.planes[..self.len]
    }
}

/// [`fade`]'s frame as planes: the incoming screen at alpha `e` (0..=256) over the one on display, its body (`rise`:
/// first row and height) `16 dp` lower at first, as `fade` lifts it. The rows the lifted body uncovers show the old
/// screen (`fade` repeats the body's first row there).
pub fn fade_planes(w: usize, h: usize, rise: Option<(usize, usize)>, e: u32) -> Planes {
    let mut p = Planes::base(w, h);
    let alpha = (e.min(256) * 255 / 256) as u8;
    let (by, bh) = rise.map_or((0, 0), |(y, n)| (y.min(h), n.min(h - y.min(h))));
    let lift = (w.min(h) * 16 / 360 * (256 - e.min(256) as usize) / 256).min(bh);
    if bh == 0 {
        p.add(true, (0, 0, w, h), (0, 0), alpha);
        return p;
    }
    p.add(true, (0, 0, w, by), (0, 0), alpha);
    p.add(true, (0, by, w, bh - lift), (0, by + lift), alpha);
    p.add(true, (0, by + bh, w, h - by - bh), (0, by + bh), alpha);
    p
}

/// [`slide_row`]'s frame as planes: in the band `strip`, the page on display shifted right by `offset` px with the
/// neighbour (the top layer) beside it; the rest of the screen stays.
pub fn slide_planes(w: usize, h: usize, strip: neoui_proto::Rect, offset: i32) -> Planes {
    let mut p = Planes::base(w, h);
    let y = (strip.y.max(0) as usize).min(h);
    let bh = (strip.h as usize).min(h - y);
    let s = (offset.unsigned_abs() as usize).min(w);
    if offset <= 0 {
        p.add(false, (s, y, w - s, bh), (0, y), 255);
        p.add(true, (0, y, s, bh), (w - s, y), 255);
    } else {
        p.add(true, (w - s, y, s, bh), (0, y), 255);
        p.add(false, (0, y, w - s, bh), (s, y), 255);
    }
    p
}

#[cfg(test)]
mod tests {
    #[test]
    fn downsample_averages_blocks() {
        // 4 × 3 pixels, stride 5: two 2 × 2 blocks (the third row and the fifth column are dropped)
        let src = [
            0x00_00_00, 0x00_00_10, 0xff_00_00, 0xff_00_00, 0x12_34_56, //
            0x00_00_20, 0x00_00_30, 0xff_00_00, 0xff_00_00, 0, //
            0xab, 0xab, 0xab, 0xab, 0xab,
        ];
        let (w, h, px) = super::downsample(&src, 5, 4, 3, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(px, [0xff00_0018, 0xffff_0000]);
    }

    use super::*;

    fn reference(a: u32, b: u32, t: u32) -> u32 {
        let ch = |sh: u32| ((a >> sh & 0xff) * (256 - t) + (b >> sh & 0xff) * t) >> 8 << sh;
        0xff00_0000 | ch(16) | ch(8) | ch(0)
    }

    #[test]
    fn blend_matches_the_per_channel_formula() {
        let a = [
            0xff00_0000,
            0xffff_ffff,
            0xff12_3456,
            0xff80_7f01,
            0x00ff_00ff,
        ];
        let b = [
            0xffff_ffff,
            0xff00_0000,
            0xfffe_dcba,
            0xff01_80ff,
            0x0000_ff00,
        ];
        let mut d = [0; 5];
        for t in [0, 1, 64, 128, 200, 255, 256] {
            blend_row(&mut d, &a, &b, t);
            for i in 0..a.len() {
                assert_eq!(d[i], reference(a[i], b[i], t), "pixel {i}, t {t}");
            }
        }
        blend_row(&mut d, &a, &b, 0);
        assert_eq!(&d[..4], &a[..4]);
        blend_row(&mut d, &a, &b, 256);
        assert_eq!(&d[..4], &b[..4]);
    }

    #[test]
    fn slide_puts_the_neighbour_beside_the_current_row() {
        let cur = [1, 2, 3, 4];
        let next = [5, 6, 7, 8];
        let mut out = [0; 4];
        slide_row(&mut out, &cur, &next, 0);
        assert_eq!(out, cur);
        // finger moved left by 1: the next page comes in from the right
        slide_row(&mut out, &cur, &next, -1);
        assert_eq!(out, [2, 3, 4, 5]);
        slide_row(&mut out, &cur, &next, -4);
        assert_eq!(out, next);
        // finger moved right by 3: the previous page comes in from the left
        slide_row(&mut out, &cur, &next, 3);
        assert_eq!(out, [6, 7, 8, 1]);
    }

    #[test]
    fn slide_follows_the_finger_toward_the_neighbour_only_then_settles() {
        // toward the next page (finger moving left), 100 px wide, started with Slint's drag at -6 and the finger at 50
        let mut s = Slide::start(-1, 100, 50, -6);
        assert_eq!(s.offset, -6);
        s.drag(30);
        assert_eq!(s.offset, -26, "1:1 with the finger");
        s.drag(90);
        assert_eq!(s.offset, 0, "never past the current page");
        s.drag(-200);
        assert_eq!(s.offset, -100, "never past the neighbour");
        s.drag(10);
        s.release(1000, true, 200);
        assert!(s.committed());
        assert!(s.step(1100) && s.offset < -46 && s.offset > -100);
        assert!(!s.step(1200));
        assert_eq!(s.offset, -100);

        let mut s = Slide::start(1, 100, 0, 0);
        s.drag(20);
        assert!(s.step(0), "live while the finger is down");
        s.release(0, false, 200);
        assert!(!s.committed());
        assert!(!s.step(500));
        assert_eq!(s.offset, 0);
    }

    #[test]
    fn easing_and_transition_ends() {
        assert_eq!(ease_out_quad(0), 0);
        assert_eq!(ease_out_quad(256), 256);
        assert!(
            ease_out_quad(128) > 128,
            "ease-out runs ahead at the midpoint"
        );
        let tr = Transition::new(1000, 250);
        assert_eq!(tr.progress(1000), Some(0));
        assert!(tr.progress(1125).is_some_and(|e| e > 128 && e < 256));
        assert_eq!(tr.progress(1250), None);
        assert_eq!(
            tr.progress(900),
            Some(0),
            "a clock before the start counts as the start"
        );
    }

    /// Draw a plane stack the way the display processor does (no scaling, alpha blend over what is under it) from two
    /// layers, to compare with the CPU's frames.
    fn draw(stack: &Planes, base: &[u32], top: &[u32], w: usize, h: usize) -> alloc::vec::Vec<u32> {
        let mut out = alloc::vec![0u32; w * h];
        for p in stack.as_slice() {
            let src = if p.top { top } else { base };
            for r in 0..p.src.h as usize {
                for c in 0..p.src.w as usize {
                    let s = src[(p.src.y as usize + r) * w + p.src.x as usize + c];
                    let d = &mut out[(p.y as usize + r) * w + p.x as usize + c];
                    // the shell's blend at t = alpha * 256 / 255 (exact at 0 and 255)
                    *d = reference(*d, s, (u32::from(p.alpha) * 256 + 127) / 255);
                }
            }
        }
        out
    }

    #[test]
    fn slide_planes_match_slide_rows() {
        let (w, h) = (8, 6);
        let old: alloc::vec::Vec<u32> = (0..w * h).map(|i| 0xff00_0000 | i as u32).collect();
        let new: alloc::vec::Vec<u32> = (0..w * h).map(|i| 0xff10_0000 | i as u32).collect();
        let strip = neoui_proto::Rect::new(0, 2, w as u32, 3);
        for offset in [-8, -5, -1, 0, 1, 3, 8, 20, -20] {
            let stack = slide_planes(w, h, strip, offset);
            assert!(stack.len <= 3);
            let got = draw(&stack, &old, &new, w, h);
            let mut want = old.clone();
            for y in 2..5 {
                let mut row = alloc::vec![0; w];
                slide_row(
                    &mut row,
                    &old[y * w..][..w],
                    &new[y * w..][..w],
                    offset.clamp(-(w as i32), w as i32),
                );
                want[y * w..][..w].copy_from_slice(&row);
            }
            assert_eq!(got, want, "offset {offset}");
        }
    }

    #[test]
    fn fade_planes_cover_the_screen_and_lift_the_body() {
        let (w, h) = (360, 400);
        // the ends: all old, all new (no lift left)
        let p = fade_planes(w, h, Some((10, 200)), 0);
        assert!(p.as_slice()[1..].iter().all(|q| q.alpha == 0 && q.top));
        let p = fade_planes(w, h, Some((10, 200)), 256);
        assert_eq!(p.len, 4);
        let rows: u32 = p.as_slice()[1..].iter().map(|q| q.src.h).sum();
        assert_eq!(rows, h as u32);
        assert!(
            p.as_slice()[1..]
                .iter()
                .all(|q| q.alpha == 255 && q.y == q.src.y)
        );
        // halfway: the body's crop 8 px (16 dp at 360 px wide, half eased) lower and 8 rows shorter
        let p = fade_planes(w, h, Some((10, 200)), 128);
        assert_eq!(
            p.planes[2].src,
            neoui_proto::Rect::new(0, 10, w as u32, 192)
        );
        assert_eq!(p.planes[2].y, 18);
        // no rise: one full-screen plane over the old screen
        let p = fade_planes(w, h, None, 100);
        assert_eq!(p.len, 2);
        assert_eq!(
            p.planes[1].src,
            neoui_proto::Rect::new(0, 0, w as u32, h as u32)
        );
        // and the picture without a lift is the CPU's blend
        let old: alloc::vec::Vec<u32> = (0..w * h).map(|i| 0xff00_0000 | (i as u32 * 7)).collect();
        let new: alloc::vec::Vec<u32> = (0..w * h).map(|i| 0xff00_0000 | (i as u32 * 13)).collect();
        let got = draw(&fade_planes(w, h, None, 256), &old, &new, w, h);
        assert_eq!(got, new);
    }
}
