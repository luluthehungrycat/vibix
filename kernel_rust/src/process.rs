//! process.rs — Multi-process scheduler
//!
//! Provides: Process, ProcessState, ProcessTable, spawn_init(),
//! start_scheduler(), scheduler_tick(), sched_next().
//! Phase 2: idle process (PID 2), fork (8), exec (9), waitpid (10).

use crate::gdt;
use crate::paging;
use crate::pmm::PmmAllocator;

const MAX_PROCS: usize = 64;
const KERNEL_STACK_SIZE: usize = 12288; // 12 KB (3 pages)
pub const USER_CODE_ADDR: u64 = 0x2000000;
const FLAT_USER_LIMIT: u64 = BRK_START;
const EXEC_VECTOR_MAX: usize = 32;
const EXEC_STRING_BYTES_MAX: usize = 2048;

/// BRK start address (shared constant for per-process brk)
pub const BRK_START: u64 = 0x500_0000; // Start well above the ELF and flat-binary stacks
pub const BRK_MAX: u64 = 0x1000_0000;
// SIGINT constant moved to signal.rs (crate::signal::SIGINT)
pub const WNOHANG: u64 = 1;

/// Idle process entry — runs in kernel mode, halts forever.
extern "C" fn idle_entry() -> ! {
    loop {
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum ProcessState {
    Ready = 0,
    Running = 1,
    Blocked = 2,
    Zombie = 3,
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct Process {
    pub pid: u64,
    pub pml4_phys: u64,
    pub state: ProcessState,
    pub entry: u64,
    pub user_rsp: u64,
    pub kernel_stack_top: u64,
    pub kernel_rsp: u64,
    pub kernel_stack_base: u64,
    pub parent_pid: u64,
    /// Process group (job). fork inherits it; setpgid (36) changes it.
    /// Ctrl-C signals the terminal's foreground group (vfs/tty.rs).
    pub pgid: u64,
    pub exit_code: u64,
    pub wait_for_pid: u64,
    /// Kernel object this process sleeps on while Blocked in a pipe read or
    /// write (0 = none). See `block_current_on` / `wake_channel`.
    pub wait_channel: u64,
    pub brk: u64,
    pub errno: i64,
    pub sig_pending: u64, // bitmask: bit N = signal N pending
    pub sigactions: [crate::signal::SigAction; 32],
    pub in_signal: bool,
    pub sigframe_rsp: u64,
    pub stack_low: u64,
    pub name: [u8; 32],
    pub fd_table: crate::vfs::FdTable,
    pub cwd: [u8; 256],
}

pub struct ProcessTable {
    pub slots: [Option<Process>; MAX_PROCS],
    pub next_pid: u64,
    pub count: usize,
}

// Singleton accessed only with interrupts disabled
static mut PROCESS_TABLE: ProcessTable = ProcessTable {
    slots: [const { None }; MAX_PROCS],
    next_pid: 1,
    count: 0,
};
static mut CURRENT_PID: u64 = 0;

// Assembly globals

extern "C" {
    pub static mut current_proc_kernel_rsp: u64;
}

#[repr(C)]
pub struct SyscallSavedState {
    pub rsp: u64,
    pub rflags: u64,
    pub rip: u64,
    pub entry_rdi: u64,
    pub entry_rsi: u64,
    pub entry_rdx: u64,
}

#[derive(Clone, Copy, Default)]
struct UserStringRef { offset: u16 }

struct ExecVectors {
    bytes: [u8; EXEC_STRING_BYTES_MAX],
    used: usize,
    argv: [UserStringRef; EXEC_VECTOR_MAX],
    argc: usize,
    envp: [UserStringRef; EXEC_VECTOR_MAX],
    envc: usize,
}

impl ExecVectors {
    const fn new() -> Self {
        Self { bytes: [0; EXEC_STRING_BYTES_MAX], used: 0,
            argv: [UserStringRef { offset: 0 }; EXEC_VECTOR_MAX], argc: 0,
            envp: [UserStringRef { offset: 0 }; EXEC_VECTOR_MAX], envc: 0 }
    }
}

/// True if every byte of `[addr, addr + len)` is a user-space address whose
/// page is present and user-accessible in the current address space. Syscalls
/// check user buffers with this before any vnode op copies through them, so a
/// kernel address cannot be passed off as a buffer (pipes, tty and tmpfs
/// would otherwise copy kernel memory in or out). User pages are mapped
/// writable today, so presence + user access also covers copies into them.
pub fn user_range_ok(addr: u64, len: u64) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = addr.checked_add(len) else { return false };
    if addr < USER_CODE_ADDR || end > crate::elf::USER_ADDR_LIMIT {
        return false;
    }
    let mut page = addr & !0xFFF;
    while page < end {
        if !crate::paging::is_user_accessible(page) {
            return false;
        }
        page += 0x1000;
    }
    true
}

fn user_byte(addr: u64) -> Result<u8, i64> {
    if addr < USER_CODE_ADDR
        || addr >= crate::elf::USER_ADDR_LIMIT
        || !crate::paging::is_user_accessible(addr)
    {
        return Err(-14); // EFAULT
    }
    Ok(unsafe { core::ptr::read(addr as *const u8) })
}

fn user_word_with<F>(addr: u64, read_byte: &F) -> Result<u64, i64>
where
    F: Fn(u64) -> Result<u8, i64>,
{
    let mut bytes = [0u8; 8];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = read_byte(addr.checked_add(i as u64).ok_or(-14)?)?;
    }
    Ok(u64::from_ne_bytes(bytes))
}

fn copy_exec_vector(vectors: &mut ExecVectors, source: u64, env: bool) -> Result<(), i64> {
    copy_exec_vector_with(vectors, source, env, &user_byte)
}

fn copy_exec_vector_with<F>(
    vectors: &mut ExecVectors,
    source: u64,
    env: bool,
    read_byte: &F,
) -> Result<(), i64>
where
    F: Fn(u64) -> Result<u8, i64>,
{
    if source == 0 { return Ok(()); }
    let mut index = 0usize;
    loop {
        let slot = source.checked_add((index as u64).checked_mul(8).ok_or(-14)?).ok_or(-14)?;
        let string = user_word_with(slot, read_byte)?;
        if string == 0 { return Ok(()); }
        if index == EXEC_VECTOR_MAX { return Err(-7); } // E2BIG
        let start = vectors.used;
        loop {
            if vectors.used == EXEC_STRING_BYTES_MAX { return Err(-7); }
            let byte = read_byte(string.checked_add((vectors.used - start) as u64).ok_or(-14)?)?;
            vectors.bytes[vectors.used] = byte;
            vectors.used += 1;
            if byte == 0 { break; }
        }
        let item = UserStringRef { offset: start as u16 };
        if env { vectors.envp[index] = item; } else { vectors.argv[index] = item; }
        index += 1;
        if env { vectors.envc = index; } else { vectors.argc = index; }
    }
}

#[cfg(feature = "debug")]
fn exec_vector_fixture_byte(addr: u64) -> Result<u8, i64> {
    match addr {
        0x1000..=0x1007 => Ok([0x00, 0x20, 0, 0, 0, 0, 0, 0][(addr - 0x1000) as usize]),
        0x1008..=0x100f => Ok(0),
        0x2000..=0x2004 => Ok(*b"prog\0".get((addr - 0x2000) as usize).unwrap()),
        0x3000..=0x37ff => Ok(b'x'),
        0x6000..=0x6007 => Ok([0x00, 0x30, 0, 0, 0, 0, 0, 0][(addr - 0x6000) as usize]),
        0x4000..=0x4107 => {
            let index = ((addr - 0x4000) / 8) as usize;
            let byte = ((addr - 0x4000) % 8) as usize;
            Ok(if byte == 0 { 0x00 } else if byte == 1 { 0x50 } else if index < 33 { 0 } else { 0 })
        }
        0x5000..=0x5001 => Ok([b'x', 0][(addr - 0x5000) as usize]),
        _ => Err(-14),
    }
}

#[cfg(feature = "debug")]
#[inline(never)]
pub fn test_exec_vector_inputs(serial: &mut crate::serial::SerialPort) -> bool {
    serial.writestrs(&["EXEC ABI TEST: input fixture begin\n"]);
    let fixture_probe = exec_vector_fixture_byte(0x1000);
    serial.writestrs(&[if fixture_probe == Ok(0) { "EXEC ABI TEST: fixture reader PASS\n" } else { "EXEC ABI TEST: fixture reader FAIL\n" }]);
    let valid = unsafe { &mut *core::ptr::addr_of_mut!(EXEC_INPUT_VALID) };
    *valid = ExecVectors::new();
    let valid_ok = copy_exec_vector_with(valid, 0x1000, false, &exec_vector_fixture_byte).is_ok()
        && valid.argc == 1
        && valid.used == 5
        && &valid.bytes[..5] == b"prog\0";
    serial.writestrs(&["EXEC ABI TEST: valid input checked\n"]);
    let empty_ok = copy_exec_vector_with(valid, 0, true, &exec_vector_fixture_byte).is_ok()
        && valid.envc == 0;
    serial.writestrs(&["EXEC ABI TEST: empty input checked\n"]);
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(EXEC_INPUT_SCRATCH) };
    *scratch = ExecVectors::new();
    let invalid_pointer = copy_exec_vector_with(scratch, 0x9000, false, &exec_vector_fixture_byte) == Err(-14);
    serial.writestrs(&["EXEC ABI TEST: invalid pointer checked\n"]);
    *scratch = ExecVectors::new();
    let unterminated_string = copy_exec_vector_with(scratch, 0x6000, false, &exec_vector_fixture_byte) == Err(-7);
    serial.writestrs(&["EXEC ABI TEST: unterminated string checked\n"]);
    *scratch = ExecVectors::new();
    let unterminated_vector = copy_exec_vector_with(scratch, 0x4000, false, &exec_vector_fixture_byte) == Err(-7);
    serial.writestrs(&["EXEC ABI TEST: unterminated vector checked\n"]);
    let ok = valid_ok && empty_ok && invalid_pointer && unterminated_string && unterminated_vector;
    serial.writestrs(&[if ok { "EXEC ABI TEST: input vectors PASS\n" } else { "EXEC ABI TEST: input vectors FAIL\n" }]);
    ok
}

#[cfg(feature = "debug")]
#[inline(never)]
pub fn test_exec_vector_layout(image: &FlatImage, pmm: &mut PmmAllocator, serial: &mut crate::serial::SerialPort) -> bool {
    serial.writestrs(&["EXEC ABI TEST: stack layout fixture begin\n"]);
    let vectors = unsafe { &mut *core::ptr::addr_of_mut!(EXEC_LAYOUT_VECTORS) };
    vectors.bytes[..15].copy_from_slice(b"prog\0alpha\0K=V\0");
    vectors.used = 15;
    vectors.argv[0] = UserStringRef { offset: 0 };
    vectors.argv[1] = UserStringRef { offset: 5 };
    vectors.argc = 2;
    vectors.envp[0] = UserStringRef { offset: 11 };
    vectors.envc = 1;
    let layout = install_exec_vectors(&vectors, image.root.phys, image.stack_low, image.user_rsp);
    let mut ok = false;
    if let Ok((rsp, argv, envp)) = layout {
        let permissions_ok = paging::is_user_accessible_in_pml4(USER_CODE_ADDR, image.root.phys)
            && paging::is_user_accessible_in_pml4(image.stack_low, image.root.phys)
            && !paging::is_user_accessible_in_pml4(0x0020_0000, image.root.phys);
        let saved_cr3 = paging::read_cr3();
        unsafe { paging::write_cr3(image.root.phys); }
        let words = rsp as *const u64;
        let stack_argc = unsafe { words.read() };
        let stack_argv0 = unsafe { words.add(1).read() };
        ok = permissions_ok
            && rsp & 0xf == 0
            && argv == rsp + 8
            && envp == rsp + 8 * 4
            && stack_argc == 2 && stack_argv0 == image.user_rsp - 15
            && unsafe { core::slice::from_raw_parts((image.user_rsp - 15) as *const u8, 15) == b"prog\0alpha\0K=V\0" }
            && unsafe { words.add(3).read() == 0 && words.add(4).read() == image.user_rsp - 4 && words.add(5).read() == 0 };
        unsafe { paging::write_cr3(saved_cr3); }
    }
    // Empty vectors remain valid and expose one null word for each vector.
    if ok {
        let empty = unsafe { &mut *core::ptr::addr_of_mut!(EXEC_LAYOUT_EMPTY_VECTORS) };
        if let Ok((rsp, argv, envp)) = install_exec_vectors(&empty, image.root.phys, image.stack_low, image.user_rsp) {
            let saved_cr3 = paging::read_cr3();
            unsafe { paging::write_cr3(image.root.phys); }
            let words = rsp as *const u64;
            ok = unsafe { words.read() == 0 && (argv as *const u64).read() == 0 && (envp as *const u64).read() == 0 };
            unsafe { paging::write_cr3(saved_cr3); }
        } else { ok = false; }
    }
    let flat_ok = ok;
    let elf_fixture = crate::elf::build_rollback_elf(false);
    let mut elf_ok = false;
    if let Some(elf_data) = elf_fixture {
        let elf_bytes = unsafe { core::slice::from_raw_parts(elf_data, 0x1008) };
        if let Ok(elf_image) = crate::elf::build_exec_image_quiet(elf_bytes, pmm) {
            if let Ok((rsp, argv, envp)) = install_exec_vectors(
                &vectors, elf_image.root.phys, elf_image.stack_low, elf_image.user_rsp,
            ) {
                let saved_cr3 = paging::read_cr3();
                unsafe { paging::write_cr3(elf_image.root.phys); }
                let words = rsp as *const u64;
                elf_ok = rsp & 0xf == 0
                    && argv == rsp + 8
                    && envp == rsp + 32
                    && paging::translate(rsp).is_some()
                    && unsafe { words.read() == 2 && words.add(1).read() != 0 && words.add(4).read() != 0 };
                unsafe { paging::write_cr3(saved_cr3); }
            }
            paging::destroy_uncommitted_pml4(elf_image.root, pmm);
        }
        crate::kmm::kfree(elf_data);
    }
    ok = flat_ok && elf_ok;
    serial.writestrs(&[if ok { "EXEC ABI TEST: flat/ELF stack vectors PASS\n" } else { "EXEC ABI TEST: flat/ELF stack vectors FAIL\n" }]);
    ok
}

/// Copy caller vectors while the old address space is still active, then lay
/// out argc/argv/envp and their strings in the new image's bounded user stack.
fn install_exec_vectors(vectors: &ExecVectors, root: u64, stack_low: u64, stack_top: u64)
    -> Result<(u64, u64, u64), i64> {
    let table_words = 1usize.checked_add(vectors.argc).and_then(|n| n.checked_add(1))
        .and_then(|n| n.checked_add(vectors.envc)).and_then(|n| n.checked_add(1)).ok_or(-7)?;
    let table_bytes = table_words.checked_mul(8).ok_or(-7)?;
    let strings_start = stack_top.checked_sub(vectors.used as u64).ok_or(-7)?;
    let table_unaligned = strings_start.checked_sub(table_bytes as u64).ok_or(-7)?;
    let rsp = table_unaligned & !0xf;
    if rsp < stack_low { return Err(-7); }
    let argv_addr = rsp.checked_add(8).ok_or(-7)?;
    let envp_addr = argv_addr.checked_add(((vectors.argc + 1) * 8) as u64).ok_or(-7)?;
    let saved_cr3 = crate::paging::read_cr3();
    let saved_if: u64;
    unsafe {
        core::arch::asm!("pushfq; pop {}; cli", out(reg) saved_if, options(nostack));
        crate::paging::write_cr3(root);
        let words = rsp as *mut u64;
        words.write(vectors.argc as u64);
        for i in 0..vectors.argc {
            let item = vectors.argv[i];
            words.add(1 + i).write(strings_start + item.offset as u64);
        }
        words.add(1 + vectors.argc).write(0);
        let env_start = 2 + vectors.argc;
        for i in 0..vectors.envc {
            let item = vectors.envp[i];
            words.add(env_start + i).write(strings_start + item.offset as u64);
        }
        words.add(env_start + vectors.envc).write(0);
        if vectors.used != 0 {
            core::ptr::copy_nonoverlapping(vectors.bytes.as_ptr(), strings_start as *mut u8, vectors.used);
        }
        crate::paging::write_cr3(saved_cr3);
        if saved_if & 0x200 != 0 { core::arch::asm!("sti", options(nomem, nostack)); }
    }
    Ok((rsp, argv_addr, envp_addr))
}

extern "C" {
    pub static mut syscall_state: SyscallSavedState;
}

extern "C" {
    pub static mut should_schedule: u8;
}

#[cfg(feature = "debug")]
static mut EXEC_SCHEDULE_TEST_PENDING: u8 = 0;

// --- Helpers ---

pub fn current_pid() -> u64 {
    unsafe { CURRENT_PID }
}

/// DEBUG fixtures only: pretend `pid` is running (vfs/tty.rs self-test).
#[cfg(feature = "debug")]
pub fn debug_set_current_pid(pid: u64) {
    set_current_pid(pid);
}

fn set_current_pid(pid: u64) {
    unsafe {
        CURRENT_PID = pid;
    }
}

pub fn process(pid: u64) -> &'static Process {
    unsafe {
        for slot in &PROCESS_TABLE.slots {
            if let Some(p) = slot {
                if p.pid == pid {
                    return p;
                }
            }
        }
        panic!("process {} not found", pid);
    }
}

pub fn process_mut(pid: u64) -> &'static mut Process {
    unsafe {
        for slot in &mut PROCESS_TABLE.slots {
            if let Some(p) = slot {
                if p.pid == pid {
                    return p;
                }
            }
        }
        panic!("process {} not found", pid);
    }
}

/// Return a live process for optional ownership lookups.
///
/// Unlike `process_mut`, this is safe for stale PID references held by
/// subsystems such as the TTY line discipline.
pub fn process_mut_if(pid: u64) -> Option<&'static mut Process> {
    unsafe {
        for slot in &mut PROCESS_TABLE.slots {
            if let Some(p) = slot {
                if p.pid == pid {
                    return Some(p);
                }
            }
        }
        None
    }
}

/// setpgid(pid, pgid) (syscall 36): put `pid` (0 = the caller), which must
/// be the caller or one of its children, into group `pgid` (0 = its own
/// PID). The group must be the target's own PID (a new group) or an existing
/// group with a member that is the caller or one of its children, or, when
/// a process moves itself, one of its siblings (a pipeline stage joining the
/// group its first stage started, before the shell gets to do it). A member
/// that has exited but is not reaped yet still counts: a pipeline's first
/// stage may finish before the shell forks the next one, and the later
/// stages must still join its group.
/// Returns 0, -ESRCH (3) or -EPERM (1).
pub fn sys_setpgid(pid: u64, pgid: u64, _a3: u64, _a4: u64) -> u64 {
    let caller = current_pid();
    let target = if pid == 0 { caller } else { pid };
    let pgid = if pgid == 0 { target } else { pgid };
    let ok_target = match process_mut_if(target) {
        Some(p) => p.state != ProcessState::Zombie && (p.pid == caller || p.parent_pid == caller),
        None => false,
    };
    if !ok_target || target <= 2 {
        return (-3i64) as u64;
    }
    if pgid != target {
        // Siblings count only when the caller moves itself and has a real
        // parent (not PID 1's own parent, the idle task).
        let sibling_parent = match process_mut_if(caller) {
            Some(p) if target == caller && p.parent_pid > 2 => p.parent_pid,
            _ => 0,
        };
        let mut joinable = false;
        unsafe {
            for slot in PROCESS_TABLE.slots.iter() {
                if let Some(p) = slot {
                    let related = p.pid == caller
                        || p.parent_pid == caller
                        || (sibling_parent != 0 && p.parent_pid == sibling_parent);
                    if p.pgid == pgid && related && p.pid > 2 {
                        joinable = true;
                    }
                }
            }
        }
        if !joinable {
            return (-1i64) as u64;
        }
    }
    if let Some(p) = process_mut_if(target) {
        p.pgid = pgid;
    }
    0
}

/// getpgid(pid) (syscall 37): the group of `pid` (0 = the caller), or -ESRCH.
pub fn sys_getpgid(pid: u64, _a2: u64, _a3: u64, _a4: u64) -> u64 {
    let target = if pid == 0 { current_pid() } else { pid };
    match process_mut_if(target) {
        Some(p) if p.state != ProcessState::Zombie => p.pgid,
        _ => (-3i64) as u64,
    }
}

/// The name `ps` shows for an image loaded from `path`: its last component
/// (trailing slashes ignored), cut to 31 bytes and NUL-padded.
fn program_name(path: &[u8]) -> [u8; 32] {
    // `/bin/cat/` resolves to the same file as `/bin/cat`.
    let end = path.iter().rposition(|&b| b != b'/').map_or(0, |last| last + 1);
    let path = &path[..end];
    let base = match path.iter().rposition(|&b| b == b'/') {
        Some(slash) => &path[slash + 1..],
        None => path,
    };
    let mut name = [0u8; 32];
    let len = core::cmp::min(base.len(), name.len() - 1);
    name[..len].copy_from_slice(&base[..len]);
    name
}

/// Size of one record written by `getprocs` (38).
pub const PROC_RECORD_SIZE: usize = 48;

/// getprocs(buf, len) (syscall 38): describe every process in the table.
///
/// Writes as many 48-byte records as fit in `len` bytes, in table order:
/// `u32 pid, u32 ppid, u32 pgid, u32 state` (0 ready, 1 running,
/// 2 blocked, 3 zombie) then the NUL-padded 32-byte program name.
/// Returns the number of processes in the table, which is larger than the
/// number written when the buffer was too small. -EFAULT if the buffer is
/// not user memory.
pub fn sys_getprocs(buf: u64, len: u64, _a3: u64, _a4: u64) -> u64 {
    if !user_range_ok(buf, len) {
        return (-14i64) as u64;
    }
    let capacity = (len as usize) / PROC_RECORD_SIZE;
    let mut total = 0usize;
    unsafe {
        for p in PROCESS_TABLE.slots.iter().flatten() {
            if total < capacity {
                let mut record = [0u8; PROC_RECORD_SIZE];
                record[0..4].copy_from_slice(&(p.pid as u32).to_le_bytes());
                record[4..8].copy_from_slice(&(p.parent_pid as u32).to_le_bytes());
                record[8..12].copy_from_slice(&(p.pgid as u32).to_le_bytes());
                record[12..16].copy_from_slice(&(p.state as u32).to_le_bytes());
                record[16..48].copy_from_slice(&p.name);
                let dst = (buf as *mut u8).add(total * PROC_RECORD_SIZE);
                core::ptr::copy_nonoverlapping(record.as_ptr(), dst, PROC_RECORD_SIZE);
            }
            total += 1;
        }
    }
    total as u64
}

/// Whether group `pgid` exists: it has a user process other than PID 1 that
/// is not reaped yet (an exited, unreaped member counts, as for setpgid).
pub fn group_exists(pgid: u64) -> bool {
    unsafe {
        PROCESS_TABLE.slots.iter().flatten().any(|p| p.pgid == pgid && p.pid > 2)
    }
}

/// Raise `sig` in every live member of group `pgid` and wake the blocked
/// ones (their call returns -EAGAIN and the signal is taken on the way back
/// to user mode). PID 1 and the idle task are never signalled this way.
/// Returns how many processes were signalled.
pub fn signal_group(pgid: u64, sig: u64) -> usize {
    let mut count = 0;
    unsafe {
        for slot in PROCESS_TABLE.slots.iter_mut() {
            if let Some(p) = slot {
                if p.pgid == pgid && p.pid > 2 && p.state != ProcessState::Zombie {
                    p.sig_pending |= 1 << sig;
                    if p.state == ProcessState::Blocked {
                        p.state = ProcessState::Ready;
                    }
                    count += 1;
                }
            }
        }
        if count > 0 {
            core::ptr::write_volatile(&raw mut should_schedule, 1);
        }
    }
    count
}

/// Mark a process as a zombie and wake its parent when that parent is blocked
/// in waitpid for this child. The saved syscall frame resumes with a zero
/// result so waitpid can retry and reap the child exactly once.
///
/// The process's descriptors are closed here, not when the parent reaps it.
/// A pipe reader must see end-of-file as soon as the last writer exits, even
/// while the shell is still waiting for another stage of the pipeline.
pub fn mark_zombie(pid: u64, exit_code: u64) {
    // Lifecycle evidence for harnesses, printed for exit() and for signal
    // deaths alike (status 128 + signal, e.g. 130 for SIGINT, 141 for
    // SIGPIPE). Full decimal PID: PIDs grow monotonically past 99.
    {
        use core::fmt::Write;
        let mut serial = crate::serial::SerialPort::new();
        let _ = write!(serial, "VIBIX: PID {} exited with code {}\n", pid, exit_code);
    }
    let parent_pid = {
        let proc = process_mut(pid);
        proc.state = ProcessState::Zombie;
        proc.exit_code = exit_code;
        proc.wait_channel = 0;
        cleanup_fds(proc);
        proc.parent_pid
    };

    if parent_pid == 0 {
        return;
    }
    let Some(parent) = process_mut_if(parent_pid) else {
        return;
    };
    if parent.state == ProcessState::Blocked && parent.wait_for_pid == pid {
        if parent.kernel_rsp != 0 {
            unsafe {
                core::ptr::write_volatile(parent.kernel_rsp as *mut u64, 0);
            }
        }
        parent.state = ProcessState::Ready;
        parent.wait_for_pid = 0;
    }
}

/// DEBUG builds dump scheduler frames in full for this many scheduler events,
/// then mute those dumps (and the asm IRQ/SYSCALL frame dumps). A full dump
/// per timer tick takes longer than the tick at 115200 baud, which starved
/// user space and made DEBUG shell tests time out. `scheduler_evidence`
/// events are not affected.
#[cfg(feature = "debug")]
const DEBUG_TRACE_EVENTS: u32 = 64;
#[cfg(feature = "debug")]
static mut DEBUG_TRACE_COUNT: u32 = 0;
#[cfg(feature = "debug")]
extern "C" {
    static mut debug_trace_enabled: u8;
}

/// Count one traced scheduler event. Returns whether it should be traced;
/// the first event past the budget prints a notice and mutes tracing.
fn debug_trace_event() -> bool {
    #[cfg(feature = "debug")]
    unsafe {
        let count = core::ptr::read_volatile(&raw const DEBUG_TRACE_COUNT);
        if count > DEBUG_TRACE_EVENTS {
            return false;
        }
        core::ptr::write_volatile(&raw mut DEBUG_TRACE_COUNT, count + 1);
        if count == DEBUG_TRACE_EVENTS {
            core::ptr::write_volatile(&raw mut debug_trace_enabled, 0);
            let mut serial = crate::serial::SerialPort::new();
            serial.writestrs(&["DBG trace: frame dumps muted after 64 scheduler events\n"]);
            return false;
        }
        true
    }
    #[cfg(not(feature = "debug"))]
    false
}

/// Whether per-event DEBUG frame dumps are still enabled.
fn debug_trace_active() -> bool {
    #[cfg(feature = "debug")]
    unsafe {
        core::ptr::read_volatile(&raw const DEBUG_TRACE_COUNT) <= DEBUG_TRACE_EVENTS
    }
    #[cfg(not(feature = "debug"))]
    false
}

/// Block the current process until `wake_channel(channel)` runs.
///
/// The caller returns `-EAGAIN` from its syscall. The process resumes with
/// that value after the wakeup and retries the call, which then sees the new
/// state (data, space, or a closed peer). `channel` is any non-zero kernel
/// address that identifies the object, for example a pipe buffer.
pub fn block_current_on(channel: u64) {
    let pid = current_pid();
    if pid == 0 || channel == 0 {
        return;
    }
    let proc = process_mut(pid);
    proc.wait_channel = channel;
    proc.state = ProcessState::Blocked;
    unsafe {
        core::ptr::write_volatile(&raw mut should_schedule, 1);
    }
}

/// Make every process blocked on `channel` runnable. Returns how many woke.
pub fn wake_channel(channel: u64) -> usize {
    if channel == 0 {
        return 0;
    }
    let mut woken = 0;
    unsafe {
        let table = &mut *core::ptr::addr_of_mut!(PROCESS_TABLE);
        for proc in table.slots.iter_mut().flatten() {
            if proc.wait_channel == channel {
                proc.wait_channel = 0;
                if proc.state == ProcessState::Blocked {
                    proc.state = ProcessState::Ready;
                    woken += 1;
                }
            }
        }
        if woken != 0 {
            core::ptr::write_volatile(&raw mut should_schedule, 1);
        }
    }
    woken
}

pub fn set_syscall_kstack(rsp: u64) {
    unsafe {
        current_proc_kernel_rsp = rsp;
    }
}

// --- Frame builder ---

/// Build a synthetic register frame on the kernel stack.
///
/// Frame layout (matching irq_common pop order):
///   kernel_rsp → [RAX, RCX, RDX, RBX, RBP, RSI, RDI,
///                 R8, R9, R10, R11, R12, R13, R14, R15,
///                 int_no=0, err_code=0,
///                 RIP, CS=0x23, RFLAGS=0x202, user_RSP, SS=0x1B]
///
/// Returns kernel_rsp (pointer to RAX slot).
fn build_init_frame(kernel_stack_top: u64, user_entry: u64, user_rsp: u64, command_id: u64) -> u64 {
    unsafe {
        let ptr = kernel_stack_top as *mut u64;

        // Build frame from HIGH address downward (last pushed = lowest addr).
        // iretq frame (highest addresses — popped last by iretq)
        ptr.sub(1).write(0x1Bu64); // SS
        ptr.sub(2).write(user_rsp); // user RSP
        ptr.sub(3).write(0x202u64); // RFLAGS (IF enabled)
        ptr.sub(4).write(0x23u64); // CS (user code | 3)
        ptr.sub(5).write(user_entry); // RIP

        // int_no + err_code
        ptr.sub(6).write(0u64); // err_code (dummy)
        ptr.sub(7).write(0u64); // int_no

        // GPRs — written high-to-low: R15 is at top-64 (highest),
        // RAX is at top-176 (lowest = kernel_rsp).
        // This matches the order in context_switch.asm which pops rax first.
        ptr.sub(8).write(0u64); // R15
        ptr.sub(9).write(0u64); // R14
        ptr.sub(10).write(0u64); // R13
        ptr.sub(11).write(0u64); // R12
        ptr.sub(12).write(0u64); // R11
        ptr.sub(13).write(0u64); // R10
        ptr.sub(14).write(0u64); // R9
        ptr.sub(15).write(0u64); // R8
        ptr.sub(16).write(command_id); // RDI = command selector
        ptr.sub(17).write(0u64); // RSI
        ptr.sub(18).write(0u64); // RBP
        ptr.sub(19).write(0u64); // RBX
        ptr.sub(20).write(0u64); // RDX
        ptr.sub(21).write(0u64); // RCX
        ptr.sub(22).write(0u64); // RAX

        ptr.sub(22) as u64 // = kernel_rsp (points at RAX)
    }
}

/// Build a synthetic register frame for the child of a fork().
/// Uses syscall_state saved at fork syscall entry so the child
/// returns to the instruction after the fork syscall with RAX=0.
fn build_fork_frame(kstack_top: u64) -> u64 {
    unsafe {
        let ptr = kstack_top as *mut u64;

        // iretq frame (highest addresses)
        ptr.sub(1).write(0x1Bu64); // SS
        ptr.sub(2).write(syscall_state.rsp); // user RSP
        ptr.sub(3).write(0x202u64); // RFLAGS (IF=1)
        ptr.sub(4).write(0x23u64); // CS (user code | 3)
        ptr.sub(5).write(syscall_state.rip); // RIP (after fork)

        // int_no + err_code
        ptr.sub(6).write(0u64); // err_code (dummy)
        ptr.sub(7).write(0u64); // int_no

        // GPRs — written high-to-low
        ptr.sub(8).write(0u64); // R15
        ptr.sub(9).write(0u64); // R14
        ptr.sub(10).write(0u64); // R13
        ptr.sub(11).write(0u64); // R12
        ptr.sub(12).write(0u64); // R11
        ptr.sub(13).write(0u64); // R10
        ptr.sub(14).write(0u64); // R9
        ptr.sub(15).write(0u64); // R8
        ptr.sub(16).write(0u64); // RDI
        ptr.sub(17).write(0u64); // RSI
        ptr.sub(18).write(0u64); // RBP
        ptr.sub(19).write(0u64); // RBX
        ptr.sub(20).write(0u64); // RDX
        ptr.sub(21).write(0u64); // RCX
        ptr.sub(22).write(0u64); // RAX = 0 (child gets 0)

        ptr.sub(22) as u64 // kernel_rsp = address of RAX slot
    }
}

// --- Binary loader ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatLoadError {
    InvalidSize,
    AddressOverflow,
    Oversize,
    Oom,
    MappingCollision,
}

pub struct FlatImage {
    pub root: paging::Pml4Handle,
    pub user_rsp: u64,
    pub stack_low: u64,
}

/// Build a flat image and its post-code stack under a fresh, uncommitted root.
/// The old address space is never touched by this builder.
// Keep this transaction's stack frame bounded; DEBUG kernel_main runs on a
// fixed 16 KiB bootstrap stack.
#[inline(never)]
fn build_flat_image_inner(
    data: *const u8,
    size: usize,
    pmm: &mut PmmAllocator,
    fail_after_allocations: Option<usize>,
) -> Result<FlatImage, FlatLoadError> {
    if data.is_null() || size == 0 {
        return Err(FlatLoadError::InvalidSize);
    }
    let size_u64 = u64::try_from(size).map_err(|_| FlatLoadError::AddressOverflow)?;
    let rounded = size_u64
        .checked_add(0xfff)
        .ok_or(FlatLoadError::AddressOverflow)?;
    let pages_needed = rounded / 0x1000;
    let pages = core::cmp::max(pages_needed, 2);
    let code_bytes = pages
        .checked_mul(0x1000)
        .ok_or(FlatLoadError::AddressOverflow)?;
    let stack_addr = USER_CODE_ADDR
        .checked_add(code_bytes)
        .ok_or(FlatLoadError::AddressOverflow)?;
    let stack_end = stack_addr
        .checked_add(0x1000)
        .ok_or(FlatLoadError::AddressOverflow)?;
    if stack_end > FLAT_USER_LIMIT {
        return Err(FlatLoadError::Oversize);
    }
    if paging::overlaps_kernel_scratch(USER_CODE_ADDR, stack_end) {
        return Err(FlatLoadError::Oversize);
    }

    let root = paging::create_pml4(pmm, false).ok_or(FlatLoadError::Oom)?;
    let mut bytes_left = size;
    let mut src_offset = 0usize;
    let mut virt_addr = USER_CODE_ADDR;
    let mut allocations = 0usize;

    for _ in 0..pages {
        if fail_after_allocations == Some(allocations) {
            paging::destroy_uncommitted_pml4(root, pmm);
            return Err(FlatLoadError::Oom);
        }
        let page = pmm.alloc();
        allocations += 1;
        if page.is_null() {
            paging::destroy_uncommitted_pml4(root, pmm);
            return Err(FlatLoadError::Oom);
        }
        let copy_len = core::cmp::min(bytes_left, 0x1000);
        unsafe {
            // PMM pages may retain bytes from an earlier owner.  Clear every
            // newly allocated code page before copying, including pages with
            // no source bytes, so flat BSS/tails cannot expose stale data.
            core::ptr::write_bytes(page, 0, 0x1000);
            if copy_len != 0 {
                core::ptr::copy_nonoverlapping(data.add(src_offset), page, copy_len);
            }
        }
        if !paging::try_map_4k_target(
            virt_addr,
            page as u64,
            paging::PAGE_USER_RW,
            pmm,
            root.phys,
        ) {
            pmm.free(page);
            paging::destroy_uncommitted_pml4(root, pmm);
            return Err(FlatLoadError::MappingCollision);
        }
        paging::invlpg(virt_addr);
        src_offset = src_offset
            .checked_add(0x1000)
            .ok_or_else(|| {
                paging::destroy_uncommitted_pml4(root, pmm);
                FlatLoadError::AddressOverflow
            })?;
        virt_addr = virt_addr
            .checked_add(0x1000)
            .ok_or_else(|| {
                paging::destroy_uncommitted_pml4(root, pmm);
                FlatLoadError::AddressOverflow
            })?;
        bytes_left = bytes_left.saturating_sub(0x1000);
    }

    if fail_after_allocations == Some(allocations) {
        paging::destroy_uncommitted_pml4(root, pmm);
        return Err(FlatLoadError::Oom);
    }
    let stack_page = pmm.alloc();
    if stack_page.is_null() {
        paging::destroy_uncommitted_pml4(root, pmm);
        return Err(FlatLoadError::Oom);
    }
    if !paging::try_map_4k_target(
        stack_addr,
        stack_page as u64,
        paging::PAGE_USER_RW,
        pmm,
        root.phys,
    ) {
        pmm.free(stack_page);
        paging::destroy_uncommitted_pml4(root, pmm);
        return Err(FlatLoadError::MappingCollision);
    }
    paging::invlpg(stack_addr);
    Ok(FlatImage {
        root,
        user_rsp: stack_end,
        stack_low: stack_addr,
    })
}

pub fn build_flat_image(
    data: *const u8,
    size: usize,
    pmm: &mut PmmAllocator,
) -> Result<FlatImage, FlatLoadError> {
    build_flat_image_inner(data, size, pmm, None)
}

#[cfg(feature = "debug")]
fn build_flat_image_with_failure(
    data: *const u8,
    size: usize,
    pmm: &mut PmmAllocator,
    fail_after_allocations: usize,
) -> Result<FlatImage, FlatLoadError> {
    build_flat_image_inner(data, size, pmm, Some(fail_after_allocations))
}

#[cfg(feature = "debug")]
static FLAT_ROLLBACK_DATA: [u8; 0x1001] = [0x90; 0x1001];

#[cfg(feature = "debug")]
static FLAT_SMALL_DATA: [u8; 1] = [0xCC];
#[cfg(feature = "debug")]
static mut EXEC_LAYOUT_VECTORS: ExecVectors = ExecVectors::new();
#[cfg(feature = "debug")]
static mut EXEC_LAYOUT_EMPTY_VECTORS: ExecVectors = ExecVectors::new();
#[cfg(feature = "debug")]
static mut EXEC_INPUT_VALID: ExecVectors = ExecVectors::new();
#[cfg(feature = "debug")]
static mut EXEC_INPUT_SCRATCH: ExecVectors = ExecVectors::new();

/// DEBUG-only proof that flat construction is fresh-root and failure-atomic.
#[cfg(feature = "debug")]
// Keep the fixture's large PMM-reuse arrays out of kernel_main's bootstrap
// frame while exercising the real builder.
#[inline(never)]
pub fn test_flat_image_failures(
    pmm: &mut PmmAllocator,
    serial: &mut crate::serial::SerialPort,
) -> bool {
    // Use an existing kernel-only identity mapping as the old-root sentinel.
    // The fresh builder must not alter it, and using a pre-existing branch
    // avoids allocating fixture page tables in the active root.
    const OLD_ADDR: u64 = 0x1000;
    let saved_cr3 = paging::read_cr3();
    let old_cr3 = saved_cr3;
    let old_mapping = paging::translate_in_pml4(OLD_ADDR, old_cr3);
    let old_mapped = old_mapping.is_some();
    let flat_data = FLAT_ROLLBACK_DATA.as_ptr();
    let small_data = FLAT_SMALL_DATA.as_ptr();
    // Seed several soon-to-be-reused PMM pages with non-zero data.  The fresh
    // root consumes a few table pages before its code pages, so keeping a
    // short run makes the fixture exercise reuse rather than merely observing
    // a never-before-used frame.
    let mut stale_frames = [0u64; 8];
    let mut stale_seed_ok = true;
    for frame in &mut stale_frames {
        let page = pmm.alloc();
        if page.is_null() {
            stale_seed_ok = false;
            break;
        }
        unsafe { core::ptr::write_bytes(page, 0xA5, 0x1000) };
        *frame = page as u64;
    }
    for frame in &stale_frames {
        if *frame != 0 {
            pmm.free(*frame as *mut u8);
        }
    }

    let small_binary_ok = match build_flat_image(small_data, 1, pmm) {
        Ok(image) => {
            let code_first = paging::translate_in_pml4(USER_CODE_ADDR, image.root.phys);
            let code_second = paging::translate_in_pml4(USER_CODE_ADDR + 0x1000, image.root.phys);
            let stack = paging::translate_in_pml4(image.stack_low, image.root.phys);
            let mut first_tail_zero = false;
            let mut second_page_zero = false;
            let mut stale_frame_reused = false;
            unsafe {
                if let Some(first_phys) = code_first {
                    stale_frame_reused |= stale_frames.iter().any(|frame| *frame == first_phys);
                    let first = first_phys as *const u8;
                    first_tail_zero = *first == FLAT_SMALL_DATA[0];
                    for offset in 1..0x1000 {
                        if *first.add(offset) != 0 {
                            first_tail_zero = false;
                            break;
                        }
                    }
                }
                if let Some(second_phys) = code_second {
                    stale_frame_reused |= stale_frames.iter().any(|frame| *frame == second_phys);
                    let second = second_phys as *const u8;
                    second_page_zero = true;
                    for offset in 0..0x1000 {
                        if *second.add(offset) != 0 {
                            second_page_zero = false;
                            break;
                        }
                    }
                }
            }
            let layout_ok = code_first.is_some()
                && code_second.is_some()
                && stack.is_some()
                && image.user_rsp == image.stack_low + 0x1000;
            let entry_vectors_ok = test_exec_vector_layout(&image, pmm, serial);
            paging::destroy_uncommitted_pml4(image.root, pmm);
            stale_seed_ok
                && stale_frame_reused
                && layout_ok
                && entry_vectors_ok
                && first_tail_zero
                && second_page_zero
        }
        Err(_) => false,
    };

    let oversize = (FLAT_USER_LIMIT - USER_CODE_ADDR) as usize;
    let oversize_ok = matches!(
        build_flat_image(flat_data, oversize, pmm),
        Err(FlatLoadError::Oversize)
    );

    let mut expected = [0u64; 32];
    let mut reuse_ok = true;
    for frame in &mut expected {
        *frame = pmm.alloc() as u64;
        if *frame == 0 {
            reuse_ok = false;
            break;
        }
    }
    for frame in &expected {
        if *frame != 0 {
            pmm.free(*frame as *mut u8);
        }
    }
    let failed = build_flat_image_with_failure(flat_data, 0x1001, pmm, 1);
    let old_state_ok = paging::read_cr3() == saved_cr3
        && paging::translate_in_pml4(OLD_ADDR, old_cr3) == old_mapping
        && old_mapped;
    let mut recycled = [0u64; 32];
    for frame in &mut recycled {
        *frame = pmm.alloc() as u64;
        if *frame == 0 {
            reuse_ok = false;
            break;
        }
    }
    for frame in &recycled {
        if *frame != 0 {
            pmm.free(*frame as *mut u8);
        }
    }
    expected.sort_unstable();
    recycled.sort_unstable();
    reuse_ok &= expected == recycled;
    let failure_ok = matches!(failed, Err(FlatLoadError::Oom)) && old_state_ok && reuse_ok;
    serial.writestrs(
        [
            "FLAT TEST: allocation rollback ",
            if failure_ok { "PASS\n" } else { "FAIL\n" },
        ]
        .as_ref(),
    );
    serial.writestrs(
        [
            "FLAT TEST: oversize rejection ",
            if oversize_ok { "PASS\n" } else { "FAIL\n" },
        ]
        .as_ref(),
    );
    serial.writestrs(
        [
            "FLAT TEST: old-root no-overwrite ",
            if old_state_ok { "PASS\n" } else { "FAIL\n" },
        ]
        .as_ref(),
    );
    serial.writestrs(
        [
            "FLAT TEST: small-binary zero-tail/no-stale copy ",
            if small_binary_ok { "PASS\n" } else { "FAIL\n" },
        ]
        .as_ref(),
    );

    failure_ok && oversize_ok && small_binary_ok
}

// --- Init process + idle process ---

/// Create and register the init process (PID 1) and idle process (PID 2).
/// Returns PID of init.
pub fn spawn_init(pmm: &mut PmmAllocator) -> u64 {
    // Load PID 1 binary from initramfs via VFS
    let pid1_image = match crate::vfs::vfs_resolve(b"/sbin/init") {
        Ok(vn) if !vn.data.is_null() && vn.size > 0 =>
            match build_flat_image(vn.data as *const u8, vn.size as usize, pmm) {
                Ok(image) => image,
                Err(_) => loop {
                    unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }
                },
            },
        _ => loop {
            unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }
        },
    };
    let pid1_pml4 = pid1_image.root.phys;
    let user_rsp = pid1_image.user_rsp;
    if cfg!(feature = "debug") {
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        use core::fmt::Write;
        let _ = writeln!(serial, "DBG INIT FLAT STACK: rsp={:016x}", user_rsp);
        paging::debug_dump_walk("after spawn_init flat load", USER_CODE_ADDR, pid1_pml4);
    }
    if cfg!(feature = "debug") {
        paging::debug_dump_walk("spawn_init final", USER_CODE_ADDR, pid1_pml4);
    }

    let kstack_page = pmm.alloc_pages(3);

    if kstack_page.is_null() {
        loop {
            unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }
        }
    }
    let ktop = kstack_page as u64 + KERNEL_STACK_SIZE as u64;
    // Build synthetic frame with command_id=1 (init_demo, not shell).
    // The flat loader's stack is placed after the complete binary.
    let krsp = build_init_frame(ktop, USER_CODE_ADDR, user_rsp, 1);

    let table = unsafe { &mut PROCESS_TABLE };
    table.slots[0] = Some(Process {
        pid: 1,
        pml4_phys: pid1_pml4,
        state: ProcessState::Ready,
        entry: USER_CODE_ADDR,
        user_rsp,
        kernel_stack_top: ktop,
        kernel_rsp: krsp,
        kernel_stack_base: kstack_page as u64,
        parent_pid: 0,
        pgid: 1,
        exit_code: 0,
        wait_for_pid: 0,
        wait_channel: 0,
        brk: BRK_START,
        errno: 0,
        sig_pending: 0,
        sigactions: [Default::default(); 32],
        in_signal: false,
        sigframe_rsp: 0,
        stack_low: user_rsp - 0x1000,
        name: {
            let mut n = [0u8; 32];
            let bytes = b"init\0";
            let mut i = 0;
            while i < bytes.len() {
                n[i] = bytes[i];
                i += 1;
            }
            n
        },
        fd_table: crate::vfs::FdTable::new(),
        cwd: {
            let mut c = [0u8; 256];
            c[0] = b'/';
            c
        },
    });
    table.count = 1;
    table.next_pid = 2;

    // Set up fd 0/1/2 for init — all point to /dev/ttyS0
    unsafe {
        let tty_vnode = crate::vfs::devfs::devfs_get_vnode(crate::vfs::devfs::DevId::TtyS0);
        let oft_idx = crate::vfs::open_file::oft_alloc(tty_vnode, crate::vfs::O_RDWR, 0o666);
        match oft_idx {
            Ok(idx) => {
                // All three fds share the same OpenFile entry (same offset)
                table.slots[0].as_mut().unwrap().fd_table.fds[0] = idx as i32;
                table.slots[0].as_mut().unwrap().fd_table.fds[1] = idx as i32;
                table.slots[0].as_mut().unwrap().fd_table.fds[2] = idx as i32;
                // Refcount is already 1 from oft_alloc, account for fds 1 and 2
                if let Some(ref mut of) = crate::vfs::open_file::OPEN_FILE_TABLE.entries[idx] {
                    of.refcount = 3;
                }
            }
            Err(_) => {
                // No OFT slots available — should not happen at boot
            }
        }
    }

    // ── PID 2: idle ──
    let idle_kstack = pmm.alloc_pages(3);
    if idle_kstack.is_null() {
        // No memory for idle stack — halt (should never happen)
        loop {
            unsafe {
                core::arch::asm!("hlt", options(nomem, nostack));
            }
        }
    }
    let idle_ktop = idle_kstack as u64 + KERNEL_STACK_SIZE as u64;

    // Build frame for idle — uses build_init_frame then overrides CS to kernel CS.
    // RSP must point to a valid kernel stack address (idle_ktop) because iretq
    // pops SS:RSP even for same-privilege returns in 64-bit mode. With RSP=0,
    // the first interrupt (e.g. PIT timer) would try to push onto RSP=0 and
    // cause a page fault (observed in TCG mode).
    let idle_krsp = build_init_frame(idle_ktop, idle_entry as *const () as u64, idle_ktop, 0);
    // Debug: print idle frame and kernel stack addresses (enable with `make DEBUG=1`)
    if cfg!(feature = "debug") {
        use core::fmt::Write;
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = write!(
            serial,
            "VIBIX: idle kstack_base={:016X} ktop={:016X} krsp={:016X} entry={:016X}\n",
            idle_kstack as u64, idle_ktop, idle_krsp, idle_entry as *const () as u64
        );
    }
    // Override CS and SS for kernel-mode return (CPL=0).
    // In 64-bit mode, iretq ALWAYS pops SS:RSP even for same-level returns,
    // so SS must match the target CPL (0 → kernel data segment).
    unsafe {
        let ptr = idle_krsp as *mut u64;
        // Offsets: RAX=0, ..., RIP=136, CS=144, RFLAGS=152, RSP=160, SS=168
        *ptr.add(144 / 8) = 0x08; // CS = kernel code segment (CPL=0)
        *ptr.add(168 / 8) = 0x10; // SS = kernel data segment (CPL=0)
    }

    // Create idle PML4 — kernel mappings only
    let idle_root = match crate::paging::create_pml4(pmm, false) {
        Some(root) => root,
        None => loop {
            unsafe { core::arch::asm!("hlt", options(nomem, nostack)) }
        },
    };
    table.slots[1] = Some(Process {
        pid: 2,
        pml4_phys: idle_root.phys,
        state: ProcessState::Ready,
        entry: idle_entry as *const () as u64,
        user_rsp: 0,
        kernel_stack_top: idle_ktop,
        kernel_rsp: idle_krsp,
        kernel_stack_base: idle_kstack as u64,
        parent_pid: 0,
        pgid: 2,
        exit_code: 0,
        wait_for_pid: 0,
        wait_channel: 0,
        brk: 0,
        errno: 0,
        sig_pending: 0,
        sigactions: [Default::default(); 32],
        in_signal: false,
        sigframe_rsp: 0,
        stack_low: 0,
        name: {
            let mut n = [0u8; 32];
            let bytes = b"idle\0";
            let mut i = 0;
            while i < bytes.len() {
                n[i] = bytes[i];
                i += 1;
            }
            n
        },
        fd_table: crate::vfs::FdTable::new(),
        cwd: {
            let mut c = [0u8; 256];
            c[0] = b'/';
            c
        },
    });
    table.count = 2;
    table.next_pid = 3;

    1
}

// --- Scheduler ---

fn sched_next() -> u64 {
    let cur = current_pid();
    let table = unsafe { &PROCESS_TABLE };

    let start = table
        .slots
        .iter()
        .position(|s| s.as_ref().map_or(false, |p| p.pid == cur))
        .unwrap_or(0);

    // First pass: look for any Ready process that isn't idle
    for offset in 1..MAX_PROCS {
        let idx = (start + offset) % MAX_PROCS;
        if let Some(p) = &table.slots[idx] {
            if p.state == ProcessState::Ready && p.pid != 2 {
                return p.pid;
            }
        }
    }

    // Second pass: if idle is Ready, run it
    for slot in &table.slots {
        if let Some(p) = slot {
            if p.state == ProcessState::Ready && p.pid == 2 {
                return 2;
            }
        }
    }

    cur // nothing ready (shouldn't happen with idle alive)
}

/// Called from irq_common after EOI. Interrupts disabled.
/// current_rsp points at saved RAX in the register frame.
/// Returns kernel_rsp of next process to run.
#[no_mangle]
pub extern "C" fn scheduler_tick(current_rsp: u64) -> u64 {
    // Poll input before selecting the next process. A blocked TTY reader
    // cannot poll its own serial input; tty::poll_input() delivers bytes to
    // the line discipline and wakes its waiting PID when a line completes.
    crate::vfs::tty::Tty::poll_input();

    let cur_pid = current_pid();
    if cur_pid == 0 {
        // No process yet — don't try to schedule
        return current_rsp;
    }
    let cur = process_mut(cur_pid);
    cur.kernel_rsp = current_rsp;
    cur.state = ProcessState::Ready;

    loop {
        let next_pid = sched_next();
        #[cfg(feature = "debug")]
        crate::scheduler_evidence::scheduled_out(
            cur_pid,
            next_pid,
            current_rsp,
            crate::paging::read_cr3(),
        );
        if cfg!(feature = "debug") && debug_trace_event() {
            use core::fmt::Write;
            let mut serial = crate::serial::SerialPort::new();
            serial.init();
            let _ = write!(
                serial,
                "DBG sched: t={} cur={} next={}\n",
                crate::pit::get_ticks(),
                current_pid(),
                next_pid
            );
        }
        set_current_pid(next_pid);

        // Check if next process is runnable (immutable borrow)
        {
            let next = process(next_pid);
            if next.state != ProcessState::Ready {
                loop {
                    unsafe {
                        core::arch::asm!("hlt", options(nomem, nostack));
                    }
                }
            }
        }

        // Set up resources for the selected process
        unsafe {
            gdt::set_rsp0(process(next_pid).kernel_stack_top);
        }
        set_syscall_kstack(process(next_pid).kernel_stack_top);
        unsafe {
            crate::paging::write_cr3(process(next_pid).pml4_phys);
        }

        if cfg!(feature = "debug") && debug_trace_active() {
            use core::fmt::Write;
            let next = process(next_pid);
            let mut serial = crate::serial::SerialPort::new();
            serial.init();
            let _ = write!(
                serial,
                "DBG sched restore: pid={} state={:?} cr3={:016x} pml4={:016x} krsp={:016x}\n",
                next_pid,
                next.state,
                crate::paging::read_cr3(),
                next.pml4_phys,
                next.kernel_rsp
            );
        }

        // Deliver pending signals (modifies iretq frame, may kill process)
        let krsp = process(next_pid).kernel_rsp;
        let mut process_killed = false;
        let final_krsp =
            crate::signal::deliver_pending_signals(next_pid, krsp, &mut process_killed);

        if process_killed {
            // Process was terminated by signal — re-select
            continue;
        }

        #[cfg(feature = "debug")]
        crate::scheduler_evidence::scheduled_in(
            next_pid,
            cur_pid,
            final_krsp,
            crate::paging::read_cr3(),
        );

        // DEBUG: inspect the frame before returning it
        if cfg!(feature = "debug") && debug_trace_active() {
            use core::fmt::Write;
            let mut serial = crate::serial::SerialPort::new();
            serial.init();
            let _ = write!(
                serial,
                "DBG tick: pid={} krsp={:016x}\n",
                next_pid, final_krsp
            );
            for i in 0..22 {
                let off = i * 8;
                let val: u64 =
                    unsafe { core::ptr::read_volatile((final_krsp + off) as *const u64) };
                let _ = write!(serial, "DBG tick:  [{:3}]: {:016x}\n", off, val);
            }
        }

        let next = process_mut(next_pid);
        next.state = ProcessState::Running;
        return final_krsp;
    }
}

/// Called from syscall_entry.asm when should_schedule is set.
/// Saves the current synthetic frame and switches to next process.
#[no_mangle]
pub extern "C" fn scheduler_switch_exit(current_rsp: u64) -> u64 {
    let cur_pid = current_pid();
    let cur = process_mut(cur_pid);
    cur.kernel_rsp = current_rsp;

    #[cfg(feature = "debug")]
    unsafe {
        if core::ptr::read_volatile(&raw const EXEC_SCHEDULE_TEST_PENDING) != 0 {
            core::ptr::write_volatile(&raw mut EXEC_SCHEDULE_TEST_PENDING, 0);
            let mut serial = crate::serial::SerialPort::new();
            serial.init();
            use core::fmt::Write;
            let _ = writeln!(serial, "DBG EXEC TEST: scheduled frame observed pid={}", cur_pid);
        }
    }

    if cfg!(feature = "debug") && debug_trace_active() {
        use core::fmt::Write;
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = write!(
            serial,
            "DBG sw_exit: pid={} saved_krsp={:016x}\n",
            cur_pid, current_rsp
        );
    }

    // state already set by handler (e.g. Zombie for exit, Blocked for blocked I/O)
    // If the current process is still Running, mark it Ready for scheduling.
    // Explicitly-set states (Zombie, Blocked) are preserved.
    if cur.state == ProcessState::Running {
        cur.state = ProcessState::Ready;
    }

    loop {
        let next_pid = sched_next();
        #[cfg(feature = "debug")]
        crate::scheduler_evidence::scheduled_out(
            cur_pid,
            next_pid,
            current_rsp,
            crate::paging::read_cr3(),
        );
        if cfg!(feature = "debug") && debug_trace_event() {
            use core::fmt::Write;
            let mut serial = crate::serial::SerialPort::new();
            serial.init();
            let _ = write!(
                serial,
                "DBG sched: t={} cur={} next={}\n",
                crate::pit::get_ticks(),
                current_pid(),
                next_pid
            );
        }
        set_current_pid(next_pid);

        // Check if next process is runnable
        {
            let next = process(next_pid);
            if next.state != ProcessState::Ready {
                loop {
                    unsafe {
                        core::arch::asm!("hlt", options(nomem, nostack));
                    }
                }
            }
        }

        // Set up resources for the selected process
        unsafe {
            gdt::set_rsp0(process(next_pid).kernel_stack_top);
        }
        set_syscall_kstack(process(next_pid).kernel_stack_top);
        unsafe {
            crate::paging::write_cr3(process(next_pid).pml4_phys);
        }

        if cfg!(feature = "debug") && debug_trace_active() {
            use core::fmt::Write;
            let next = process(next_pid);
            let mut serial = crate::serial::SerialPort::new();
            serial.init();
            let _ = write!(
                serial,
                "DBG sched restore: pid={} state={:?} cr3={:016x} pml4={:016x} krsp={:016x}\n",
                next_pid,
                next.state,
                crate::paging::read_cr3(),
                next.pml4_phys,
                next.kernel_rsp
            );
        }

        // Deliver pending signals (may kill process or modify iretq frame)
        let krsp = process(next_pid).kernel_rsp;
        let mut process_killed = false;
        let final_krsp =
            crate::signal::deliver_pending_signals(next_pid, krsp, &mut process_killed);

        if process_killed {
            // Process terminated by signal — re-select
            continue;
        }

        #[cfg(feature = "debug")]
        crate::scheduler_evidence::scheduled_in(
            next_pid,
            cur_pid,
            final_krsp,
            crate::paging::read_cr3(),
        );

        let next = process_mut(next_pid);
        next.state = ProcessState::Running;
        return final_krsp;
    }
}

// --- Syscall implementations ---

/// Fork the current process. Returns child PID to parent, 0 to child.
pub fn sys_fork() -> i64 {
    let parent_pid = current_pid();
    let parent = process(parent_pid);
    let parent_pgid = parent.pgid;

    // Allocate new kernel stack for child
    let child_kstack = {
        let pmm = crate::pmm::global_pmm();
        pmm.alloc_pages(3)
    };
    if child_kstack.is_null() {
        fork_failed(parent_pid, "no contiguous kernel stack");
        return -12; // ENOMEM
    }

    let child_base = child_kstack as u64;
    let child_ktop = child_base + KERNEL_STACK_SIZE as u64;

    // Build synthetic frame for child using saved syscall state.
    // Child returns to the instruction after fork syscall with RAX=0.

    // Create child PML4 — copy kernel + user mappings from parent
    let child_root = {
        let pmm = crate::pmm::global_pmm();
        crate::paging::create_pml4(pmm, true)
    };
    let child_root = match child_root {
        Some(root) => root,
        None => {
            free_kernel_stack(child_kstack);
            fork_failed(parent_pid, "out of page-table memory");
            return -12; // ENOMEM
        }
    };
    let child_pml4 = child_root.phys;
    let child_krsp = build_fork_frame(child_ktop);

    // Assign child PID
    let child_pid = unsafe {
        let table = &mut PROCESS_TABLE;
        let pid = table.next_pid;
        table.next_pid += 1;
        pid
    };

    // Find free slot
    let free_slot = unsafe { PROCESS_TABLE.slots.iter_mut().position(|s| s.is_none()) };

    match free_slot {
        Some(idx) => {
            unsafe {
                PROCESS_TABLE.slots[idx] = Some(Process {
                    pid: child_pid,
                    pml4_phys: child_pml4,
                    state: ProcessState::Ready,
                    entry: parent.entry,
                    user_rsp: syscall_state.rsp, // use saved syscall RSP
                    kernel_stack_top: child_ktop,
                    kernel_rsp: child_krsp,
                    kernel_stack_base: child_base,
                    parent_pid: parent_pid,
                    pgid: parent_pgid,
                    exit_code: 0,
                    wait_for_pid: 0,
                    wait_channel: 0,
                    brk: parent.brk,
                    errno: 0,
                    sig_pending: 0,
                    sigactions: parent.sigactions,
                    in_signal: false,
                    sigframe_rsp: 0,
                    stack_low: parent.stack_low,
                    // A child runs its parent's program until it execs.
                    name: parent.name,
                    fd_table: parent.fd_table,
                    cwd: parent.cwd,
                });
                // Increment refcount on shared OFT entries (child now shares them)
                {
                    let child = PROCESS_TABLE.slots[idx].as_ref().unwrap();
                    for &fd_entry in &child.fd_table.fds {
                        if fd_entry >= 0 {
                            crate::vfs::open_file::oft_incref(fd_entry as usize);
                        }
                    }
                }
                PROCESS_TABLE.count += 1;
            }
            child_pid as i64
        }
        None => {
            crate::paging::destroy_uncommitted_pml4(child_root, crate::pmm::global_pmm());
            free_kernel_stack(child_kstack);
            fork_failed(parent_pid, "process table full");
            -11 // EAGAIN — no free slot
        }
    }
}

/// Return all pages of a kernel stack from `alloc_pages(3)`.
fn free_kernel_stack(base: *mut u8) {
    let pmm = crate::pmm::global_pmm();
    for page in 0..(KERNEL_STACK_SIZE / crate::pmm::PMM_PAGE_SIZE) {
        pmm.free((base as usize + page * crate::pmm::PMM_PAGE_SIZE) as *mut u8);
    }
}

/// Explain a failed fork on the serial console; user space only sees errno.
fn fork_failed(pid: u64, reason: &str) {
    use core::fmt::Write;
    let mut serial = crate::serial::SerialPort::new();
    let _ = write!(serial, "VIBIX: fork by PID {} failed: {}\n", pid, reason);
}

/// Exec — reload user program context from a VFS-resolved path.
/// Supports both ELF64 executables and flat binaries.
pub fn sys_exec(path: u64, argv: u64, envp: u64) -> i64 {
    let pid = current_pid();
    let old_proc = process(pid);
    if cfg!(feature = "debug") {
        use core::fmt::Write;
        let (saved_rip, saved_rsp) = unsafe { (syscall_state.rip, syscall_state.rsp) };
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = write!(serial, "DBG EXEC BEGIN: pid={} state={:?} cr3={:016x} pml4={:016x} rip={:016x} rsp={:016x} krsp={:016x}\n", pid, old_proc.state, crate::paging::read_cr3(), old_proc.pml4_phys, saved_rip, saved_rsp, old_proc.kernel_rsp);
    }

    // Snapshot all inputs while the old image is still active. Bounds and
    // mapping checks happen before any replacement image is published.
    let mut vectors = ExecVectors::new();
    if let Err(error) = copy_exec_vector(&mut vectors, argv, false) { return error; }
    if let Err(error) = copy_exec_vector(&mut vectors, envp, true) { return error; }

    // 1. Copy path string from user space
    if path == 0 { return -14; }
    let mut path_buf = [0u8; crate::vfs::PATH_MAX];
    let mut path_len = 0usize;
    let mut path_terminated = false;
    for (index, byte) in path_buf.iter_mut().enumerate() {
        let address = match path.checked_add(index as u64) { Some(value) => value, None => return -14 };
        match user_byte(address) {
            Ok(value) => {
                *byte = value;
                if value == 0 { path_len = index; path_terminated = true; break; }
            }
            Err(error) => return error,
        }
    }
    if !path_terminated { return -(crate::vfs::ENAMETOOLONG as i64); }
    let path_slice = &path_buf[..path_len];

    // 2. Resolve path through VFS
    let vn = match crate::vfs::vfs_resolve(path_slice) {
        Ok(v) => v,
        Err(e) => return -e as i64,
    };

    // 3. Extract data pointer and size from vnode. Only initramfs vnodes
    //    describe their file as contiguous bytes at `data`; a tmpfs vnode's
    //    `data` is its node, so reading `size` bytes there would copy kernel
    //    memory into the new image. Executables must come from initramfs.
    if vn.fs_type != crate::vfs::FsType::InitramFS {
        return -(crate::vfs::EACCES as i64);
    }
    let data = vn.data as *const u8;
    let size = vn.size as usize;
    if data.is_null() || size == 0 {
        return -2; // ENOENT
    }

    if cfg!(feature = "debug") {
        use core::fmt::Write;
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = write!(serial, "DBG EXEC: path=");
        for &byte in path_slice {
            serial.writestrs(&[core::str::from_utf8(&[byte]).unwrap_or("?")]);
        }
        let magic = unsafe { core::slice::from_raw_parts(data, core::cmp::min(size, 4)) };
        let _ = write!(serial, " size={} magic=", size);
        for &byte in magic {
            let _ = write!(serial, "{:02x}", byte);
        }
        serial.writestrs(&["\n"]);
    }

    let pmm = crate::pmm::global_pmm();

    // Deterministically exercise sys_exec's failure atomicity after the new
    // ELF image and its first stack page have been constructed. This exact
    // DEBUG fixture path is absent from non-debug builds.
    #[cfg(feature = "debug")]
    if path_slice == b"/bin/argv-fail-image" {
        use core::fmt::Write;
        let data_slice = unsafe { core::slice::from_raw_parts(data, size) };
        return match crate::elf::build_exec_image_with_stack_failure(data_slice, pmm, 1) {
            Err((crate::elf::ElfError::Oom, mapped_stack_pages)) => {
                let mut serial = crate::serial::SerialPort::new();
                serial.init();
                let _ = write!(
                    serial,
                    "DBG EXEC TEST: failed image construction mapped_stack_pages={}\n",
                    mapped_stack_pages,
                );
                if mapped_stack_pages == 1 { -12 } else { -22 }
            }
            Err((crate::elf::ElfError::MetadataOom, _)) => -12,
            Err((_, _)) => -22,
            Ok(image) => {
                crate::paging::destroy_uncommitted_pml4(image.root, pmm);
                -22
            }
        };
    }

    // 4. Check for ELF magic and dispatch accordingly
    let entry: u64;
    let user_rsp: u64;
    let stack_low: u64;
    let root: crate::paging::Pml4Handle;
    #[cfg(feature = "debug")]
    let mut is_elf = false;
    unsafe {
        let magic = core::slice::from_raw_parts(data, 4);
        if magic == b"ELF" {
            // ELF64 binary — build into a fresh private address space. The
            // current image is committed only after loading and stack setup.
            let data_slice = core::slice::from_raw_parts(data, size);
            match crate::elf::build_exec_image(data_slice, pmm) {
                Ok(image) => {
                    entry = image.entry;
                    user_rsp = image.user_rsp;
                    stack_low = image.stack_low;
                    root = image.root;
                    #[cfg(feature = "debug")]
                    {
                        is_elf = true;
                    }
                }
                Err(error) => {
                    return match error {
                        crate::elf::ElfError::Oom | crate::elf::ElfError::MetadataOom => -12,
                        _ => -22,
                    };
                }
            }
        } else {
            match build_flat_image(data, size, pmm) {
                Ok(image) => {
                    entry = USER_CODE_ADDR;
                    user_rsp = image.user_rsp;
                    stack_low = image.stack_low;
                    root = image.root;
                }
                Err(error) => {
                    return match error {
                        FlatLoadError::Oom => -12,
                        FlatLoadError::InvalidSize
                        | FlatLoadError::AddressOverflow
                        | FlatLoadError::Oversize
                        | FlatLoadError::MappingCollision => -22,
                    };
                }
            }
        }
    }

    // Add the same argc/argv/envp representation to either image format.
    // If stack construction fails, discard the still-unpublished root.
    let (user_rsp, argv_addr, envp_addr) = match install_exec_vectors(
        &vectors, root.phys, stack_low, user_rsp,
    ) {
        Ok(layout) => layout,
        Err(error) => {
            crate::paging::destroy_uncommitted_pml4(root, pmm);
            return error;
        }
    };

    // 5. Publish the fully built image only after all mappings succeeded.
    let proc = process_mut(pid);
    let saved_if: u64;
    let old_root = proc.pml4_phys;
    unsafe {
        core::arch::asm!("pushfq; pop {}; cli", out(reg) saved_if, options(nostack));
        let root_phys = root.phys;
        proc.pml4_phys = root_phys;
        crate::paging::write_cr3(root_phys);
        // The replaced image is unreachable now. Every user root owns its
        // user leaves exclusively: image roots map freshly allocated frames
        // and fork clones every user page eagerly (paging::Pml4Handle), so
        // no other process can still reference these frames. Reaping uses
        // the same teardown for exited processes.
        if old_root != 0 && old_root != root_phys {
            crate::paging::destroy_uncommitted_pml4(
                crate::paging::Pml4Handle { phys: old_root, owns_user_leaves: true },
                pmm,
            );
        }
        proc.entry = entry;
        proc.user_rsp = user_rsp;
        core::ptr::write_volatile(&raw mut syscall_state.rip, entry);
        core::ptr::write_volatile(&raw mut syscall_state.rsp, user_rsp);
        core::ptr::write_volatile(&raw mut syscall_state.rflags, 0x202);
        core::ptr::write_volatile(&raw mut syscall_state.entry_rdi, vectors.argc as u64);
        core::ptr::write_volatile(&raw mut syscall_state.entry_rsi, argv_addr);
        core::ptr::write_volatile(&raw mut syscall_state.entry_rdx, envp_addr);
        if saved_if & 0x200 != 0 {
            core::arch::asm!("sti", options(nostack));
        }
    }

    #[cfg(feature = "debug")]
    if path_slice == b"/bin/vish" {
        crate::scheduler_evidence::register_target(
            pid,
            root.phys,
            unsafe { core::slice::from_raw_parts(data, size) },
            entry,
        );
    }

    #[cfg(feature = "debug")]
    if is_elf && path_slice == b"/bin/vish" {
        crate::scheduler_evidence::sysret_handoff(
            pid,
            proc.pml4_phys,
            entry,
            user_rsp,
            0x202,
            proc.kernel_rsp,
        );
    }

    proc.name = program_name(path_slice);
    proc.brk = BRK_START;
    proc.errno = 0;
    proc.sig_pending = 0; // fresh signal state for new program
    proc.in_signal = false;
    proc.sigframe_rsp = 0;
    proc.stack_low = stack_low;
    // Reset all sigactions to SIG_DFL for the new program image
    for i in 0..32 {
        proc.sigactions[i] = Default::default();
    }

    if cfg!(feature = "debug") {
        use core::fmt::Write;
        let (new_rip, new_rsp, new_rflags) =
            unsafe { (syscall_state.rip, syscall_state.rsp, syscall_state.rflags) };
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = write!(serial, "DBG EXEC STATE: pid={} state={:?} new_rip={:016x} new_rsp={:016x} flags={:016x} cr3={:016x} pml4={:016x} kernel_rsp={:016x}\n", pid, proc.state, new_rip, new_rsp, new_rflags, crate::paging::read_cr3(), proc.pml4_phys, proc.kernel_rsp);
    }

    // 6. Close all fds except 0/1/2 on exec
    for fd in 3..crate::vfs::MAX_FDS {
        let oft_idx = proc.fd_table.fds[fd];
        if oft_idx >= 0 {
            proc.fd_table.fds[fd] = -1;
            crate::vfs::open_file::oft_decref(oft_idx as usize);
        }
    }
    if cfg!(feature = "debug") {
        use core::fmt::Write;
        let (end_rip, end_rsp) = unsafe { (syscall_state.rip, syscall_state.rsp) };
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = write!(serial, "DBG EXEC END: pid={} state={:?} rip={:016x} rsp={:016x} cr3={:016x} pml4={:016x} kernel_rsp={:016x}\n", pid, proc.state, end_rip, end_rsp, crate::paging::read_cr3(), proc.pml4_phys, proc.kernel_rsp);
    }

    // Force syscall_entry's scheduled synthetic-frame return for the focused
    // DEBUG argv/env probe. This path is excluded from release builds.
    #[cfg(feature = "debug")]
    if path_slice == b"/bin/argv-probe" {
        use core::fmt::Write;
        let mut serial = crate::serial::SerialPort::new();
        serial.init();
        let _ = writeln!(serial, "DBG EXEC TEST: scheduled return armed pid={}", pid);
        unsafe {
            core::ptr::write_volatile(&raw mut EXEC_SCHEDULE_TEST_PENDING, 1);
            core::ptr::write_volatile(&raw mut should_schedule, 1);
        }
    }
    0
}

/// Wait for a child process. Returns PID on success, 0 while blocked, or -1
/// on error. A wakeup retries the syscall so a zombie is reaped exactly once.
pub fn sys_waitpid(requested_pid: i64, wstatus: u64, flags: u64) -> i64 {
    // Checked before a child is reaped, so a bad pointer loses no status.
    if wstatus != 0 && !user_range_ok(wstatus, 8) {
        return -14; // EFAULT
    }
    let cur_pid = current_pid();

    // Find a matching child (scoped to release the immutable borrow)
    let child_info: Option<(u64, ProcessState)> = unsafe {
        let table = &PROCESS_TABLE;
        let mut info = None;
        for slot in &table.slots {
            if let Some(child) = slot {
                let match_pid = if requested_pid == -1 || child.pid == requested_pid as u64 {
                    true
                } else {
                    false
                };
                if child.parent_pid == cur_pid && match_pid {
                    info = Some((child.pid, child.state));
                    break;
                }
            }
        }
        info
    };

    match child_info {
        Some((pid, ProcessState::Zombie)) => {
            // Reap child
            let exit_code = process(pid).exit_code;
            if wstatus != 0 {
                unsafe {
                    *(wstatus as *mut u64) = exit_code;
                }
            }

            // Remove the zombie before returning so a later waitpid cannot
            // report it again, and release the per-process resources needed
            // for repeated fork/exec/exit cycles.
            let mut reaped = unsafe {
                let table = &mut PROCESS_TABLE;
                let slot = table.slots.iter_mut().find(|slot| {
                    slot.as_ref().is_some_and(|child| child.pid == pid)
                });
                let Some(slot) = slot else {
                    return -1;
                };
                let child = slot.take().unwrap();
                table.count = table.count.saturating_sub(1);
                child
            };
            cleanup_fds(&mut reaped);
            let pmm = crate::pmm::global_pmm();
            crate::paging::destroy_uncommitted_pml4(
                crate::paging::Pml4Handle {
                    phys: reaped.pml4_phys,
                    owns_user_leaves: true,
                },
                pmm,
            );
            for page in 0..(KERNEL_STACK_SIZE / crate::pmm::PMM_PAGE_SIZE) {
                pmm.free(
                    (reaped.kernel_stack_base as usize
                        + page * crate::pmm::PMM_PAGE_SIZE) as *mut u8,
                );
            }
            // Leak evidence for harnesses: after identical fork/exec/exit
            // cycles the free-page count must return to the same value.
            {
                use core::fmt::Write;
                let mut serial = crate::serial::SerialPort::new();
                let _ = write!(
                    serial,
                    "VIBIX: reaped PID {}, {} pages free, {} heap bytes free, {} serial bytes dropped\n",
                    pid,
                    pmm.available_pages(),
                    crate::kmm::free_bytes(),
                    crate::serial::dropped_bytes()
                );
            }
            pid as i64
        }
        Some((pid, _)) => {
            // Child still running
            if flags & WNOHANG != 0 {
                return 0; // Non-blocking: return 0 immediately
            }
            // Block parent until child exits
            let cur = process_mut(cur_pid);
            cur.wait_for_pid = pid;
            cur.state = ProcessState::Blocked;
            unsafe {
                should_schedule = 1;
            }
            0
        }
        None => -1, // No matching child
    }
}

/// Start the scheduler — switch to init process. Never returns.
pub unsafe fn start_scheduler(init_pid: u64) -> ! {
    // No timer tick from here on: once CURRENT_PID names init, a tick would
    // save this boot stack as init's kernel_rsp, and the context_switch_to
    // below would then resume that stale frame (seen as a ring-0 page fault
    // at RIP 0x100006, inside the Multiboot header, in ~1 of 40 TCG boots).
    // init's frame has IF set, so iretq turns interrupts back on.
    core::arch::asm!("cli", options(nomem, nostack));
    set_current_pid(init_pid);
    {
        let proc = process(init_pid);
        set_syscall_kstack(proc.kernel_stack_top);
        gdt::set_rsp0(proc.kernel_stack_top);
        // Switch to init process's page tables before jumping
        crate::paging::write_cr3(proc.pml4_phys);
        // Mark running
        process_mut(init_pid).state = ProcessState::Running;
        context_switch_to(proc.kernel_rsp)
    }
}

/// Clean up all file descriptors for a process.
/// Should be called on process exit (e.g. from sys_exit) to release all OFT references.
pub fn cleanup_fds(proc: &mut Process) {
    for fd in 0..crate::vfs::MAX_FDS {
        let oft_idx = proc.fd_table.fds[fd];
        if oft_idx >= 0 {
            proc.fd_table.fds[fd] = -1;
            crate::vfs::open_file::oft_decref(oft_idx as usize);
        }
    }
}

extern "C" {
    fn context_switch_to(kernel_rsp: u64) -> !;
}
