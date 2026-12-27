//! The other cores. At boot (start_secondaries) every core in the device tree
//! is powered on with PSCI CPU_ON, mirrors core 0's exception level and MMU
//! (same tables, same MAIR/TCR, caches on), installs the kernel's exception
//! vectors, sets up its own GIC redistributor and tick timer, becomes its own
//! idle thread, reports online, and waits until core 0 switches multi-core on;
//! from then on it runs any thread its affinity allows (sched.rs). A core that
//! faults before that stores ESR/ELR in its mailbox and parks; core 0 leaves
//! it out. `hom3os.smp=off` keeps everything on core 0.
//!
//! The console `cores` check (start each core once, report, power it off)
//! works only while multi-core is off.

use crate::fdt::Fdt;
use crate::{gic, mmu, time};

/// Per-core stacks (64 KiB each) and benchmark scratch (256 KiB each; index 8
/// is core 0's). proc.rs memory map: 0xAD40_0000..0xADA4_0000.
const STACKS: u64 = 0xAD40_0000;
const SCRATCH: u64 = 0xAD80_0000;
const SCRATCH_SIZE: u64 = 0x4_0000;
const NCPU: usize = 8;

/// Read by `_sec_entry` with the MMU off (cleaned to memory before CPU_ON).
#[repr(C)]
pub struct SecParams {
    ttbr: u64,    // 0
    tcr_el2: u64, // 8
    tcr_el1: u64, // 16
    mair: u64,    // 24
    stacks: u64,  // 32
    slots: u64,   // 40
    scratch: u64, // 48
    use_hvc: u64, // 56
    cptr: u64,    // 64: core 0's CPTR_EL2 (FP/SIMD not trapped)
    cpacr: u64,   // 72: core 0's CPACR_EL1
}

#[no_mangle]
pub static mut SEC_PARAMS: SecParams = SecParams { ttbr: 0, tcr_el2: 0, tcr_el1: 0, mair: 0, stacks: 0, slots: 0, scratch: 0, use_hvc: 0, cptr: 0, cpacr: 0 };

/// One mailbox per core, a cache line each: state, MPIDR, MIDR, EL, start
/// tick, benchmark ticks, ESR, ELR. State: 0 none, 2 done, 0xFA17 fault.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Slot([u64; 8]);
static mut SLOTS: [Slot; NCPU] = [Slot([0; 8]); NCPU];

const ST_DONE: u64 = 2;
const ST_ONLINE: u64 = 3;
const ST_FAULT: u64 = 0xFA17;

/// Set by core 0 before CPU_ON: the started cores join the scheduler
/// (otherwise they run the `cores` check and power off).
static SCHED_MODE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

core::arch::global_asm!(
    r#"
    .section .text
    .balign 4
    .globl _sec_entry
_sec_entry:
    msr     daifset, #0xf
    mov     x19, x0                 // core index (PSCI context id)
    ldr     x20, =SEC_PARAMS
    ldr     x2, [x20, #32]          // stacks
    add     x4, x19, #1
    lsl     x4, x4, #16             // (index + 1) * 64 KiB
    add     x2, x2, x4
    mov     sp, x2
    ldr     x3, [x20, #40]          // mailboxes
    lsl     x5, x19, #6
    add     x21, x3, x5             // this core's mailbox
    ldr     x1, [x20, #0]           // ttbr
    ldr     x8, [x20, #24]          // mair
    mrs     x6, CurrentEL
    lsr     x6, x6, #2
    and     x6, x6, #3
    cmp     x6, #2
    b.ne    1f
    msr     tpidr_el2, x21
    ldr     x9, [x20, #64]          // FP/SIMD as core 0 has it
    msr     cptr_el2, x9
    isb
    adr     x7, _sec_vectors_el2
    msr     vbar_el2, x7
    ldr     x9, [x20, #8]           // tcr_el2
    dsb     ish
    msr     mair_el2, x8
    msr     tcr_el2, x9
    msr     ttbr0_el2, x1
    isb
    tlbi    alle2
    dsb     ish
    ic      iallu
    dsb     ish
    isb
    mrs     x8, sctlr_el2
    mov     x9, #0x1005             // M, C, I
    orr     x8, x8, x9
    msr     sctlr_el2, x8
    isb
    b       2f
1:
    msr     tpidr_el1, x21
    ldr     x9, [x20, #72]          // FP/SIMD as core 0 has it
    msr     cpacr_el1, x9
    isb
    adr     x7, _sec_vectors_el1
    msr     vbar_el1, x7
    ldr     x9, [x20, #16]          // tcr_el1
    dsb     ish
    msr     mair_el1, x8
    msr     tcr_el1, x9
    msr     ttbr0_el1, x1
    isb
    tlbi    vmalle1
    dsb     ish
    ic      iallu
    dsb     ish
    isb
    mrs     x8, sctlr_el1
    mov     x9, #0x1005
    orr     x8, x8, x9
    msr     sctlr_el1, x8
    isb
2:
    mov     x0, x19
    mov     x1, x21
    bl      sec_main
3:
    wfe
    b       3b
    .ltorg

    .balign 2048
_sec_vectors_el2:
    .rept 16
    b       _sec_fault_el2
    .balign 128
    .endr
_sec_fault_el2:
    mrs     x1, tpidr_el2
    mrs     x2, esr_el2
    mrs     x3, elr_el2
    b       4f

    .balign 2048
_sec_vectors_el1:
    .rept 16
    b       _sec_fault_el1
    .balign 128
    .endr
_sec_fault_el1:
    mrs     x1, tpidr_el1
    mrs     x2, esr_el1
    mrs     x3, elr_el1
4:
    str     x2, [x1, #48]
    str     x3, [x1, #56]
    dsb     sy
    mov     x4, #0xFA17
    str     x4, [x1, #0]
    dsb     sy
    sev
5:
    wfe
    b       5b
"#
);

extern "C" {
    fn _sec_entry();
}

fn rd_slot(i: usize, k: usize) -> u64 {
    unsafe { core::ptr::read_volatile((core::ptr::addr_of!(SLOTS) as *const u64).add(i * 8 + k)) }
}

fn wr_slot(i: usize, k: usize, v: u64) {
    unsafe { core::ptr::write_volatile((core::ptr::addr_of_mut!(SLOTS) as *mut u64).add(i * 8 + k), v) }
}

/// Clean the data cache lines of [p, p+len) to memory (for a reader with caches off).
pub fn dcache_clean(p: u64, len: u64) {
    dcache(p, len, true);
}

/// Clean the data cache lines of [p, p+len) to memory and drop them: before a
/// device's DMA reads or writes that memory, and after it wrote it.
pub fn dcache_flush(p: u64, len: u64) {
    dcache(p, len, true);
}

/// Clean (and with `inval`, invalidate) the data cache lines of [p, p+len).
fn dcache(p: u64, len: u64, inval: bool) {
    let mut a = p & !63;
    while a < p + len {
        unsafe {
            if inval {
                core::arch::asm!("dc civac, {}", in(reg) a);
            } else {
                core::arch::asm!("dc cvac, {}", in(reg) a);
            }
        }
        a += 64;
    }
    unsafe { core::arch::asm!("dsb sy") };
}

fn psci(fid: u64, a1: u64, a2: u64, a3: u64, use_hvc: bool) -> i64 {
    let r: u64;
    unsafe {
        if use_hvc {
            core::arch::asm!("hvc #0", inout("x0") fid => r, in("x1") a1, in("x2") a2, in("x3") a3, clobber_abi("C"));
        } else {
            core::arch::asm!("smc #0", inout("x0") fid => r, in("x1") a1, in("x2") a2, in("x3") a3, clobber_abi("C"));
        }
    }
    r as i64
}

const PSCI_CPU_OFF: u64 = 0x8400_0002;

// --- parking every other core (before handing the machine to Linux)
static PARK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PARKED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// one bit for each core that turned itself off (which did not, when one does not)
static PARKED_MASK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Parking was asked for: a secondary core's idle loop turns the core off.
pub fn parking() -> bool {
    PARK.load(core::sync::atomic::Ordering::SeqCst) != 0
}

/// From a secondary core's idle loop once parking was asked: count this core
/// and turn it off (PSCI CPU_OFF); if the firmware refuses, wait forever.
pub fn park_self() -> ! {
    let use_hvc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*core::ptr::addr_of!(SEC_PARAMS)).use_hvc)) != 0 };
    unsafe { core::arch::asm!("msr daifset, #0xf") };
    PARKED_MASK.fetch_or(1u64 << (crate::cpu::id() % NCPU), core::sync::atomic::Ordering::SeqCst);
    PARKED.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    let _ = psci(PSCI_CPU_OFF, 0, 0, 0, use_hvc);
    loop {
        unsafe { core::arch::asm!("wfe") };
    }
}

/// Ask every other core to turn itself off and wait for `expected` of them,
/// up to `ms`. Returns how many went off.
pub fn park_others(expected: usize, ms: u64) -> usize {
    PARK.store(1, core::sync::atomic::Ordering::SeqCst);
    let t0 = time::uptime_ms_raw();
    loop {
        for c in 1..NCPU {
            gic::sgi_to(c, gic::INTID_SGI_RESCHED);
        }
        let n = PARKED.load(core::sync::atomic::Ordering::SeqCst) as usize;
        if n >= expected || time::uptime_ms_raw().saturating_sub(t0) >= ms {
            return n;
        }
        time::delay_ms(10);
    }
}

/// The cores that turned themselves off, one bit each (after park_others).
pub fn parked_mask() -> u64 {
    PARKED_MASK.load(core::sync::atomic::Ordering::SeqCst)
}
const PSCI_CPU_ON: u64 = 0xC400_0003;

/// A fixed workload: integer mixing, then strided passes over 256 KiB (fits
/// an A76's 512 KiB L2, not an A55's 128 KiB). Returns timer ticks.
#[inline(never)]
fn bench(scratch: u64) -> u64 {
    let buf = scratch as *mut u64;
    let t0 = time::cntpct();
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut i = 0u64;
    while i < 2_000_000 {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407 ^ i);
        x ^= x >> 29;
        i += 1;
    }
    let mut r = 0usize;
    while r < 8 {
        let mut j = (r * 7) & 32767;
        let mut k = 0;
        while k < 32768 {
            unsafe {
                let p = buf.add(j);
                let v = core::ptr::read_volatile(p).wrapping_add(x);
                core::ptr::write_volatile(p, v);
                x = x.rotate_left(7) ^ v;
            }
            j = (j + 97) & 32767;
            k += 1;
        }
        r += 1;
    }
    core::hint::black_box(x);
    time::cntpct() - t0
}

/// Runs on each started core, MMU and caches on, interrupts masked.
#[no_mangle]
pub extern "C" fn sec_main(idx: u64, slot: *mut u64) -> ! {
    if SCHED_MODE.load(core::sync::atomic::Ordering::Acquire) {
        sec_sched(slot);
    }
    let (mpidr, midr, el): (u64, u64, u64);
    unsafe {
        core::arch::asm!("mrs {}, mpidr_el1", out(reg) mpidr);
        core::arch::asm!("mrs {}, midr_el1", out(reg) midr);
        core::arch::asm!("mrs {}, CurrentEL", out(reg) el);
    }
    let t = time::cntpct();
    let (scratch, use_hvc) = unsafe {
        let p = core::ptr::addr_of!(SEC_PARAMS);
        (core::ptr::read_volatile(core::ptr::addr_of!((*p).scratch)), core::ptr::read_volatile(core::ptr::addr_of!((*p).use_hvc)) != 0)
    };
    unsafe {
        core::ptr::write_volatile(slot.add(1), mpidr);
        core::ptr::write_volatile(slot.add(2), midr);
        core::ptr::write_volatile(slot.add(3), (el >> 2) & 3);
        core::ptr::write_volatile(slot.add(4), t);
    }
    let b = bench(scratch + idx * SCRATCH_SIZE);
    unsafe {
        core::ptr::write_volatile(slot.add(5), b);
        core::arch::asm!("dsb sy");
        core::ptr::write_volatile(slot, ST_DONE);
        core::arch::asm!("dsb sy", "sev");
    }
    // power this core down again; if the firmware refuses, park
    let _ = psci(PSCI_CPU_OFF, 0, 0, 0, use_hvc);
    loop {
        unsafe { core::arch::asm!("wfe") };
    }
}

fn mpidr_self() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, mpidr_el1", out(reg) v) };
    v & 0xFF_00FF_FFFF
}

fn core_name(midr: u64) -> &'static str {
    match (midr >> 4) & 0xFFF {
        0xD05 => "Cortex-A55",
        0xD0B => "Cortex-A76",
        _ => "unknown core",
    }
}

fn psci_err(r: i64) -> &'static str {
    match r {
        -1 => "not supported",
        -2 => "invalid parameters",
        -3 => "denied",
        -4 => "already on (still powering off from a previous run? try again)",
        -5 => "on pending",
        -6 => "internal failure",
        -9 => "invalid address",
        _ => "error",
    }
}

/// Console `cores`: start every other core once and report.
pub fn cores_test(fdt: &Fdt, use_hvc: bool, el: u64) {
    use crate::{put_dec, put_hex, puts};
    if crate::cpu::smp() {
        puts("cores: every core is running threads; this check runs with hom3os.smp=off\n");
        return;
    }
    SCHED_MODE.store(false, core::sync::atomic::Ordering::Release);
    let mut cpus = [(0u64, false); NCPU];
    let n = fdt.cpus(&mut cpus);
    if n == 0 {
        puts("cores: no CPUs in the device tree\n");
        return;
    }
    let me = mpidr_self();
    // parameters the started cores read before their MMU is on
    unsafe {
        let p = core::ptr::addr_of_mut!(SEC_PARAMS);
        core::ptr::write_volatile(p, SecParams {
            ttbr: mmu::ttbr(),
            tcr_el2: mmu::TCR_EL2,
            tcr_el1: mmu::TCR_EL1,
            mair: mmu::MAIR,
            stacks: STACKS,
            slots: core::ptr::addr_of!(SLOTS) as u64,
            scratch: SCRATCH,
            use_hvc: use_hvc as u64,
            cptr: fp_traps().0,
            cpacr: fp_traps().1,
        });
    }
    for i in 0..NCPU {
        for k in 0..8 {
            wr_slot(i, k, 0);
        }
    }
    dcache(core::ptr::addr_of!(SEC_PARAMS) as u64, core::mem::size_of::<SecParams>() as u64, false);
    dcache(core::ptr::addr_of!(SLOTS) as u64, (NCPU * 64) as u64, false);

    let f = time::cntfrq().max(1);
    let b0 = gic::critical(|| bench(SCRATCH + NCPU as u64 * SCRATCH_SIZE));
    puts("cores: this is MPIDR ");
    put_hex(me);
    puts(" at EL");
    put_dec(el as u32);
    puts("; benchmark here: ");
    put_dec((b0 * 1_000_000 / f) as u32);
    puts(" us (clock speeds as the firmware left them: no frequency scaling yet)\n");

    let entry = if crate::board::VM { crate::virt::core_entry() } else { _sec_entry as *const () as usize as u64 };
    let (mut started, mut others) = (0u32, 0u32);
    for i in 0..n {
        let (mpidr, a76) = cpus[i];
        if mpidr & 0xFF_FFFF == me & 0xFF_FFFF {
            continue;
        }
        others += 1;
        puts("  core ");
        put_dec(i as u32);
        puts(" (MPIDR ");
        put_hex(mpidr);
        puts(if a76 { ", A76 in the device tree): " } else { ", A55 in the device tree): " });
        let t_on = time::cntpct();
        let r = psci(PSCI_CPU_ON, mpidr, entry, i as u64, use_hvc);
        if r != 0 {
            puts("CPU_ON refused: ");
            puts(psci_err(r));
            puts("\n");
            continue;
        }
        let deadline = t_on + f / 2; // 500 ms
        let mut st = 0;
        while time::cntpct() < deadline {
            dcache(core::ptr::addr_of!(SLOTS) as u64 + (i * 64) as u64, 64, true);
            st = rd_slot(i, 0);
            if st == ST_DONE || st == ST_FAULT {
                break;
            }
        }
        match st {
            ST_DONE => {
                started += 1;
                let up_us = (rd_slot(i, 4).saturating_sub(t_on)) * 1_000_000 / f;
                let b = rd_slot(i, 5).max(1);
                let midr = rd_slot(i, 2);
                puts(core_name(midr));
                puts(" r");
                put_dec(((midr >> 20) & 0xF) as u32);
                puts("p");
                put_dec((midr & 0xF) as u32);
                puts(", EL");
                put_dec(rd_slot(i, 3) as u32);
                puts(", up in ");
                put_dec(up_us as u32);
                puts(" us, benchmark ");
                put_dec((b * 1_000_000 / f) as u32);
                puts(" us = ");
                let x100 = b0 * 100 / b;
                put_dec((x100 / 100) as u32);
                puts(".");
                if x100 % 100 < 10 {
                    puts("0");
                }
                put_dec((x100 % 100) as u32);
                puts("x this core; powered off again\n");
            }
            ST_FAULT => {
                puts("FAULT, ESR ");
                put_hex(rd_slot(i, 6));
                puts(" at ");
                put_hex(rd_slot(i, 7));
                puts(" (the core stays parked until power-off)\n");
            }
            _ => puts("no answer within 500 ms (the core may be stuck; a restart clears it)\n"),
        }
    }
    puts("cores: ");
    put_dec(started);
    puts(" of ");
    put_dec(others);
    puts(" other cores started, reported and powered off; threads still run on this core only\n");
}

fn current_el() -> u64 {
    let el: u64;
    unsafe { core::arch::asm!("mrs {}, CurrentEL", out(reg) el) };
    (el >> 2) & 3
}

/// A secondary core joining the scheduler (interrupts masked throughout
/// until multi-core is on).
fn sec_sched(slot: *mut u64) -> ! {
    let el = current_el();
    crate::exc::install(el);
    let gic_ok = crate::gic::init_secondary(el);
    let c = crate::cpu::id();
    let ok = gic_ok && crate::sched::secondary_enter(c);
    if ok {
        crate::gic::timer_arm_one(crate::gic::working_timer());
    }
    unsafe {
        let mpidr: u64;
        let midr: u64;
        core::arch::asm!("mrs {}, mpidr_el1", out(reg) mpidr);
        core::arch::asm!("mrs {}, midr_el1", out(reg) midr);
        core::ptr::write_volatile(slot.add(1), mpidr);
        core::ptr::write_volatile(slot.add(2), midr);
        core::ptr::write_volatile(slot.add(3), el);
        core::ptr::write_volatile(slot.add(4), time::cntpct());
        core::arch::asm!("dsb sy");
        core::ptr::write_volatile(slot, if ok { ST_ONLINE } else { ST_FAULT });
        core::arch::asm!("dsb sy", "sev");
    }
    if !ok {
        loop {
            unsafe { core::arch::asm!("wfe") };
        }
    }
    // wait for core 0 to switch multi-core on, then idle: from here on the
    // timer and reschedule interrupts put threads on this core
    while !crate::cpu::smp() {
        unsafe { core::arch::asm!("wfe") };
    }
    crate::gic::irq_enable();
    loop {
        // the machine is being handed to Linux (linux.rs, park_others): this core
        // turns itself off. This loop is this core's idle thread, so every
        // reschedule interrupt park_others sends brings the core back here.
        if parking() {
            park_self();
        }
        unsafe { core::arch::asm!("wfi") };
    }
}

/// Boot, core 0, threads running: start every other core into the scheduler
/// and switch multi-core on. Returns (online mask, A76 count, A55 count).
pub fn start_secondaries(fdt: &Fdt, use_hvc: bool) -> (u64, u32, u32) {
    let mut cpus = [(0u64, false); NCPU];
    let n = fdt.cpus(&mut cpus);
    let me = mpidr_self();
    unsafe {
        let p = core::ptr::addr_of_mut!(SEC_PARAMS);
        core::ptr::write_volatile(p, SecParams {
            ttbr: mmu::ttbr(),
            tcr_el2: mmu::TCR_EL2,
            tcr_el1: mmu::TCR_EL1,
            mair: mmu::MAIR,
            stacks: STACKS,
            slots: core::ptr::addr_of!(SLOTS) as u64,
            scratch: SCRATCH,
            use_hvc: use_hvc as u64,
            cptr: fp_traps().0,
            cpacr: fp_traps().1,
        });
    }
    for i in 0..NCPU {
        for k in 0..8 {
            wr_slot(i, k, 0);
        }
    }
    SCHED_MODE.store(true, core::sync::atomic::Ordering::Release);
    dcache(core::ptr::addr_of!(SEC_PARAMS) as u64, core::mem::size_of::<SecParams>() as u64, false);
    dcache(core::ptr::addr_of!(SLOTS) as u64, (NCPU * 64) as u64, false);
    let entry = if crate::board::VM { crate::virt::core_entry() } else { _sec_entry as *const () as usize as u64 };
    let f = time::cntfrq().max(1);
    let (mut mask, mut big, mut little) = (1u64, 0u32, 1u32);
    for i in 0..n {
        let (mpidr, a76) = cpus[i];
        if mpidr & 0xFF_FFFF == me & 0xFF_FFFF {
            continue;
        }
        let c = ((mpidr >> crate::board::CORE_SHIFT) & 0x7) as usize;
        if crate::sched::reserve_idle(c).is_none() {
            continue;
        }
        if psci(PSCI_CPU_ON, mpidr, entry, c as u64, use_hvc) != 0 {
            crate::sched::release_idle(c);
            continue;
        }
        let deadline = time::cntpct() + if crate::board::VM { 2 * f } else { f / 10 }; // 100 ms; a busy computer may take longer
        let mut st = 0;
        while time::cntpct() < deadline {
            dcache(core::ptr::addr_of!(SLOTS) as u64 + (c * 64) as u64, 64, true);
            st = rd_slot(c, 0);
            if st == ST_ONLINE || st == ST_FAULT {
                break;
            }
        }
        if st == ST_ONLINE {
            mask |= 1 << c;
            if a76 {
                big += 1;
            } else {
                little += 1;
            }
        } else {
            crate::sched::release_idle(c);
        }
    }
    crate::cpu::set_online(mask);
    if mask != 1 {
        crate::cpu::enable_smp();
    }
    (mask, big, little)
}

/// Core 0's FP/SIMD trap registers (CPTR_EL2 only readable at EL2).
fn fp_traps() -> (u64, u64) {
    let el = current_el();
    let mut cptr = 0u64;
    let cpacr: u64;
    unsafe {
        if el == 2 {
            core::arch::asm!("mrs {}, cptr_el2", out(reg) cptr);
        }
        core::arch::asm!("mrs {}, cpacr_el1", out(reg) cpacr);
    }
    (cptr, cpacr)
}
