// SPDX-License-Identifier: GPL-3.0-only
//! Frame cost (NeoSymbian R9): how long each frame's render, framebuffer copy and app blits take, summed over about a
//! second of activity and logged once as `neoui: perf ...`, so the phone's speed can be measured without flooding the
//! log. Idle seconds log nothing.

use crate::scanout::StackStats;
use e32::{dprintln, time};

/// One second's worth of frames.
const WINDOW_MS: u64 = 1000;

#[derive(Default, Clone, Copy)]
struct Stat {
    sum_us: u64,
    max_us: u32,
}

impl Stat {
    fn add(&mut self, us: u32) {
        self.sum_us += u64::from(us);
        self.max_us = self.max_us.max(us);
    }
}

pub struct Perf {
    hz: u32,
    started_ms: u64,
    frames: u32,
    render: Stat,
    copy: Stat,
    app: Stat,
    px: u64,
    // frames composed from snapshots, no Slint render (smooth-ui S2)
    layers: u32,
    layer: Stat,
    // frames that scrolled a list by shifting its pixels (smooth-ui S2d)
    shifts: u32,
    // of the layer frames: those the display processor composed (plane stacks, DP4), and the time spent waiting for
    // the display (a present or commit on screen) over all frames
    planes: u32,
    wait: Stat,
    // of the plane frames: the CPU time to build and commit the stack, the wait for the last commit to land (vsync),
    // and how the commits landed (vsyncs missed, by the display's frame count)
    plane_cpu: Stat,
    plane_wait: Stat,
    stack: StackStats,
    // (GX8) frames whose copies ran on the GPU: the GPU's time (submit to fence, the CPU waits) and the CPU's (render +
    // copy + app less that wait); `last_cpu` is the last frame's render + copy + app
    gpu_frames: u32,
    gpu: Stat,
    gpu_cpu: Stat,
    last_cpu: u32,
}

/// A point in time on the fast counter.
pub struct Mark(u32);

impl Perf {
    pub fn new() -> Self {
        let hz = time::fast_counter_hz();
        dprintln!("neoui: fast counter {} Hz", hz);
        Self {
            hz,
            started_ms: 0,
            frames: 0,
            render: Stat::default(),
            copy: Stat::default(),
            app: Stat::default(),
            px: 0,
            layers: 0,
            layer: Stat::default(),
            shifts: 0,
            planes: 0,
            wait: Stat::default(),
            plane_cpu: Stat::default(),
            plane_wait: Stat::default(),
            stack: StackStats::default(),
            gpu_frames: 0,
            gpu: Stat::default(),
            gpu_cpu: Stat::default(),
            last_cpu: 0,
        }
    }

    pub fn mark(&self) -> Mark {
        Mark(time::fast_counter())
    }

    /// Microseconds since `m`.
    pub fn since(&self, m: &Mark) -> u32 {
        time::counter_us(m.0, time::fast_counter(), self.hz)
    }

    /// Count a frame that drew `px` pixels (shell and app); frames that drew nothing are not frames.
    pub fn frame(&mut self, render_us: u32, copy_us: u32, app_us: u32, px: usize) {
        if px == 0 {
            return;
        }
        let now = time::millis();
        if self.frames + self.layers == 0 {
            self.started_ms = now;
        }
        self.frames += 1;
        self.last_cpu = render_us.saturating_add(copy_us).saturating_add(app_us);
        self.render.add(render_us);
        self.copy.add(copy_us);
        self.app.add(app_us);
        self.px += px as u64;
        if now.saturating_sub(self.started_ms) >= WINDOW_MS {
            self.flush(now);
        }
    }

    /// Count a frame composed from snapshots (smooth-ui S2): `us` to blend and copy it to the screen.
    pub fn layer(&mut self, us: u32) {
        let now = time::millis();
        if self.frames + self.layers == 0 {
            self.started_ms = now;
        }
        self.layers += 1;
        self.layer.add(us);
        if now.saturating_sub(self.started_ms) >= WINDOW_MS {
            self.flush(now);
        }
    }

    /// Count a layer frame the display processor composed (DP4): `cpu_us` to build and commit its plane stack,
    /// `wait_us` waiting for the last commit to land.
    pub fn plane(&mut self, cpu_us: u32, wait_us: u32) {
        self.planes += 1;
        self.plane_cpu.add(cpu_us);
        self.plane_wait.add(wait_us);
        self.layer(cpu_us.saturating_add(wait_us));
    }

    /// (dp4-miss) How the transitions' commits landed (`Screen::take_stack_stats`); call once per loop turn.
    pub fn stack(&mut self, s: StackStats) {
        self.stack.missed += s.missed;
        self.stack.first_miss = self.stack.first_miss.or(s.first_miss);
        self.stack.lag_max_us = self.stack.lag_max_us.max(s.lag_max_us);
    }

    /// Time this frame waited for the display (NeoDisplay's vsync pacing).
    pub fn wait(&mut self, us: u32) {
        if us > 0 {
            self.wait.add(us);
        }
    }

    /// (GX8) The last frame's GPU time (µs; 0: the CPU did all its copies). Call once per frame, after it.
    pub fn gpu(&mut self, us: u32) {
        let cpu = core::mem::take(&mut self.last_cpu);
        if us > 0 {
            self.gpu_frames += 1;
            self.gpu.add(us);
            self.gpu_cpu.add(cpu.saturating_sub(us));
        }
    }

    /// Count frames whose render scrolled a list by shifting it (smooth-ui S2d).
    pub fn shifts(&mut self, n: u32) {
        self.shifts += n;
    }

    /// Log a window that activity stopped in the middle of (call on every wake-up).
    pub fn idle(&mut self) {
        let now = time::millis();
        if self.frames + self.layers > 0 && now.saturating_sub(self.started_ms) >= WINDOW_MS {
            self.flush(now);
        }
    }

    fn flush(&mut self, now: u64) {
        let n = u64::from(self.frames.max(1));
        // two lines: the debug buffer takes ~256 bytes a line, and the tail of a longer one is lost
        dprintln!(
            "neoui: perf {} frames/{} ms: render avg {} max {} us, copy avg {} max {} us, app avg {} max {} us, {} px, \
             {} layer frames avg {} max {} us ({} on planes), {} shifted, display wait {} max {} us",
            self.frames,
            now - self.started_ms,
            self.render.sum_us / n,
            self.render.max_us,
            self.copy.sum_us / n,
            self.copy.max_us,
            self.app.sum_us / n,
            self.app.max_us,
            self.px,
            self.layers,
            self.layer.sum_us / u64::from(self.layers.max(1)),
            self.layer.max_us,
            self.planes,
            self.shifts,
            self.wait.sum_us,
            self.wait.max_us
        );
        if self.planes > 0 || self.stack.missed > 0 {
            let p = u64::from(self.planes.max(1));
            dprintln!(
                "neoui: planes {}: build+commit avg {} max {} us, vsync wait avg {} max {} us, report to commit max {} \
                 us, {} missed{}",
                self.planes,
                self.plane_cpu.sum_us / p,
                self.plane_cpu.max_us,
                self.plane_wait.sum_us / p,
                self.plane_wait.max_us,
                self.stack.lag_max_us,
                self.stack.missed,
                self.stack
                    .first_miss
                    .map(|(i, k, lag, cleaned)| alloc::format!(
                        " (first: frame {} of its transition, {} vsync late, issued {} us after the report{})",
                        i,
                        k,
                        lag,
                        if cleaned { ", cleaned" } else { "" }
                    ))
                    .unwrap_or_default(),
            );
        }
        // its own line: the one above is cut at the debug port's 256 bytes
        if self.gpu_frames > 0 {
            let g = u64::from(self.gpu_frames);
            dprintln!(
                "neoui: perf gpu {} frames: gpu avg {} max {} us, cpu avg {} max {} us (render+copy+app less the gpu wait)",
                self.gpu_frames,
                self.gpu.sum_us / g,
                self.gpu.max_us,
                self.gpu_cpu.sum_us / g,
                self.gpu_cpu.max_us
            );
        }
        let hz = self.hz;
        *self = Self {
            hz,
            started_ms: 0,
            frames: 0,
            render: Stat::default(),
            copy: Stat::default(),
            app: Stat::default(),
            px: 0,
            layers: 0,
            layer: Stat::default(),
            shifts: 0,
            planes: 0,
            wait: Stat::default(),
            plane_cpu: Stat::default(),
            plane_wait: Stat::default(),
            stack: StackStats::default(),
            gpu_frames: 0,
            gpu: Stat::default(),
            gpu_cpu: Stat::default(),
            last_cpu: 0,
        };
    }
}
