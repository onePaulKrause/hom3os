//! ARM generic timer — no IRQ needed for the cooperative loop: poll CNTPCT.
//! Overflow-safe ms conversion: (pct/frq)*1000 + (pct%frq)*1000/frq.
//! Bounded delays and deadlines for the display's bring-up.

#[inline]
pub fn cntfrq() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) v) };
    v
}

#[inline]
pub fn cntpct() -> u64 {
    let v: u64;
    unsafe {
        if crate::board::VM {
            // the counter meant for guests: the other may cost a trip to the
            // hypervisor, and here the two show the same
            core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) v)
        } else {
            core::arch::asm!("isb", "mrs {}, cntpct_el0", out(reg) v)
        }
    };
    v
}

/// The counter, without waiting for what comes before it.
#[inline]
pub fn raw() -> u64 {
    let v: u64;
    unsafe {
        if crate::board::VM {
            core::arch::asm!("mrs {}, cntvct_el0", out(reg) v)
        } else {
            core::arch::asm!("mrs {}, cntpct_el0", out(reg) v)
        }
    };
    v
}

/// Timer ticks for `us` microseconds (cntfrq is 24 MHz on RK3588).
#[inline]
fn us_to_ticks(us: u64) -> u64 {
    let f = cntfrq().max(1);
    (us / 1_000_000) * f + (us % 1_000_000) * f / 1_000_000
}

/// Microseconds elapsed since a cntpct() sample.
pub fn us_since(t0: u64) -> u64 {
    let f = cntfrq().max(1);
    let d = cntpct().wrapping_sub(t0);
    (d / f) * 1_000_000 + (d % f) * 1_000_000 / f
}

pub struct Deadline {
    end: u64,
}

impl Deadline {
    pub fn after_us(us: u64) -> Self {
        Self { end: cntpct().wrapping_add(us_to_ticks(us)) }
    }
    pub fn expired(&self) -> bool {
        (cntpct().wrapping_sub(self.end) as i64) >= 0
    }
}

pub fn delay_us(us: u64) {
    let d = Deadline::after_us(us);
    while !d.expired() {
        core::hint::spin_loop();
    }
}

pub fn delay_ms(ms: u64) {
    delay_us(ms * 1000);
}

/// Milliseconds on the system counter (monotonic, not zeroed at boot).
/// Milliseconds between two counter values (the counter runs from the chip's
/// reset, so `ms_between(0, t)` is t's time since power-on).
pub fn ms_between(a: u64, b: u64) -> u64 {
    let f = cntfrq().max(1);
    let d = b.wrapping_sub(a);
    (d / f) * 1000 + (d % f) * 1000 / f
}

pub fn uptime_ms_raw() -> u64 {
    let f = cntfrq().max(1);
    let p = cntpct();
    (p / f) * 1000 + (p % f) * 1000 / f
}

pub struct Clock {
    frq: u64,
    t0: u64,
}

impl Clock {
    pub fn start() -> Self {
        Self { frq: cntfrq().max(1), t0: cntpct() }
    }
    pub fn uptime_ms(&self) -> u64 {
        let d = cntpct().wrapping_sub(self.t0);
        (d / self.frq) * 1000 + (d % self.frq) * 1000 / self.frq
    }
}
