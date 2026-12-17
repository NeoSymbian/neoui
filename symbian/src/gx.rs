// SPDX-License-Identifier: GPL-3.0-only
//! (GX8, docs hardware/gpu.md) The shell's copies on the Adreno through `neogpu`'s 2D engine: the GPU imports the
//! display's screen buffers (cached for the CPU, which draws into them), brings the back buffer up to date with the one
//! on display and moves a scrolled list's pixels, so the CPU copies only what Slint drew new.
//!
//! The Adreno doesn't snoop the CPU's caches (the kernel's SMMU maps its memory non-cacheable), so each copy keeps
//! them out of its way by rows (the kernel's GEM_SYNC): what it reads is the buffer on display, already in memory
//! (NeoDisplay cleans every rectangle the CPU drew at its present); what it writes is cleaned first if the CPU drew into
//! it this frame (a dirty line written back later would undo the GPU's pixels), and invalidated after (the CPU must
//! not read or partly overwrite stale lines).
//!
//! The GPU comes up after SYSSTART (GPUINIT loads its firmware later), so [`Probe`] looks for it every few seconds
//! with a small fill it reads back; QEMU `virt`'s stub GPU (chip id 0) runs no commands, so there the CPU keeps
//! composing. Any GPU error ends it for this boot: the CPU composes again (`scanout.rs` moves back to display buffers).

use alloc::boxed::Box;
use alloc::vec::Vec;
use e32::dprintln;
use e32::gpu::Gpu;
use e32::sys::err;
use e32::sys::gpu::param;
use neogpu::e32gpu::{Bo, E32Gpu};
use neogpu::{BlitError, Blitter, BoRef, Chip, CmdBuf, Fence, Format, Rect, Submit, Surface};

/// How often to look for the GPU until it answers.
const RETRY_MS: u64 = 2000;
/// The longest a frame waits for its copies: a stuck GPU costs one frame, then the CPU composes again.
const WAIT_NS: i64 = 200_000_000;
/// One frame's copies are a handful of blits (~100 dwords each).
const IB_BYTES: usize = 16 * 1024;
/// shortcut: the kernel's GX8 GEM_SYNC (`neo_gpu.h` ENeoGpuGemSync, TNeoGpuGemSync) mirrored here until e32-sys has
/// it; move it there at the next e32 bump (one e32 rev across SYSSTART's pins).
const GEM_SYNC: i32 = 25;
const SYNC_CLEAN: u32 = 1;
const SYNC_FLUSH: u32 = 2;

#[repr(C)]
struct TNeoGpuGemSync {
    i_handle: u32,
    i_op: u32,
    i_offset: u32,
    i_stride: u32,
    i_bytes: u32,
    i_rows: u32,
}

/// (GX8) Where a frame's GPU copies spent the CPU's time (µs): cleaning the rows first, building and submitting the
/// commands, waiting for the fence, cleaning and invalidating the rows after.
#[derive(Default, Clone, Copy)]
pub struct GpuTimes {
    /// (Card peeks) writing the layer buffers
    pub upload: u32,
    pub clean: u32,
    pub submit: u32,
    pub wait: u32,
    pub inval: u32,
}

impl GpuTimes {
    pub fn add(&mut self, o: GpuTimes) {
        self.upload = self.upload.saturating_add(o.upload);
        self.clean = self.clean.saturating_add(o.clean);
        self.submit = self.submit.saturating_add(o.submit);
        self.wait = self.wait.saturating_add(o.wait);
        self.inval = self.inval.saturating_add(o.inval);
    }
}

fn bound(a: Rect, b: Rect) -> Rect {
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = ((a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

/// The probe's fill: 16 pixels at this offset of the scratch buffer.
const TEST_AT: usize = 64;
const TEST_ARGB: u32 = 0x0012_3456;

/// The GPU, up and checked.
pub struct Gx {
    pub gpu: &'static Gpu,
    sub: E32Gpu<'static>,
    blit: Blitter,
    /// the cache-flush events' timestamps, and the probe's fill
    scratch: Bo,
    cb: CmdBuf,
    /// (GX8) a Card peek's layers: the target, and the page it scales (write-combined, made at the first peek)
    layers: Option<[(Surface, Bo); 2]>,
}

/// A display buffer the GPU imported, and the surface the 2D engine sees.
pub struct ScreenBo {
    handle: u32,
    surface: Surface,
}

impl Gx {
    fn new(gpu: &'static Gpu) -> Result<Self, i32> {
        let scratch = Bo::new(gpu, 4096).map_err(|e| e.0)?;
        Ok(Self {
            gpu,
            sub: E32Gpu::new(gpu, IB_BYTES).map_err(|e| e.0)?,
            blit: Blitter::new(Chip::A615, scratch.iova),
            scratch,
            cb: CmdBuf::new(),
            layers: None,
        })
    }

    /// A `w` × `h` XRGB display buffer (its chunk, `pitch` bytes per line) in the GPU's address space.
    ///
    /// # Errors
    /// `KErrNotSupported` for a pitch the 2D engine can't take (not a multiple of 64 bytes: a kernel before GX8
    /// allocated it); the driver's (`KErrArgument`: a kernel whose GEM_IMPORT takes only its own buffers).
    pub fn import(&self, chunk: i32, w: u32, h: u32, pitch: u32) -> Result<ScreenBo, i32> {
        if pitch % 64 != 0 {
            return Err(err::KERR_NOT_SUPPORTED);
        }
        let handle = self.gpu.import(chunk)?;
        let iova = self.gpu.iova(handle).inspect_err(|_| {
            let _ = self.gpu.gem_close(handle);
        })?;
        let surface = Surface {
            iova,
            pitch,
            w,
            h,
            format: Format::Xrgb8888,
        };
        Ok(ScreenBo { handle, surface })
    }

    /// Cache maintenance of the rows of `r` in `b` (one of [`SYNC_CLEAN`], [`SYNC_FLUSH`]), one kernel call; a
    /// rectangle the buffer's width wide takes whole lines (with their padding): one range for the kernel.
    fn sync(&self, b: &ScreenBo, r: Rect, op: u32) -> Result<(), i32> {
        let s = &b.surface;
        let bytes = if r.x == 0 && r.w == s.w {
            s.pitch
        } else {
            r.w * 4
        };
        let mut y = TNeoGpuGemSync {
            i_handle: b.handle,
            i_op: op,
            i_offset: r.y * s.pitch + r.x * 4,
            i_stride: s.pitch,
            i_bytes: bytes,
            i_rows: r.h,
        };
        // SAFETY: GEM_SYNC takes a TNeoGpuGemSync (in), alive for the synchronous call.
        unsafe { self.gpu.control(GEM_SYNC, &mut y) }.map(|_| ())
    }

    /// Copy each `(from, to)` rectangle pair (same size) of `src` to `dst`, in order, in one submit, and wait for it.
    /// `drawn`: the CPU wrote into `dst` since its last present.
    pub fn copy(
        &mut self,
        src: &ScreenBo,
        dst: &ScreenBo,
        pairs: &[(Rect, Rect)],
        drawn: bool,
    ) -> Result<GpuTimes, i32> {
        let Some(bound) = pairs.iter().map(|p| p.1).reduce(bound) else {
            return Ok(GpuTimes::default());
        };
        self.exec(dst, bound, drawn, &[src.handle], |blit, cb| {
            for &(from, to) in pairs {
                blit.scaled_copy(cb, &src.surface, from, &dst.surface, to)
                    .inspect_err(|e| {
                        dprintln!("neoui: GPU copy {:?} -> {:?} refused: {}", from, to, e)
                    })?;
            }
            Ok(())
        })
    }

    /// (GX8) A Card peek's frame into `dst` (the whole screen): `target` whole, then the page's rows `src` scaled
    /// (bilinear) into `card` (none if empty). The two come from the layer buffers, written first if given: `target`
    /// when Slint drew it again, `page` once per peek (both `w` pixels per line, the screen's size).
    pub fn card(
        &mut self,
        dst: &ScreenBo,
        (target, page): (Option<&[u32]>, Option<&[u32]>),
        src: (u32, u32),
        card: Rect,
        drawn: bool,
    ) -> Result<GpuTimes, i32> {
        let (w, h) = (dst.surface.w, dst.surface.h);
        let mut t = GpuTimes::default();
        let t0 = e32::time::fast_counter();
        if self.layers.is_none() {
            // shortcut: ~20 MB of GPU memory kept for the boot from the first peek; free them when memory gets tight
            let pitch = dst.surface.pitch;
            let mk = || Bo::new(self.gpu, (pitch * h) as usize).map_err(|e| e.0);
            let (a, b) = (mk()?, mk()?);
            let surface = |iova| Surface {
                iova,
                pitch,
                w,
                h,
                format: Format::Xrgb8888,
            };
            self.layers = Some([(surface(a.iova), a), (surface(b.iova), b)]);
        }
        let Some([(ts, tb), (ps, pb)]) = self.layers.as_mut() else {
            unreachable!()
        };
        // write-combined: written in order, never read back
        for (px, bo, s) in [(target, &mut *tb, &*ts), (page, &mut *pb, &*ps)] {
            if let Some(px) = px {
                let (n, words) = (w as usize, bo.words());
                for (y, row) in px.chunks_exact(n).take(h as usize).enumerate() {
                    words[y * (s.pitch as usize / 4)..][..n].copy_from_slice(row);
                }
            }
        }
        let (ts, ps, handles) = (*ts, *ps, [tb.handle, pb.handle]);
        t.upload =
            e32::time::counter_us(t0, e32::time::fast_counter(), e32::time::fast_counter_hz());
        let all = Rect { x: 0, y: 0, w, h };
        let from = Rect {
            x: 0,
            y: src.0,
            w,
            h: src.1 - src.0,
        };
        let r = self.exec(dst, all, drawn, &handles, |blit, cb| {
            blit.copy(cb, &ts, &dst.surface, all)?;
            if card.w > 0 && card.h > 0 {
                blit.scaled_copy(cb, &ps, from, &dst.surface, card)?;
            }
            Ok(())
        })?;
        t.add(r);
        Ok(t)
    }

    /// One submit of what `build` puts in the command buffer (reading `srcs`, writing `dst`), waited for, with the
    /// cache maintenance of `dst` around it: the box `bound` covers every rectangle written, once (more than the GPU
    /// wrote is safe: a clean or clean+invalidate never loses the CPU's writes).
    fn exec(
        &mut self,
        dst: &ScreenBo,
        bound: Rect,
        drawn: bool,
        srcs: &[u32],
        build: impl FnOnce(&Blitter, &mut CmdBuf) -> Result<(), BlitError>,
    ) -> Result<GpuTimes, i32> {
        let hz = e32::time::fast_counter_hz();
        let mut t = GpuTimes::default();
        let mut at = e32::time::fast_counter();
        let mut lap = |us: &mut u32| {
            let now = e32::time::fast_counter();
            *us = us.saturating_add(e32::time::counter_us(at, now, hz));
            at = now;
        };
        if drawn {
            // the CPU's dirty lines there would be written back over the GPU's pixels later
            self.sync(dst, bound, SYNC_CLEAN)?;
        }
        lap(&mut t.clean);
        self.cb.clear();
        build(&self.blit, &mut self.cb).map_err(|_| err::KERR_ARGUMENT)?;
        let mut bos: Vec<BoRef> = srcs
            .iter()
            .map(|&handle| BoRef {
                handle,
                write: false,
            })
            .collect();
        bos.extend([dst.handle, self.scratch.handle].map(|handle| BoRef {
            handle,
            write: true,
        }));
        let f = self.sub.submit(self.cb.as_slice(), &bos).map_err(|e| e.0)?;
        lap(&mut t.submit);
        self.gpu.wait_fence(0, f.0, WAIT_NS)?;
        lap(&mut t.wait);
        // after the fence, not before the submit: a line the CPU fetched (or prefetched) meanwhile would be stale
        self.sync(dst, bound, SYNC_FLUSH)?;
        lap(&mut t.inval);
        Ok(t)
    }

    /// The probe's fill into the scratch buffer.
    fn test_fill(&mut self) -> Result<Fence, i32> {
        self.scratch.words()[TEST_AT / 4..][..16].fill(0);
        let s = Surface {
            iova: self.scratch.iova + TEST_AT as u64,
            pitch: 64,
            w: 16,
            h: 1,
            format: Format::Xrgb8888,
        };
        self.cb.clear();
        self.blit
            .fill(
                &mut self.cb,
                &s,
                Rect {
                    x: 0,
                    y: 0,
                    w: 16,
                    h: 1,
                },
                TEST_ARGB,
            )
            .map_err(|_| err::KERR_ARGUMENT)?;
        let bos = [BoRef {
            handle: self.scratch.handle,
            write: true,
        }];
        self.sub.submit(self.cb.as_slice(), &bos).map_err(|e| e.0)
    }

    fn test_ok(&mut self) -> bool {
        self.scratch.words()[TEST_AT / 4..][..16]
            .iter()
            .all(|&p| p & 0x00ff_ffff == TEST_ARGB)
    }
}

/// Looking for the GPU.
pub enum Probe {
    /// open the driver at this time (ms)
    Later(u64),
    /// the channel is open: the test fill goes out at `next` (ms), or is in flight
    Testing {
        gx: Box<Gx>,
        next: u64,
        fence: Option<Fence>,
    },
    /// no GPU for this boot (none, the `virt` stub, or it failed)
    Never,
    /// the GPU was found and handed out
    Done,
}

impl Probe {
    pub const fn new() -> Self {
        Probe::Later(0)
    }

    /// The GPU once it ran the test fill right; `None` until then (cheap between tries).
    pub fn poll(&mut self, now: u64) -> Option<Gx> {
        match self {
            Probe::Never | Probe::Done => None,
            Probe::Later(at) if now < *at => None,
            Probe::Later(_) => {
                *self = match Gpu::open() {
                    // not ready (or its LDD not loaded yet): try again
                    Err(err::KERR_NOT_READY | err::KERR_NOT_FOUND) => Probe::Later(now + RETRY_MS),
                    Err(e) => never(format_args!("no NeoGpu driver ({e})")),
                    Ok(gpu) => match gpu.param(param::CHIP_ID) {
                        Ok(0) => never(format_args!("the GPU is the stub (chip id 0)")),
                        Err(_) => Probe::Later(now + RETRY_MS), // not powered up yet: the channel closes
                        Ok(chip) => {
                            let gpu: &'static Gpu = Box::leak(Box::new(gpu)); // shortcut: one channel for the boot
                            match Gx::new(gpu) {
                                Ok(gx) => {
                                    dprintln!(
                                        "neoui: GPU chip id {:#x}: waiting for it to run",
                                        chip
                                    );
                                    Probe::Testing {
                                        gx: Box::new(gx),
                                        next: now,
                                        fence: None,
                                    }
                                }
                                Err(e) => never(format_args!("no GPU memory ({e})")),
                            }
                        }
                    },
                };
                None
            }
            Probe::Testing { gx, next, fence } => {
                match *fence {
                    // GPUINIT and the CP may come later: try again until one fill runs
                    None if now < *next => {}
                    None => match gx.test_fill() {
                        Ok(f) => *fence = Some(f),
                        Err(_) => *next = now + RETRY_MS,
                    },
                    Some(f) => match gx.gpu.wait_fence(0, f.0, 0) {
                        Err(err::KERR_TIMED_OUT) => {} // queued until the GPU runs
                        Err(_) => {
                            *fence = None;
                            *next = now + RETRY_MS;
                        }
                        Ok(()) => {
                            let ok = gx.test_ok();
                            let Probe::Testing { gx, .. } = core::mem::replace(self, Probe::Done)
                            else {
                                unreachable!()
                            };
                            if ok {
                                return Some(*gx);
                            }
                            *self = Probe::Never;
                            dprintln!(
                                "neoui: the GPU's test fill came out wrong: the CPU composes"
                            );
                        }
                    },
                }
                None
            }
        }
    }
}

fn never(why: core::fmt::Arguments) -> Probe {
    dprintln!("neoui: {}: the CPU composes", why);
    Probe::Never
}
