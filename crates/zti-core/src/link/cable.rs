//! Two calculators connected by a link cable.

use super::{Remote, Wire};
use crate::{Calc, StopReason, MASTER_HZ};

/// Default propagation delay: much shorter than any link timing, long enough that the two
/// machines can be run in reasonably large slices.
pub const DEFAULT_DELAY: u64 = MASTER_HZ / 100_000; // 10 us

/// Runs two calculators in step. Line changes reach the other end after a fixed delay, so the
/// outcome does not depend on which machine is emulated first.
#[derive(Clone, Debug)]
pub struct Cable {
    delay: u64,
    /// The machines' clocks when they were connected.
    epoch: [u64; 2],
}

impl Cable {
    pub fn connect(a: &mut Calc, b: &mut Calc) -> Self {
        Self::with_delay(a, b, DEFAULT_DELAY)
    }

    /// Connect with a propagation delay in master-clock ticks.
    pub fn with_delay(a: &mut Calc, b: &mut Calc, delay: u64) -> Self {
        a.hw.link.plug(Remote::Wire(Wire::default()));
        b.hw.link.plug(Remote::Wire(Wire::default()));
        Self { delay: delay.max(1), epoch: [a.hw.time, b.hw.time] }
    }

    /// Run both for `ticks`. Stops early, reporting which machine, at a breakpoint or watchpoint.
    pub fn run_ticks(&self, a: &mut Calc, b: &mut Calc, ticks: u64) -> Option<(usize, StopReason)> {
        let mut now = (a.hw.time - self.epoch[0]).min(b.hw.time - self.epoch[1]);
        let end = now + ticks;
        while now < end {
            now = (now + self.delay).min(end);
            let ra = run_to(a, self.epoch[0] + now);
            let rb = run_to(b, self.epoch[1] + now);
            self.exchange(a, b);
            if let Some(r) = ra {
                return Some((0, r));
            }
            if let Some(r) = rb {
                return Some((1, r));
            }
        }
        None
    }

    pub fn run_ms(&self, a: &mut Calc, b: &mut Calc, ms: u64) -> Option<(usize, StopReason)> {
        self.run_ticks(a, b, MASTER_HZ / 1000 * ms)
    }

    fn exchange(&self, a: &mut Calc, b: &mut Calc) {
        for (t, v) in a.hw.link.take_outgoing() {
            b.hw.link.schedule(t.saturating_sub(self.epoch[0]) + self.epoch[1] + self.delay, v);
        }
        for (t, v) in b.hw.link.take_outgoing() {
            a.hw.link.schedule(t.saturating_sub(self.epoch[1]) + self.epoch[0] + self.delay, v);
        }
        a.sync_link();
        b.sync_link();
    }

    pub fn disconnect(self, a: &mut Calc, b: &mut Calc) {
        a.hw.link.unplug();
        b.hw.link.unplug();
    }
}

fn run_to(c: &mut Calc, t: u64) -> Option<StopReason> {
    if c.hw.time >= t {
        return None;
    }
    match c.run_ticks(t - c.hw.time) {
        StopReason::Completed => None,
        r => Some(r),
    }
}
