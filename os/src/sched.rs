//! Preemptive round-robin threads with priorities, on every core. A thread's
//! saved state is always an exception frame on its own stack; switching is
//! done by the IRQ path returning a different frame pointer (exc.rs), so a
//! thread can resume on any core. Thread 0 is the boot context (kmain, the UI
//! loop). Yield = SGI to self.
//!
//! Multi-core: each core has its own current thread and reschedule flag;
//! kernel data is under the kernel lock (cpu.rs). A thread switched out stays
//! `oncpu` until its core has left its stack (sched_switch_done, called by
//! the exception return path), so no other core resumes it early. A thread
//! carries its kernel-lock depth across a switch. Kernel threads and device
//! interrupts stay on core 0; programs' threads run on any core their
//! affinity allows.
//!
//! User threads: a program's `clone` makes a thread whose frame sits on
//! the user-supplied stack (same EL, single address space), with its own
//! TPIDR_EL0 (musl's thread pointer) saved and restored on every switch.
//! Blocking (futex, sockets, sleep) is `block(chan, timeout)`: the thread
//! leaves the run queue until `wake(chan)` or the deadline. It works from
//! plain thread context and from inside a system-call handler alike.

use crate::cpu::{self, NCPU};
use crate::exc::{Frame, FRAME_BYTES};
use crate::gic;
use crate::time;

pub const MAX: usize = 48;
// Slots 1..=KSTACKS carry a kernel stack. At boot five are held (idle, audio,
// desk, the autosave, the app's supervisor); a guest takes up to six more
// (its disk's thread, its USB link's, and one per CPU of it, up to four: the
// loader's own thread becomes the first). Twelve leave one to spare at the
// most, three with the usual two CPUs. For the first minute or so after the
// boot one more reads ahead of the app's start (warm.rs): with it, a guest
// of four CPUs started inside that minute still fits, with none to spare.
// On a board with an eMMC one more brings it up (emmc.rs) and is gone a few
// seconds after the boot: a guest of four CPUs started inside those seconds
// would go on with three.
// No other kind exists (a CPU of the guest that finds none free is refused
// and the guest goes on with fewer). 12 x 32 KiB = 384 KiB.
const KSTACKS: usize = 12;
const STACK_WORDS: usize = 4096; // 32 KiB per kernel thread

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Free,
    Ready,
    Running,
    Sleeping,
    Blocked,
    Done,
}

#[derive(Clone, Copy)]
pub struct Tcb {
    pub name: &'static str,
    pub state: State,
    pub prio: u8,
    pub sp: u64,
    pub wake_ms: u64,
    pub runs: u32,
    /// TPIDR_EL0 of this thread (user threads: musl's thread pointer)
    pub tpidr: u64,
    /// wait channel while Blocked (0 = none)
    pub chan: u64,
    /// the last block() ended by its deadline, not by a wake
    pub timed_out: bool,
    /// made by a program's clone (killed with the program)
    pub user: bool,
    /// address zeroed + woken when this thread exits (CLONE_CHILD_CLEARTID)
    pub clear_tid: u64,
    /// the system call the thread is in (0 = none), its first argument,
    /// and when it entered: what a frozen program's threads are doing
    pub sys: u16,
    pub sys_a0: u64,
    pub sys_ms: u64,
    /// a core is executing on this thread's stack
    pub oncpu: bool,
    /// kernel-lock depth this thread holds while switched out
    pub bkl: u32,
}

const EMPTY: Tcb = Tcb {
    name: "-",
    state: State::Free,
    prio: 0,
    sp: 0,
    wake_ms: 0,
    runs: 0,
    tpidr: 0,
    chan: 0,
    timed_out: false,
    user: false,
    clear_tid: 0, sys: 0, sys_a0: 0, sys_ms: 0,
    oncpu: false,
    bkl: 0,
};

static mut TCBS: [Tcb; MAX] = [EMPTY; MAX];
static mut STACKS: [[u64; STACK_WORDS]; KSTACKS] = [[0; STACK_WORDS]; KSTACKS];
static mut CURRENT: [usize; NCPU] = [0; NCPU];
static mut NEED: [bool; NCPU] = [false; NCPU];
/// the thread each core switched away from, until it has left that stack
static mut PREV: [usize; NCPU] = [usize::MAX; NCPU];
/// each core's idle thread
static mut IDLE: [usize; NCPU] = [usize::MAX; NCPU];
static mut ENABLED: bool = false;
static mut TICKS: u64 = 0;
static mut SPSR_THREAD: u64 = 0x49; // EL2h, IRQ unmasked, FIQ masked
static mut PROC_MAIN: usize = usize::MAX; // slot running a program's main thread

fn tcbs() -> &'static mut [Tcb; MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(TCBS) }
}

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

/// Polled mode: no preemption possible, so threads are switched off again
/// and callers fall back to their blocking paths.
pub fn disable() {
    wv(core::ptr::addr_of_mut!(ENABLED), false);
}

pub fn enabled() -> bool {
    rv(core::ptr::addr_of!(ENABLED))
}

pub fn ticks() -> u64 {
    rv(core::ptr::addr_of!(TICKS))
}

pub fn current() -> usize {
    rv(unsafe { core::ptr::addr_of!(CURRENT[cpu::id()]) })
}

fn set_current(c: usize, slot: usize) {
    wv(unsafe { core::ptr::addr_of_mut!(CURRENT[c]) }, slot);
}

fn read_tpidr() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, tpidr_el0", out(reg) v) };
    v
}

fn write_tpidr(v: u64) {
    unsafe { core::arch::asm!("msr tpidr_el0, {}", in(reg) v) };
}

/// Thread 0 = the caller. Spawns the idle thread, arms the timer, unmasks IRQs.
pub fn start(el: u64) {
    wv(core::ptr::addr_of_mut!(SPSR_THREAD), if el == 1 { 0x45 } else { 0x49 });
    let t = tcbs();
    t[0] = EMPTY;
    t[0].name = "main";
    t[0].state = State::Running;
    t[0].prio = 1;
    t[0].runs = 1;
    t[0].oncpu = true;
    unsafe { AFFINITY[0] = 1 };
    set_current(0, 0);
    if let Some(i) = spawn("idle", 0, idle_entry) {
        wv(unsafe { core::ptr::addr_of_mut!(IDLE[0]) }, i);
    }
    gic::timer_arm();
    wv(core::ptr::addr_of_mut!(ENABLED), true);
    gic::irq_enable();
}

extern "C" fn idle_entry() {
    loop {
        // the machine is being handed to Linux: every other core turns itself off
        if crate::smp::parking() && cpu::id() != 0 {
            crate::smp::park_self();
        }
        unsafe { core::arch::asm!("wfi") }
    }
}

extern "C" fn thread_exit() -> ! {
    gic::critical(|| {
        let c = current();
        tcbs()[c].state = State::Done;
    });
    yield_now();
    loop {
        unsafe { core::arch::asm!("wfi") }
    }
}

fn free_slot(t: &[Tcb; MAX], lo: usize, hi: usize) -> Option<usize> {
    for i in lo..hi {
        if (t[i].state == State::Free || t[i].state == State::Done) && !t[i].oncpu {
            return Some(i);
        }
    }
    None
}

/// New kernel thread with a synthesized frame at the top of its own stack.
pub fn spawn(name: &'static str, prio: u8, entry: extern "C" fn()) -> Option<usize> {
    gic::critical(|| {
        let t = tcbs();
        let i = free_slot(t, 1, KSTACKS + 1)?;
        let stack = unsafe { core::ptr::addr_of_mut!(STACKS[i - 1]) as *mut u64 };
        let top = unsafe { stack.add(STACK_WORDS) } as usize;
        let fp = (top - FRAME_BYTES) as *mut Frame;
        unsafe {
            (*fp).x = [0; 31];
            (*fp).x[30] = thread_exit as *const () as usize as u64;
            (*fp).elr = entry as usize as u64;
            (*fp).spsr = rv(core::ptr::addr_of!(SPSR_THREAD));
            (*fp).pad = 0;
            (*fp).v = [0; 32];
            (*fp).fpcr = 0;
            (*fp).fpsr = 0;
        }
        t[i] = EMPTY;
        t[i].name = name;
        t[i].state = State::Ready;
        t[i].prio = prio;
        t[i].sp = fp as u64;
        // kernel threads (UI loop helpers, audio, card saves) stay on core 0
        unsafe { AFFINITY[i] = 1 };
        Some(i)
    })
}

/// CPUs as Linux numbers them on the RK3588: 0-3 the A55s, 4-7 the A76s.
pub const CPU_MASK_ALL: u64 = 0xFF;
static mut AFFINITY: [u64; MAX] = [CPU_MASK_ALL; MAX];

/// CPUs running threads now (core 0 alone until the others are started).
pub fn online_cpus() -> u64 {
    cpu::online()
}

pub fn set_affinity(slot: usize, mask: u64) {
    if slot < MAX {
        gic::critical(|| unsafe { AFFINITY[slot] = mask });
        // running on a core the new mask excludes: move at the next switch
        if slot == current() && mask & (1 << cpu::id()) == 0 {
            request();
        }
    }
}

/// The cores a thread may run on now: its mask limited to online cores
/// (all online cores if that leaves none).
fn eff_affinity(i: usize) -> u64 {
    let mut on = cpu::online();
    // a held core runs its holder and its own idle thread, nothing else
    let held = rv(core::ptr::addr_of!(HELD_MASK));
    if held != 0 {
        for c in 0..NCPU {
            if held & (1 << c) != 0
                && i != rv(unsafe { core::ptr::addr_of!(HELD_FOR[c]) })
                && i != rv(unsafe { core::ptr::addr_of!(HELD_IDLE[c]) })
            {
                on &= !(1u64 << c);
            }
        }
    }
    let want = unsafe { AFFINITY[i] } & cpu::online();
    eff_of(want, on)
}

/// The rule itself: `want` is the thread's mask among the online
/// cores, `on` the online cores not held for another thread. Its own cores
/// that are free; but a thread that had two or more and is left with fewer
/// than two by holds may use every free core instead (a program pinned to
/// the big cores is never squeezed onto one of them), and a
/// thread left with none always could.
pub fn eff_of(want: u64, on: u64) -> u64 {
    let m = want & on;
    if m == 0 || (m.count_ones() < 2 && want.count_ones() >= 2) {
        on
    } else {
        m
    }
}

// ---------------------------------------------------------------- held cores
// A core held for one thread: hv.rs holds one core for each of the guest's
// CPUs (7 first, then 6, 5, 4) from that CPU's start until the host's EL2
// controls are back on it (core_off). Its HCR_EL2, stage 2 and virtual GIC
// are the guest's meanwhile, so any other thread run there would execute
// under the guest's translation, with its system calls and faults going to
// the guest's kernel instead of HOM3OS. eff_affinity, which every pick goes
// through, keeps them off. Each held core has its own holder.
static mut HELD_MASK: u64 = 0;
static mut HELD_FOR: [usize; NCPU] = [usize::MAX; NCPU];
static mut HELD_IDLE: [usize; NCPU] = [usize::MAX; NCPU];

/// The cores held for a guest's CPUs (they run no program).
pub fn held_mask() -> u64 {
    rv(core::ptr::addr_of!(HELD_MASK))
}

// ---------------------------------------------------------------- membarrier
// membarrier(MEMBARRIER_CMD_PRIVATE_EXPEDITED): every thread of the program
// passes a full memory barrier before the call returns. musl's dynamic
// linker asks for it when a library with thread-local storage is loaded
// after the program has a second thread; refused, musl signals every other
// thread and waits for each to answer, and HOM3OS delivers no signals: the
// loading thread would wait for ever (the app, the moment it imports numpy
// with the engine's thread up).
#[allow(clippy::declare_interior_mutable_const)]
const ACK0: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static BARRIER_ACK: [core::sync::atomic::AtomicU64; NCPU] = [ACK0; NCPU];
const BARRIER_WAIT_MS: u64 = 3;

/// Interrupt entry on any core, before the kernel lock is asked for (the
/// caller of barrier_all holds it): a full barrier here, counted.
pub fn barrier_ack() {
    unsafe { core::arch::asm!("dmb ish") };
    BARRIER_ACK[cpu::id() % NCPU].fetch_add(1, core::sync::atomic::Ordering::Release);
}

/// Every other core that can run a program passes a full memory barrier:
/// this core's own first, then the reschedule interrupt to each, whose
/// entry executes one and counts it. Waited for, briefly: a core that does
/// not answer has interrupts masked, so it is in the kernel waiting for the
/// lock this caller holds, runs no program code meanwhile, and takes the
/// lock (acquire after this caller's release) before it does again.
pub fn barrier_all() {
    use core::sync::atomic::Ordering;
    unsafe { core::arch::asm!("dsb sy", "isb") };
    if !cpu::smp() {
        return;
    }
    let me = cpu::id();
    let others = barrier_targets(cpu::online(), held_mask(), me);
    let mut seen = [0u64; NCPU];
    for c in 0..NCPU {
        if others & (1 << c) != 0 {
            seen[c] = BARRIER_ACK[c].load(Ordering::Acquire);
            gic::sgi_to(c, gic::INTID_SGI_RESCHED);
        }
    }
    let t0 = time::uptime_ms_raw();
    loop {
        let mut waiting = false;
        for c in 0..NCPU {
            if others & (1 << c) != 0 && BARRIER_ACK[c].load(Ordering::Acquire) == seen[c] {
                waiting = true;
            }
        }
        if !waiting || time::uptime_ms_raw().saturating_sub(t0) >= BARRIER_WAIT_MS {
            break;
        }
        core::hint::spin_loop();
    }
    unsafe { core::arch::asm!("dsb sy", "isb") };
}

/// The cores a barrier is sent to: online, not this one, not held
/// for a guest's CPU.
pub fn barrier_targets(online: u64, held: u64, me: usize) -> u64 {
    online & !held & !(1u64 << me)
}

/// Hold core `c` for `slot`; a thread of another standing on it now moves
/// at once (a reschedule interrupt to it). Other held cores stay held.
pub fn hold_core(c: usize, slot: usize) {
    if c >= NCPU {
        return;
    }
    gic::critical(|| {
        wv(unsafe { core::ptr::addr_of_mut!(HELD_FOR[c]) }, slot);
        wv(unsafe { core::ptr::addr_of_mut!(HELD_IDLE[c]) }, rv(unsafe { core::ptr::addr_of!(IDLE[c]) }));
        wv(core::ptr::addr_of_mut!(HELD_MASK), rv(core::ptr::addr_of!(HELD_MASK)) | (1u64 << c));
    });
    if c != cpu::id() && cpu::online() & (1 << c) != 0 {
        gic::sgi_to(c, gic::INTID_SGI_RESCHED);
    }
}

/// Core `c` is the host's again (the others held stay held).
pub fn release_core(c: usize) {
    if c >= NCPU {
        return;
    }
    gic::critical(|| {
        wv(core::ptr::addr_of_mut!(HELD_MASK), rv(core::ptr::addr_of!(HELD_MASK)) & !(1u64 << c));
        wv(unsafe { core::ptr::addr_of_mut!(HELD_FOR[c]) }, usize::MAX);
        wv(unsafe { core::ptr::addr_of_mut!(HELD_IDLE[c]) }, usize::MAX);
    });
}

pub fn affinity(slot: usize) -> u64 {
    if slot < MAX {
        unsafe { core::ptr::read_volatile((core::ptr::addr_of!(AFFINITY) as *const u64).add(slot)) }
    } else {
        CPU_MASK_ALL
    }
}

/// New user thread (clone): resumes at `pc` with SP = `sp`, x0 = 0 and the
/// given thread pointer. The frame is built just below `sp` so the resume
/// pops it and lands exactly at `sp`, as musl's __clone expects.
pub fn spawn_user(pc: u64, sp: u64, tls: u64, prio: u8) -> Option<usize> {
    gic::critical(|| {
        let t = tcbs();
        let i = free_slot(t, KSTACKS + 1, MAX)?;
        let fp = ((sp as usize) & !15).wrapping_sub(FRAME_BYTES) as *mut Frame;
        unsafe {
            (*fp).x = [0; 31];
            (*fp).elr = pc;
            (*fp).spsr = rv(core::ptr::addr_of!(SPSR_THREAD));
            (*fp).pad = 0;
            (*fp).v = [0; 32];
            (*fp).fpcr = 0;
            (*fp).fpsr = 0;
        }
        t[i] = EMPTY;
        t[i].name = "user";
        t[i].state = State::Ready;
        t[i].prio = prio;
        t[i].sp = fp as u64;
        t[i].tpidr = tls;
        t[i].user = true;
        // a new thread inherits its creator's CPU affinity
        unsafe { AFFINITY[i] = AFFINITY[current()] };
        // an idle core (its tick stopped) picks it up now
        kick(eff_affinity(i));
        Some(i)
    })
}

/// Linux-style thread id: the program's main thread is 1 (= the pid); every
/// other slot maps to a unique number above it.
pub fn tid_of(slot: usize) -> u64 {
    if slot == rv(core::ptr::addr_of!(PROC_MAIN)) {
        1
    } else {
        slot as u64 + 2
    }
}

pub fn slot_of_tid(tid: u64) -> Option<usize> {
    if tid == 1 {
        let m = rv(core::ptr::addr_of!(PROC_MAIN));
        return if m == usize::MAX { None } else { Some(m) };
    }
    if tid >= 2 && ((tid - 2) as usize) < MAX {
        Some((tid - 2) as usize)
    } else {
        None
    }
}

pub fn set_proc_main(slot: usize) {
    wv(core::ptr::addr_of_mut!(PROC_MAIN), slot);
}

pub fn proc_main() -> usize {
    rv(core::ptr::addr_of!(PROC_MAIN))
}

pub fn is_user(slot: usize) -> bool {
    tcbs()[slot].user
}

pub fn set_clear_tid(slot: usize, addr: u64) {
    gic::critical(|| tcbs()[slot].clear_tid = addr);
}

pub fn clear_tid(slot: usize) -> u64 {
    tcbs()[slot].clear_tid
}

/// Timer tick (IRQ context): wake sleepers and expired waits, ask for a
/// reschedule.
pub fn tick() {
    let p = core::ptr::addr_of_mut!(TICKS);
    wv(p, rv(p) + 1);
    let now = time::uptime_ms_raw();
    let mut woke = 0u64; // the cores that get a thread to run by it
    for (i, tcb) in tcbs().iter_mut().enumerate() {
        if (tcb.state == State::Sleeping || tcb.state == State::Blocked) && now >= tcb.wake_ms {
            tcb.state = State::Ready;
            tcb.chan = 0;
            tcb.timed_out = true;
            // In a virtual machine a core woken for nothing takes time from
            // those that work: only the cores this thread may run on. On a
            // board every idle core takes a look
            woke |= if crate::board::VM { eff_affinity(i) } else { CPU_MASK_ALL };
        }
    }
    request();
    // idle cores are woken only when a sleeper became runnable
    if woke != 0 {
        kick(woke);
    }
}

pub fn request() {
    wv(unsafe { core::ptr::addr_of_mut!(NEED[cpu::id()]) }, true);
}

/// Where a kernel thread goes when its entry function returns (hv.rs ends
/// the guest's thread that way).
pub fn thread_exit_addr() -> u64 {
    thread_exit as *const () as usize as u64
}

/// Wake idle cores that could run a thread with affinity `aff` (multi-core).
fn kick(aff: u64) {
    if !cpu::smp() {
        return;
    }
    let me = cpu::id();
    let on = cpu::online();
    for c in 0..NCPU {
        if c == me || on & (1 << c) == 0 || aff & (1 << c) == 0 {
            continue;
        }
        let cur = rv(unsafe { core::ptr::addr_of!(CURRENT[c]) });
        if cur == rv(unsafe { core::ptr::addr_of!(IDLE[c]) }) {
            gic::sgi_to(c, gic::INTID_SGI_RESCHED);
        }
    }
}

/// Highest priority runnable on core `c`; equal priorities rotate, starting
/// after `cur`. A thread another core is still standing on is skipped.
fn pick_next(t: &[Tcb; MAX], cur: usize, c: usize) -> usize {
    let here = |i: usize| eff_affinity(i) & (1 << c) != 0;
    let runnable = |i: usize| {
        here(i) && ((t[i].state == State::Ready && !t[i].oncpu) || (i == cur && t[i].state == State::Running))
    };
    let mut best: i32 = -1;
    for i in 0..MAX {
        if runnable(i) && (t[i].prio as i32) > best {
            best = t[i].prio as i32;
        }
    }
    for k in 1..=MAX {
        let i = (cur + k) % MAX;
        if runnable(i) && (t[i].prio as i32) == best {
            return i;
        }
    }
    cur
}

/// IRQ exit: switch frames if a reschedule was requested and another thread
/// should run. Returns the frame to resume.
pub fn after_irq(frame: *mut Frame) -> *mut Frame {
    if !enabled() {
        return frame;
    }
    let c = cpu::id();
    let need = unsafe { core::ptr::addr_of_mut!(NEED[c]) };
    if !rv(need) {
        return frame;
    }
    wv(need, false);
    let t = tcbs();
    let cur = current();
    let next = pick_next(t, cur, c);
    // a secondary core ticks only while it runs a thread: idle, its timer
    // stops (a kick from another core wakes it when work arrives)
    if c != 0 && cpu::smp() {
        let w = gic::working_timer();
        if next == rv(unsafe { core::ptr::addr_of!(IDLE[c]) }) {
            gic::timer_stop_one(w);
        } else {
            gic::timer_arm_one(w);
        }
    }
    if next == cur {
        return frame;
    }
    t[cur].sp = frame as u64;
    t[cur].tpidr = read_tpidr();
    if t[cur].state == State::Running {
        t[cur].state = State::Ready;
    }
    // the lock depth travels with the thread (this handler holds one level)
    if cpu::smp() {
        t[cur].bkl = cpu::depth().saturating_sub(1);
        cpu::set_depth(t[next].bkl + 1);
        t[next].bkl = 0;
    }
    // `cur` stays oncpu until this core has left its stack (sched_switch_done)
    wv(unsafe { core::ptr::addr_of_mut!(PREV[c]) }, cur);
    t[next].oncpu = true;
    t[next].state = State::Running;
    t[next].runs = t[next].runs.wrapping_add(1);
    write_tpidr(t[next].tpidr);
    set_current(c, next);
    t[next].sp as *mut Frame
}

/// Called by the exception return path right after it moved to the next
/// thread's stack (exc.rs): the thread switched away from is free to run on
/// another core now.
#[no_mangle]
pub extern "C" fn sched_switch_done() {
    let c = cpu::id();
    let p = unsafe { core::ptr::addr_of_mut!(PREV[c]) };
    let prev = rv(p);
    if prev == usize::MAX {
        return;
    }
    wv(p, usize::MAX);
    let t = tcbs();
    wv(core::ptr::addr_of_mut!(t[prev].oncpu), false);
    if rv(core::ptr::addr_of!(t[prev].state)) == State::Ready {
        kick(eff_affinity(prev));
    }
}

/// Give the CPU to another ready thread of equal or higher priority.
pub fn yield_now() {
    if !enabled() {
        return;
    }
    request();
    gic::sgi_self(gic::INTID_SGI_RESCHED);
    unsafe { core::arch::asm!("isb") }
}

/// Leave the run queue until `wake(chan)` or `timeout_ms` passes (None =
/// forever). Returns true when woken, false on timeout. Safe to call with
/// IRQs masked (inside a system call): they are unmasked while waiting and
/// the caller's mask state is restored before returning.
pub fn block(chan: u64, timeout_ms: Option<u64>) -> bool {
    if !enabled() {
        if let Some(ms) = timeout_ms {
            time::delay_ms(ms);
        }
        return false;
    }
    let daif: u64;
    unsafe { core::arch::asm!("mrs {}, daif", out(reg) daif) };
    let c = current();
    gic::critical(|| {
        let t = tcbs();
        t[c].chan = chan;
        t[c].timed_out = false;
        t[c].wake_ms = match timeout_ms {
            Some(ms) => time::uptime_ms_raw() + ms,
            None => u64::MAX,
        };
        t[c].state = State::Blocked;
    });
    // Sleep without the kernel lock. The lock belongs to a core; a core that
    // kept it while one of its threads slept stopped every other core's
    // system calls and interrupts, and the thread that would wake this one,
    // on another core, could never run: a read waiting on a socket whose
    // writer was on another core froze the machine ("kernel lock held 2000 ms
    // by core 4 in system call 63"). Every sleeper re-checks its condition on
    // waking (other threads of this core could always run in between), so
    // giving the lock up here changes no caller's assumptions. Taken back, at
    // the same depth, before returning.
    let held = cpu::unlock_all();
    unsafe { core::arch::asm!("msr daifclr, #2") }
    yield_now();
    while gic::critical(|| tcbs()[c].state == State::Blocked) {
        unsafe { core::arch::asm!("wfi") }
    }
    unsafe { core::arch::asm!("msr daif, {}", in(reg) daif) }
    cpu::relock(held);
    !gic::critical(|| tcbs()[c].timed_out)
}

/// `slot` is a thread of a program that was ended (kill_user_threads). One
/// that was asleep then never wakes, and one in the program's own code
/// leaves its core at the next interrupt; but one inside a system call runs
/// on, interrupts masked, to that call's end. Where it would wait for the
/// card meanwhile it ends instead (sd.rs), and should a sleep on its way
/// have written "asleep" over "ended", its next system call ends it (the
/// program's exit request stands until the next program starts, proc.rs).
pub fn ended(slot: usize) -> bool {
    slot < MAX && gic::critical(|| tcbs()[slot].user && tcbs()[slot].state == State::Done)
}

/// ... and no core stands on it any more: it will not run again.
pub fn ended_and_off(slot: usize) -> bool {
    slot < MAX && gic::critical(|| tcbs()[slot].user && tcbs()[slot].state == State::Done && !tcbs()[slot].oncpu)
}

static PAUSE: u8 = 0;

/// Wait a moment for another thread to let go of a device (the card, the 2D
/// block, a USB transfer). Never a spin with the kernel lock held: a system
/// call runs with interrupts masked, so yield_now() there switches nothing,
/// and a holder switched out on this core could never run again to let go:
/// the freeze "kernel lock held 2000 ms by core 4 in system call 63 of thread
/// 5" (the app reading a file while the card was held). block() gives the
/// kernel lock up, lets interrupts in and sleeps a tick; the caller's lock
/// depth and interrupt mask come back with it. Thread context only (no
/// interrupt handler takes these locks).
pub fn pause() {
    if !enabled() {
        core::hint::spin_loop();
        return;
    }
    let _ = block(core::ptr::addr_of!(PAUSE) as u64, Some(1));
}

/// Wake up to `n` threads blocked on `chan`; returns how many.
pub fn wake(chan: u64, n: usize) -> usize {
    if chan == 0 {
        return 0;
    }
    gic::critical(|| {
        let mut k = 0usize;
        for tcb in tcbs().iter_mut() {
            if k >= n {
                break;
            }
            if tcb.state == State::Blocked && tcb.chan == chan {
                tcb.state = State::Ready;
                tcb.chan = 0;
                tcb.timed_out = false;
                k += 1;
            }
        }
        if k > 0 {
            request();
            kick(CPU_MASK_ALL);
        }
        k
    })
}

/// Futex requeue: wake `nwake` waiters of `from`, move up to `nmove` more to
/// wait on `to`.
pub fn requeue(from: u64, to: u64, nwake: usize, nmove: usize) -> usize {
    let woken = wake(from, nwake);
    gic::critical(|| {
        let mut m = 0usize;
        for tcb in tcbs().iter_mut() {
            if m >= nmove {
                break;
            }
            if tcb.state == State::Blocked && tcb.chan == from {
                tcb.chan = to;
                m += 1;
            }
        }
    });
    woken
}

/// Sleep at least `ms` (tick granularity 4 ms). Busy-wait when threads are off.
pub fn sleep_ms(ms: u64) {
    if !enabled() {
        time::delay_ms(ms);
        return;
    }
    let c = current();
    let chan = unsafe { core::ptr::addr_of!(TCBS[c]) as u64 };
    let _ = block(chan, Some(ms.max(1)));
}

/// The current user thread is done (thread exit). Never returns.
pub fn exit_user_thread() -> ! {
    gic::critical(|| {
        let c = current();
        tcbs()[c].state = State::Done;
    });
    unsafe { core::arch::asm!("msr daifclr, #2") }
    loop {
        yield_now();
        unsafe { core::arch::asm!("wfi") }
    }
}

/// End every user thread except `keep` (the program is over).
pub fn kill_user_threads(keep: usize) -> usize {
    let n = gic::critical(|| {
        let mut n = 0usize;
        for (i, tcb) in tcbs().iter_mut().enumerate() {
            if tcb.user && i != keep && tcb.state != State::Free && tcb.state != State::Done {
                tcb.state = State::Done;
                n += 1;
            }
        }
        n
    });
    // every other core reschedules now, leaving any thread just ended
    if cpu::smp() {
        let me = cpu::id();
        for c in 0..NCPU {
            if c != me && cpu::online() & (1 << c) != 0 {
                gic::sgi_to(c, gic::INTID_SGI_RESCHED);
            }
        }
    }
    n
}

pub fn ps() {
    let snap: [Tcb; MAX] = gic::critical(|| *tcbs());
    let cur = current();
    crate::puts("threads (tick 4 ms, ticks ");
    crate::put_u64(ticks());
    crate::puts("):\n");
    for (i, t) in snap.iter().enumerate() {
        if t.state == State::Free {
            continue;
        }
        crate::puts("  ");
        crate::put_dec(i as u32);
        crate::puts(if i == cur { " * " } else { "   " });
        crate::puts(t.name);
        if t.user {
            crate::puts(" tid ");
            crate::put_u64(tid_of(i));
        }
        crate::puts("  prio ");
        crate::put_dec(t.prio as u32);
        crate::puts("  ");
        crate::puts(match t.state {
            State::Free => "free",
            State::Ready => "ready",
            State::Running => "running",
            State::Sleeping => "sleeping",
            State::Blocked => "blocked",
            State::Done => "done",
        });
        crate::puts("  runs ");
        crate::put_dec(t.runs);
        if t.sys != 0 {
            crate::puts("  in ");
            crate::puts(sys_name(t.sys));
            crate::puts("(");
            crate::put_u64(t.sys_a0);
            crate::puts(") for ");
            crate::put_u64(crate::time::uptime_ms_raw().saturating_sub(t.sys_ms));
            crate::puts(" ms");
        }
        crate::puts("\n");
    }
}

/// The current thread entered system call `nr` (or left one: 0).
pub fn note_sys(nr: u16, a0: u64) {
    let i = current();
    let t = unsafe { &mut *core::ptr::addr_of_mut!(TCBS[i]) };
    t.sys = nr;
    t.sys_a0 = a0;
    t.sys_ms = if nr != 0 { crate::time::uptime_ms_raw() } else { 0 };
}

/// The program's threads and what each is doing: for `ps`, and for the
/// log when the program owns the screen but has stopped presenting.
pub fn ps_program() {
    let snap: [Tcb; MAX] = gic::critical(|| *tcbs());
    let now = crate::time::uptime_ms_raw();
    let mut any = false;
    for (i, t) in snap.iter().enumerate() {
        if t.state == State::Free || !t.user {
            continue;
        }
        any = true;
        crate::puts("    tid ");
        crate::put_u64(tid_of(i));
        crate::puts(" ");
        crate::puts(match t.state {
            State::Ready => "ready",
            State::Running => "running",
            State::Sleeping => "sleeping",
            State::Blocked => "blocked",
            State::Done => "done",
            State::Free => "free",
        });
        if t.sys != 0 {
            crate::puts(" in ");
            crate::puts(sys_name(t.sys));
            crate::puts("(");
            crate::put_u64(t.sys_a0);
            crate::puts(") for ");
            crate::put_u64(now.saturating_sub(t.sys_ms));
            crate::puts(" ms");
        }
        if t.state == State::Blocked && t.chan != 0 {
            crate::puts(" on ");
            crate::put_hex(t.chan);
        }
        crate::puts("\n");
    }
    if !any {
        crate::puts("    (no program threads)\n");
    }
}

/// Linux arm64 system call numbers the program uses, by name.
pub fn sys_name(nr: u16) -> &'static str {
    match nr {
        17 => "getcwd", 19 => "eventfd2", 20 => "epoll_create1", 21 => "epoll_ctl", 22 => "epoll_pwait", 23 => "dup", 24 => "dup3", 25 => "fcntl",
        29 => "ioctl", 34 => "mkdirat", 35 => "unlinkat", 38 => "renameat", 46 => "ftruncate", 48 => "faccessat", 56 => "openat", 57 => "close",
        59 => "pipe2", 61 => "getdents64", 62 => "lseek", 63 => "read", 64 => "write", 65 => "readv", 66 => "writev", 67 => "pread64", 68 => "pwrite64",
        72 => "pselect6", 73 => "ppoll", 78 => "readlinkat", 79 => "newfstatat", 80 => "fstat", 82 => "fsync", 93 => "exit", 94 => "exit_group",
        96 => "set_tid_address", 98 => "futex", 99 => "set_robust_list", 101 => "nanosleep", 113 => "clock_gettime", 115 => "clock_nanosleep",
        124 => "sched_yield", 129 => "kill", 131 => "tgkill", 134 => "rt_sigaction", 135 => "rt_sigprocmask", 137 => "rt_sigtimedwait",
        160 => "uname", 172 => "getpid", 178 => "gettid", 198 => "socket", 200 => "bind", 201 => "listen", 202 => "accept", 203 => "connect",
        206 => "sendto", 207 => "recvfrom", 208 => "setsockopt", 209 => "getsockopt", 210 => "shutdown", 211 => "sendmsg", 212 => "recvmsg",
        214 => "brk", 215 => "munmap", 220 => "clone", 221 => "execve", 222 => "mmap", 226 => "mprotect", 233 => "madvise", 242 => "accept4",
        260 => "wait4", 261 => "prlimit64", 278 => "getrandom", 291 => "statx",
        _ => "syscall",
    }
}

/// Wake every blocked user thread (process exit: each one reaches the exit
/// path at its next system call).
pub fn wake_all_blocked() {
    gic::critical(|| {
        for tcb in tcbs().iter_mut() {
            if tcb.state == State::Blocked {
                tcb.state = State::Ready;
                tcb.chan = 0;
                tcb.timed_out = false;
            }
        }
        request();
    });
}

/// Futex wait: with IRQs masked, compare the u32 at `uaddr` with `val` and,
/// only when equal, leave the run queue (no lost wake-ups between the check
/// and the sleep). Returns 1 when the value differs (EAGAIN), 0 when woken,
/// -1 on timeout.
pub fn block_futex(uaddr: u64, val: u32, timeout_ms: Option<u64>) -> i64 {
    if !enabled() {
        return 1;
    }
    let daif: u64;
    unsafe { core::arch::asm!("mrs {}, daif", out(reg) daif) };
    let c = current();
    let armed = gic::critical(|| {
        let cur = unsafe { core::ptr::read_volatile(uaddr as *const u32) };
        if cur != val {
            return false;
        }
        let t = tcbs();
        t[c].chan = uaddr;
        t[c].timed_out = false;
        t[c].wake_ms = match timeout_ms {
            Some(ms) => time::uptime_ms_raw() + ms,
            None => u64::MAX,
        };
        t[c].state = State::Blocked;
        true
    });
    if !armed {
        return 1;
    }
    unsafe { core::arch::asm!("msr daifclr, #2") }
    yield_now();
    while gic::critical(|| tcbs()[c].state == State::Blocked) {
        unsafe { core::arch::asm!("wfi") }
    }
    unsafe { core::arch::asm!("msr daif, {}", in(reg) daif) }
    if gic::critical(|| tcbs()[c].timed_out) {
        -1
    } else {
        0
    }
}

/// Core 0, before starting core `c`: reserve the thread that core's boot
/// context becomes (its idle thread, pinned to it).
pub fn reserve_idle(c: usize) -> Option<usize> {
    gic::critical(|| {
        let t = tcbs();
        let i = free_slot(t, KSTACKS + 1, MAX)?;
        t[i] = EMPTY;
        t[i].name = "idle";
        t[i].state = State::Running;
        t[i].prio = 0;
        t[i].oncpu = true;
        unsafe { AFFINITY[i] = 1 << c };
        wv(unsafe { core::ptr::addr_of_mut!(IDLE[c]) }, i);
        Some(i)
    })
}

/// Core 0: core `c` did not come online; give its reserved slot back.
pub fn release_idle(c: usize) {
    gic::critical(|| {
        let p = unsafe { core::ptr::addr_of_mut!(IDLE[c]) };
        let i = rv(p);
        if i < MAX {
            let t = tcbs();
            t[i] = EMPTY;
        }
        wv(p, usize::MAX);
    });
}

/// On core `c` itself, before multi-core is switched on: its boot context
/// becomes the idle thread core 0 reserved. False if none was reserved.
pub fn secondary_enter(c: usize) -> bool {
    let i = rv(unsafe { core::ptr::addr_of!(IDLE[c]) });
    if i >= MAX {
        return false;
    }
    set_current(c, i);
    true
}

/// The program's main thread came back into kernel code (exec_elf after the
/// program ended): pin it to core 0 and move there before anything else.
pub fn migrate_to_core0() {
    let me = current();
    set_affinity(me, 1);
    let t0 = time::uptime_ms_raw();
    while cpu::id() != 0 && time::uptime_ms_raw().saturating_sub(t0) < 1000 {
        yield_now();
        for _ in 0..1000 {
            core::hint::spin_loop();
        }
    }
}

/// After a program's threads were ended: wait (bounded) until no core is
/// still standing on one of them.
pub fn wait_user_threads_off(ms: u64) -> bool {
    let t0 = time::uptime_ms_raw();
    loop {
        let busy = gic::critical(|| tcbs().iter().any(|x| x.user && x.oncpu && x.state == State::Done));
        if !busy {
            return true;
        }
        if time::uptime_ms_raw().saturating_sub(t0) >= ms {
            return false;
        }
        yield_now();
    }
}

/// A thread the other cores are not yet rid of.
#[derive(Clone, Copy)]
pub struct Beyond {
    pub name: &'static str,
    /// the core it stands on now, or NCPU when it stands on none
    pub core: usize,
    /// the system call it is in (0 = none) and since when
    pub sys: u16,
    pub sys_ms: u64,
}

/// The rule itself: a thread stands in the way of turning the
/// other cores off when it is not an idle thread, some online core other
/// than core 0 is among its cores, and: a kernel thread (the read-ahead, a
/// guest's loader, disk, USB link or CPU; the app's main thread while its
/// program runs) is not over, or is over with a core still on its stack; a
/// program's own thread (clone) can run now or has a core on its stack. A
/// program's thread that is asleep does not count: after its program ended
/// nothing wakes it, and one that wakes by a timeout ends at its next system
/// call. `st`: 0 free, 1 over, 2 asleep, 3 ready or running.
pub const fn beyond_rule(idle: bool, user: bool, st: u8, oncpu: bool, affinity: u64, online: u64) -> bool {
    if idle || st == 0 {
        return false;
    }
    if affinity & online & !1 == 0 {
        return false;
    }
    if user {
        st == 3 || oncpu
    } else {
        st >= 2 || oncpu
    }
}

/// The first thread that could still run on a core other than core 0, or
/// stands on one: before the machine goes over to HOM3 Linux every other
/// core is turned off from its idle loop (smp::park_others), which a core
/// reaches only when no such thread is left. Kernel threads live on core 0
/// and never count; a program's threads, a guest's, and the kinds of
/// reader pinned to cores 1 to 3 (warm.rs, hv.rs, emmc.rs) do until they
/// are over.
pub fn beyond_core0() -> Option<Beyond> {
    gic::critical(|| {
        let t = tcbs();
        let on = cpu::online();
        for i in 0..MAX {
            let mut idle = false;
            let mut core = NCPU;
            for c in 0..NCPU {
                if rv(unsafe { core::ptr::addr_of!(IDLE[c]) }) == i {
                    idle = true;
                }
                if on & (1 << c) != 0 && rv(unsafe { core::ptr::addr_of!(CURRENT[c]) }) == i {
                    core = c;
                }
            }
            let st = match t[i].state {
                State::Free => 0,
                State::Done => 1,
                State::Sleeping | State::Blocked => 2,
                State::Ready | State::Running => 3,
            };
            if beyond_rule(idle, t[i].user, st, t[i].oncpu, unsafe { AFFINITY[i] }, on) {
                return Some(Beyond { name: t[i].name, core, sys: t[i].sys, sys_ms: t[i].sys_ms });
            }
        }
        None
    })
}

/// The system call a thread is in (0 = none) and since when (uptime ms):
/// what a program that will not end is doing (linux.rs).
pub fn sys_of(slot: usize) -> (u16, u64) {
    if slot >= MAX {
        return (0, 0);
    }
    gic::critical(|| {
        let t = tcbs();
        (t[slot].sys, t[slot].sys_ms)
    })
}
