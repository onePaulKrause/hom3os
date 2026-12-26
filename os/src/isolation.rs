//! Process isolation, phase 1 of 3: the road to EL0, opened and proven.
//!
//! Programs run at EL2 today, the kernel's own privilege, in one identity-
//! mapped table: nothing stops one from reading or writing another, or the
//! kernel. Isolation means programs at EL0 behind their own translation
//! tables. This phase is the part that can be proven on the board with nothing
//! else changed:
//!
//! - the lower-EL exception vectors are real (exc.rs): an exception taken
//!   at EL0 saves its frame on this EL's stack and comes here;
//! - HCR_EL2.TGE is set, so every exception from EL0 is routed to HOM3OS
//!   (there is no EL1 operating system under it);
//! - at boot a probe runs at EL0 on its own small stack, with interrupts
//!   masked, makes one system call, and is returned into the launcher's own
//!   frame: the boot log says it came back and with which syndrome.
//!
//! Until phase 2 (VHE and per-program tables), nothing runs at EL0 but this
//! probe: an EL0 exception with no probe active is treated as fatal.

use crate::exc::Frame;
use crate::{put_hex, puts};

const PROBE_MAGIC: u64 = 0xE0E0;
const HCR_TGE: u64 = 1 << 27;
/// EL1 (and so EL0) run AArch64. Firmware leaves this clear on the board, and
/// without it an exception return to EL0 in AArch64 state is illegal (EC
/// 0x0E at the current EL).
const HCR_RW: u64 = 1 << 31;
/// kind 3: an exception taken at EL2 while the probe was live (the eret
/// itself was refused, or the probe never reached EL0)
const KIND_AT_EL2: u64 = 3;

core::arch::global_asm!(
    r#"
    .globl isolation_probe_launch
    .globl isolation_probe_code
    .balign 16
    // isolation_probe_launch(x0 = the resume frame, x1 = probe pc, x2 = EL0 stack top)
    // The resume frame gets our callee-saved registers, our return address,
    // our stack pointer (in its x9 slot) and a resume target at EL2h with
    // everything masked, so the handler's return into that frame is a plain
    // return from this function. Then EL0, interrupts masked, on x2.
isolation_probe_launch:
    stp x19, x20, [x0, #152]
    stp x21, x22, [x0, #168]
    stp x23, x24, [x0, #184]
    stp x25, x26, [x0, #200]
    stp x27, x28, [x0, #216]
    str x29, [x0, #232]
    str x30, [x0, #240]
    // the callee-saved SIMD registers and the FP control/status too: the
    // resume restores all of them from this frame
    stp q8, q9, [x0, #400]
    stp q10, q11, [x0, #432]
    stp q12, q13, [x0, #464]
    stp q14, q15, [x0, #496]
    mrs x3, fpcr
    str x3, [x0, #784]
    mrs x3, fpsr
    str x3, [x0, #792]
    mov x3, sp
    str x3, [x0, #72]
    adr x3, isolation_probe_back
    str x3, [x0, #248]
    mov x3, #0x3c9
    str x3, [x0, #256]
    msr elr_el2, x1
    msr sp_el0, x2
    mov x3, #0x3c0
    msr spsr_el2, x3
    isb
    eret
isolation_probe_back:
    mov sp, x9
    ret
    .balign 16
isolation_probe_code:
    movz x8, #0xe0e0
    svc #0
    b .
"#
);

extern "C" {
    fn isolation_probe_launch(frame: *mut Frame, pc: u64, sp: u64);
    static isolation_probe_code: u8;
}

#[repr(C, align(16))]
struct ProbeStack([u8; 4096]);
static mut PROBE_STACK: ProbeStack = ProbeStack([0; 4096]);
static mut RESUME: *mut Frame = core::ptr::null_mut();
static mut RESULT: [u64; 4] = [0; 4]; // kind, ESR, FAR, x8

/// Every exception taken at EL0 (exc.rs lower-EL stubs): with a probe
/// running, record what came in and resume the launcher; otherwise fatal.
#[no_mangle]
pub extern "C" fn exc_lower_rust(kind: u64, esr: u64, far: u64, frame: *mut Frame) -> *mut Frame {
    // the guest's thread (hv.rs): its exits are the hypervisor's
    if crate::hv::guest_here() {
        return crate::hv::exit(kind, esr, far, frame);
    }
    let resume = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(RESUME)) };
    if resume.is_null() {
        puts("\n!! exception from EL0 with nothing running there");
        let elr = unsafe { (*frame).elr };
        crate::exc::exc_fatal_rust(esr, elr, far);
    }
    let x8 = unsafe { (*frame).x[8] };
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RESULT), [kind, esr, far, x8]);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RESUME), core::ptr::null_mut());
    }
    resume
}

/// From the current-EL sync handler: with the probe live, the exception is
/// the probe's result; the launcher is resumed and the boot goes on.
pub fn catch_at_el2(esr: u64, far: u64, frame: *mut Frame) -> Option<*mut Frame> {
    let resume = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(RESUME)) };
    if resume.is_null() {
        return None;
    }
    let elr = unsafe { (*frame).elr };
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RESULT), [KIND_AT_EL2, esr, far, elr]);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RESUME), core::ptr::null_mut());
    }
    Some(resume)
}

fn current_el() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, CurrentEL", out(reg) v) };
    (v >> 2) & 3
}

/// At boot, after the vectors: TGE on, then the probe.
pub fn init(off: bool) {
    if off {
        puts("    isolation: off (hom3os.isolation=off)\n");
        return;
    }
    if current_el() != 2 {
        puts("    isolation: needs EL2: no EL0 probe\n");
        return;
    }
    unsafe {
        let mut hcr: u64;
        core::arch::asm!("mrs {}, hcr_el2", out(reg) hcr);
        hcr |= HCR_TGE | HCR_RW;
        core::arch::asm!("msr hcr_el2, {}", "isb", in(reg) hcr);
    }
    puts("    isolation: HCR_EL2.TGE and RW set (EL0 exceptions come to HOM3OS, EL0 runs AArch64); EL0 probe: ");
    let mut f = Frame { x: [0; 31], elr: 0, spsr: 0, pad: 0, v: [0; 32], fpcr: 0, fpsr: 0 };
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", out(reg) daif);
        core::arch::asm!("msr daifset, #0xf");
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RESULT), [u64::MAX; 4]);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RESUME), &mut f as *mut Frame);
        let sp = core::ptr::addr_of!(PROBE_STACK) as u64 + 4096;
        isolation_probe_launch(&mut f, core::ptr::addr_of!(isolation_probe_code) as u64, sp);
        core::arch::asm!("msr daif, {}", in(reg) daif);
    }
    let r = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(RESULT)) };
    if r[0] == 0 && (r[1] >> 26) == 0x15 && r[3] == PROBE_MAGIC {
        puts("ran, made a system call, came back (ESR ");
        put_hex(r[1]);
        puts(")\n");
    } else if r[0] == KIND_AT_EL2 {
        puts("did not reach EL0: an exception at EL2 instead (EC ");
        put_hex((r[1] >> 26) & 0x3F);
        puts(", ESR ");
        put_hex(r[1]);
        puts(", ELR ");
        put_hex(r[3]);
        puts("); HOM3OS goes on without it\n");
    } else {
        puts("came back unexpectedly: kind ");
        put_hex(r[0]);
        puts(" ESR ");
        put_hex(r[1]);
        puts(" FAR ");
        put_hex(r[2]);
        puts(" x8 ");
        put_hex(r[3]);
        puts("\n");
    }
}
