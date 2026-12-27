//! Exception vectors, exception frames and the fault guard.
//!
//! Every exception saves a full frame (x0..x30, ELR, SPSR) on the interrupted
//! stack and calls Rust with a pointer to it. Rust returns the frame to resume
//! from: the same one (fault skipped, ELR advanced) or another thread's (the
//! scheduler switched). The stub loads SP from that pointer, restores the
//! frame and `eret`s. Two tables (EL1/EL2), installed by CurrentEL.
//!
//! Vector groups: current EL with SP0 / SPx, lower EL aarch64 / aarch32; each
//! group is sync, IRQ, FIQ, SError at 0x80 strides. The lower-EL AArch64
//! entries save the frame on this EL's stack (the one set up before the
//! `eret` to EL0) and hand it to isolation.rs; AArch32 and FIQ entries are
//! fatal: HOM3OS asserts no FIQs and runs no AArch32.
//!
//! Fault guard: while armed (the touch, sound and HDMI stages, `rd`/`wr`,
//! `hdmi`), a data abort or
//! SError is recorded and skipped (a load's destination is zeroed from the
//! ESR syndrome) instead of halting. Unarmed: report and halt.

core::arch::global_asm!(
    r#"
    .macro ventry label
    .balign 0x80
    b \label
    .endm

    .macro save_frame el
    sub sp, sp, #800
    stp x0, x1, [sp, #0]
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    str x30, [sp, #240]
    mrs x10, elr_\el
    mrs x11, spsr_\el
    stp x10, x11, [sp, #248]
    stp q0, q1, [sp, #272]
    stp q2, q3, [sp, #304]
    stp q4, q5, [sp, #336]
    stp q6, q7, [sp, #368]
    stp q8, q9, [sp, #400]
    stp q10, q11, [sp, #432]
    stp q12, q13, [sp, #464]
    stp q14, q15, [sp, #496]
    stp q16, q17, [sp, #528]
    stp q18, q19, [sp, #560]
    stp q20, q21, [sp, #592]
    stp q22, q23, [sp, #624]
    stp q24, q25, [sp, #656]
    stp q26, q27, [sp, #688]
    stp q28, q29, [sp, #720]
    stp q30, q31, [sp, #752]
    mrs x10, fpcr
    mrs x11, fpsr
    str x10, [sp, #784]
    str x11, [sp, #792]
    .endm

    .macro restore_frame el
    ldr x10, [sp, #784]
    ldr x11, [sp, #792]
    msr fpcr, x10
    msr fpsr, x11
    ldp q0, q1, [sp, #272]
    ldp q2, q3, [sp, #304]
    ldp q4, q5, [sp, #336]
    ldp q6, q7, [sp, #368]
    ldp q8, q9, [sp, #400]
    ldp q10, q11, [sp, #432]
    ldp q12, q13, [sp, #464]
    ldp q14, q15, [sp, #496]
    ldp q16, q17, [sp, #528]
    ldp q18, q19, [sp, #560]
    ldp q20, q21, [sp, #592]
    ldp q22, q23, [sp, #624]
    ldp q24, q25, [sp, #656]
    ldp q26, q27, [sp, #688]
    ldp q28, q29, [sp, #720]
    ldp q30, q31, [sp, #752]
    ldp x10, x11, [sp, #248]
    msr elr_\el, x10
    msr spsr_\el, x11
    ldp x0, x1, [sp, #0]
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    ldr x30, [sp, #240]
    add sp, sp, #800
    .endm

    .macro vtable el
    .balign 0x800
vectors_\el:
    ventry exc_sync_\el
    ventry exc_irq_\el
    ventry exc_fatal_\el
    ventry exc_serror_\el
    ventry exc_sync_\el
    ventry exc_irq_\el
    ventry exc_fatal_\el
    ventry exc_serror_\el
    ventry exc_lower_sync_\el
    ventry exc_lower_irq_\el
    ventry exc_fatal_\el
    ventry exc_lower_serror_\el
    ventry exc_fatal_\el
    ventry exc_fatal_\el
    ventry exc_fatal_\el
    ventry exc_fatal_\el
    .endm

    .macro stubs el
exc_sync_\el:
    // Guard pages: before saving anything, check that the frame fits on this
    // stack (its lowest and highest bytes translate for a write). A thread that
    // ran off its stack into a guard page fails this; the frame then goes on
    // this core's fault stack, so the fault is reported instead of recursing.
    // SP_EL0 is the one scratch register (every context runs on SP_ELx).
    msr sp_el0, x0
    mov x0, sp
    sub x0, x0, #800
    .ifc \el, el2
    at s1e2w, x0
    .else
    at s1e1w, x0
    .endif
    isb
    mrs x0, par_el1
    tbnz x0, #0, 8f
    mov x0, sp
    sub x0, x0, #8
    .ifc \el, el2
    at s1e2w, x0
    .else
    at s1e1w, x0
    .endif
    isb
    mrs x0, par_el1
    tbnz x0, #0, 8f
    mrs x0, sp_el0
    b 9f
8:
    // this core's fault stack: FAULT_STACKS + (core + 1) * 16 KiB (core: board::CORE_SHIFT)
    mrs x0, mpidr_el1
    ubfx x0, x0, #{core}, #8
    add x0, x0, #1
    lsl x0, x0, #14
    mov sp, x0
    adrp x0, FAULT_STACKS
    add x0, x0, :lo12:FAULT_STACKS
    add sp, sp, x0
    mrs x0, sp_el0
9:
    save_frame \el
    mrs x0, esr_\el
    mrs x1, far_\el
    mov x2, sp
    bl exc_sync_rust
    mov sp, x0
    bl sched_switch_done
    restore_frame \el
    eret
exc_irq_\el:
    save_frame \el
    mov x0, sp
    bl exc_irq_rust
    mov sp, x0
    bl sched_switch_done
    restore_frame \el
    eret
exc_serror_\el:
    save_frame \el
    mrs x0, esr_\el
    mov x1, sp
    bl exc_serror_rust
    mov sp, x0
    bl sched_switch_done
    restore_frame \el
    eret
exc_fatal_\el:
    mrs x0, esr_\el
    mrs x1, elr_\el
    mrs x2, far_\el
    b exc_fatal_rust
    // From EL0 (isolation.rs): SP is this EL's stack as left before the
    // eret, so the frame goes straight on it; SP_EL0 (the EL0 stack) is left
    // alone. x0 = kind (0 sync, 1 IRQ, 2 SError).
exc_lower_sync_\el:
    save_frame \el
    mov x0, #0
    mrs x1, esr_\el
    mrs x2, far_\el
    mov x3, sp
    bl exc_lower_rust
    mov sp, x0
    bl sched_switch_done
    restore_frame \el
    eret
exc_lower_irq_\el:
    save_frame \el
    mov x0, #1
    mrs x1, esr_\el
    mrs x2, far_\el
    mov x3, sp
    bl exc_lower_rust
    mov sp, x0
    bl sched_switch_done
    restore_frame \el
    eret
exc_lower_serror_\el:
    save_frame \el
    mov x0, #2
    mrs x1, esr_\el
    mrs x2, far_\el
    mov x3, sp
    bl exc_lower_rust
    mov sp, x0
    bl sched_switch_done
    restore_frame \el
    eret
    .endm

    vtable el1
    vtable el2
    stubs el1
    stubs el2

    // hv.rs: into the guest the first time: its frame, then eret to EL1.
    // Its exits come back through the lower-EL entries above.
    .global hv_launch
hv_launch:
    mov sp, x0
    restore_frame el2
    eret
"#,
    core = const crate::board::CORE_SHIFT
);

extern "C" {
    static vectors_el1: u8;
    static vectors_el2: u8;
}

/// Saved register state of an interrupted context: the general registers,
/// ELR/SPSR, and the whole FP/SIMD state (q0-q31, FPCR, FPSR), because
/// threads switch and move between cores and kernel code may use NEON.
/// 800 bytes, 16-aligned.
#[repr(C)]
pub struct Frame {
    pub x: [u64; 31],
    pub elr: u64,
    pub spsr: u64,
    pub pad: u64,
    pub v: [u128; 32],
    pub fpcr: u64,
    pub fpsr: u64,
}
pub const FRAME_BYTES: usize = 800;

/// Install the vector table for the EL we are running at. Call once, early.
pub fn install(current_el: u64) {
    unsafe {
        match current_el {
            1 => {
                let v = &vectors_el1 as *const u8 as u64;
                core::arch::asm!("msr vbar_el1, {}", "isb", in(reg) v);
            }
            2 => {
                let v = &vectors_el2 as *const u8 as u64;
                core::arch::asm!("msr vbar_el2, {}", "isb", in(reg) v);
            }
            _ => {}
        }
    }
}

static mut ARMED: u32 = 0;
static mut FAULTS: u32 = 0;
static mut LAST_ESR: u64 = 0;
static mut LAST_ELR: u64 = 0;
static mut LAST_FAR: u64 = 0;

#[derive(Clone, Copy)]
pub struct Fault {
    pub count: u32,
    pub esr: u64,
    pub elr: u64,
    pub far: u64,
}

impl Fault {
    pub fn code(&self) -> u64 {
        self.esr & 0x3F
    }
    pub fn is_serror(&self) -> bool {
        (self.esr >> 26) & 0x3F == 0x2F
    }
    pub fn kind(&self) -> &'static str {
        if self.is_serror() {
            return "SError (asynchronous bus error, usually a write)";
        }
        match self.code() {
            0x10..=0x17 => "synchronous external abort (no answer from that address)",
            0x04..=0x07 => "translation fault (address not mapped)",
            0x21 => "alignment fault",
            _ => "data abort",
        }
    }
}

fn rdv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wrv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

pub fn arm() {
    wrv(core::ptr::addr_of_mut!(ARMED), 1);
}

pub fn disarm() {
    wrv(core::ptr::addr_of_mut!(ARMED), 0);
}

/// Faults recorded since the last take(); clears the record.
pub fn take() -> Option<Fault> {
    let n = rdv(core::ptr::addr_of!(FAULTS));
    if n == 0 {
        return None;
    }
    let f = Fault {
        count: n,
        esr: rdv(core::ptr::addr_of!(LAST_ESR)),
        elr: rdv(core::ptr::addr_of!(LAST_ELR)),
        far: rdv(core::ptr::addr_of!(LAST_FAR)),
    };
    wrv(core::ptr::addr_of_mut!(FAULTS), 0);
    Some(f)
}

/// Run `f` with the guard armed; returns its result and any fault it caused.
pub fn guarded<T>(f: impl FnOnce() -> T) -> (T, Option<Fault>) {
    let _ = take();
    arm();
    let r = f();
    disarm();
    (r, take())
}

// ---- one kernel thread's own guard (the eMMC's bring-up, emmc.rs). The guard
// above is the machine's: while it is armed a data abort on any core is taken
// as its, which suits a command typed at the prompt and nothing that runs for
// seconds beside the app. This one belongs to a single thread: a data abort
// taken while that thread is the one running on its core is recorded for it
// and stepped over (a load reads 0); every other thread's faults are handled
// as ever. One thread holds it at a time.
static T_GUARD: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static T_FAULTS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static T_ESR: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static T_ELR: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static T_FAR: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The thread the guard is held for, as `slot + 1` (0: nobody).
fn thread_guard() -> usize {
    T_GUARD.load(core::sync::atomic::Ordering::Acquire)
}

/// Run `f` on the calling thread with that thread's guard held; returns its
/// result and any fault it caused. With the guard already held by another
/// thread `f` runs unguarded (a fault is then fatal, as everywhere else).
pub fn guarded_thread<T>(f: impl FnOnce() -> T) -> (T, Option<Fault>) {
    use core::sync::atomic::Ordering;
    let me = crate::sched::current() + 1;
    if T_GUARD.compare_exchange(0, me, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return (f(), None);
    }
    T_FAULTS.store(0, Ordering::Release);
    let r = f();
    T_GUARD.store(0, Ordering::Release);
    let n = T_FAULTS.swap(0, Ordering::AcqRel);
    if n == 0 {
        return (r, None);
    }
    (r, Some(Fault { count: n, esr: T_ESR.load(Ordering::Acquire), elr: T_ELR.load(Ordering::Acquire), far: T_FAR.load(Ordering::Acquire) }))
}

/// A data abort that a guard takes: the faulting instruction is stepped over,
/// and a load's destination register reads 0 rather than what it held
/// (ISS for data aborts: ISV b24, SRT [20:16], WnR b6).
fn step_over(esr: u64, elr: u64, frame: *mut Frame) {
    let isv = (esr >> 24) & 1 == 1;
    let wnr = (esr >> 6) & 1 == 1;
    if isv && !wnr {
        let srt = ((esr >> 16) & 0x1F) as usize;
        if srt < 31 {
            unsafe {
                (*frame).x[srt] = 0;
            }
        }
    }
    unsafe {
        (*frame).elr = elr + 4;
    }
}

/// The guarded thread's data abort, taken for it: recorded and stepped over.
/// True when this exception was its own: a data abort (from this level or a
/// lower one) while the thread that holds the guard is the one running on
/// this core. Anything else, and every other thread's aborts, are not.
fn thread_takes(esr: u64, far: u64, frame: *mut Frame, current: usize) -> bool {
    use core::sync::atomic::Ordering;
    let ec = (esr >> 26) & 0x3F;
    if !(ec == 0x24 || ec == 0x25) || thread_guard() != current + 1 {
        return false;
    }
    let elr = unsafe { (*frame).elr };
    T_ESR.store(esr, Ordering::Release);
    T_ELR.store(elr, Ordering::Release);
    T_FAR.store(far, Ordering::Release);
    T_FAULTS.fetch_add(1, Ordering::AcqRel);
    step_over(esr, elr, frame);
    true
}
// ---- (the end of the thread's own guard)

pub fn report(f: &Fault) {
    crate::puts("bus fault: ");
    crate::puts(f.kind());
    crate::puts(" at ");
    crate::put_hex(f.far);
    crate::puts(", ESR ");
    crate::put_hex(f.esr);
    crate::puts(", pc ");
    crate::put_hex(f.elr);
    if f.count > 1 {
        crate::puts(", ");
        crate::put_dec(f.count);
        crate::puts(" faults");
    }
    crate::puts("\n");
}

/// One 16 KiB fault stack per core: where a synchronous exception's frame goes
/// when the interrupted stack has no room for it (it ran into a guard page).
pub const FAULT_STACK: usize = 16 * 1024;
#[repr(C, align(16))]
pub struct FaultStacks(pub [u8; 8 * FAULT_STACK]);
#[no_mangle]
#[used]
pub static mut FAULT_STACKS: FaultStacks = FaultStacks([0; 8 * FAULT_STACK]);

fn on_fault_stack(frame: *mut Frame) -> bool {
    let base = core::ptr::addr_of!(FAULT_STACKS) as usize;
    let f = frame as usize;
    f >= base && f < base + 8 * FAULT_STACK
}

/// The exception came in on the fault stack: the thread's own stack was
/// exhausted (a guard page) or its stack pointer was wild. A program thread
/// ends the program (HOM3OS goes on); anywhere else it is fatal.
fn stack_exhausted(esr: u64, elr: u64, far: u64, frame: *mut Frame) -> *mut Frame {
    let me = crate::sched::current();
    if crate::proc::running() && (me == crate::sched::proc_main() || crate::sched::is_user(me)) {
        crate::puts("\n!! program stack overflow: thread ");
        crate::put_dec(me as u32);
        crate::puts(" ran out of stack (guard page or wild stack pointer), pc ");
        crate::put_hex(elr);
        crate::puts(" addr ");
        crate::put_hex(far);
        crate::puts("; ending the program\n");
        return end_program(frame);
    }
    crate::puts("\n!! kernel stack exhausted\n");
    exc_fatal_frame(esr, elr, far, frame)
}

/// End the running program from a fault in one of its threads. The faulting
/// context (and any system call it was inside) is abandoned, so this core's
/// lock depth comes down to this handler's own level first.
fn end_program(frame: *mut Frame) -> *mut Frame {
    if crate::cpu::depth() > 1 {
        crate::cpu::set_depth(1);
    }
    let me = crate::sched::current();
    crate::proc::request_exit(139);
    if me == crate::sched::proc_main() || !crate::sched::is_user(me) {
        unsafe {
            (*frame).x[0] = 139;
            (*frame).elr = crate::proc::exit_trampoline_addr();
        }
        return frame;
    }
    crate::sched::exit_user_thread()
}

fn record(esr: u64, elr: u64, far: u64) {
    let n = rdv(core::ptr::addr_of!(FAULTS));
    wrv(core::ptr::addr_of_mut!(FAULTS), n.wrapping_add(1));
    wrv(core::ptr::addr_of_mut!(LAST_ESR), esr);
    wrv(core::ptr::addr_of_mut!(LAST_ELR), elr);
    wrv(core::ptr::addr_of_mut!(LAST_FAR), far);
}

fn armed() -> bool {
    rdv(core::ptr::addr_of!(ARMED)) != 0
}

#[no_mangle]
extern "C" fn exc_sync_rust(esr: u64, far: u64, frame: *mut Frame) -> *mut Frame {
    // while the EL0 probe is live, anything that arrives at this EL is the
    // probe's outcome (an illegal exception return lands here, not at EL0)
    if let Some(resume) = crate::isolation::catch_at_el2(esr, far, frame) {
        return resume;
    }
    crate::cpu::lock();
    // a system call (SVC): its number and the thread, for the lock's report
    if (esr >> 26) & 0x3F == 0x15 {
        let nr = unsafe { (*frame).x[8] } & 0xFFFF;
        crate::cpu::set_tag((1u64 << 56) | ((crate::sched::current() as u64 & 0xFFFF) << 16) | nr);
    }
    let r = sync_locked(esr, far, frame);
    crate::cpu::unlock();
    r
}

fn sync_locked(esr: u64, far: u64, frame: *mut Frame) -> *mut Frame {
    let ec = (esr >> 26) & 0x3F;
    let elr = unsafe { (*frame).elr };
    if on_fault_stack(frame) {
        return stack_exhausted(esr, elr, far, frame);
    }
    if ec == 0x15 {
        // SVC from AArch64: a system call from a user program (same EL,
        // single address space). ELR already points past the svc.
        return crate::syscall::handle(frame);
    }
    // one kernel thread's own guard: only that thread's data aborts are its
    if thread_takes(esr, far, frame, crate::sched::current()) {
        return frame;
    }
    if armed() && (ec == 0x24 || ec == 0x25) {
        record(esr, elr, far);
        // a load's destination reads 0 rather than stale register contents
        step_over(esr, elr, frame);
        return frame;
    }
    if crate::proc::running() && crate::proc::in_user(elr as usize, 4) {
        return program_fault(esr, elr, far, frame);
    }
    // HOM3OS code (a system call) touched a program's guard page through a
    // pointer the program gave it: the program ends, HOM3OS goes on
    if crate::proc::running() && (ec == 0x24 || ec == 0x25) && crate::syscall::is_guard(far) {
        crate::puts("\n!! a system call touched a guard page (addr ");
        crate::put_hex(far);
        crate::puts(") for thread ");
        crate::put_dec(crate::sched::current() as u32);
        crate::puts("; ending the program\n");
        return end_program(frame);
    }
    exc_fatal_frame(esr, elr, far, frame)
}

/// A fault inside a program (bad pointer, misaligned access, illegal
/// instruction): report it and end the program instead of halting HOM3OS.
fn program_fault(esr: u64, elr: u64, far: u64, frame: *mut Frame) -> *mut Frame {
    let ec = (esr >> 26) & 0x3F;
    if (ec == 0x24 || ec == 0x25) && crate::syscall::is_guard(far) {
        crate::puts("\n!! program stack overflow: thread ");
        crate::put_dec(crate::sched::current() as u32);
        crate::puts(" hit its guard page at ");
        crate::put_hex(far);
        crate::puts(", pc ");
        crate::put_hex(elr);
        crate::puts(" (tid ");
        crate::put_u64(crate::sched::tid_of(crate::sched::current()));
        crate::puts("); ending the program; its threads:\n");
        crate::sched::ps_program();
        return end_program(frame);
    }
    crate::puts("\n!! program fault: ESR ");
    crate::put_hex(esr);
    crate::puts(" (EC=");
    crate::put_hex((esr >> 26) & 0x3F);
    crate::puts(") pc ");
    crate::put_hex(elr);
    crate::puts(" addr ");
    crate::put_hex(far);
    crate::puts(" thread ");
    crate::put_dec(crate::sched::current() as u32);
    crate::puts(" (tid ");
    crate::put_u64(crate::sched::tid_of(crate::sched::current()));
    crate::puts("); the program's threads at that moment:\n");
    crate::sched::ps_program();
    let me = crate::sched::current();
    crate::proc::request_exit(139);
    if me == crate::sched::proc_main() || !crate::sched::is_user(me) {
        unsafe {
            (*frame).x[0] = 139;
            (*frame).elr = crate::proc::exit_trampoline_addr();
        }
        return frame;
    }
    crate::sched::exit_user_thread()
}

#[no_mangle]
extern "C" fn exc_irq_rust(frame: *mut Frame) -> *mut Frame {
    crate::sched::barrier_ack(); // before the lock: a membarrier caller holds it while it waits for this
    crate::cpu::lock();
    crate::cpu::set_tag(2u64 << 56);
    if crate::cpu::id() == 0 {
        crate::watch_main(frame); // the main loop still coming round? (main.rs)
    }
    let r = crate::gic::handle_irq(frame);
    crate::cpu::unlock();
    r
}

#[no_mangle]
extern "C" fn exc_serror_rust(esr: u64, frame: *mut Frame) -> *mut Frame {
    let elr = unsafe { (*frame).elr };
    if armed() {
        record(esr, elr, 0);
        return frame; // asynchronous: nothing to skip
    }
    exc_fatal_frame(esr, elr, 0, frame)
}

#[no_mangle]
pub(crate) extern "C" fn exc_fatal_rust(esr: u64, elr: u64, far: u64) -> ! {
    exc_fatal_frame(esr, elr, far, core::ptr::null())
}

/// Kernel RAM a frame pointer may point into (the image and the heap below
/// the device space), so the walk never faults inside the fault handler.
fn fp_sane(fp: u64) -> bool {
    fp >= 0x0220_0000 && fp < 0xF000_0000 && fp & 7 == 0
}

/// The fatal print, with the registers at the fault when the caller has
/// them: ELR and LR named from the symbol table (syms.rs), then the return
/// addresses up the frame-pointer chain (x29: the build keeps frame
/// pointers), each named. The names say which function a wild jump came
/// from, which ESR, ELR and FAR alone cannot.
pub(crate) fn exc_fatal_frame(esr: u64, elr: u64, far: u64, frame: *const Frame) -> ! {
    crate::puts("\n\n!! EXCEPTION !!\n");
    crate::puts("ESR: ");
    crate::put_hex(esr);
    crate::puts("  (EC=");
    crate::put_hex((esr >> 26) & 0x3F);
    crate::puts(")\nELR: ");
    crate::put_hex(elr);
    crate::syms::put(elr);
    crate::puts("\nFAR: ");
    crate::put_hex(far);
    if !frame.is_null() {
        let (lr, mut fp) = unsafe { ((*frame).x[30], (*frame).x[29]) };
        crate::puts("\nLR:  ");
        crate::put_hex(lr);
        crate::syms::put(lr);
        crate::puts("\nframes:");
        let mut n = 0;
        while fp_sane(fp) && n < 12 {
            let (next, ret) = unsafe { (core::ptr::read_volatile(fp as *const u64), core::ptr::read_volatile((fp + 8) as *const u64)) };
            crate::puts("\n  ");
            crate::put_hex(ret);
            crate::syms::put(ret);
            if next <= fp {
                break; // frames grow down the stack: anything else is not a chain
            }
            fp = next;
            n += 1;
        }
        if n == 0 {
            crate::puts(" (none)");
        }
    }
    if crate::syms::count() == 0 {
        crate::puts("\n(no names in this image: build.sh found no nm)");
    }
    crate::puts("\nhalted — decode EC against ARM ARM D17.2.37\n");
    loop {
        core::hint::spin_loop();
    }
}
