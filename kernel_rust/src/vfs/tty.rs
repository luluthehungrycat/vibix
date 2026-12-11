//==============================================================================
// vfs/tty.rs — ANSI Terminal Driver
//
// Provides a line-discipline layer over the keyboard (input) and serial port
// (output). In canonical mode (the default) characters are accumulated into
// a line buffer, with support for backspace, Ctrl+C line discard, Ctrl+D
// end-of-file, and local echo. Completed lines are moved to a ring buffer for
// read().
//
// read() follows the blocking contract in SYSCALL.md: with no completed input
// it blocks the caller and returns -EAGAIN (retry after the wakeup); it
// returns 0 only for Ctrl+D on an empty line (end of file).
//
// The keyboard IRQ handler no longer echoes — all echo is delegated here so
// that backspace and other line-discipline processing works correctly.
//
// TCSETS switches modes through c_lflag: without ICANON every byte goes to
// read() as it arrives (VMIN 1, VTIME 0; c_cc is not interpreted), ECHO
// controls echo in both modes, and ISIG makes Ctrl+C raise SIGINT instead of
// being delivered as byte 0x03.
//==============================================================================

use crate::vfs::*;

//==============================================================================
// Constants
//==============================================================================

/// Ring buffer for completed lines (bytes ready for read()).
const BUF_SIZE: usize = 4096;

/// Maximum length of a single line being built.
const LINE_MAX: usize = 255;

/// c_lflag bits (the common termios values) that TCSETS honours.
pub const ISIG: u32 = 0x0001;
pub const ICANON: u32 = 0x0002;
pub const ECHO: u32 = 0x0008;
/// Other c_lflag bits TCGETS reports as set (ECHOE, ECHOK, ECHOCTL, ECHOKE).
const LFLAG_FIXED: u32 = 0x03CB & !(ISIG | ICANON | ECHO);

//==============================================================================
// Tty line discipline state
//==============================================================================

pub struct Tty {
    /// Completed-data ring buffer — bytes that tty_read() returns.
    buf: [u8; BUF_SIZE],
    head: usize,
    tail: usize,

    /// Current partial line being built (canonical mode).
    line: [u8; LINE_MAX],
    line_len: usize,

    /// Echo input characters back to serial.
    echo: bool,
    /// Canonical mode — line buffered vs raw.
    canonical: bool,
    /// Ctrl+C raises SIGINT (otherwise it is an ordinary byte).
    isig: bool,

    /// PID of process blocked waiting for TTY input (0 = none).
    waiting_pid: u64,

    /// Ctrl+D was typed on an empty line: the next read() returns 0 once.
    eof_pending: bool,
}

//==============================================================================
// Singleton — one Tty for the whole system
//==============================================================================

/// The single kernel Tty instance.  Lives forever; accessed only with
/// interrupts disabled (same pattern as PROCESS_TABLE).
pub static mut TTY: Tty = Tty::new();

impl Tty {
    pub const fn new() -> Self {
        Tty {
            buf: [0; BUF_SIZE],
            head: 0,
            tail: 0,
            line: [0; LINE_MAX],
            line_len: 0,
            echo: true,
            canonical: true,
            isig: true,
            waiting_pid: 0,
            eof_pending: false,
        }
    }

    //--------------------------------------------------------------------------
    // Internal: line discipline
    //--------------------------------------------------------------------------

    /// Pull all available input from keyboard and serial, feeding it through
    /// the line discipline.
    fn process_input(&mut self) {
        // 1. Drain keyboard buffer
        let mut scratch = [0u8; 64];
        let n = crate::keyboard::read(&mut scratch);
        for i in 0..n {
            self.process_byte(scratch[i]);
        }

        // 2. Drain serial receiver buffer
        let serial = crate::serial::SerialPort::new();
        let n2 = serial.read(&mut scratch);
        if cfg!(feature = "debug") && n2 != 0 {
            debug_marker(
                "serial",
                crate::process::current_pid(),
                self.waiting_pid,
                n2 as u64,
            );
        }
        for i in 0..n2 {
            self.process_byte(scratch[i]);
        }
    }

    /// Process a single byte through the line discipline.
    fn process_byte(&mut self, c: u8) {
        if c == 0x03 && self.isig {
            self.handle_ctrlc();
            return;
        }
        if !self.canonical {
            // Raw mode: every byte is input as soon as it arrives.
            if self.echo {
                serial_write(&[c]);
            }
            self.push_byte(c);
            return;
        }

        match c {
            0x08 | 0x7F => self.handle_backspace(),
            0x04 => self.handle_ctrld(),
            b'\r' | b'\n' => self.handle_enter(),
            0x09 => self.handle_tab(),
            0x1b => {
                // Escape — ignored for now (future: ANSI escape sequences)
            }
            _ if c >= 0x20 => self.handle_char(c),
            _ => {} // Discard other control characters
        }
    }

    fn handle_backspace(&mut self) {
        if self.line_len > 0 {
            self.line_len -= 1;
            if self.echo {
                // Move cursor back, overwrite with space, move cursor back.
                serial_write(&[0x08, b' ', 0x08]);
            }
        }
    }

    fn handle_ctrlc(&mut self) {
        let reader_pid = self.waiting_pid;
        if cfg!(feature = "debug") {
            debug_marker(
                "ctrlc",
                reader_pid,
                crate::process::current_pid(),
                self.line_len as u64,
            );
        }
        self.line_len = 0;
        if self.echo {
            serial_write(b"^C\r\n");
        }

        // A foreground process group (TIOCSPGRP) gets SIGINT in every live
        // member: all stages of a pipeline, whether they read the terminal,
        // a pipe, or nothing. Pending input is discarded as below.
        let fg = unsafe { FG_PGRP };
        if fg != 0 && crate::process::signal_group(fg, crate::signal::SIGINT as u64) > 0 {
            self.tail = self.head;
            self.eof_pending = false;
            if reader_pid != 0 {
                let in_group = crate::process::process_mut_if(reader_pid)
                    .map_or(true, |p| p.pgid == fg);
                if in_group {
                    self.waiting_pid = 0;
                }
            }
            return;
        }

        // No foreground group (or it has no live member left): the legacy
        // rule. The scheduler polls input while the reader is blocked, so
        // current_pid() is commonly the idle process here.  Only the live,
        // blocked owner recorded by read() may receive terminal SIGINT.
        if reader_pid != 0 {
            let delivered = if let Some(proc) = crate::process::process_mut_if(reader_pid) {
                if proc.state == crate::process::ProcessState::Blocked {
                    proc.sig_pending |= 1 << crate::signal::SIGINT;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if delivered {
                // SIGINT discards pending terminal input.  Wake the reader
                // without queueing a byte: if SIGINT terminates it, a newline
                // left in the ring would be consumed by the next reader (for
                // example a respawned shell).  A reader that survives
                // (SIG_IGN or a handler) resumes with -EAGAIN and blocks again.
                self.tail = self.head;
                self.eof_pending = false;
                self.waiting_pid = 0;
                if let Some(proc) = crate::process::process_mut_if(reader_pid) {
                    if proc.state == crate::process::ProcessState::Blocked {
                        proc.state = crate::process::ProcessState::Ready;
                        unsafe {
                            core::ptr::write_volatile(
                                &raw mut crate::process::should_schedule,
                                1,
                            );
                        }
                    }
                }
                return;
            }
            // Do not let a stale or no-longer-blocked owner affect an
            // unrelated process when push_byte() publishes the newline.
            self.waiting_pid = 0;
        }

        // No blocked reader received SIGINT: publish a newline through the
        // normal completed-input path so the next reader starts a fresh line.
        self.push_byte(b'\n');
    }

    /// Ctrl+D: on an empty line, report end of file to the next read();
    /// otherwise publish the partial line without a newline (POSIX VEOF).
    fn handle_ctrld(&mut self) {
        if self.line_len == 0 {
            self.eof_pending = true;
            self.wake_reader();
            return;
        }
        for i in 0..self.line_len {
            self.push_byte(self.line[i]);
        }
        self.line_len = 0;
    }

    fn handle_enter(&mut self) {
        if self.echo {
            serial_write(b"\r\n");
        }
        // Move completed line to ring buffer
        for i in 0..self.line_len {
            self.push_byte(self.line[i]);
        }
        self.push_byte(b'\n');
        self.line_len = 0;
    }

    fn handle_tab(&mut self) {
        if self.echo {
            serial_write(b"\t");
        }
        if self.line_len < LINE_MAX {
            self.line[self.line_len] = b'\t';
            self.line_len += 1;
        }
    }

    fn handle_char(&mut self, c: u8) {
        if self.line_len < LINE_MAX {
            self.line[self.line_len] = c;
            self.line_len += 1;
            if self.echo {
                serial_write(&[c]);
            }
        }
    }

    //--------------------------------------------------------------------------
    // Ring buffer helpers
    //--------------------------------------------------------------------------

    /// Push one byte into the completed-data ring buffer.
    /// Drops the byte silently if the buffer is full.
    #[inline]
    fn push_byte(&mut self, b: u8) {
        let next = (self.head + 1) % BUF_SIZE;
        if next != self.tail {
            self.buf[self.head] = b;
            self.head = next;
        }
        self.wake_reader();
    }

    /// Wake the process blocked waiting for TTY input, if any.
    fn wake_reader(&mut self) {
        if self.waiting_pid != 0 {
            let pid = self.waiting_pid;
            self.waiting_pid = 0;
            if let Some(proc) = crate::process::process_mut_if(pid) {
                if cfg!(feature = "debug") {
                    debug_marker("wake", pid, proc.state as u64, self.head as u64);
                }
                if proc.state == crate::process::ProcessState::Blocked {
                    proc.state = crate::process::ProcessState::Ready;
                    unsafe {
                        core::ptr::write_volatile(&raw mut crate::process::should_schedule, 1);
                    }
                }
            }
        }
    }

    //--------------------------------------------------------------------------
    // Public interface (called from VnodeOps)
    //--------------------------------------------------------------------------

    /// Poll keyboard and serial input from the scheduler tick.
    ///
    /// A process blocked in read() cannot poll its own input device. The timer
    /// calls this entry point so serial input can reach push_byte(), which
    /// wakes the process recorded in waiting_pid.
    pub fn poll_input() {
        let tty = unsafe { &mut *core::ptr::addr_of_mut!(TTY) };
        tty.process_input();
    }

    /// Read from the completed-lines buffer.
    ///
    /// First processes any pending keyboard/serial input through the line
    /// discipline.  Returns the bytes copied, 0 for a pending Ctrl+D (end of
    /// file), or -EAGAIN after blocking the caller until input arrives.
    pub fn read(&mut self, buf: &mut [u8]) -> isize {
        self.process_input();

        // If data available, return it
        if self.tail != self.head {
            let mut count = 0;
            while self.tail != self.head && count < buf.len() {
                buf[count] = self.buf[self.tail];
                self.tail = (self.tail + 1) % BUF_SIZE;
                count += 1;
            }
            if cfg!(feature = "debug") {
                debug_marker(
                    "read",
                    crate::process::current_pid(),
                    count as u64,
                    self.waiting_pid,
                );
            }
            return count as isize;
        }

        if self.eof_pending {
            self.eof_pending = false;
            return 0;
        }

        // No data — block the current process until input arrives.
        // The process will be woken by push_byte() when keyboard data arrives.
        let pid = crate::process::current_pid();
        if pid != 0 {
            let proc = crate::process::process_mut(pid);
            // A signal is pending: a Ctrl-C handled by the process_input()
            // above signalled the caller's own group while it was running.
            // Blocking now would sleep through it until another key arrives;
            // return -EAGAIN so it is handled at the next syscall entry (an
            // ignored one is dropped there and the caller reads again). A
            // signal the kernel defers (a handler is running) stays pending
            // there, so it must not stop the read from blocking: the
            // caller would retry forever.
            if crate::signal::acts_at_next_syscall(proc) {
                return -(EAGAIN as isize);
            }
            proc.state = crate::process::ProcessState::Blocked;
            self.waiting_pid = pid;
            if cfg!(feature = "debug") {
                debug_marker("block", pid, self.tail as u64, self.head as u64);
            }
            unsafe {
                core::ptr::write_volatile(&raw mut crate::process::should_schedule, 1);
            }
        }
        if cfg!(feature = "debug") {
            debug_marker("read", crate::process::current_pid(), 0, self.waiting_pid);
        }
        -(EAGAIN as isize)
    }

    /// Current c_lflag as TCGETS reports it.
    pub fn lflag(&self) -> u32 {
        let mut lflag = LFLAG_FIXED;
        if self.isig { lflag |= ISIG; }
        if self.canonical { lflag |= ICANON; }
        if self.echo { lflag |= ECHO; }
        lflag
    }

    /// Apply a c_lflag from TCSETS. Leaving canonical mode hands a partly
    /// typed line to the reader instead of dropping it.
    pub fn set_lflag(&mut self, lflag: u32) {
        let canonical = lflag & ICANON != 0;
        if self.canonical && !canonical {
            for i in 0..self.line_len {
                self.push_byte(self.line[i]);
            }
            self.line_len = 0;
        }
        self.canonical = canonical;
        self.echo = lflag & ECHO != 0;
        self.isig = lflag & ISIG != 0;
    }

    /// Discard input not yet read (TCSETSF).
    fn flush_input(&mut self) {
        self.tail = self.head;
        self.line_len = 0;
        self.eof_pending = false;
    }

    /// Write to serial output.
    pub fn write(&mut self, buf: &[u8]) -> usize {
        serial_write(buf);
        buf.len()
    }
}

//------------------------------------------------------------------------------
// I/O helper — write bytes to serial without creating a Tty dependency
//------------------------------------------------------------------------------

fn debug_marker(event: &str, a: u64, b: u64, c: u64) {
    if !cfg!(feature = "debug") {
        return;
    }
    use core::fmt::Write;
    let mut serial = crate::serial::SerialPort::new();
    serial.init();
    let _ = write!(
        serial,
        "DBG tty: t={} event={} a={} b={} c={}\n",
        crate::pit::get_ticks(),
        event,
        a,
        b,
        c
    );
}

fn serial_write(buf: &[u8]) {
    let mut serial = crate::serial::SerialPort::new();
    for &b in buf {
        serial.putchar(b as char);
    }
    // Note: no init() — COM1 was initialised during early boot.
}

//==============================================================================
// VnodeOps table
//==============================================================================

pub static TTY_OPS: VnodeOps = VnodeOps {
    open: Some(tty_open as VnOpen),
    close: Some(tty_close as VnClose),
    read: Some(tty_read as VnRead),
    write: Some(tty_write as VnWrite),
    lseek: None,
    readdir: None,
    ioctl: Some(tty_ioctl as VnIoctl),
};

//==============================================================================
// Vnode operation implementations
//==============================================================================

unsafe fn tty_open(_vnode: *mut Vnode, _flags: u32, _mode: u32) -> i32 {
    0
}
unsafe fn tty_close(_vnode: *mut Vnode) -> i32 {
    0
}

unsafe fn tty_read(_vnode: *mut Vnode, buf: *mut u8, len: usize, _offset: &mut u64) -> isize {
    let tty = &mut *core::ptr::addr_of_mut!(TTY);
    let slice = core::slice::from_raw_parts_mut(buf, len);
    tty.read(slice)
}

unsafe fn tty_write(_vnode: *mut Vnode, buf: *const u8, len: usize, _offset: &mut u64) -> isize {
    let tty = &mut *core::ptr::addr_of_mut!(TTY);
    let slice = core::slice::from_raw_parts(buf, len);
    tty.write(slice) as isize
}

pub unsafe fn tty_ioctl(_vnode: *mut Vnode, request: u64, arg: u64) -> i32 {
    // termios is 60 bytes (read by TCSETS*, written by TCGETS); TIOCGWINSZ
    // writes 8 bytes.
    let out_len = match request as u32 { 0x5413 => 8, 0x5401..=0x5404 => 60, 0x540F | 0x5410 => 4, _ => 0 };
    if arg == 0 || !crate::process::user_range_ok(arg, out_len) {
        return -EFAULT;
    }
    match request as u32 {
        // TIOCGWINSZ (0x5413): Get window size — return 80x25
        0x5413 => {
            let winsize: [u16; 4] = [25, 80, 0, 0];
            core::ptr::copy_nonoverlapping(winsize.as_ptr(), arg as *mut u16, 4);
            0
        }
        // TCGETS (0x5401): Get terminal attributes
        0x5401 => {
            let mut termios = [0u8; 60];
            // c_cflag at offset 8: B9600 | CS8 | CREAD | CLOCAL = 0xBFD
            termios[8..12].copy_from_slice(&[0xFD, 0x0B, 0x00, 0x00]);
            // c_lflag at offset 12: ICANON | ECHO | ISIG = 0x3CB
            let tty = &*core::ptr::addr_of!(TTY);
            termios[12..16].copy_from_slice(&tty.lflag().to_ne_bytes());
            core::ptr::copy_nonoverlapping(termios.as_ptr(), arg as *mut u8, 60);
            0
        }
        // TCSETS / TCSETSW (0x5402/0x5403): apply c_lflag (offset 12).
        // TCSETSF (0x5404) also discards unread input.
        0x5402..=0x5404 => {
            let mut lflag = [0u8; 4];
            core::ptr::copy_nonoverlapping((arg + 12) as *const u8, lflag.as_mut_ptr(), 4);
            let tty = &mut *core::ptr::addr_of_mut!(TTY);
            if request as u32 == 0x5404 {
                tty.flush_input();
            }
            tty.set_lflag(u32::from_ne_bytes(lflag));
            0
        }
        // TIOCGPGRP (0x540F): the foreground process group (0 = none).
        0x540F => {
            let fg = FG_PGRP as u32;
            core::ptr::copy_nonoverlapping(fg.to_ne_bytes().as_ptr(), arg as *mut u8, 4);
            0
        }
        // TIOCSPGRP (0x5410): make group *arg the foreground group. It must
        // exist, i.e. have an unreaped member (-EPERM otherwise); 0 clears it
        // (legacy rule). Ctrl-C still signals only its live members.
        0x5410 => {
            let mut raw = [0u8; 4];
            core::ptr::copy_nonoverlapping(arg as *const u8, raw.as_mut_ptr(), 4);
            let pgid = u32::from_ne_bytes(raw) as u64;
            if pgid != 0 && !crate::process::group_exists(pgid) {
                return -EPERM;
            }
            FG_PGRP = pgid;
            0
        }
        _ => -ENOTTY,
    }
}

/// Foreground process group of the terminal (TIOCSPGRP); 0 = none, in which
/// case Ctrl-C goes to the blocked reader only. Written with interrupts off.
static mut FG_PGRP: u64 = 0;

//==============================================================================
// DEBUG-only deterministic Ctrl-C ownership fixture (make test_tty_sigint)
//==============================================================================

/// Scratch line discipline for the fixture, so the live TTY is never touched.
#[cfg(feature = "debug")]
static mut TEST_TTY: Tty = Tty::new();

/// Exercise `handle_ctrlc` against the five ownership cases and print one
/// `TTY TEST:` line per case. `live_pid` must name an existing process; its
/// state and pending signals are restored afterwards. Runs with interrupts
/// disabled before the scheduler starts.
#[cfg(feature = "debug")]
pub fn self_test_ctrlc(serial: &mut crate::serial::SerialPort, live_pid: u64) -> bool {
    use crate::process::{process_mut_if, ProcessState};
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq; pop {}; cli", out(reg) flags, options(nostack));
    }
    let saved_schedule = unsafe { core::ptr::read_volatile(&raw const crate::process::should_schedule) };
    let (saved_state, saved_pending) = match process_mut_if(live_pid) {
        Some(proc) => (proc.state, proc.sig_pending),
        None => {
            serial.writestrs(&["TTY TEST: live process missing FAIL\n"]);
            return false;
        }
    };
    let sigint = 1u64 << crate::signal::SIGINT;
    let tty = unsafe { &mut *core::ptr::addr_of_mut!(TEST_TTY) };

    // Reset the scratch discipline to "user typed abc, no newline yet".
    fn prime(tty: &mut Tty, waiting_pid: u64) {
        *tty = Tty::new();
        tty.echo = false;
        tty.line[..3].copy_from_slice(b"abc");
        tty.line_len = 3;
        tty.waiting_pid = waiting_pid;
    }
    fn only_newline_queued(tty: &Tty) -> bool {
        (tty.head + BUF_SIZE - tty.tail) % BUF_SIZE == 1 && tty.buf[tty.tail] == b'\n'
    }
    let pending = |pid: u64| process_mut_if(pid).map(|p| p.sig_pending).unwrap_or(0);

    let mut all = true;
    let mut report = |name: &str, ok: bool| {
        serial.writestrs(&["TTY TEST: ", name, if ok { " Ctrl-C PASS\n" } else { " Ctrl-C FAIL\n" }]);
        all &= ok;
    };

    // 1. Nobody is reading: discard the partial line, publish a newline.
    prime(tty, 0);
    tty.handle_ctrlc();
    report("no-reader", tty.line_len == 0 && tty.waiting_pid == 0 && only_newline_queued(tty));

    // 2. The recorded owner no longer exists: no SIGINT anywhere, owner
    //    cleared, newline published.
    prime(tty, 0xdead_beef);
    tty.handle_ctrlc();
    report(
        "missing-owner",
        tty.waiting_pid == 0 && only_newline_queued(tty) && pending(live_pid) == saved_pending,
    );

    // 3. The owner exists but is not blocked in read(): it must not get
    //    SIGINT, and its state must not change.
    if let Some(proc) = process_mut_if(live_pid) {
        proc.state = ProcessState::Ready;
    }
    prime(tty, live_pid);
    tty.handle_ctrlc();
    let state_kept = process_mut_if(live_pid).map(|p| p.state == ProcessState::Ready).unwrap_or(false);
    report(
        "nonblocked-owner",
        tty.waiting_pid == 0
            && only_newline_queued(tty)
            && pending(live_pid) & sigint == saved_pending & sigint
            && state_kept,
    );

    // 4. The owner is blocked in read(): it gets SIGINT, becomes runnable,
    //    and queued input is discarded so no stale newline survives.
    if let Some(proc) = process_mut_if(live_pid) {
        proc.state = ProcessState::Blocked;
        proc.sig_pending = saved_pending & !sigint;
    }
    prime(tty, live_pid);
    tty.buf[0] = b'x';
    tty.head = 1;
    tty.handle_ctrlc();
    let woke = process_mut_if(live_pid).map(|p| p.state == ProcessState::Ready).unwrap_or(false);
    report(
        "blocked-owner",
        pending(live_pid) & sigint != 0 && woke && tty.head == tty.tail && tty.waiting_pid == 0,
    );

    // 5. The foreground reader itself ran the Ctrl-C (process_input()
    //    inside its own read() signals its group while it is still
    //    running; PID 1, the only process here, is never group-signalled,
    //    so the SIGINT is set directly). With nothing to read, read() must
    //    return -EAGAIN instead of blocking through the signal.
    let saved_current = crate::process::current_pid();
    if let Some(proc) = process_mut_if(live_pid) {
        proc.state = ProcessState::Running;
        proc.sig_pending = saved_pending | sigint;
    }
    prime(tty, 0);
    tty.line_len = 0;
    crate::process::debug_set_current_pid(live_pid);
    let mut byte = [0u8; 1];
    let result = tty.read(&mut byte);
    let still_running = process_mut_if(live_pid).map(|p| p.state == ProcessState::Running).unwrap_or(false);
    report(
        "running-reader",
        result == -(EAGAIN as isize) && still_running && tty.waiting_pid == 0,
    );

    // 6. The same, but a signal handler is running: the kernel defers the
    //    SIGINT until the handler returns, so read() must block (otherwise
    //    the caller's retry loop would spin) and record the reader.
    let saved_in_signal = process_mut_if(live_pid).map(|p| p.in_signal).unwrap_or(false);
    if let Some(proc) = process_mut_if(live_pid) {
        proc.state = ProcessState::Running;
        proc.sig_pending = saved_pending | sigint;
        proc.in_signal = true;
    }
    prime(tty, 0);
    tty.line_len = 0;
    let result = tty.read(&mut byte);
    let blocked = process_mut_if(live_pid).map(|p| p.state == ProcessState::Blocked).unwrap_or(false);
    report(
        "deferred-signal",
        result == -(EAGAIN as isize) && blocked && tty.waiting_pid == live_pid,
    );
    crate::process::debug_set_current_pid(saved_current);

    if let Some(proc) = process_mut_if(live_pid) {
        proc.state = saved_state;
        proc.sig_pending = saved_pending;
        proc.in_signal = saved_in_signal;
    }
    // Print before interrupts come back: a DEBUG IRQ frame dump could
    // otherwise land inside this line and hide it from the harness (seen as
    // "TTY TES<IRQ frame>T: all Ctrl-C cases PASS", 3 of 9 runs).
    serial.writestrs(&["TTY TEST: all Ctrl-C cases ", if all { "PASS\n" } else { "FAIL\n" }]);
    unsafe {
        core::ptr::write_volatile(&raw mut crate::process::should_schedule, saved_schedule);
        if flags & 0x200 != 0 {
            core::arch::asm!("sti", options(nostack));
        }
    }
    all
}
