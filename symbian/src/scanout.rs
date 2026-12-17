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

use crate::gx::{Gx, Probe, ScreenBo};
use alloc::vec::Vec;
use core::cell::RefCell;
use e32::display::{Display, DisplayBuffer, NeoDisplay};
use e32::dprintln;
use e32::gpu::Gpu;
use e32::sys::display::{self as d, TNeoDisplayRect};
use neoui_proto::Rect;
use neoui_render::layer::Plane;

/// shortcut: the DP4 plane stack (kernel `neo_display.h` ENeoDisplayCommit) mirrored here until e32-sys has it;
/// move it there at the next e32 bump (one e32 rev across SYSSTART's pins).
const COMMIT: i32 = 7;
const CAP_PLANES: u32 = 0x8;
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
}

#[repr(C)]
#[derive(Default)]
struct TNeoDisplayCommit {
    i_count: u32,
    i_serial: u32,
    i_planes: [TNeoDisplayPlane; MAX_PLANES],
}

/// A rectangle as `(x0, y0, x1, y1)`, ends exclusive.
type Span = (usize, usize, usize, usize);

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

fn grect((x0, y0, x1, y1): Span) -> neogpu::Rect {
    neogpu::Rect {
        x: x0 as u32,
        y: y0 as u32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    }
}

/// A screen buffer: the display's (cached, cleaned at each present), or (GX8) one in GPU memory the display imported
/// (write-combined: the GPU writes it with no cache maintenance; the CPU only writes it).
struct Buf {
    id: u32,
    base: *mut u32,
    mem: Mem,
}

enum Mem {
    Display(DisplayBuffer),
    Gpu(ScreenBo, &'static Gpu),
}

impl Buf {
    fn display(b: DisplayBuffer) -> Self {
        Self {
            id: b.id,
            base: b.base().cast(),
            mem: Mem::Display(b),
        }
    }

    fn stride(&self) -> usize {
        match &self.mem {
            Mem::Display(b) => b.stride / 4,
            Mem::Gpu(s, _) => s.surface.pitch as usize / 4,
        }
    }

    fn gpu(&self) -> Option<&ScreenBo> {
        match &self.mem {
            Mem::Gpu(s, _) => Some(s),
            Mem::Display(_) => None,
        }
    }

    /// Off screen for good: the display forgets it, and a GPU buffer goes once nothing uses it.
    fn free(self, dev: &NeoDisplay) {
        if let Err(e) = dev.free(self.id) {
            dprintln!("neoui: screen buffer {} not freed ({})", self.id, e); // shortcut: kept, ~9 MB
            return;
        }
        if let Mem::Gpu(s, gpu) = self.mem {
            let _ = gpu.gem_close(s.bo.handle);
        }
    }
}

struct Swap {
    dev: NeoDisplay,
    bufs: [Buf; 2],
    /// pixels per line of a buffer, and the screen's size
    stride: usize,
    w: usize,
    h: usize,
    planes: bool,
    st: State,
    /// (GX8) looking for the GPU, and the GPU once found (`None` again after it failed)
    probe: Probe,
    gx: Option<Gx>,
}

#[derive(Default)]
struct State {
    /// the buffer on display (or in flight); the other is drawn
    front: usize,
    /// the last present's or commit's serial (0: none yet)
    serial: u32,
    /// this frame drew into the back buffer (it was waited for and brought up to date)
    began: bool,
    /// what this frame changed in the back buffer: its own drawing, and with the catch-up (cleaned at the present)
    drawn: Option<Span>,
    dirty: Option<Span>,
    /// what the back buffer lacks of the front one: the last frame's drawing
    stale: Option<Span>,
    /// a transition's stack is on display: the back buffer is its top layer (the incoming screen)
    stacked: bool,
    /// the top layer was written since its last commit: clean it at the next
    clean_top: bool,
    /// time spent waiting for the display (µs, since the last `take_wait_us`)
    wait_us: u32,
    /// (GX8) time spent waiting for the GPU's copies (µs, since the last `take_gpu_us`)
    gpu_us: u32,
    /// (1.26) the front app's buffer to show over the shell's from the next flush (imported: its display id), and
    /// whether that changed since the last flush
    app: Option<(AppLayer, u32)>,
    app_dirty: bool,
    /// the app buffer in the last present or commit, and those it replaced, with the serial that replaced them
    live: Option<(i32, u32)>,
    retiring: Vec<(i32, u32, u32)>,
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

    /// The display went back to the boot frame buffer since the last call: everything must be drawn again.
    pub fn take_lost(&self) -> bool {
        self.lost.take()
    }

    /// Time spent waiting for the display since the last call (µs).
    pub fn take_wait_us(&self) -> u32 {
        self.swap
            .borrow_mut()
            .as_mut()
            .map_or(0, |s| core::mem::take(&mut s.st.wait_us))
    }

    /// (GX8) Time the GPU's copies took since the last call (µs; 0: the CPU did them all).
    pub fn take_gpu_us(&self) -> u32 {
        self.swap
            .borrow_mut()
            .as_mut()
            .map_or(0, |s| core::mem::take(&mut s.st.gpu_us))
    }

    /// (GX8) At a frame boundary: look for the GPU (every few seconds until it answers), move the screen buffers into
    /// GPU memory once it does, and back into display buffers if it failed since.
    pub fn poll_gpu(&self, now_ms: u64) {
        self.with(|s| s.poll_gpu(now_ms));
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
                    s.st.stacked = true;
                    s.st.clean_top = true;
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
    pub fn stack(&self, planes: &[Plane]) {
        self.with(|s| s.commit(planes));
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
        self.swap
            .borrow()
            .as_ref()
            .is_some_and(|s| !s.st.retiring.is_empty())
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
        let bufs = [Buf::display(dev.alloc()?), Buf::display(dev.alloc()?)];
        Ok(Self {
            planes: info.i_caps & CAP_PLANES != 0 && info.i_planes as usize >= MAX_PLANES,
            stride: bufs[0].stride(),
            w: fb.width,
            h: fb.height,
            dev,
            bufs,
            st: State {
                front: 1,
                ..State::default()
            },
            probe: Probe::new(),
            gx: None,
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
        // SAFETY: each chunk maps at least `stride * h` pixels from its base, 4-aligned, while `bufs` holds its
        // handle; the two are distinct chunks, and `&mut self` keeps any other slice of them from living alongside.
        unsafe {
            (
                core::slice::from_raw_parts(self.bufs[f].base, n),
                core::slice::from_raw_parts_mut(self.bufs[b].base, n),
            )
        }
    }

    /// (GX8) The GPU's front and back buffers, while it composes.
    fn on_gpu(&self) -> bool {
        self.bufs.iter().all(|b| b.gpu().is_some())
    }

    /// (GX8) Copy each `(from, to)` pair from the front buffer to the back one on the GPU, in one submit; false (and
    /// nothing copied) without it. An error ends the GPU for this boot: the CPU composes, and the next frame boundary
    /// moves the screen back into display buffers.
    fn gpu_copies(&mut self, pairs: &[(Span, Span)]) -> bool {
        let (Some(gx), Some(src), Some(dst)) = (
            self.gx.as_mut(),
            self.bufs[self.st.front].gpu(),
            self.bufs[1 - self.st.front].gpu(),
        ) else {
            return false;
        };
        let rects: Vec<_> = pairs.iter().map(|&(a, b)| (grect(a), grect(b))).collect();
        match gx.copy(src, dst, &rects) {
            Ok(us) => {
                self.st.gpu_us = self.st.gpu_us.saturating_add(us);
                true
            }
            Err(e) => {
                // shortcut: a copy that timed out may still land in the back buffer this frame; the buffers are
                // replaced at the next frame boundary
                dprintln!("neoui: GPU copy failed ({}): the CPU composes", e);
                self.gx = None;
                false
            }
        }
    }

    /// (GX8) See [`Screen::poll_gpu`]. Only between frames with nothing of an app's on a plane (it would blink).
    fn poll_gpu(&mut self, now: u64) -> Result<(), i32> {
        let idle =
            !self.st.began && !self.st.stacked && self.st.app.is_none() && self.st.live.is_none();
        let on_gpu = self.on_gpu();
        if self.gx.is_none() && on_gpu {
            if idle && matches!(self.probe, Probe::Done) {
                // the GPU failed: display buffers again (without them the CPU keeps the GPU's, slowly)
                self.probe = Probe::Never;
                match (self.dev.alloc(), self.dev.alloc()) {
                    (Ok(a), Ok(b)) => {
                        self.adopt([Buf::display(a), Buf::display(b)])?;
                        dprintln!("neoui: screen buffers back in display memory");
                    }
                    (a, b) => {
                        for id in [a.map(|x| x.id), b.map(|x| x.id)].into_iter().flatten() {
                            let _ = self.dev.free(id);
                        }
                        dprintln!(
                            "neoui: no display buffers to go back to: the CPU uses the GPU's"
                        );
                    }
                }
            }
            return Ok(());
        }
        if self.gx.is_none() {
            self.gx = self.probe.poll(now);
            return Ok(());
        }
        if on_gpu || !idle {
            return Ok(());
        }
        let made = self.gpu_buf().and_then(|a| match self.gpu_buf() {
            Ok(b) => Ok([a, b]),
            Err(e) => {
                a.free(&self.dev);
                Err(e)
            }
        });
        match made {
            Ok(bufs) => {
                self.adopt(bufs)?;
                dprintln!(
                    "neoui: GPU up: screen buffers in GPU memory (stride {}), copies and scroll shifts on the GPU",
                    self.stride * 4
                );
            }
            Err(e) => {
                dprintln!("neoui: no GPU screen buffers ({}): the CPU composes", e);
                self.gx = None; // shortcut: its channel and small buffers stay for the boot
                self.probe = Probe::Never;
            }
        }
        Ok(())
    }

    /// (GX8) A screen buffer in GPU memory, imported by the display.
    fn gpu_buf(&self) -> Result<Buf, i32> {
        let gx = self.gx.as_ref().ok_or(e32::sys::err::KERR_NOT_READY)?;
        let mut s = gx.screen(self.w, self.h)?;
        // the display opens its own reference to the chunk; ours closes on drop
        let id = gx
            .gpu
            .export(s.bo.handle)
            .and_then(|c| self.dev.import(c.handle(), 0, s.surface.pitch));
        match id {
            Ok(id) => Ok(Buf {
                id,
                base: s.bo.bytes().as_mut_ptr().cast(),
                mem: Mem::Gpu(s, gx.gpu),
            }),
            Err(e) => {
                let _ = gx.gpu.gem_close(s.bo.handle);
                Err(e)
            }
        }
    }

    /// (GX8) Swap the screen buffers for `new` at a frame boundary: the screen on display is copied into the new front
    /// buffer and shown, then the old ones go.
    fn adopt(&mut self, mut new: [Buf; 2]) -> Result<(), i32> {
        self.settle()?;
        let (w, h, f) = (self.w, self.h, self.st.front);
        let (from, to) = (self.bufs[f].stride(), new[f].stride());
        for y in 0..h {
            // SAFETY: both map `h` rows of their stride; the new buffer isn't on display or in flight yet.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    self.bufs[f].base.add(y * from),
                    new[f].base.add(y * to),
                    w,
                )
            };
        }
        core::mem::swap(&mut self.bufs, &mut new);
        self.stride = to;
        self.present(f, (0, 0, w, h))?;
        self.settle()?;
        for b in new {
            b.free(&self.dev);
        }
        // the back buffer holds nothing yet: the next frame brings all of it up to date
        self.st.stale = Some((0, 0, w, h));
        self.st.drawn = None;
        self.st.dirty = None;
        Ok(())
    }

    /// (GX8) See [`Screen::shift`]: the frame begins as in [`Self::begin`], with the list's kept rows copied on the GPU
    /// (from the front buffer, where they showed before the scroll) along with the catch-up.
    fn shift(&mut self, from: Span, to: Span) -> Result<Option<()>, i32> {
        if self.gx.is_none() || !self.on_gpu() {
            return Ok(None);
        }
        if self.st.stacked {
            self.unstack(true)?;
        }
        let mut pairs: Vec<(Span, Span)> = Vec::with_capacity(5);
        let stale = if self.st.began {
            None // the catch-up was done
        } else {
            self.settle()?;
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
        if self.st.serial == 0 {
            return Ok(());
        }
        let t0 = e32::time::fast_counter();
        let r = self.dev.wait_presented(self.st.serial);
        let us = e32::time::counter_us(t0, e32::time::fast_counter(), e32::time::fast_counter_hz());
        self.st.wait_us = self.st.wait_us.saturating_add(us);
        r.map(|_| ())
    }

    /// Before this frame's first pixel: the back buffer free and as the front one (less `cover`, about to be drawn).
    fn begin(&mut self, cover: Span) -> Result<(), i32> {
        if self.st.stacked {
            self.unstack(true)?;
        }
        if self.st.began {
            return Ok(());
        }
        self.settle()?;
        if let Some(r) = self.st.stale.take()
            && !covers(cover, r)
        {
            // (GX8) on the GPU when it composes (the CPU reads write-combined GPU memory slowly)
            if !self.gpu_copies(&[(r, r)]) {
                let stride = self.stride;
                let (front, back) = self.buffers();
                for y in r.1..r.3 {
                    let at = y * stride;
                    back[at + r.0..at + r.2].copy_from_slice(&front[at + r.0..at + r.2]);
                }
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
        self.shown(serial, None);
        Ok(())
    }

    /// A present or commit went out with `live` (the app buffer in it, if any): an app buffer it no longer shows goes
    /// back once that is on screen.
    fn shown(&mut self, serial: u32, live: Option<(i32, u32)>) {
        self.st.serial = serial;
        if let Some((h, id)) = self.st.live
            && Some((h, id)) != live
        {
            self.st.retiring.push((h, id, serial));
        }
        self.st.live = live;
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
        if self.st.retiring.is_empty() {
            return Ok(Vec::new());
        }
        let on_screen = self.dev.frame()?.i_serial;
        let mut out = Vec::new();
        let dev = &self.dev;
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
        let app_changed = core::mem::take(&mut self.st.app_dirty);
        let began = core::mem::take(&mut self.st.began);
        if self.st.stacked || (!began && !app_changed) {
            return Ok(());
        }
        if !began {
            self.settle()?; // only the app's plane changed: the shell's buffer on display again
        }
        let (w, h) = (self.width(), self.height());
        let back = 1 - self.st.front;
        let (buf, clean) = match self.st.dirty.take() {
            Some(r) if began => (back, Some(r)),
            _ => (self.st.front, None),
        };
        match self.st.app {
            Some((l, id)) => {
                let shell = TNeoDisplayPlane {
                    i_buffer: self.bufs[buf].id,
                    i_format: d::FORMAT_XRGB8888,
                    i_src: rect((0, 0, w, h)),
                    i_alpha: 255,
                    i_clean: clean.map(rect).unwrap_or_default(),
                    ..TNeoDisplayPlane::default()
                };
                let app = TNeoDisplayPlane {
                    i_buffer: id,
                    i_format: d::FORMAT_XRGB8888,
                    i_src: rect((0, 0, l.size.0, l.size.1)),
                    i_x: l.at.0 as i32,
                    i_y: l.at.1 as i32,
                    i_alpha: 255,
                    i_clean: rect(l.clean),
                    ..TNeoDisplayPlane::default()
                };
                let serial = self.raw_commit(&[shell, app])?;
                self.shown(serial, Some((l.handle, id)));
                // later flushes of the same buffer clean nothing more of it
                if let Some((l, _)) = self.st.app.as_mut() {
                    l.clean = (0, 0, 0, 0);
                }
            }
            None => self.present(buf, clean.unwrap_or((0, 0, w, h)))?,
        }
        if buf == back {
            self.st.front = back;
            self.st.stale = self.st.drawn.take();
        }
        Ok(())
    }

    fn raw_commit(&mut self, planes: &[TNeoDisplayPlane]) -> Result<u32, i32> {
        let mut c = TNeoDisplayCommit {
            i_count: planes.len().min(MAX_PLANES) as u32,
            ..TNeoDisplayCommit::default()
        };
        c.i_planes[..planes.len().min(MAX_PLANES)]
            .copy_from_slice(&planes[..planes.len().min(MAX_PLANES)]);
        // SAFETY: COMMIT takes a TNeoDisplayCommit (in/out), alive for the synchronous call.
        let r = unsafe {
            self.dev
                .channel()
                .control(COMMIT, (&raw mut c).cast(), core::ptr::null_mut())
        };
        if r < 0 { Err(r) } else { Ok(c.i_serial) }
    }

    fn commit(&mut self, planes: &[Plane]) -> Result<(), i32> {
        if !self.st.stacked {
            return Ok(());
        }
        self.settle()?;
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
            };
        }
        let count = c.i_count as usize;
        let serial = self.raw_commit(&c.i_planes[..count])?;
        self.shown(serial, None);
        self.st.clean_top = false;
        Ok(())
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
        Ok(())
    }
}
