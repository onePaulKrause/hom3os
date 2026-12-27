//! Process runtime: one program at a time, same EL, single address space.
//! Static ELFs load where they are linked; dynamically linked ones (PT_INTERP)
//! get the musl dynamic loader loaded beside them and start there, as Linux
//! does it. The initial stack carries argc,
//! argv, envp and the auxiliary vector. System calls trap through `svc #0`
//! (exc.rs -> syscall.rs). `exit` returns to the launcher's context; a
//! program can run in the foreground (the terminal waits) or in the
//! background on its own kernel thread (`start`), with user threads
//! (`clone`) on top (sched.rs).
//!
//! Memory (physical = virtual, see mmu.rs):
//!   0x1000_0000..0x7F00_0000  BIG: program at 0x1000_0000, brk heap after it,
//!                             page-allocated mmap pool above (1.7 GiB, syscall.rs)
//!   0x7F00_0000..0x7F40_0000  dynamic loader (ET_DYN base)
//!   0x7F80_0000..0x8000_0000  main stack (8 MiB)
//!   0x8000_0000..0x8400_0000  data cache: files read from the card while loading
//!   0x8400_0000..0x9400_0000  RAM overlay filesystem (ramfs.rs, 256 MiB)
//!   0x9400_0000..0x9500_0000  socket/pipe buffers (net.rs)
//!   0x9500_0000..0xAD00_0000  card sector cache (bcache.rs, 384 MiB)
//!   0xAD00_0000..0xAD30_0000  DESK: response, text arena, view nodes (desk.rs)
//!   0xAD40_0000..0xAD48_0000  other cores' stacks, 64 KiB each (smp.rs)
//!   0xAD80_0000..0xADA4_0000  per-core benchmark scratch, 256 KiB each (smp.rs)
//!   0xAE00_0000..0xAE10_0000  HOM3 Linux's USB link: frames and device records (vusb.rs)
//!   0xAE20_0000..0xAE30_0000  the boot's read-ahead: what a start asks of the card, its list (warm.rs)
//!   0xAE30_0000..0xAE32_0000  the saved overlay's restore: one card transfer (overlay.rs)
//!   0xAE40_0000..0xAE42_0000  HOM3 Linux's disk in its window: one card transfer (vblk.rs)
//!   0xAE50_0000..0xAE58_0000  the module's eMMC as the disk: one transfer whose own memory its DMA cannot reach (emmc.rs)
//!   0xB000_0000..0xC010_0000  overlay snapshot staging: the point-in-time copy (overlay.rs);
//!                             in a virtual machine 0xAFE0_0000..0xBFF0_0000, and below it
//!                             0xAF00_0000..0xAF80_0000 is what its monitor shows (virt.rs)

use crate::sched;

pub const BIG_BASE: usize = 0x1000_0000;
pub const POOL_TOP: usize = 0x7F00_0000;
pub const INTERP_BASE: usize = 0x7F00_0000;
pub const STACK_BOTTOM: usize = 0x7F80_0000;
pub const STACK_TOP: usize = 0x8000_0000;
pub const CACHE_BASE: usize = 0x8000_0000;
pub const CACHE_END: usize = 0x8400_0000;

static mut RUNNING: bool = false;
/// a background program is being loaded (spawned, not yet running)
static mut STARTING: bool = false;
static mut EXITING: bool = false;
static mut EXIT_CODE: i64 = 0;
static mut BG_LINE: [u8; 256] = [0; 256];
static mut BG_LEN: usize = 0;
static mut BG_START_MS: u64 = 0;
static mut LAST_EXIT: i64 = -1;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

pub fn running() -> bool {
    rv(core::ptr::addr_of!(RUNNING))
}

/// A program is loading or running: nothing else may start, and it has not
/// exited.
pub fn busy() -> bool {
    running() || rv(core::ptr::addr_of!(STARTING))
}

/// LAST_EXIT when the program could not be loaded at all.
pub const EXIT_NOT_STARTED: i64 = -2;

pub fn exiting() -> bool {
    rv(core::ptr::addr_of!(EXITING))
}

pub fn exit_code() -> i64 {
    rv(core::ptr::addr_of!(EXIT_CODE))
}

pub fn last_exit() -> i64 {
    rv(core::ptr::addr_of!(LAST_EXIT))
}

/// Ask the running program to end (exit_group from a thread, `kill`, a
/// fault): every blocked thread is woken so it reaches the exit path.
pub fn request_exit(code: i64) {
    if !running() {
        return;
    }
    wv(core::ptr::addr_of_mut!(EXIT_CODE), code);
    wv(core::ptr::addr_of_mut!(EXITING), true);
    sched::wake_all_blocked();
}

/// Split a command line into arguments; single or double quotes keep spaces.
pub fn split_args<'a>(text: &'a str, out: &mut [&'a str; 15]) -> usize {
    let b = text.as_bytes();
    let mut n = 0usize;
    let mut i = 0usize;
    while i < b.len() && n < 15 {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let (start, end);
        if b[i] == b'"' || b[i] == b'\'' {
            let q = b[i];
            i += 1;
            start = i;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            end = i;
            if i < b.len() {
                i += 1;
            }
        } else {
            start = i;
            while i < b.len() && b[i] != b' ' {
                i += 1;
            }
            end = i;
        }
        out[n] = &text[start..end];
        n += 1;
    }
    n
}

extern "C" {
    fn proc_enter(entry: usize, user_sp: usize, ctx: *mut KCtx) -> i64;
    fn proc_exit_trampoline();
}

/// Kernel context saved by proc_enter: sp, x19..x29, x30 (13 words).
#[repr(C)]
pub struct KCtx {
    pub regs: [u64; 13],
}

core::arch::global_asm!(
    r#"
    .global proc_enter
    .global proc_exit_trampoline
proc_enter:
    // x0 = entry, x1 = user stack pointer, x2 = &KCtx
    mov x9, sp
    str x9, [x2, #0]
    stp x19, x20, [x2, #8]
    stp x21, x22, [x2, #24]
    stp x23, x24, [x2, #40]
    stp x25, x26, [x2, #56]
    stp x27, x28, [x2, #72]
    stp x29, x30, [x2, #88]
    mov sp, x1
    mov x29, #0
    mov x30, #0
    blr x0
    b proc_exit_trampoline
proc_exit_trampoline:
    adrp x1, {kctx}
    add x1, x1, :lo12:{kctx}
    ldr x9, [x1, #0]
    mov sp, x9
    ldp x19, x20, [x1, #8]
    ldp x21, x22, [x1, #24]
    ldp x23, x24, [x1, #40]
    ldp x25, x26, [x1, #56]
    ldp x27, x28, [x1, #72]
    ldp x29, x30, [x1, #88]
    ret
"#,
    kctx = sym KCTX,
);

#[no_mangle]
static mut KCTX: KCtx = KCtx { regs: [0; 13] };

// The first address a program may own: everything below it is HOM3OS's image
// proper (code, data, kernel stacks, thread tables, both framebuffers and the
// device DMA buffers). The old floor, 0x0200_0000, let a program hand the
// kernel a pointer into all of that (read() into kernel code, write() out of
// kernel memory). From the linker script, so it moves with the image.
extern "C" {
    static __user_start: u8;
}

fn user_floor() -> usize {
    core::ptr::addr_of!(__user_start) as usize
}

/// A user-space address belongs to one of the program regions.
pub fn in_user(p: usize, len: usize) -> bool {
    let e = match p.checked_add(len) {
        Some(e) => e,
        None => return false,
    };
    // the program's own: the screen surfaces after HOM3OS's image, the program,
    // its heap and mmap pool, the loader, the stack and the load cache ...
    if p >= user_floor() && e <= CACHE_END {
        return true;
    }
    // ... and shared file mappings, which live in the overlay's arena
    p >= crate::ramfs::RAMFS_BASE && e <= crate::ramfs::RAMFS_END
}

/// Make freshly written code visible to instruction fetch.
pub fn sync_icache(start: usize, len: usize) {
    let mut a = start & !63;
    while a < start + len {
        unsafe { core::arch::asm!("dc cvau, {}", in(reg) a) }
        a += 64;
    }
    unsafe { core::arch::asm!("dsb ish") }
    let mut a = start & !63;
    while a < start + len {
        unsafe { core::arch::asm!("ic ivau, {}", in(reg) a) }
        a += 64;
    }
    unsafe { core::arch::asm!("dsb ish", "isb") }
}

pub fn exit_trampoline_addr() -> u64 {
    proc_exit_trampoline as *const () as usize as u64
}

extern "C" {
    fn _start();
    static __bss_start: u8;
}

/// HOM3OS's own code and data: from its entry to the start of its bss.
fn in_kernel_image(pc: u64) -> bool {
    let lo = _start as *const () as usize as u64;
    let hi = core::ptr::addr_of!(__bss_start) as usize as u64;
    pc >= lo && pc < hi
}

/// An interrupt taken from the program's main thread while it runs its own
/// code (no system call in progress, the interrupted address outside HOM3OS's
/// own code), after the program was asked to end: the thread goes to the exit
/// trampoline when the interrupt returns, as it would at its next system
/// call's entry (syscall.rs handle). A program whose main thread loops in its
/// own code and makes no system call ended only by being given up on (the
/// handoff's 20 s, then a refusal); now it ends at the next timer tick. Its
/// other threads end with it (the exit path's kill_user_threads).
pub fn end_at_irq(frame: *mut crate::exc::Frame) {
    if !exiting() {
        return;
    }
    // the main thread is the kernel's own "app" thread gone into the program
    // (proc_enter): it is the program's by proc_main, not by the user mark
    let me = sched::current();
    if me != sched::proc_main() || sched::sys_of(me).0 != 0 {
        return;
    }
    let f = unsafe { &mut *frame };
    let tramp = exit_trampoline_addr();
    if f.elr == tramp || in_kernel_image(f.elr) {
        return;
    }
    f.x[0] = exit_code() as u64;
    f.elr = tramp;
}

// ------------------------------------------------------------- ELF
const AT_NULL: u64 = 0;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_BASE: u64 = 7;
const AT_FLAGS: u64 = 8;
const AT_ENTRY: u64 = 9;
const AT_UID: u64 = 11;
const AT_EUID: u64 = 12;
const AT_GID: u64 = 13;
const AT_EGID: u64 = 14;
const AT_HWCAP: u64 = 16;
/// Linux HWCAP bits of the RK3588's cores (A76/A55, ARMv8.2): FP, ASIMD,
/// AES, PMULL, SHA1, SHA2, CRC32, atomics, FP16, CPUID, RDM, LRCPC, DCPOP,
/// dot product. OpenBLAS and OpenSSL pick their fast paths from these.
const HWCAP_RK3588: u64 = 0x119FFB;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;
const AT_RANDOM: u64 = 25;
const AT_EXECFN: u64 = 31;

fn le16(b: &[u8], i: usize) -> u64 {
    u16::from_le_bytes([b[i], b[i + 1]]) as u64
}
fn le32(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as u64
}
fn le64(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3], b[i + 4], b[i + 5], b[i + 6], b[i + 7]])
}

pub fn is_elf(data: &[u8]) -> bool {
    data.len() > 64 && data[0] == 0x7F && &data[1..4] == b"ELF"
}

pub struct Loaded {
    pub entry: usize,
    pub phdr: u64,
    pub phnum: u64,
    pub end: usize,
    pub interp: Option<[u8; 128]>,
}

/// Load PT_LOAD segments. ET_EXEC segments go where they say; ET_DYN ones are
/// placed at `dyn_base`. Returns the entry (relocated for ET_DYN).
pub fn load_elf(data: &[u8], dyn_base: usize) -> Result<Loaded, &'static str> {
    if !is_elf(data) || data[4] != 2 || data[5] != 1 {
        return Err("not a little-endian ELF64");
    }
    if le16(data, 18) != 183 {
        return Err("not an AArch64 ELF");
    }
    let etype = le16(data, 16);
    let base = if etype == 3 { dyn_base } else { 0 };
    let entry = le64(data, 24) as usize + base;
    let phoff = le64(data, 32) as usize;
    let phentsize = le16(data, 54) as usize;
    let phnum = le16(data, 56) as usize;
    if phentsize != 56 || phoff + phnum * 56 > data.len() {
        return Err("bad program header table");
    }
    let mut end = 0usize;
    let mut phdr_addr: u64 = 0;
    let mut interp: Option<[u8; 128]> = None;
    for i in 0..phnum {
        let ph = &data[phoff + i * 56..phoff + (i + 1) * 56];
        let ptype = le32(ph, 0);
        let offset = le64(ph, 8) as usize;
        let filesz = le64(ph, 32) as usize;
        if ptype == 3 {
            // PT_INTERP: the dynamic loader's path (we always use /lib/ld-musl-aarch64.so.1)
            let mut p = [0u8; 128];
            let n = filesz.min(127);
            if offset + n <= data.len() {
                p[..n].copy_from_slice(&data[offset..offset + n]);
                interp = Some(p);
            }
            continue;
        }
        if ptype != 1 {
            continue;
        }
        let vaddr = le64(ph, 16) as usize + base;
        let memsz = le64(ph, 40) as usize;
        if memsz < filesz || offset + filesz > data.len() || !in_user(vaddr, memsz) || vaddr + memsz > CACHE_BASE {
            return Err("segment outside the program regions (link at 0x10000000, or 0x03000000 for small static programs)");
        }
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr().add(offset), vaddr as *mut u8, filesz);
            core::ptr::write_bytes((vaddr + filesz) as *mut u8, 0, memsz - filesz);
        }
        sync_icache(vaddr, memsz);
        if offset <= phoff && phoff < offset + filesz {
            phdr_addr = (vaddr + (phoff - offset)) as u64;
        }
        if vaddr + memsz > end {
            end = vaddr + memsz;
        }
    }
    if phdr_addr == 0 {
        // headers not inside a segment: copy them next to the program
        let hb = (end + 0xFFF) & !0xFFF;
        if !in_user(hb, phnum * 56) {
            return Err("no room for the program headers");
        }
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr().add(phoff), hb as *mut u8, phnum * 56) };
        phdr_addr = hb as u64;
        end = hb + phnum * 56;
    }
    Ok(Loaded { entry, phdr: phdr_addr, phnum: phnum as u64, end, interp })
}

struct Aux {
    phdr: u64,
    phnum: u64,
    entry: u64,
    base: u64,
}

/// Build the initial stack at STACK_TOP: strings, 16 random bytes, then
/// argc / argv / NULL / envp / NULL / auxv pairs. Returns the new sp.
fn build_stack(name: &str, args: &[&str], envs: &[&str], aux: Option<Aux>) -> usize {
    let mut sp = STACK_TOP;
    let mut push = |bytes: &[u8]| -> u64 {
        sp -= (bytes.len() + 15) & !15;
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), sp as *mut u8, bytes.len()) };
        sp as u64
    };
    let mut buf = [0u8; 256];
    let n = name.len().min(255);
    buf[..n].copy_from_slice(&name.as_bytes()[..n]);
    buf[n] = 0;
    let argv0 = push(&buf[..n + 1]);
    let mut argp = [0u64; 16];
    let na = args.len().min(15);
    for (i, a) in args.iter().take(na).enumerate() {
        let mut b = [0u8; 256];
        let l = a.len().min(255);
        b[..l].copy_from_slice(&a.as_bytes()[..l]);
        b[l] = 0;
        argp[i] = push(&b[..l + 1]);
    }
    let mut envp = [0u64; 16];
    let ne = envs.len().min(16);
    for (i, e) in envs.iter().take(ne).enumerate() {
        let mut b = [0u8; 256];
        let l = e.len().min(255);
        b[..l].copy_from_slice(&e.as_bytes()[..l]);
        b[l] = 0;
        envp[i] = push(&b[..l + 1]);
    }
    let mut rnd = [0u8; 16];
    crate::random::fill(&mut rnd);
    let at_random = push(&rnd);
    let mut words = [0u64; 96];
    let mut k = 0usize;
    words[k] = 1 + na as u64;
    k += 1;
    words[k] = argv0;
    k += 1;
    for i in 0..na {
        words[k] = argp[i];
        k += 1;
    }
    words[k] = 0;
    k += 1;
    for i in 0..ne {
        words[k] = envp[i];
        k += 1;
    }
    words[k] = 0;
    k += 1;
    if let Some(a) = aux {
        for &(key, val) in [
            (AT_PHDR, a.phdr),
            (AT_PHENT, 56),
            (AT_PHNUM, a.phnum),
            (AT_PAGESZ, 4096),
            (AT_BASE, a.base),
            (AT_FLAGS, 0),
            (AT_ENTRY, a.entry),
            (AT_UID, 0),
            (AT_EUID, 0),
            (AT_GID, 0),
            (AT_EGID, 0),
            (AT_HWCAP, if crate::board::VM { HWCAP_RK3588 & crate::cpu::features() } else { HWCAP_RK3588 }),
            (AT_CLKTCK, 100),
            (AT_SECURE, 0),
            (AT_RANDOM, at_random),
            (AT_EXECFN, argv0),
            (AT_NULL, 0),
        ]
        .iter()
        {
            words[k] = key;
            words[k + 1] = val;
            k += 2;
        }
    } else {
        words[k] = AT_NULL;
        words[k + 1] = 0;
        k += 2;
    }
    sp -= (k * 8 + 15) & !15;
    unsafe {
        let dst = sp as *mut u64;
        for i in 0..k {
            core::ptr::write(dst.add(i), words[i]);
        }
    }
    sp
}

/// Default environment for programs on the image.
/// OPENSSL_armcap: OpenSSL (Python's _ssl, cryptography's bundled copy)
/// otherwise probes CPU features by executing instructions and catching
/// SIGILL, which HOM3OS does not deliver; this declares NEON + AES + SHA1 +
/// SHA256 + PMULL (what the RK3588 cores have) and skips the probes.
pub const ENV: [&str; 12] = [
    "HOME=/home/hom3",
    "USER=hom3",
    "LOGNAME=hom3",
    "PATH=/usr/bin:/bin",
    "LANG=C.UTF-8",
    "PYTHONHOME=/usr",
    "PYTHONUNBUFFERED=1",
    "PYTHONDONTWRITEBYTECODE=1",
    "TERM=vt100",
    "OPENSSL_armcap=61",
    "OPENBLAS_NUM_THREADS=1",
    "OMP_NUM_THREADS=1",
];

/// Run an ELF: static ones directly; dynamic ones through the loader found
/// on the filesystem image (needs the card). `data` lives in the cache.
/// How long a program's start waits for the threads of the program before
/// to have left their cores (exec_elf).
pub const PREV_OFF_MS: u64 = 10_000;

pub fn exec_elf(data: &[u8], name: &str, args: &[&str], card: Option<&crate::sd::Card>) -> Result<i64, &'static str> {
    // no thread of an earlier program outlives this point: one that came back
    // from a sleep after its program ended (below) would run that program's
    // code in memory that is this program's from here on. One still inside a
    // long read from the card (the kernel lock let go for it) writes on into
    // what was its program's memory until the read is done: this program is
    // loaded there only once every such thread has left its core. One of
    // them ended while it waited for the card, the 2D block or the USB bus
    // leaves no mark there either.
    sched::kill_user_threads(usize::MAX);
    if !sched::wait_user_threads_off(PREV_OFF_MS) {
        return Err("a thread of the program before was still on a core after 10 s, inside a system call: this program was not started over it");
    }
    crate::sd::force_unlock();
    crate::rga::force_unlock();
    crate::usb::force_unlock();
    let main = load_elf(data, BIG_BASE)?;
    let heap_base = (main.end + 0xFFFF) & !0xFFFF;
    let (entry, base) = match main.interp {
        None => (main.entry, 0u64),
        Some(_) => {
            let c = card.ok_or("dynamic program: no card for the loader")?;
            if !crate::h3fs::mounted() {
                return Err("dynamic program: filesystem image not mounted");
            }
            let (_, e) = crate::h3fs::lookup("/lib/ld-musl-aarch64.so.1").ok_or("no /lib/ld-musl-aarch64.so.1 on the image")?;
            // the loader goes into the cache behind the program data
            let off = ((data.len() + 0xFFF) & !0xFFF) + 0x1000;
            if CACHE_BASE + off + e.size as usize > CACHE_END {
                return Err("loader does not fit in the cache");
            }
            let dst = unsafe { core::slice::from_raw_parts_mut((CACHE_BASE + off) as *mut u8, e.size as usize) };
            crate::h3fs::read_range(c, &e, 0, dst)?;
            let ld = load_elf(dst, INTERP_BASE)?;
            (ld.entry, INTERP_BASE as u64)
        }
    };
    crate::syscall::reset(heap_base, POOL_TOP, STACK_BOTTOM, STACK_TOP);
    let sp = build_stack(name, args, &ENV, Some(Aux { phdr: main.phdr, phnum: main.phnum, entry: main.entry as u64, base }));
    let me = sched::current();
    wv(core::ptr::addr_of_mut!(EXITING), false);
    wv(core::ptr::addr_of_mut!(EXIT_CODE), 0);
    wv(core::ptr::addr_of_mut!(RUNNING), true);
    wv(core::ptr::addr_of_mut!(STARTING), false);
    sched::set_proc_main(me);
    // the program's main thread (and the threads it makes, which inherit
    // this): the raised (fast) cores when cpufreq raised any, else every online core
    sched::set_affinity(me, crate::cpufreq::program_mask(sched::online_cpus()));
    let code = unsafe { proc_enter(entry, sp, core::ptr::addr_of_mut!(KCTX)) };
    // back in kernel code: home to core 0 before anything else
    sched::migrate_to_core0();
    let code = if exiting() { exit_code() } else { code };
    // the program is over, however it ended: from here any thread of it that
    // comes to a system call's entry is ended there (syscall::handle)
    wv(core::ptr::addr_of_mut!(EXITING), true);
    // its threads, the card lock, its sockets
    sched::kill_user_threads(me);
    sched::wait_user_threads_off(100);
    sched::set_proc_main(usize::MAX);
    crate::sd::force_unlock();
    crate::rga::force_unlock();
    crate::usb::force_unlock();
    crate::syscall::close_all();
    // its guard pages present again (HOM3OS may use that memory)
    crate::syscall::guards_off();
    // the outcome first, then "not running": whoever sees the program gone
    // reads its real exit code. "Exiting" stays set until the next program
    // starts (which clears it, above). kill_user_threads ends a thread by
    // marking it over: one asleep never wakes, one in the program's own code
    // leaves its core at the next interrupt, but one inside a system call
    // runs on to that call's end, and if the call sleeps on its way the sleep
    // writes "asleep" over "over". Such a thread comes back; with "exiting" still
    // set its next system call ends it, before it can run on in a program that
    // no longer exists.
    wv(core::ptr::addr_of_mut!(LAST_EXIT), code);
    wv(core::ptr::addr_of_mut!(RUNNING), false);
    Ok(code)
}

/// Read a file from the image into the cache (symlinks followed).
pub fn fetch_fs(c: &crate::sd::Card, path: &str) -> Result<&'static [u8], &'static str> {
    let e = crate::h3fs::resolve(path, false).ok_or("no such file on the image")?;
    if e.kind != crate::h3fs::Kind::File {
        return Err("not a file");
    }
    if e.size as usize > CACHE_END - CACHE_BASE - 0x200000 {
        return Err("file larger than the cache");
    }
    let dst = unsafe { core::slice::from_raw_parts_mut(CACHE_BASE as *mut u8, e.size as usize) };
    let n = crate::h3fs::read_range(c, &e, 0, dst)?;
    Ok(&dst[..n])
}

/// `run <name> [args]`: from the filesystem image (absolute path, e.g.
/// /usr/bin/python3), else from the card's program store.
pub fn run(name: &str, args: &[&str], card: Option<&crate::sd::Card>) -> Result<i64, &'static str> {
    if running() {
        return Err("a program is already running (`kill` ends it)");
    }
    // `cd:/dir prog args...`: start with that working directory
    if let Some(dir) = name.strip_prefix("cd:") {
        if args.is_empty() {
            return Err("cd: needs a program after the directory");
        }
        crate::syscall::set_initial_cwd(dir);
        return run(args[0], &args[1..], card);
    }
    let c = card.ok_or("no card to run it from")?;
    if name.starts_with('/') {
        if !crate::h3fs::mounted() {
            return Err("filesystem image not mounted (store needs h3fs.img)");
        }
        let t0 = crate::time::cntpct();
        let data = fetch_fs(c, name)?;
        crate::puts("    ");
        crate::put_u64(data.len() as u64);
        crate::puts(" bytes from the image in ");
        crate::put_u64(crate::time::us_since(t0) / 1000);
        crate::puts(" ms\n");
        return if is_elf(data) { exec_elf(data, name, args, Some(c)) } else { Err("not an ELF") };
    }
    let e = match crate::store::find(c, name) {
        Ok(Some(e)) => e,
        Ok(None) => return Err("not in the program store, nor an absolute path in the image"),
        Err(_) => return Err("program store unreadable"),
    };
    let t0 = crate::time::cntpct();
    let data = crate::store::load(c, &e)?;
    crate::puts("    loaded + verified ");
    crate::put_u64(e.size);
    crate::puts(" bytes in ");
    crate::put_u64(crate::time::us_since(t0) / 1000);
    crate::puts(" ms\n");
    if is_elf(data) { exec_elf(data, name, args, Some(c)) } else { Err("store files must be ELF") }
}

extern "C" fn bg_entry() {
    let n = rv(core::ptr::addr_of!(BG_LEN));
    let line = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(BG_LINE) as *const u8, n) };
    let text = core::str::from_utf8(line).unwrap_or("");
    let mut parts: [&str; 15] = [""; 15];
    let np = split_args(text, &mut parts);
    if np == 0 {
        wv(core::ptr::addr_of_mut!(LAST_EXIT), EXIT_NOT_STARTED);
        wv(core::ptr::addr_of_mut!(STARTING), false);
        return;
    }
    let card = crate::syscall::card();
    let t0 = crate::time::uptime_ms_raw();
    wv(core::ptr::addr_of_mut!(BG_START_MS), t0);
    let r = run(parts[0], &parts[1..np], card.as_ref());
    // a load that failed never reached RUNNING: record that, then stop
    // being busy (the outcome is written before the flag that reveals it)
    if r.is_err() {
        wv(core::ptr::addr_of_mut!(LAST_EXIT), EXIT_NOT_STARTED);
    }
    wv(core::ptr::addr_of_mut!(STARTING), false);
    crate::puts("[bg] ");
    crate::puts(if parts[0].starts_with("cd:") && np > 1 { parts[1] } else { parts[0] });
    match r {
        Ok(code) => {
            crate::puts(" exit code ");
            crate::put_dec(code as u32);
        }
        Err(e) => {
            crate::puts(": ");
            crate::puts(e);
        }
    }
    crate::puts(" after ");
    crate::put_u64(crate::time::uptime_ms_raw().saturating_sub(t0));
    crate::puts(" ms\n");
}

/// `start <path> [args]`: run a program on its own kernel thread so the
/// terminal and the UI stay live. One program at a time.
pub fn start_background(line: &str) -> Result<usize, &'static str> {
    if busy() {
        return Err("a program is already running (`kill` ends it)");
    }
    if !sched::enabled() {
        return Err("threads are off (polled mode): use `run`");
    }
    let b = line.as_bytes();
    let n = b.len().min(255);
    unsafe {
        let dst = core::ptr::addr_of_mut!(BG_LINE) as *mut u8;
        core::ptr::copy_nonoverlapping(b.as_ptr(), dst, n);
    }
    wv(core::ptr::addr_of_mut!(BG_LEN), n);
    wv(core::ptr::addr_of_mut!(STARTING), true);
    match sched::spawn("app", 1, bg_entry) {
        Some(id) => Ok(id),
        None => {
            wv(core::ptr::addr_of_mut!(STARTING), false);
            Err("no free kernel thread slot")
        }
    }
}

/// Seconds the background program has been running (0 when none).
pub fn uptime_s() -> u64 {
    if !running() {
        return 0;
    }
    crate::time::uptime_ms_raw().saturating_sub(rv(core::ptr::addr_of!(BG_START_MS))) / 1000
}
