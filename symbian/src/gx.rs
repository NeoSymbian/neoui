// SPDX-License-Identifier: GPL-3.0-only
//! (GX8, docs hardware/gpu.md) The shell's copies on the Adreno through `neogpu`'s 2D engine: the screen buffers live
//! in GPU memory (write-combined NeoGpu buffers the display imports, so neither side needs cache maintenance), and the
//! GPU brings the back buffer up to date with the one on display and moves a scrolled list's pixels, so the CPU copies
//! only what Slint drew new.
//!
//! The GPU comes up after SYSSTART (GPUINIT loads its firmware later), so [`Probe`] looks for it every few seconds
//! with a small fill it reads back; QEMU `virt`'s stub GPU (chip id 0) runs no commands, so there the CPU keeps
//! composing. Any GPU error ends it for this boot: the CPU composes again (`scanout.rs` moves back to display buffers).

use alloc::boxed::Box;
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
}

/// A screen buffer in GPU memory and the surface the 2D engine sees.
pub struct ScreenBo {
    pub bo: Bo,
    pub surface: Surface,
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
        })
    }

    /// A `w` × `h` XRGB screen buffer, rows padded to the 2D engine's 64 bytes.
    pub fn screen(&self, w: usize, h: usize) -> Result<ScreenBo, i32> {
        let pitch = (w as u32 * 4).next_multiple_of(64);
        let bo = Bo::new(self.gpu, pitch as usize * h).map_err(|e| e.0)?;
        let surface = Surface {
            iova: bo.iova,
            pitch,
            w: w as u32,
            h: h as u32,
            format: Format::Xrgb8888,
        };
        Ok(ScreenBo { bo, surface })
    }

    /// Copy each `(from, to)` rectangle pair (same size) of `src` to `dst`, in order, in one submit, and wait for it:
    /// the time it took on the GPU (µs, submit to fence).
    pub fn copy(
        &mut self,
        src: &ScreenBo,
        dst: &ScreenBo,
        pairs: &[(Rect, Rect)],
    ) -> Result<u32, i32> {
        self.cb.clear();
        for &(from, to) in pairs {
            self.blit
                .scaled_copy(&mut self.cb, &src.surface, from, &dst.surface, to)
                .map_err(|e: BlitError| {
                    dprintln!("neoui: GPU copy {:?} -> {:?} refused: {}", from, to, e);
                    err::KERR_ARGUMENT
                })?;
        }
        let bos = [
            BoRef {
                handle: src.bo.handle,
                write: false,
            },
            BoRef {
                handle: dst.bo.handle,
                write: true,
            },
            BoRef {
                handle: self.scratch.handle,
                write: true,
            },
        ];
        let t0 = e32::time::fast_counter();
        let f = self.sub.submit(self.cb.as_slice(), &bos).map_err(|e| e.0)?;
        self.gpu.wait_fence(0, f.0, WAIT_NS)?;
        Ok(e32::time::counter_us(
            t0,
            e32::time::fast_counter(),
            e32::time::fast_counter_hz(),
        ))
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
