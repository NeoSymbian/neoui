// SPDX-License-Identifier: GPL-3.0-only
//! Where the shell's pixels go (docs hardware/display.md DP4). With the NeoDisplay LDD (`e32::display::NeoDisplay`):
//! two cacheable screen buffers the display scans out, the one drawn presented at the next frame boundary (vsync
//! paced, no tearing), and transitions as plane stacks: the screen on display under the incoming one, moved and
//! faded by the display processor at each frame, with no pixels drawn. Without it (no driver, an old kernel, no
//! contiguous memory): the boot frame buffer, written directly, as before DP4.
//!
//! The rest of the shell draws as it always did, by rectangles (`blit`, `blit_to`); the buffer it draws into is brought
//! up to date with the one on display first (the rectangles the last frame drew, "buffer age"), and [`Screen::flush`]
//! presents it.

use core::cell::RefCell;
use e32::display::{Display, DisplayBuffer, NeoDisplay};
use e32::dprintln;
use e32::sys::display::{self as d, TNeoDisplayRect};
use neoui_render::layer::Plane;

/// shortcut: the DP4 plane stack (kernel `neo_display.h` ENeoDisplayCommit) mirrored here until e32-sys has it;
/// move it there at the next e32 bump (one e32 rev across SYSSTART's pins).
const COMMIT: i32 = 7;
const CAP_PLANES: u32 = 0x8;
const PLANE_CLEAN: u32 = 0x2;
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

fn covers(outer: Span, inner: Span) -> bool {
    outer.0 <= inner.0 && outer.1 <= inner.1 && outer.2 >= inner.2 && outer.3 >= inner.3
}

struct Swap {
    dev: NeoDisplay,
    bufs: [DisplayBuffer; 2],
    /// pixels per line of a buffer
    stride: usize,
    planes: bool,
    st: State,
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
}

impl Swap {
    fn open(fb: &Display) -> Result<Self, i32> {
        let dev = NeoDisplay::open()?;
        let info = dev.info()?;
        if (info.i_width as usize, info.i_height as usize) != (fb.width, fb.height) {
            return Err(e32::sys::err::KERR_NOT_SUPPORTED);
        }
        let bufs = [dev.alloc()?, dev.alloc()?];
        let stride = bufs[0].stride / 4;
        Ok(Self {
            planes: info.i_caps & CAP_PLANES != 0 && info.i_planes as usize >= MAX_PLANES,
            dev,
            bufs,
            stride,
            st: State {
                front: 1,
                ..State::default()
            },
        })
    }

    fn width(&self) -> usize {
        self.stride
    }

    fn height(&self) -> usize {
        self.bufs[0].size / self.bufs[0].stride
    }

    /// The buffer on display and the one drawn into: two different chunks.
    fn buffers(&mut self) -> (&[u32], &mut [u32]) {
        let (f, b) = (self.st.front, 1 - self.st.front);
        let n = self.bufs[0].size / 4;
        // SAFETY: each driver chunk maps `size` bytes from its base, 4-aligned, while `bufs` holds its handle; the two
        // are distinct chunks, and `&mut self` keeps any other slice of them from living alongside.
        unsafe {
            (
                core::slice::from_raw_parts(self.bufs[f].base().cast::<u32>(), n),
                core::slice::from_raw_parts_mut(self.bufs[b].base().cast::<u32>(), n),
            )
        }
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
            let stride = self.stride;
            let (front, back) = self.buffers();
            for y in r.1..r.3 {
                let at = y * stride;
                back[at + r.0..at + r.2].copy_from_slice(&front[at + r.0..at + r.2]);
            }
            self.st.dirty = Some(r);
        }
        self.st.began = true;
        Ok(())
    }

    fn present(&mut self, buf: usize, (x0, y0, x1, y1): Span) -> Result<(), i32> {
        let damage = TNeoDisplayRect {
            i_x: x0 as i32,
            i_y: y0 as i32,
            i_width: (x1 - x0) as i32,
            i_height: (y1 - y0) as i32,
        };
        self.st.serial = self.dev.present(self.bufs[buf].id, damage)?;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), i32> {
        if !core::mem::take(&mut self.st.began) {
            return Ok(());
        }
        let back = 1 - self.st.front;
        if let Some(r) = self.st.dirty.take() {
            self.present(back, r)?;
            self.st.front = back;
        }
        self.st.stale = self.st.drawn.take();
        Ok(())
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
                i_flags: if p.top && self.st.clean_top {
                    PLANE_CLEAN
                } else {
                    0
                },
            };
        }
        // SAFETY: COMMIT takes a TNeoDisplayCommit (in/out), alive for the synchronous call.
        let r = unsafe {
            self.dev
                .channel()
                .control(COMMIT, (&raw mut c).cast(), core::ptr::null_mut())
        };
        if r < 0 {
            return Err(r);
        }
        self.st.serial = c.i_serial;
        // the crops shown are clean; the rest of the top layer is cleaned when it is presented alone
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
