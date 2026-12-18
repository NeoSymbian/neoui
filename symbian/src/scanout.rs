// SPDX-License-Identifier: GPL-3.0-only
//! Where the shell's pixels go (docs hardware/display.md DP4). With the NeoDisplay LDD (`e32::display::NeoDisplay`):
//! two cacheable screen buffers the display scans out, the one drawn presented at the next frame boundary (vsync
//! paced, no tearing), and transitions as plane stacks: the screen on display under the incoming one, moved and
//! faded by the display processor at each frame, with no pixels drawn. Without it (no driver, an old kernel, no
//! contiguous memory): the boot frame buffer, written directly, as before DP4.
//!
//! The rest of the shell draws as it always did, by rectangles (`blit`, `blit_to`); the buffer it draws into is brought
//! up to date with the one on display first (the rectangles the last frame drew, "buffer age"), and [`Screen::flush`]
//! presents it. With protocol 1.26 the front app's own buffer can be a plane over the shell's ([`Screen::set_app`]):
//! scanned out with no copy, and given back once a later frame without it is on screen ([`Screen::take_released`]).
//!
//! (GX8) Once the GPU is up, it does the catch-up and a scrolled list's shift ([`Screen::shift`]) in the same cached
//! buffers (imported into it, their lines padded to its 64 bytes): `gx.rs` keeps the CPU's caches out of its way.
//!
//! (GX8 round 6) With a display that queues a commit behind the one in flight ([`CAP_QUEUE`], the Pixel's command-mode
//! panel), frames are pipelined: [`Screen::flush`] commits the back buffer behind the frame still in flight, and the
//! next frame draws as soon as the buffer it gets back is no longer scanned out ([`Swap::settle_back`]), not once the
//! last frame is reported on screen. The panel reports a frame at the end of its transfer, ~14 ms after it latched
//! and ~3 ms before the next latch: waiting for that report before drawing left 3 ms to draw and present, so any
//! frame with more work after the wait (a peek's GPU card: ~4.5 ms) took two vsyncs.

use crate::gx::{GpuTimes, Gx, Probe, ScreenBo};
use alloc::vec::Vec;
use core::cell::RefCell;
use e32::chunk::Chunk;
use e32::display::{Display, DisplayBuffer, NeoDisplay};
use e32::dprintln;
use e32::sys::display::{self as d, TNeoDisplayBuffer, TNeoDisplayRect};
use neoui_proto::Rect;
use neoui_render::layer::Plane;

/// shortcut: the DP4 plane stack (kernel `neo_display.h` ENeoDisplayCommit) mirrored here until e32-sys has it;
/// move it there at the next e32 bump (one e32 rev across SYSSTART's pins).
const COMMIT: i32 = 7;
const KERR_NOT_READY: i32 = -18;
const CAP_PLANES: u32 = 0x8;
/// (dp4-miss, kernel `dp4-miss`) a Commit's KErrNotReady has cleaned its iClean already
const CAP_CLEAN_FIRST: u32 = 0x10;
/// (dp4-miss, kernel `dp4-miss`) a Commit queues behind the one in flight; the frame interrupt that reports that one
/// on screen arms it, so it takes the next frame whenever in this frame it came; `TNeoDisplayFrame::iPad` is the frame
/// its serial was reported at
const CAP_QUEUE: u32 = 0x20;
/// (DP5, kernel `dp5`) one plane of a commit may be NV12 and/or scaled (its iDstWidth/iDstHeight; bonito's VIG1)
const CAP_VIDEO: u32 = 0x40;
/// (DP5) NV12 (DRM fourcc), write-combined buffers, BT.709 planes (kernel `neo_display.h`)
const FORMAT_NV12: u32 = 0x3231_564e;
const BUFFER_WC: u32 = 0x1;
const PLANE_BT709: u32 = 0x2;
/// (DP5 overlay) DRM fourcc 'AR24' (kernel `neo_display.h`): per-pixel alpha, on an XRGB buffer
const FORMAT_ARGB8888: u32 = 0x3432_5241;
const MAX_PLANES: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TNeoDisplayPlane {
    i_buffer: u32,
    i_format: u32,
    i_src: TNeoDisplayRect,
    i_x: i32,
    i_y: i32,
    i_alpha: u32,
    i_flags: u32,
    i_clean: TNeoDisplayRect,
    /// (DP5) the size on screen; 0, 0: the crop's. Sent only to a kernel with [`CAP_VIDEO`] (DP4's plane ends above)
    i_dst_width: i32,
    i_dst_height: i32,
}

#[repr(C)]
#[derive(Default)]
struct TNeoDisplayCommit {
    i_count: u32,
    i_serial: u32,
    i_planes: [TNeoDisplayPlane; MAX_PLANES],
}

/// A rectangle as `(x0, y0, x1, y1)`, ends exclusive.
pub type Span = (usize, usize, usize, usize);

fn union(a: Option<Span>, b: Span) -> Span {
    a.map_or(b, |a| {
        (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
    })
}

fn rect((x0, y0, x1, y1): Span) -> TNeoDisplayRect {
    TNeoDisplayRect {
        i_x: x0 as i32,
        i_y: y0 as i32,
        i_width: (x1 - x0) as i32,
        i_height: (y1 - y0) as i32,
    }
}

fn covers(outer: Span, inner: Span) -> bool {
    outer.0 <= inner.0 && outer.1 <= inner.1 && outer.2 >= inner.2 && outer.3 >= inner.3
}

fn span(r: Rect) -> Span {
    let (x, y) = (r.x.max(0) as usize, r.y.max(0) as usize);
    (x, y, x + r.w as usize, y + r.h as usize)
}

/// (DP5 overlay) `src`'s pixels into `dst`, black (0x000000) see-through, the rest opaque.
fn key_black(dst: &mut [u32], src: &[u32]) {
    for (d, &p) in dst.iter_mut().zip(src) {
        *d = if p & 0x00ff_ffff == 0 {
            0
        } else {
            p | 0xff00_0000
        };
    }
}

fn grect((x0, y0, x1, y1): Span) -> neogpu::Rect {
    neogpu::Rect {
        x: x0 as u32,
        y: y0 as u32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    }
}

/// A screen buffer: the display's id and our mapping (cached).
struct Buf {
    id: u32,
    chunk: Chunk,
}

/// BUFFER_ALLOC with `stride` bytes per line (GX8: the 2D engine's 64-byte pitch; a kernel before GX8 gives width *
/// 4 whatever we ask): the buffer and the stride it got.
fn alloc(dev: &NeoDisplay, stride: u32) -> Result<(Buf, u32), i32> {
    let mut b = TNeoDisplayBuffer {
        i_stride: stride,
        ..TNeoDisplayBuffer::default()
    };
    // SAFETY: BUFFER_ALLOC takes a TNeoDisplayBuffer (in/out), alive for the synchronous call.
    let r = unsafe {
        dev.channel().control(
            d::control::BUFFER_ALLOC,
            (&raw mut b).cast(),
            core::ptr::null_mut(),
        )
    };
    if r < 0 {
        return Err(r);
    }
    let buf = Buf {
        id: b.i_id,
        chunk: Chunk::from_handle(b.i_chunk),
    };
    Ok((buf, b.i_stride))
}

struct Swap {
    dev: NeoDisplay,
    bufs: [Buf; 2],
    /// pixels per line of a buffer, and the screen's size
    stride: usize,
    w: usize,
    h: usize,
    planes: bool,
    clean_first: bool,
    queue: bool,
    /// (DP5) the kernel takes a video plane (and the longer plane layout)
    video: bool,
    /// (GX8 round 6) flushes are commits that queue behind the one in flight (planes and [`CAP_QUEUE`])
    pipe: bool,
    st: State,
    /// (GX8) looking for the GPU, and the GPU once found with the two buffers imported (`None` again if it failed)
    probe: Probe,
    gx: Option<(Gx, [ScreenBo; 2])>,
    /// (GX8) a Card peek's layers, made when the GPU came up: the target and the page, cached display memory the
    /// GPU imported (the CPU writes them, then cleans what it wrote)
    layers: Option<[(Chunk, ScreenBo); 2]>,
}

#[derive(Default)]
struct State {
    /// the buffer on display (or in flight); the other is drawn
    front: usize,
    /// the last present's or commit's serial (0: none yet), and the one before it
    serial: u32,
    prev: u32,
    /// (GX8 round 6) the display's frame count just after the last pipelined flush, when it was armed at once (not
    /// queued): the buffer it replaced is scanned out until the frame boundary after that
    flipped: Option<u64>,
    /// (GX8 round 6) this frame is a peek's GPU card, and so was the last one flushed: their commits are counted
    card: bool,
    carding: bool,
    /// this frame drew into the back buffer (it was waited for and brought up to date)
    began: bool,
    /// what this frame changed in the back buffer: its own drawing, and with the catch-up (cleaned at the present)
    drawn: Option<Span>,
    dirty: Option<Span>,
    /// (GX8) what the CPU wrote of `dirty`: the present cleans only that (the GPU's rows are in memory already)
    cpu: Option<Span>,
    /// what the back buffer lacks of the front one: the last frame's drawing
    stale: Option<Span>,
    /// a transition's stack is on display: the back buffer is its top layer (the incoming screen)
    stacked: bool,
    /// the top layer was written since its last commit: clean it at the next
    clean_top: bool,
    /// time spent waiting for the display (µs, since the last `take_wait_us`)
    wait_us: u32,
    /// (GX8) the GPU copies' CPU time, by part (µs, since the last `take_gpu`)
    gpu: GpuTimes,
    /// (1.26) the front app's buffer to show over the shell's from the next flush (imported: its display id), and
    /// whether that changed since the last flush
    app: Option<(AppLayer, u32)>,
    app_dirty: bool,
    /// the app buffer in the last present or commit, and those it replaced, with the serial that replaced them
    live: Option<(i32, u32)>,
    retiring: Vec<(i32, u32, u32)>,
    /// (dp4-miss) the running transition's commits: how they landed ([`StackStats`])
    stack: StackLatch,
    /// (DP5) the video plane to show over the rest from the next flush, and whether that changed; the video buffer
    /// in the last present or commit, those it replaced (handle, the serial that replaced it), and video buffers to
    /// free once the display no longer reads them
    video: Option<VideoLayer>,
    video_dirty: bool,
    video_live: Option<i32>,
    video_retiring: Vec<(i32, u32)>,
    doomed: Vec<u32>,
    /// (DP5 overlay) the front app's pixels over its video plane, and its buffer in the last present or commit
    over: Option<Over>,
    over_live: Option<usize>,
}

/// (DP5 overlay) What an app draws over its video (a player's controls): its pixels in the video's rectangle, copied
/// into one of two write-combined buffers (the other may be on screen), black see-through, as ARGB planes over the
/// video plane. (boot11) Kept in tiles of [`TILE`] pixels: only the tiles the app redrew are copied (into a buffer, only
/// those it lacks), and only rectangles around its tiles with an opaque pixel are planes: a player's controls are a
/// few small rectangles, turned or not, not a full-screen plane (boot10/11: landscape dropped 35-55 pictures a window).
struct Over {
    /// screen-sized: any video rectangle fits, so a turn needs no new buffers (making them stalled the first picture)
    bufs: [(u32, Chunk); 2],
    /// pixels per line of a buffer
    stride: usize,
    /// where in the app's pixels it starts, where it shows on screen, and its size
    from: (usize, usize),
    at: (usize, usize),
    size: (usize, usize),
    /// tiles a line; each tile: has an opaque pixel (the app's now), and per buffer (bit 0, 1) lacks the app's pixels
    tiles_w: usize,
    opaque: Vec<bool>,
    stale: Vec<u8>,
    /// per tile of the whole buffer (`clear_w` a line; tiles line up with the overlay's), per buffer (bit 0, 1): holds
    /// nothing opaque. Kept across rectangles: a turn copies only the opaque tiles.
    clear_w: usize,
    clear: Vec<u8>,
    /// the planes' rectangles (overlay coordinates) for at most `.0` planes, made again when the tiles change
    rects: Option<(usize, Vec<Span>)>,
    /// the buffer to show from the next flush, and the serial that took each buffer off screen (0: none yet)
    cur: Option<usize>,
    replaced: [u32; 2],
    /// since when (fast counter) no video plane wanted it: the buffers go after [`OVER_KEEP_US`]
    off_at: Option<u32>,
    /// (boot10) since `since` (fast counter): fills, pixels filled, their time (µs), fills put off a frame
    stats: (u32, u64, u32, u32),
    since: u32,
}

/// (boot11) The overlay's tile: a redraw is copied, and planes cut, in whole tiles.
const TILE: usize = 32;
/// (boot11) How long the overlay's buffers stay after the video plane went (a pause, a toast, a turn).
const OVER_KEEP_US: u32 = 10_000_000;

impl Over {
    /// Tile `i`'s place in [`Self::clear`].
    fn clear_at(&self, i: usize) -> usize {
        i / self.tiles_w * self.clear_w + i % self.tiles_w
    }

    /// Its tiles' pixel rectangle (overlay coordinates).
    fn tile(&self, i: usize) -> Span {
        let (x, y) = (i % self.tiles_w * TILE, i / self.tiles_w * TILE);
        (
            x,
            y,
            (x + TILE).min(self.size.0),
            (y + TILE).min(self.size.1),
        )
    }

    /// At most `k` rectangles holding every opaque tile (overlay coordinates).
    fn rects(&mut self, k: usize) -> &[Span] {
        if self.rects.as_ref().is_none_or(|r| r.0 != k) {
            let r = rects(&self.opaque, self.tiles_w, k)
                .into_iter()
                .map(|(x0, y0, x1, y1)| {
                    (
                        x0 * TILE,
                        y0 * TILE,
                        (x1 * TILE).min(self.size.0),
                        (y1 * TILE).min(self.size.1),
                    )
                })
                .collect();
            self.rects = Some((k, r));
        }
        self.rects.as_ref().map_or(&[], |r| &r.1)
    }
}

/// At most `k` rectangles `(x0, y0, x1, y1)` (in tiles) holding every set cell of `grid` (`w` a line): the bounding
/// boxes of its 4-connected groups, the two whose union adds the least area merged while there are too many.
fn rects(grid: &[bool], w: usize, k: usize) -> Vec<Span> {
    if k == 0 || w == 0 {
        return Vec::new();
    }
    let mut seen = alloc::vec![false; grid.len()];
    let mut out: Vec<Span> = Vec::new();
    let mut stack = Vec::new();
    for start in 0..grid.len() {
        if !grid[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut b = (usize::MAX, usize::MAX, 0, 0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            b = (b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1));
            let mut near = |j: usize| {
                if grid[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                near(i - 1);
            }
            if x + 1 < w {
                near(i + 1);
            }
            if y > 0 {
                near(i - w);
            }
            if i + w < grid.len() {
                near(i + w);
            }
        }
        out.push(b);
    }
    let area = |r: Span| (r.2 - r.0) * (r.3 - r.1);
    // shortcut: cubic in the groups (a player's controls: a few dozen); a scanline merge if an app has hundreds
    while out.len() > k {
        let mut best = (usize::MAX, 0, 1);
        for i in 0..out.len() {
            for j in i + 1..out.len() {
                let u = union(Some(out[i]), out[j]);
                let cost = area(u).saturating_sub(area(out[i]) + area(out[j]));
                if cost < best.0 {
                    best = (cost, i, j);
                }
            }
        }
        out[best.1] = union(Some(out[best.1]), out[best.2]);
        out.remove(best.2);
    }
    out
}

/// (dp4-miss) A transition's commits as the display showed them: the last serial seen on screen and the frame it was
/// reported at, and those in flight (serial, index in the transition, how long after the frame report it was issued,
/// whether it cleaned).
#[derive(Default)]
struct StackLatch {
    seq: u32,
    seen: Option<(u32, u32)>,
    report_ticks: u32,
    flying: Vec<(u32, u32, u32, bool)>,
    stats: StackStats,
}

impl StackLatch {
    /// `shown` was on screen from frame `at` on: every frame since the last one seen beyond one per commit shown
    /// in between showed the same stack again.
    fn saw(&mut self, shown: u32, at: u32) {
        let done = |s: u32| shown.wrapping_sub(s) as i32 >= 0;
        let Some(&(_, seq, lag, cleaned)) = self.flying.iter().rfind(|f| done(f.0)) else {
            return; // nothing of this transition's landed: a present before it
        };
        if let Some((s0, at0)) = self.seen {
            let extra = at.wrapping_sub(at0).saturating_sub(shown.wrapping_sub(s0));
            if extra > 0 {
                self.stats.missed += extra;
                self.stats
                    .first_miss
                    .get_or_insert((seq, extra, lag, cleaned));
            }
        }
        self.seen = Some((shown, at));
        self.flying.retain(|f| !done(f.0));
    }
}

/// (dp4-miss) What the transitions' commits did since the last [`Screen::take_stack_stats`]: vsyncs that showed the
/// same stack again (a commit landed more than one frame after the one before it: a missed frame), the first such
/// commit (its index in its transition, the vsyncs it missed, how long after the frame report it was issued (µs),
/// whether it cleaned), and the longest time from a frame report to the next commit (µs).
#[derive(Default, Clone, Copy, Debug)]
pub struct StackStats {
    /// (GX8 round 6) of the commits counted: a peek's GPU card frames (pipelined presents, counted like a transition)
    pub cards: u32,
    pub missed: u32,
    pub first_miss: Option<(u32, u32, u32, bool)>,
    pub lag_max_us: u32,
}

/// (1.26) The front app's buffer as a plane: its chunk (a handle in this process, a screen-sized display buffer), the
/// crop `(w, h)` from its first pixel, where it goes, and what the app wrote into it since it was last shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppLayer {
    pub handle: i32,
    pub size: (usize, usize),
    pub at: (usize, usize),
    pub clean: (usize, usize, usize, usize),
}

/// (DP5) A video plane: a buffer of an app's `VIDEO_PLANE` set or a picture it shared (`handle` names it: what
/// [`Screen::take_released`] gives back; its display id), NV12 or XRGB, the picture `crop` at `crop_at` in it, and where
/// and how big it shows on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoLayer {
    pub handle: i32,
    pub id: u32,
    pub nv12: bool,
    pub bt709: bool,
    pub crop_at: (usize, usize),
    pub crop: (usize, usize),
    pub at: (usize, usize),
    pub size: (usize, usize),
}

pub struct Screen {
    pub width: usize,
    pub height: usize,
    fb: Display,
    swap: RefCell<Option<Swap>>,
    lost: core::cell::Cell<bool>,
}

impl Screen {
    /// The boot frame buffer (from the HAL), and NeoDisplay's buffers over it when the driver takes us.
    pub fn open() -> Result<Self, i32> {
        let fb = Display::current()?;
        let swap = match Swap::open(&fb) {
            Ok(s) => {
                dprintln!(
                    "neoui: NeoDisplay: 2 buffers of {}x{} (stride {}), {}",
                    fb.width,
                    fb.height,
                    s.stride * 4,
                    if s.planes {
                        "transitions on planes"
                    } else {
                        "no planes: transitions by the CPU"
                    }
                );
                Some(s)
            }
            Err(e) => {
                dprintln!(
                    "neoui: NeoDisplay unavailable ({}): the boot frame buffer",
                    e
                );
                None
            }
        };
        Ok(Self {
            width: fb.width,
            height: fb.height,
            fb,
            swap: RefCell::new(swap),
            lost: core::cell::Cell::new(false),
        })
    }

    /// Bytes per line of the boot frame buffer.
    pub fn stride(&self) -> usize {
        self.fb.stride
    }

    /// Transitions can be plane stacks ([`Self::stack_begin`]).
    pub fn planes(&self) -> bool {
        self.swap.borrow().as_ref().is_some_and(|s| s.planes)
    }

    /// (GX8 round 6) Frames are pipelined ([`Swap::settle_back`]): an animation can start its next frame at once, the
    /// wait for the buffer it draws into paces it at the display's rate.
    pub fn pipelined(&self) -> bool {
        self.swap.borrow().as_ref().is_some_and(|s| s.pipe)
    }

    /// The display went back to the boot frame buffer since the last call: everything must be drawn again.
    pub fn take_lost(&self) -> bool {
        self.lost.take()
    }

    /// (dp4-miss) How the transitions' commits landed since the last call.
    pub fn take_stack_stats(&self) -> StackStats {
        self.swap
            .borrow_mut()
            .as_mut()
            .map_or_else(StackStats::default, |s| {
                core::mem::take(&mut s.st.stack.stats)
            })
    }

    /// Time spent waiting for the display since the last call (µs).
    pub fn take_wait_us(&self) -> u32 {
        self.swap
            .borrow_mut()
            .as_mut()
            .map_or(0, |s| core::mem::take(&mut s.st.wait_us))
    }

    /// (GX8) Where the GPU's copies spent the CPU's time since the last call (all 0: the CPU did them all).
    pub fn take_gpu(&self) -> GpuTimes {
        self.swap
            .borrow_mut()
            .as_mut()
            .map_or_else(GpuTimes::default, |s| core::mem::take(&mut s.st.gpu))
    }

    /// (GX8) At a frame boundary: look for the GPU (every few seconds until it answers) and give it the screen buffers
    /// once it does.
    pub fn poll_gpu(&self, now_ms: u64) {
        self.with(|s| {
            s.poll_gpu(now_ms);
            Ok(())
        });
    }

    /// (GX8) A list Slint scrolled by `dy` ([`neoui_render::Renderer::take_shift`]) moves its pixels on the screen too,
    /// on the GPU: the rectangle it filled, which the CPU need not copy; `None` without the GPU (copy all the damage).
    pub fn shift(&self, list: Rect, dy: i32) -> Option<Rect> {
        let screen = Rect::new(0, 0, self.width as u32, self.height as u32);
        let (from, to) = neoui_proto::shifted_rows(list.intersection(&screen), dy)?;
        self.with(|s| s.shift(span(from), span(to)))
            .flatten()
            .map(|_| to)
    }

    /// (GX8) A Card peek's frame on the GPU ([`Gx::card`]): the whole screen from `target` and the page's rows `src`
    /// scaled into `card` (`x0, y0, x1, y1`), then `fix` draws over it on the CPU (the card's corners, the hint) and
    /// says where. False without the GPU, or if it failed: the caller composes the frame itself.
    pub fn gpu_card(
        &self,
        layers: (Option<&[u32]>, Option<&[u32]>),
        src: (usize, usize),
        card: Span,
        fix: impl FnOnce(&mut [u32], usize) -> Option<Span>,
    ) -> bool {
        self.with(|s| s.gpu_card(layers, src, card, fix))
            .unwrap_or(false)
    }

    /// Run `f` on the swapchain; an error drops it (the channel closes: the boot frame buffer is on screen again).
    fn with<R>(&self, f: impl FnOnce(&mut Swap) -> Result<R, i32>) -> Option<R> {
        let mut g = self.swap.borrow_mut();
        let s = g.as_mut()?;
        match f(s) {
            Ok(r) => Some(r),
            Err(e) => {
                dprintln!(
                    "neoui: NeoDisplay failed ({}): back to the boot frame buffer",
                    e
                );
                *g = None;
                self.lost.set(true);
                None
            }
        }
    }

    pub fn blit(&self, src: &[u32], src_stride: usize, x: usize, y: usize, w: usize, h: usize) {
        self.blit_to(src, src_stride, (x, y, w, h), (x, y));
    }

    /// Copy the rectangle `(sx, sy, w, h)` of `src` (`src_stride` pixels per line) to the screen at `(dx, dy)`;
    /// clipped to the source and the screen.
    pub fn blit_to(
        &self,
        src: &[u32],
        src_stride: usize,
        (sx, sy, w, h): (usize, usize, usize, usize),
        (dx, dy): (usize, usize),
    ) {
        let w = w
            .min(self.width.saturating_sub(dx))
            .min(src_stride.saturating_sub(sx));
        let h = h.min(self.height.saturating_sub(dy));
        if w == 0 || h == 0 {
            return;
        }
        let drawn = self.with(|s| {
            s.begin((dx, dy, dx + w, dy + h))?;
            let stride = s.stride;
            let back = s.back();
            for row in 0..h {
                let from = (sy + row) * src_stride + sx;
                let Some(line) = src.get(from..from + w) else {
                    break;
                };
                back[(dy + row) * stride + dx..][..w].copy_from_slice(line);
            }
            s.st.drawn = Some(union(s.st.drawn, (dx, dy, dx + w, dy + h)));
            s.st.dirty = Some(union(s.st.dirty, (dx, dy, dx + w, dy + h)));
            s.st.cpu = Some(union(s.st.cpu, (dx, dy, dx + w, dy + h)));
            Ok(())
        });
        if drawn.is_none() {
            self.fb.blit_to(src, src_stride, (sx, sy, w, h), (dx, dy));
        }
    }

    /// The end of a frame: what was drawn goes on screen at the next frame boundary.
    pub fn flush(&self) {
        self.with(|s| s.flush());
    }

    /// Start a transition on planes: `fill` draws the incoming screen whole into a buffer (`stride` pixels per line);
    /// [`Self::stack`] then shows it over the screen on display. `false` without planes (the CPU composes the
    /// transition, as before DP4).
    pub fn stack_begin(&self, fill: impl FnOnce(&mut [u32], usize)) -> bool {
        self.planes()
            && self
                .with(|s| {
                    s.unstack(true)?;
                    s.drop_app();
                    s.begin((0, 0, s.width(), s.height()))?;
                    let stride = s.stride;
                    fill(s.back(), stride);
                    s.st.began = false; // presented by the stack, not by flush
                    s.st.drawn = None;
                    s.st.dirty = None;
                    s.st.cpu = None;
                    s.st.stacked = true;
                    s.st.clean_top = true;
                    s.st.stack = StackLatch {
                        stats: s.st.stack.stats,
                        ..StackLatch::default()
                    };
                    Ok(())
                })
                .is_some()
    }

    /// The incoming screen changed during the transition (Slint drew, the app sent a frame): draw it again.
    /// shortcut: written while the display may read it (one frame can show it half new, under a fading alpha); a third
    /// buffer would avoid that, when it shows.
    pub fn stack_redraw(&self, fill: impl FnOnce(&mut [u32], usize)) {
        self.with(|s| {
            if s.st.stacked {
                let stride = s.stride;
                fill(s.back(), stride);
                s.st.clean_top = true;
            }
            Ok(())
        });
    }

    /// One frame of the transition: the stack from the next frame boundary on (waiting for the last one first).
    /// `true`: the display paced it (dp4-miss: the driver queues it, so the next frame needs no timer: its commit
    /// waits for the frame boundary itself).
    pub fn stack(&self, planes: &[Plane]) -> bool {
        self.with(|s| s.commit(planes)).unwrap_or(false)
    }

    /// The transition is over: the incoming screen alone (`keep`), or the one that was on display.
    pub fn unstack(&self, keep: bool) {
        self.with(|s| s.unstack(keep));
    }

    /// A buffer the display can scan out (screen-sized, physically contiguous, cached) for an app: the chunk, mapped
    /// here. The driver forgets it at once; [`Self::set_app`] imports it while it is shown. `None` without NeoDisplay
    /// or its memory.
    pub fn alloc_shared(&self) -> Option<DisplayBuffer> {
        let mut g = self.swap.borrow_mut();
        let s = g.as_mut().filter(|s| s.planes)?;
        let b = s.dev.alloc().ok()?;
        let _ = s.dev.free(b.id); // the chunk stays: our handle (and the app's) keep it
        Some(b)
    }

    /// (1.26) Show `layer` over the shell's buffer from the next flush on, or nothing (`None`). `false` if the display
    /// can't take it (the caller copies the app's pixels instead).
    pub fn set_app(&self, layer: Option<AppLayer>) -> bool {
        self.with(|s| s.set_app(layer)).unwrap_or(false)
    }

    /// The app buffer shown over the shell's (or about to be), by handle.
    pub fn app_handle(&self) -> Option<i32> {
        self.swap
            .borrow()
            .as_ref()
            .and_then(|s| s.st.app.map(|(l, _)| l.handle))
    }

    /// (1.26) App buffers wait to go back (poll [`Self::take_released`] at the next frame).
    pub fn releasing(&self) -> bool {
        self.swap.borrow().as_ref().is_some_and(|s| {
            !s.st.retiring.is_empty() || !s.st.video_retiring.is_empty() || !s.st.doomed.is_empty()
        })
    }

    /// (DP5) The display takes an NV12 or scaled video plane.
    pub fn video(&self) -> bool {
        self.swap
            .borrow()
            .as_ref()
            .is_some_and(|s| s.planes && s.video)
    }

    /// (DP5) A video buffer: `w` × `h` (`h` even), NV12 or XRGB, physically contiguous and write-combined (the app's
    /// CPU writes need no cleaning), lines a multiple of 64 bytes: its display id (kept until [`Self::free_video`]),
    /// the chunk mapped here, and its bytes per line. `None` without planes (NV12: without [`CAP_VIDEO`]) or memory.
    pub fn alloc_video(&self, nv12: bool, w: usize, h: usize) -> Option<(u32, Chunk, usize)> {
        self.alloc_video_once(nv12, w, h).or_else(|| {
            // (boot11) the room an idle overlay holds (kept for when the video comes back) goes first
            let mut g = self.swap.borrow_mut();
            let s = g.as_mut()?;
            s.st.over.as_ref()?.off_at?;
            s.drop_over();
            drop(g);
            self.alloc_video_once(nv12, w, h)
        })
    }

    fn alloc_video_once(&self, nv12: bool, w: usize, h: usize) -> Option<(u32, Chunk, usize)> {
        let g = self.swap.borrow();
        let s = g.as_ref().filter(|s| s.planes && (s.video || !nv12))?;
        let stride = if nv12 { w } else { w * 4 }.next_multiple_of(64);
        let mut b = TNeoDisplayBuffer {
            i_stride: stride as u32,
            i_format: if nv12 {
                FORMAT_NV12
            } else {
                d::FORMAT_XRGB8888
            },
            i_flags: BUFFER_WC,
            // the kernel's iHeight (DP5) is e32-sys's i_pad
            i_pad: h as u32,
            ..TNeoDisplayBuffer::default()
        };
        // SAFETY: BUFFER_ALLOC takes a TNeoDisplayBuffer (in/out), alive for the synchronous call.
        let r = unsafe {
            s.dev.channel().control(
                d::control::BUFFER_ALLOC,
                (&raw mut b).cast(),
                core::ptr::null_mut(),
            )
        };
        (r >= 0).then(|| (b.i_id, Chunk::from_handle(b.i_chunk), b.i_stride as usize))
    }

    /// (DP5) An app's NV12 picture as a video buffer, no copy (`VIDEO_SHARE`): the chunk `handle` (ours), `lines` rows
    /// of Y `stride` bytes each from its first byte, then Cb Cr. Its display id (freed with [`Self::free_video`]).
    /// The display takes its own reference: the handle may close once imported.
    pub fn import_video(&self, handle: i32, stride: u32, lines: u32) -> Result<u32, i32> {
        match self.import_video_once(handle, stride, lines) {
            Err(e) if e != e32::sys::err::KERR_NOT_SUPPORTED => {
                // (boot11) the room an idle overlay holds goes first
                let mut g = self.swap.borrow_mut();
                let idle = g
                    .as_mut()
                    .filter(|s| s.st.over.as_ref().is_some_and(|o| o.off_at.is_some()));
                let Some(s) = idle else { return Err(e) };
                s.drop_over();
                drop(g);
                self.import_video_once(handle, stride, lines)
            }
            r => r,
        }
    }

    fn import_video_once(&self, handle: i32, stride: u32, lines: u32) -> Result<u32, i32> {
        let g = self.swap.borrow();
        let s = g
            .as_ref()
            .filter(|s| s.planes && s.video)
            .ok_or(e32::sys::err::KERR_NOT_SUPPORTED)?;
        let mut b = TNeoDisplayBuffer {
            i_chunk: handle,
            i_stride: stride,
            i_format: FORMAT_NV12,
            // the kernel's iHeight (DP5) is e32-sys's i_pad
            i_pad: lines,
            ..TNeoDisplayBuffer::default()
        };
        // SAFETY: BUFFER_IMPORT takes a TNeoDisplayBuffer (in/out), alive for the synchronous call.
        let r = unsafe {
            s.dev.channel().control(
                d::control::BUFFER_IMPORT,
                (&raw mut b).cast(),
                core::ptr::null_mut(),
            )
        };
        if r < 0 { Err(r) } else { Ok(b.i_id) }
    }

    /// (DP5) Show `layer` over everything else from the next flush on, or no video plane (`None`). `false` if the
    /// display can't take it.
    pub fn set_video(&self, layer: Option<VideoLayer>) -> bool {
        self.with(|s| Ok(s.set_video(layer))).unwrap_or(false)
    }

    /// (DP5) Video buffers no app uses any more: freed once the display no longer reads them.
    pub fn free_video(&self, ids: &[u32]) {
        if let Some(s) = self.swap.borrow_mut().as_mut() {
            // at once where the driver lets (a set off screen): the next set may need the room (8 buffers a channel,
            // run 6); one still on screen or in flight (KErrInUse) at a later frame
            let dev = &s.dev;
            s.st.doomed.extend(
                ids.iter()
                    .copied()
                    .filter(|&id| dev.free(id) == Err(e32::sys::err::KERR_IN_USE)),
            );
        }
    }

    /// (DP5 overlay) Show the app's pixels `src` (`stride` pixels a line) over the video plane, black see-through:
    /// `size` from `from`, at `at` on screen; `damage` (in `src` coordinates; all of it with `all`) is what changed
    /// since the last call. Copied only where damaged. `None`: no overlay. `false` if the display can't take it.
    pub fn set_overlay(
        &self,
        src: Option<(&[u32], usize)>,
        from: (usize, usize),
        at: (usize, usize),
        size: (usize, usize),
        damage: &[Rect],
        all: bool,
    ) -> bool {
        self.with(|s| s.set_overlay(src, from, at, size, damage, all))
            .unwrap_or(false)
    }

    /// (1.26) App buffers no longer on screen (by handle) since the last call.
    pub fn take_released(&self) -> Vec<i32> {
        self.with(|s| s.released()).unwrap_or_default()
    }
}

impl Swap {
    fn open(fb: &Display) -> Result<Self, i32> {
        let dev = NeoDisplay::open()?;
        let info = dev.info()?;
        if (info.i_width as usize, info.i_height as usize) != (fb.width, fb.height) {
            return Err(e32::sys::err::KERR_NOT_SUPPORTED);
        }
        // (GX8) lines padded for the GPU from the start: it comes up later, and the buffers are on display by then
        let want = (fb.width as u32 * 4).next_multiple_of(64);
        let (a, stride) = alloc(&dev, want)?;
        let (b, _) = alloc(&dev, want)?;
        let planes = info.i_caps & CAP_PLANES != 0 && info.i_planes as usize >= MAX_PLANES;
        let queue = info.i_caps & CAP_QUEUE != 0;
        Ok(Self {
            planes,
            video: info.i_caps & CAP_VIDEO != 0,
            clean_first: info.i_caps & CAP_CLEAN_FIRST != 0,
            queue,
            pipe: planes && queue,
            dev,
            bufs: [a, b],
            stride: stride as usize / 4,
            w: fb.width,
            h: fb.height,
            st: State {
                front: 1,
                ..State::default()
            },
            probe: Probe::new(),
            gx: None,
            layers: None,
        })
    }

    fn width(&self) -> usize {
        self.w
    }

    fn height(&self) -> usize {
        self.h
    }

    /// The buffer on display and the one drawn into: two different chunks.
    fn buffers(&mut self) -> (&[u32], &mut [u32]) {
        let (f, b) = (self.st.front, 1 - self.st.front);
        let n = self.stride * self.h;
        // SAFETY: each driver chunk maps `stride * h` pixels from its base, 4-aligned, while `bufs` holds its handle;
        // the two are distinct chunks, and `&mut self` keeps any other slice of them from living alongside.
        unsafe {
            (
                core::slice::from_raw_parts(self.bufs[f].chunk.base().cast::<u32>(), n),
                core::slice::from_raw_parts_mut(self.bufs[b].chunk.base().cast::<u32>(), n),
            )
        }
    }

    /// (GX8) Copy each `(from, to)` pair from the front buffer to the back one on the GPU, in one submit; false (and
    /// nothing copied) without it. An error ends the GPU for this boot: the CPU composes.
    fn gpu_copies(&mut self, pairs: &[(Span, Span)]) -> bool {
        let Some((gx, bos)) = self.gx.as_mut() else {
            return false;
        };
        let rects: Vec<_> = pairs.iter().map(|&(a, b)| (grect(a), grect(b))).collect();
        let (src, dst) = (&bos[self.st.front], &bos[1 - self.st.front]);
        // the CPU wrote the back buffer this frame: its lines may be dirty
        match gx.copy(src, dst, &rects, self.st.began) {
            Ok(t) => {
                self.st.gpu.add(t);
                true
            }
            Err(e) => {
                // shortcut: a copy that timed out may still land in the back buffer later; the next frames redraw
                // what they change, a stray rectangle stays until then
                dprintln!("neoui: GPU copy failed ({}): the CPU composes", e);
                self.gx = None; // shortcut: its channel and imports stay for the boot
                false
            }
        }
    }

    /// (GX8) See [`Screen::poll_gpu`].
    fn poll_gpu(&mut self, now: u64) {
        if self.gx.is_some() {
            return;
        }
        let Some(gx) = self.probe.poll(now) else {
            return;
        };
        let (w, h, pitch) = (self.w as u32, self.h as u32, (self.stride * 4) as u32);
        let bos = gx
            .import(self.bufs[0].chunk.handle(), w, h, pitch)
            .and_then(|a| Ok([a, gx.import(self.bufs[1].chunk.handle(), w, h, pitch)?]));
        match bos {
            Ok(bos) => {
                dprintln!(
                    "neoui: GPU up: copies and scroll shifts on the GPU, in the display's buffers (stride {})",
                    pitch
                );
                // the peek's layers now, not at its first frame: two more screens of contiguous memory
                let layer = || -> Result<(Chunk, ScreenBo), i32> {
                    let (b, _) = alloc(&self.dev, pitch)?;
                    let _ = self.dev.free(b.id); // the chunk stays: our handle keeps it
                    let bo = gx.import(b.chunk.handle(), w, h, pitch)?;
                    Ok((b.chunk, bo))
                };
                match layer().and_then(|a| Ok([a, layer()?])) {
                    Ok(l) => self.layers = Some(l),
                    Err(e) => {
                        dprintln!("neoui: no layer buffers ({}): peeks compose on the CPU", e)
                    }
                }
                self.gx = Some((gx, bos));
            }
            // a kernel before GX8: no 64-byte lines, or GEM_IMPORT takes only GPU buffers
            Err(e) => dprintln!(
                "neoui: the GPU can't use the screen buffers ({}, stride {}): the CPU composes",
                e,
                pitch
            ),
        }
    }

    /// (GX8) See [`Screen::gpu_card`]. The frame covers the whole screen: no catch-up.
    fn gpu_card(
        &mut self,
        (target, page): (Option<&[u32]>, Option<&[u32]>),
        src: (usize, usize),
        card: Span,
        fix: impl FnOnce(&mut [u32], usize) -> Option<Span>,
    ) -> Result<bool, i32> {
        if self.gx.is_none() || self.layers.is_none() {
            return Ok(false);
        }
        if self.st.stacked {
            self.unstack(true)?;
        }
        let (w, h) = (self.w, self.h);
        let (Some((gx, _)), Some(layers)) = (self.gx.as_mut(), self.layers.as_mut()) else {
            return Ok(false);
        };
        // the layers the caller gives again: copied in (cached memory, so at memcpy speed), then cleaned for the GPU;
        // (round 6) before the wait for the back buffer: only the GPU's part and the CPU's corners come after it
        let t0 = e32::time::fast_counter();
        let mut wrote = Ok(());
        for (px, (chunk, bo)) in [target, page].into_iter().zip(layers.iter_mut()) {
            let Some(px) = px else { continue };
            let pitch = bo.pitch() as usize / 4;
            // SAFETY: the chunk maps `pitch * h` pixels from its base while we hold its handle; only we write it, and
            // the GPU reads it only in our submits, which have all been waited for.
            let out =
                unsafe { core::slice::from_raw_parts_mut(chunk.base().cast::<u32>(), pitch * h) };
            for (y, row) in px.chunks_exact(w).take(h).enumerate() {
                out[y * pitch..][..w].copy_from_slice(row);
            }
            wrote = wrote.and(gx.clean(bo));
        }
        let upload =
            e32::time::counter_us(t0, e32::time::fast_counter(), e32::time::fast_counter_hz());
        if !self.st.began {
            self.settle_back()?;
        }
        let (back, drawn) = (1 - self.st.front, self.st.began);
        let (Some((gx, bos)), Some(layers)) = (self.gx.as_mut(), self.layers.as_ref()) else {
            return Ok(false);
        };
        let src = (src.0 as u32, src.1 as u32);
        let r = wrote.and_then(|()| {
            gx.card(
                &bos[back],
                (&layers[0].1, &layers[1].1),
                src,
                grect(card),
                drawn,
            )
        });
        match r {
            Ok(mut t) => {
                t.upload = t.upload.saturating_add(upload);
                self.st.gpu.add(t);
            }
            Err(e) => {
                dprintln!("neoui: GPU card failed ({}): the CPU composes", e);
                self.gx = None; // shortcut: its channel and imports stay for the boot
                return Ok(false);
            }
        }
        let all = (0, 0, w, h);
        self.st.stale = None;
        self.st.began = true;
        self.st.card = true;
        self.st.drawn = Some(all);
        self.st.dirty = Some(all);
        let stride = self.stride;
        if let Some(r) = fix(self.back(), stride) {
            self.st.cpu = Some(union(self.st.cpu, r));
        }
        Ok(true)
    }

    /// (GX8) See [`Screen::shift`]: the frame begins as in [`Self::begin`], with the list's kept rows copied on the GPU
    /// (from the front buffer, where they showed before the scroll) along with the catch-up.
    fn shift(&mut self, from: Span, to: Span) -> Result<Option<()>, i32> {
        if self.gx.is_none() {
            return Ok(None);
        }
        if self.st.stacked {
            self.unstack(true)?;
        }
        let mut pairs: Vec<(Span, Span)> = Vec::with_capacity(5);
        let stale = if self.st.began {
            None // the catch-up was done
        } else {
            self.settle_back()?;
            self.st.stale
        };
        if let Some(r) = stale {
            let r = Rect::new(
                r.0 as i32,
                r.1 as i32,
                (r.2 - r.0) as u32,
                (r.3 - r.1) as u32,
            );
            let t = Rect::new(
                to.0 as i32,
                to.1 as i32,
                (to.2 - to.0) as u32,
                (to.3 - to.1) as u32,
            );
            pairs.extend(
                r.subtract(&t)
                    .iter()
                    .filter(|q| !q.is_empty())
                    .map(|&q| (span(q), span(q))),
            );
        }
        pairs.push((from, to));
        if !self.gpu_copies(&pairs) {
            return Ok(None);
        }
        if let Some(r) = stale {
            self.st.stale = None;
            self.st.dirty = Some(union(self.st.dirty, r));
        }
        self.st.began = true;
        self.st.drawn = Some(union(self.st.drawn, to));
        self.st.dirty = Some(union(self.st.dirty, to));
        Ok(Some(()))
    }

    fn back(&mut self) -> &mut [u32] {
        self.buffers().1
    }

    /// Wait until the last present or commit is on screen: the buffer it replaced is free, and at most one is in flight.
    fn settle(&mut self) -> Result<(), i32> {
        self.settle_to(self.st.serial)
    }

    /// Wait until `serial` (0: none) is on screen.
    fn settle_to(&mut self, serial: u32) -> Result<(), i32> {
        if serial == 0 {
            return Ok(());
        }
        let t0 = e32::time::fast_counter();
        let r = self.dev.wait_presented(serial);
        let hz = e32::time::fast_counter_hz();
        let us = e32::time::counter_us(t0, e32::time::fast_counter(), hz);
        self.st.wait_us = self.st.wait_us.saturating_add(us);
        let f = r?;
        let l = &mut self.st.stack;
        // the frame report as a fast-counter value (the same clock, in ns; µs first so it can't overflow)
        l.report_ticks = (f.i_time_ns / 1000 * u64::from(hz) / 1_000_000) as u32;
        // i_pad: the frame that reported i_serial on screen (the kernel's dp4-miss; 0 before it: nothing counts)
        l.saw(f.i_serial, f.i_pad);
        Ok(())
    }

    /// Wait until the back buffer is free to draw into. Without the queue ([`Self::pipe`]): the last present on screen.
    /// (GX8 round 6) With it, the last flush may still be in flight: the buffer it replaced is free once the one
    /// before it was reported on screen (a flush queued behind that one is armed by that report, before the next
    /// latch) and, for a flush armed at once, once a frame boundary passed after it (the frame then scanning out
    /// the old buffer ends there; the latch is at the next frame's start).
    fn settle_back(&mut self) -> Result<(), i32> {
        if !self.pipe {
            return self.settle();
        }
        self.settle_to(self.st.prev)?;
        if let Some(f) = self.st.flipped.take() {
            let t0 = e32::time::fast_counter();
            while self.dev.frame()?.i_frame <= f {
                self.dev.wait_vsync()?;
            }
            let us =
                e32::time::counter_us(t0, e32::time::fast_counter(), e32::time::fast_counter_hz());
            self.st.wait_us = self.st.wait_us.saturating_add(us);
        }
        Ok(())
    }

    /// Before this frame's first pixel: the back buffer free and as the front one (less `cover`, about to be drawn).
    fn begin(&mut self, cover: Span) -> Result<(), i32> {
        if self.st.stacked {
            self.unstack(true)?;
        }
        if self.st.began {
            return Ok(());
        }
        self.settle_back()?;
        if let Some(r) = self.st.stale.take()
            && !covers(cover, r)
        {
            if !self.gpu_copies(&[(r, r)]) {
                let stride = self.stride;
                let (front, back) = self.buffers();
                for y in r.1..r.3 {
                    let at = y * stride;
                    back[at + r.0..at + r.2].copy_from_slice(&front[at + r.0..at + r.2]);
                }
                self.st.cpu = Some(r);
            }
            self.st.dirty = Some(r);
        }
        self.st.began = true;
        Ok(())
    }

    fn present(&mut self, buf: usize, (x0, y0, x1, y1): Span) -> Result<(), i32> {
        let serial = self
            .dev
            .present(self.bufs[buf].id, rect((x0, y0, x1, y1)))?;
        self.shown(serial, None, None)
    }

    /// A present or commit went out with `live` (the app buffer in it, if any) and `video` (the video buffer): an app
    /// or video buffer it no longer shows goes back once that is on screen.
    fn shown(
        &mut self,
        serial: u32,
        live: Option<(i32, u32)>,
        video: Option<i32>,
    ) -> Result<(), i32> {
        let last = core::mem::replace(&mut self.st.serial, serial);
        self.st.prev = last;
        if self.pipe {
            // (round 6) queued behind `last` (not on screen yet just after): armed by the frame boundary that reports
            // it; else armed at once, and the buffers it replaced are scanned out until the next boundary
            let f = self.dev.frame()?;
            let queued = last != 0 && (f.i_serial.wrapping_sub(last) as i32) < 0;
            self.st.flipped = (!queued).then_some(f.i_frame);
        }
        if let Some((h, id)) = self.st.live
            && Some((h, id)) != live
        {
            self.st.retiring.push((h, id, serial));
        }
        self.st.live = live;
        if let Some(h) = self.st.video_live
            && Some(h) != video
        {
            self.st.video_retiring.push((h, serial));
        }
        self.st.video_live = video;
        // (DP5 overlay) with the video only (`flush`)
        let over = self.st.video.and(
            self.st
                .over
                .as_ref()
                .filter(|o| o.opaque.iter().any(|&n| n))
                .and_then(|o| o.cur),
        );
        if let Some(p) = self.st.over_live
            && Some(p) != over
            && let Some(o) = self.st.over.as_mut()
        {
            o.replaced[p] = serial;
        }
        self.st.over_live = over;
        Ok(())
    }

    fn set_video(&mut self, layer: Option<VideoLayer>) -> bool {
        if let Some(v) = layer {
            let scaled = v.size != v.crop;
            if !self.planes
                || self.st.stacked
                || ((v.nv12 || scaled) && !self.video)
                || v.crop.0 == 0
                || v.crop.1 == 0
                || v.size.0 == 0
                || v.size.1 == 0
                || v.at.0 + v.size.0 > self.w
                || v.at.1 + v.size.1 > self.h
            {
                return false;
            }
        }
        if self.st.video != layer {
            if self.st.video.is_none() != layer.is_none() {
                dprintln!(
                    "neoui: video plane {}",
                    if layer.is_some() { "on" } else { "off" }
                );
            }
            self.st.video = layer;
            self.st.video_dirty = true;
        }
        true
    }

    fn set_overlay(
        &mut self,
        src: Option<(&[u32], usize)>,
        from: (usize, usize),
        at: (usize, usize),
        (w, h): (usize, usize),
        damage: &[Rect],
        all: bool,
    ) -> Result<bool, i32> {
        let now = e32::time::fast_counter();
        let hz = e32::time::fast_counter_hz();
        let Some((src, sstride)) = src else {
            // no video plane: the buffers stay a while (the plane comes back after a pause, a toast, a turn)
            if let Some(o) = self.st.over.as_mut() {
                let off = *o.off_at.get_or_insert(now);
                if e32::time::counter_us(off, now, hz) >= OVER_KEEP_US {
                    self.drop_over();
                }
            }
            return Ok(true);
        };
        if !self.planes
            || self.st.stacked
            || w == 0
            || h == 0
            || at.0 + w > self.w
            || at.1 + h > self.h
            || from.0 + w > sstride
            || (from.1 + h) * sstride > src.len()
        {
            return Ok(false);
        }
        if self.st.over.is_none() {
            let (sw, sh) = (self.w, self.h);
            let (a, b) = match (self.alloc_over(sw, sh), self.alloc_over(sw, sh)) {
                (Some(a), Some(b)) => (a, b),
                (a, b) => {
                    dprintln!("neoui: no memory for the video overlay");
                    for (id, ..) in a.iter().chain(&b) {
                        let _ = self.dev.free(*id); // never shown
                    }
                    return Ok(false);
                }
            };
            dprintln!("neoui: video overlay on");
            self.st.over = Some(Over {
                stride: a.2,
                bufs: [(a.0, a.1), (b.0, b.1)],
                from,
                at,
                size: (0, 0),
                tiles_w: 0,
                opaque: Vec::new(),
                stale: Vec::new(),
                clear_w: sw.div_ceil(TILE),
                // the buffers come cleared
                clear: alloc::vec![3; sw.div_ceil(TILE) * sh.div_ceil(TILE)],
                rects: None,
                cur: None,
                replaced: [0; 2],
                off_at: None,
                stats: (0, 0, 0, 0),
                since: now,
            });
        }
        let live = self.st.over_live;
        let Some(o) = self.st.over.as_mut() else {
            return Ok(false);
        };
        o.off_at = None;
        let tw = w.div_ceil(TILE);
        let n = tw * h.div_ceil(TILE);
        // tiles whose app pixels changed: all of them for a new rectangle (its buffers' old pixels unknown)
        let mut redo: Vec<usize> = Vec::new();
        if all || o.from != from || o.at != at || o.size != (w, h) {
            if o.size != (w, h) || o.at != at {
                dprintln!("neoui: video overlay {}x{} at {},{}", w, h, at.0, at.1);
            }
            if o.size != (w, h) {
                o.size = (w, h);
                o.tiles_w = tw;
                o.opaque = alloc::vec![false; n];
                o.stale = alloc::vec![0; n];
            }
            o.from = from;
            o.at = at;
            o.rects = None;
            redo.extend(0..n);
            self.st.video_dirty = true;
        } else {
            let me = Rect::new(from.0 as i32, from.1 as i32, w as u32, h as u32);
            for r in damage {
                let r = r.intersection(&me);
                if r.is_empty() {
                    continue;
                }
                let (x0, y0) = ((r.x - me.x) as usize, (r.y - me.y) as usize);
                let (x1, y1) = (x0 + r.w as usize, y0 + r.h as usize);
                for ty in y0 / TILE..y1.div_ceil(TILE) {
                    redo.extend(ty * tw + x0 / TILE..ty * tw + x1.div_ceil(TILE));
                }
            }
        }
        if !redo.is_empty() {
            let mut changed = false;
            for &i in &redo {
                let (x0, y0, x1, y1) = o.tile(i);
                let any = (y0..y1).any(|y| {
                    let row = &src[(from.1 + y) * sstride + from.0..];
                    row[x0..x1].iter().any(|&p| p & 0x00ff_ffff != 0)
                });
                changed |= o.opaque[i] != any;
                o.opaque[i] = any;
                o.stale[i] = 3;
            }
            if changed {
                o.rects = None;
                self.st.video_dirty = true;
            }
        }
        // the buffer after the one on screen; one filled and not flushed yet is filled again
        let t = match o.cur {
            Some(c) if Some(c) != live => c,
            c => c.map_or(0, |c| 1 - c),
        };
        let bit = 1u8 << t;
        if !o.stale.iter().any(|&s| s & bit != 0) {
            return Ok(true);
        }
        if e32::time::counter_us(o.since, now, hz) >= 5_000_000 {
            let (n, px, us, late) = core::mem::take(&mut o.stats);
            o.since = now;
            let rects = o.rects(2).to_vec();
            dprintln!(
                "neoui: video overlay 5 s: {} fills, {} px, {} ms filling, {} put off; planes {:?}",
                n,
                px,
                us / 1000,
                late,
                rects
            );
        }
        // (boot10) still on screen: filled at a later frame, not waited for (the wait held up the app's VIDEO_SHOW)
        let on_screen = self.dev.frame()?.i_serial;
        let Some(o) = self.st.over.as_mut() else {
            return Ok(false);
        };
        if o.replaced[t] != 0 && (on_screen.wrapping_sub(o.replaced[t]) as i32) < 0 {
            o.stats.3 += 1;
            return Ok(true);
        }
        let (stride, base) = (o.stride, o.bufs[t].1.base().cast::<u32>());
        let mut px = 0;
        for i in 0..o.stale.len() {
            if o.stale[i] & bit == 0 {
                continue;
            }
            o.stale[i] &= !bit;
            // a see-through tile into one that holds nothing opaque: nothing to write
            let ci = o.clear_at(i);
            if !o.opaque[i] && o.clear[ci] & bit != 0 {
                continue;
            }
            let (x0, y0, x1, y1) = o.tile(i);
            for y in y0..y1 {
                let s = &src[(from.1 + y) * sstride + from.0 + x0..][..x1 - x0];
                // SAFETY: the buffer is screen-sized (`stride` pixels a line), mapped here; the display reads it only
                // once committed (not this one: off screen, checked above).
                let d =
                    unsafe { core::slice::from_raw_parts_mut(base.add(y * stride + x0), x1 - x0) };
                key_black(d, s);
            }
            px += (x1 - x0) * (y1 - y0);
            if o.opaque[i] {
                o.clear[ci] &= !bit;
            } else if x1 - x0 == TILE && y1 - y0 == TILE {
                o.clear[ci] |= bit; // a part tile's rest (past the rectangle) may still hold an older one's pixels
            }
        }
        o.stats.0 += 1;
        o.stats.1 += px as u64;
        o.stats.2 += e32::time::counter_us(now, e32::time::fast_counter(), hz);
        o.cur = Some(t);
        self.st.video_dirty = true;
        Ok(true)
    }

    /// (DP5 overlay) An overlay buffer: `w` × `h` XRGB (shown as ARGB), write-combined: its id, chunk and pixels a
    /// line.
    fn alloc_over(&self, w: usize, h: usize) -> Option<(u32, Chunk, usize)> {
        let mut b = TNeoDisplayBuffer {
            i_stride: (w * 4).next_multiple_of(64) as u32,
            i_format: d::FORMAT_XRGB8888,
            i_flags: BUFFER_WC,
            // the kernel's iHeight (DP5) is e32-sys's i_pad
            i_pad: h as u32,
            ..TNeoDisplayBuffer::default()
        };
        // SAFETY: BUFFER_ALLOC takes a TNeoDisplayBuffer (in/out), alive for the synchronous call.
        let r = unsafe {
            self.dev.channel().control(
                d::control::BUFFER_ALLOC,
                (&raw mut b).cast(),
                core::ptr::null_mut(),
            )
        };
        (r >= 0).then(|| {
            (
                b.i_id,
                Chunk::from_handle(b.i_chunk),
                b.i_stride as usize / 4,
            )
        })
    }

    /// (DP5 overlay) The overlay goes: its buffers freed now, or once the display no longer reads them.
    fn drop_over(&mut self) {
        let Some(o) = self.st.over.take() else { return };
        dprintln!("neoui: video overlay off");
        let dev = &self.dev;
        self.st.doomed.extend(
            o.bufs
                .iter()
                .map(|b| b.0)
                .filter(|&id| dev.free(id) == Err(e32::sys::err::KERR_IN_USE)),
        );
        self.st.over_live = None;
        self.st.video_dirty = true;
    }

    fn drop_app(&mut self) {
        if self.st.app.is_some() {
            dprintln!("neoui: app plane off");
        }
        self.forget_app();
    }

    /// The app layer goes; its import with it unless a frame on display still shows it (retired then).
    fn forget_app(&mut self) {
        if let Some((_, id)) = self.st.app.take()
            && self.st.live.is_none_or(|(_, live)| live != id)
        {
            let _ = self.dev.free(id); // imported, never shown
        }
        self.st.app_dirty = true;
    }

    fn set_app(&mut self, layer: Option<AppLayer>) -> Result<bool, i32> {
        let Some(l) = layer else {
            if self.st.app.is_some() {
                self.drop_app();
            }
            return Ok(true);
        };
        let (w, h) = (self.width(), self.height());
        if !self.planes
            || self.st.stacked
            || l.size.0 == 0
            || l.size.1 == 0
            || l.at.0 + l.size.0 > w
            || l.at.1 + l.size.1 > h
        {
            return Ok(false);
        }
        // the same buffer again (a new crop or damage): its id stands
        let id = match self.st.app {
            Some((old, id)) if old.handle == l.handle => id,
            _ => {
                // an app buffer's lines are its width (protocol 1.26), not our padded stride
                let Ok(id) = self.dev.import(l.handle, 0, (self.w * 4) as u32) else {
                    return Ok(false);
                };
                self.forget_app();
                id
            }
        };
        if self.st.app.map(|(old, _)| old) != Some(l) {
            if self.st.live.is_none() && self.st.app.is_none() {
                dprintln!("neoui: app buffer on a plane (no copy)"); // from none shown, not a buffer change
            }
            self.st.app = Some((l, id));
            self.st.app_dirty = true;
        }
        Ok(true)
    }

    fn released(&mut self) -> Result<Vec<i32>, i32> {
        if self.st.retiring.is_empty()
            && self.st.video_retiring.is_empty()
            && self.st.doomed.is_empty()
        {
            return Ok(Vec::new());
        }
        let on_screen = self.dev.frame()?.i_serial;
        let mut out = Vec::new();
        let dev = &self.dev;
        // (DP5) video buffers keep their display ids: off screen once a later frame is
        self.st.video_retiring.retain(|&(h, serial)| {
            let gone = on_screen != 0 && (on_screen.wrapping_sub(serial) as i32) >= 0;
            if gone {
                out.push(h);
            }
            !gone
        });
        // the driver refuses (KErrInUse) to free one still on screen or in flight: tried again at the next frame
        self.st
            .doomed
            .retain(|&id| dev.free(id) == Err(e32::sys::err::KERR_IN_USE));
        self.st.retiring.retain(|&(h, id, serial)| {
            // off screen once a later frame is; freed then (the driver refuses while it still shows it)
            let gone = on_screen != 0
                && (on_screen.wrapping_sub(serial) as i32) >= 0
                && dev.free(id).is_ok();
            if gone {
                out.push(h);
            }
            !gone
        });
        Ok(out)
    }

    fn flush(&mut self) -> Result<(), i32> {
        let app_changed =
            core::mem::take(&mut self.st.app_dirty) | core::mem::take(&mut self.st.video_dirty);
        let began = core::mem::take(&mut self.st.began);
        if self.st.stacked || (!began && !app_changed) {
            return Ok(());
        }
        if !began {
            self.settle()?; // only the app's plane changed: the shell's buffer on display again
        }
        let (w, h) = (self.width(), self.height());
        let back = 1 - self.st.front;
        let cpu = self.st.cpu.take();
        let card = core::mem::take(&mut self.st.card);
        let (buf, clean) = match self.st.dirty.take() {
            // (GX8) only what the CPU wrote is cleaned (all of it without the GPU); 1 px for none (0 means all)
            Some(_) if began => (back, Some(cpu.unwrap_or((0, 0, 1, 1)))),
            _ => (self.st.front, None),
        };
        let alone = self.st.app.is_none() && self.st.video.is_none();
        if alone && !self.pipe {
            self.present(buf, clean.unwrap_or((0, 0, w, h)))?;
        } else {
            let mut planes = Vec::with_capacity(3);
            planes.push(TNeoDisplayPlane {
                i_buffer: self.bufs[buf].id,
                i_format: d::FORMAT_XRGB8888,
                i_src: rect((0, 0, w, h)),
                i_alpha: 255,
                // alone, as a present: nothing drawn (the front buffer again) cleans it all
                i_clean: if alone {
                    rect(clean.unwrap_or((0, 0, w, h)))
                } else {
                    clean.map(rect).unwrap_or_default()
                },
                ..TNeoDisplayPlane::default()
            });
            if let Some((l, id)) = self.st.app {
                planes.push(TNeoDisplayPlane {
                    i_buffer: id,
                    i_format: d::FORMAT_XRGB8888,
                    i_src: rect((0, 0, l.size.0, l.size.1)),
                    i_x: l.at.0 as i32,
                    i_y: l.at.1 as i32,
                    i_alpha: 255,
                    i_clean: rect(l.clean),
                    ..TNeoDisplayPlane::default()
                });
            }
            // (DP5) the video over everything: write-combined or written by a device, nothing to clean
            if let Some(v) = self.st.video {
                planes.push(TNeoDisplayPlane {
                    i_buffer: v.id,
                    i_format: if v.nv12 {
                        FORMAT_NV12
                    } else {
                        d::FORMAT_XRGB8888
                    },
                    i_src: rect((v.crop_at.0, v.crop_at.1, v.crop.0, v.crop.1)),
                    i_x: v.at.0 as i32,
                    i_y: v.at.1 as i32,
                    i_alpha: 255,
                    i_flags: if v.bt709 { PLANE_BT709 } else { 0 },
                    i_dst_width: v.size.0 as i32,
                    i_dst_height: v.size.1 as i32,
                    ..TNeoDisplayPlane::default()
                });
            }
            // (DP5 overlay) the app's pixels over its video: write-combined, nothing to clean
            let k = MAX_PLANES - planes.len();
            if let Some(o) = self.st.over.as_mut()
                && let Some(c) = o.cur
                && self.st.video.is_some()
            {
                let (id, at) = (o.bufs[c].0, o.at);
                for &r in o.rects(k) {
                    planes.push(TNeoDisplayPlane {
                        i_buffer: id,
                        i_format: FORMAT_ARGB8888,
                        i_src: rect(r),
                        i_x: (at.0 + r.0) as i32,
                        i_y: (at.1 + r.1) as i32,
                        i_alpha: 255,
                        ..TNeoDisplayPlane::default()
                    });
                }
            }
            let serial = if self.pipe {
                self.queue_commit(&mut planes)?
            } else {
                self.raw_commit(&planes)?
            };
            let live = self.st.app.map(|(l, id)| (l.handle, id));
            self.shown(serial, live, self.st.video.map(|v| v.handle))?;
            // later flushes of the same buffer clean nothing more of it
            if let Some((l, _)) = self.st.app.as_mut() {
                l.clean = (0, 0, 0, 0);
            }
            // (round 6) a peek's card frames are counted like a transition's commits: vsyncs missed
            if card && alone {
                if !self.st.carding {
                    self.st.stack = StackLatch {
                        stats: self.st.stack.stats,
                        ..StackLatch::default()
                    };
                }
                self.st.stack.stats.cards += 1;
                self.track(serial, true);
            }
        }
        self.st.carding = card;
        if buf == back {
            self.st.front = back;
            self.st.stale = self.st.drawn.take();
        }
        Ok(())
    }

    /// (GX8 round 6) A commit that queues behind the one in flight; KErrNotReady (one queued already, or a present in
    /// flight): wait for the display to take them, then commit again (cleaned already by the first try, if the driver
    /// cleans first).
    fn queue_commit(&mut self, planes: &mut [TNeoDisplayPlane]) -> Result<u32, i32> {
        match self.raw_commit(planes) {
            Err(KERR_NOT_READY) => {
                if self.clean_first {
                    for p in planes.iter_mut() {
                        p.i_clean = TNeoDisplayRect::default();
                    }
                }
                self.settle()?;
                self.raw_commit(planes)
            }
            r => r,
        }
    }

    /// (dp4-miss) A commit of a counted run (a transition, or a peek's card frames) went out: how it lands is checked
    /// when it is reported on screen.
    fn track(&mut self, serial: u32, cleans: bool) {
        let hz = e32::time::fast_counter_hz();
        let l = &mut self.st.stack;
        let lag = if l.seen.is_some() {
            e32::time::counter_us(l.report_ticks, e32::time::fast_counter(), hz)
        } else {
            0 // the run's first commit: no frame report to be late after
        };
        l.stats.lag_max_us = l.stats.lag_max_us.max(lag);
        l.flying.push((serial, l.seq, lag, cleans));
        l.seq += 1;
    }

    fn raw_commit(&mut self, planes: &[TNeoDisplayPlane]) -> Result<u32, i32> {
        let mut c = TNeoDisplayCommit {
            i_count: planes.len().min(MAX_PLANES) as u32,
            ..TNeoDisplayCommit::default()
        };
        c.i_planes[..planes.len().min(MAX_PLANES)]
            .copy_from_slice(&planes[..planes.len().min(MAX_PLANES)]);
        // (DP5) a2 = our plane's size for a kernel that reads it; before DP5 the planes are packed in DP4's layout (it
        // ends at i_dst_width), which an older kernel reads whatever a2 says
        let full = core::mem::size_of::<TNeoDisplayPlane>();
        let (words, a2) = if self.video {
            (full / 4, full)
        } else {
            (core::mem::offset_of!(TNeoDisplayPlane, i_dst_width) / 4, 0)
        };
        let mut raw = [0u32; 2 + MAX_PLANES * 16];
        raw[0] = c.i_count;
        for (i, p) in c.i_planes.iter().enumerate() {
            // SAFETY: TNeoDisplayPlane is repr(C), all u32/i32 fields: `full / 4` words, of which the first `words`.
            let w = unsafe {
                core::slice::from_raw_parts((p as *const TNeoDisplayPlane).cast::<u32>(), full / 4)
            };
            raw[2 + i * words..2 + (i + 1) * words].copy_from_slice(&w[..words]);
        }
        // SAFETY: COMMIT takes the TNeoDisplayCommit layout (in/out) with `a2`-byte planes, alive for the call.
        let r = unsafe {
            self.dev
                .channel()
                .control(COMMIT, raw.as_mut_ptr().cast(), a2 as *mut u8)
        };
        if r < 0 { Err(r) } else { Ok(raw[1]) }
    }

    /// `true`: committed, and the display paces the transition (the driver queues: [`CAP_QUEUE`]).
    fn commit(&mut self, planes: &[Plane]) -> Result<bool, i32> {
        if !self.st.stacked {
            return Ok(false);
        }
        let mut c = TNeoDisplayCommit {
            i_count: planes.len().min(MAX_PLANES) as u32,
            ..TNeoDisplayCommit::default()
        };
        for (p, q) in planes.iter().zip(c.i_planes.iter_mut()) {
            let buf = if p.top {
                1 - self.st.front
            } else {
                self.st.front
            };
            *q = TNeoDisplayPlane {
                i_buffer: self.bufs[buf].id,
                i_format: d::FORMAT_XRGB8888,
                i_src: TNeoDisplayRect {
                    i_x: p.src.x,
                    i_y: p.src.y,
                    i_width: p.src.w as i32,
                    i_height: p.src.h as i32,
                },
                i_x: p.x,
                i_y: p.y,
                i_alpha: u32::from(p.alpha),
                i_flags: 0,
                // the crops shown are what the CPU wrote (stack_begin/stack_redraw); the rest is cleaned when the
                // top is presented alone
                i_clean: if p.top && self.st.clean_top {
                    rect((
                        p.src.x as usize,
                        p.src.y as usize,
                        p.src.x as usize + p.src.w as usize,
                        p.src.y as usize + p.src.h as usize,
                    ))
                } else {
                    TNeoDisplayRect::default()
                },
                ..TNeoDisplayPlane::default()
            };
        }
        let count = c.i_count as usize;
        let cleans = c.i_planes[..count].iter().any(|p| p.i_clean.i_width > 0);
        // (dp4-miss) a clean costs ms: done while the last commit is still in flight (the driver cleans, then answers
        // KErrNotReady), so the commit after the frame report only writes registers before the next latch
        // an older driver answers KErrNotReady before it cleans: there, settle first and clean in the commit
        let early = cleans && self.clean_first && !self.queue;
        let serial = if self.queue {
            // (dp4-miss) the driver arms this one in the interrupt that reports the last one on screen: wait for the
            // one before the last only, and this commit (and its clean) has the whole frame that follows, however
            // late in it the loop gets here. That wait paces the transition: it returns at the frame boundary
            self.settle_to(self.st.prev)?;
            match self.raw_commit(&c.i_planes[..count]) {
                Err(KERR_NOT_READY) => {
                    // a present is still in flight with the last commit queued behind it
                    if self.clean_first {
                        for p in &mut c.i_planes[..count] {
                            p.i_clean = TNeoDisplayRect::default();
                        }
                    }
                    self.settle()?;
                    self.raw_commit(&c.i_planes[..count])?
                }
                r => r?,
            }
        } else {
            match early.then(|| self.raw_commit(&c.i_planes[..count])) {
                Some(Ok(serial)) => {
                    self.settle()?; // nothing was in flight: the last commit's landing is counted (no wait)
                    serial
                }
                Some(Err(e)) if e != KERR_NOT_READY => return Err(e),
                tried => {
                    if tried.is_some() {
                        for p in &mut c.i_planes[..count] {
                            p.i_clean = TNeoDisplayRect::default(); // cleaned by the try
                        }
                    }
                    self.settle()?;
                    self.raw_commit(&c.i_planes[..count])?
                }
            }
        };
        self.track(serial, cleans);
        self.shown(serial, None, None)?;
        self.st.clean_top = false;
        Ok(self.queue)
    }

    fn unstack(&mut self, keep: bool) -> Result<(), i32> {
        if !core::mem::take(&mut self.st.stacked) {
            return Ok(());
        }
        self.settle()?;
        let top = 1 - self.st.front;
        let (w, h) = (self.width(), self.height());
        // the whole buffer: it is cleaned (the top layer's rows no plane showed) and nothing else is assumed
        self.present(if keep { top } else { self.st.front }, (0, 0, w, h))?;
        if keep {
            self.st.front = top;
        }
        // the two buffers hold different screens: the next frame brings the back one up to date, all of it
        self.st.stale = Some((0, 0, w, h));
        self.st.began = false;
        self.st.drawn = None;
        self.st.dirty = None;
        self.st.cpu = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::rects;

    #[test]
    fn rects_hold_every_set_cell_merging_the_cheapest() {
        // 6 x 4: a strip down the left, one down the right, a dot in the middle
        let mut g = [false; 24];
        for y in 0..4 {
            g[y * 6] = true;
            g[y * 6 + 5] = true;
        }
        g[2 * 6 + 3] = true;
        assert_eq!(rects(&g, 6, 3), [(0, 0, 1, 4), (5, 0, 6, 4), (3, 2, 4, 3)]);
        let two = rects(&g, 6, 2);
        assert_eq!(two.len(), 2);
        assert!(two.contains(&(0, 0, 1, 4)) || two.contains(&(5, 0, 6, 4)));
        assert_eq!(rects(&g, 6, 1), [(0, 0, 6, 4)]);
        assert!(rects(&[false; 8], 4, 2).is_empty());
        assert!(rects(&g, 6, 0).is_empty());
    }
}
