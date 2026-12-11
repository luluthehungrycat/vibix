# VIBIX Kernel Roadmap

A Unixoid kernel for x86-64, written in Rust + NASM assembly.

---

## Cross-stack product milestones (proposed)

These milestones describe the integrated VIBIX/VIBIT/VISH/GVIBU product, not just kernel feature completion. Existing kernel milestones and OpenSpec contracts remain in force. See [terminal MVP tracking issue #14](https://github.com/luluthehungrycat/vibix/issues/14) for the release acceptance checklist. Local development progress must not be presented as merged or release-verified.

| Milestone | Outcome | Gate |
|---|---|---|
| M0 — Interactive terminal MVP | A usable QEMU terminal OS with persistent data, native utilities and recoverable errors | Pinned four-repo build, repeatable KVM/TCG acceptance, documented manual walkthrough and reviewable changes |
| M1 — Native SDK and C runtime | Host cross-builds produce native static VIBIX ELF programs | Documented ABI, startup/exit, linker layout, allocator, errno, stdio, filesystem/process calls and conformance probes |
| M2 — Programmable OS | Native interpreter and basic C compilation | Minimal static CPython builds/runs scripts, REPL and file I/O; small host-side C compiler emits runnable native ELF; optional native compiler port after SDK |
| M3 — Graphical desktop foundation | Userspace graphical session, terminal and simple applications | Safe framebuffer mapping, input events, surface ownership, software compositing and process isolation; keyboard/mouse interaction |
| M4 — Self-hosted development | Edit, compile and execute a small C program entirely inside VIBIX | Native compiler, linker or direct ELF emission, headers/runtime, reproducible on-target test |

M1–M4 are proposed sequencing, not release dates or claims of implementation. M3 can proceed independently of M2 once its own kernel/runtime prerequisites exist; avoid expanding M0 to include it.

### Post-terminal design directions

- **SDK/libc:** keep kernel syscall ABI distinct from userspace C ABI. Reconcile startup registers/stack, ELF segments, fd inheritance and error semantics; evaluate adapting a small existing libc versus maintaining a subset. Add static CRT/linker and a host cross-toolchain first. Do not promise Linux binary compatibility.
- **CPython:** inventory required POSIX/libc facilities against a pinned upstream version; cross-compile with a matching host build interpreter, configure cache answers backed by actual probes, and start with static modules, minimal standard library and native REPL/script/file tests. Account for filesystem size/path limits and runtime memory. Threads, sockets, dynamic extensions and broad stdlib parity are separate gates; MicroPython is an optional smaller intermediate milestone.
- **Compiler:** a compiler implemented in C or Rust that accepts a subset of C is distinct from a Rust compiler. Begin with host-side direct x86-64 ELF emission or an existing backend; validate arithmetic, branches, functions, pointers, calls and runtime ABI against execution in VIBIX. Evaluate chibicc/TinyCC or other suitable references and licensing before choosing a port. Native self-hosting is a later milestone.
- **Desktop:** reuse existing framebuffer/keyboard foundations only through documented userspace interfaces. Start with a simple software-rendered compositor/window manager, input routing, terminal application and isolation tests; avoid committing to X11/Wayland, GPU acceleration or a full widget toolkit prematurely.

---

## ✅ Done

### Core Infrastructure
- Two-stage boot (Multiboot ELF32 wrapper → 64-bit flat binary)
- PS/2 keyboard driver, VBE framebuffer (1024×768×32)
- Per-process PML4 page tables (fork deep-copies, exec allocates fresh)
- Round-robin scheduler (100 Hz PIT timer)

### ELF Loader
- ELF64 executable loading with multi-segment support, including load-local shared-page provenance (Rust ELF probe reaches `OK` without exception)
- Loads via per-process PML4 (not identity map) — current committed implementation
- Pages always allocated fresh on exec (no parent-memory corruption)
- DEBUG-only Rust ELF scheduler evidence correlates target PID, CR3, executable RIP range, ordered `IN`/`USER`/`OUT` events, and three bounded round trips

### VFS
- Vnodes with function-pointer dispatch
- initramfs (embedded tar archive)
- devfs (null, zero, ttyS0)
- Pipes (heap-allocated, refcounted shared buffer): blocking read/write (`-EAGAIN` retry
  contract), end of file when the last writer closes, `EPIPE` + SIGPIPE when the last reader closes
- TTY with ring buffer (COM1 serial): canonical line discipline, single echo, Ctrl-C SIGINT,
  Ctrl-D end of file

### System Calls (32+)
fork, exec, exit, waitpid, open, close, read, write, dup, dup2,
ioctl, brk, sbrk, chdir, getcwd, getpid, getppid, getuid, geteuid,
getgid, getegid, getpgid, setpgid, getpgrp, setsid, kill, reboot,
mkdir, getdents, signal, sigaction, sigreturn, pause, nanosleep,
alarm, syslog, times, uname, uptime

### Signal Handling (Phases 1-2)
- **Ctrl+C → SIGINT**: `handle_ctrlc()` sets `sig_pending` and unblocks the reader.
  Uses existing SIGINT check in `syscall_handler()` (exit with 130).
- **signal.rs**: `SigAction` struct, `deliver_pending_signals()` (modifies iretq frame for
  custom handlers, pushes 160-byte signal frame on user stack), `check_signals_syscall()`.
- **Syscalls**: `sys_kill` (28), `sys_sigaction` (29), `sys_sigreturn` (30).
- **Assembly**: `sigreturn_frame` buffer + sigreturn-aware GPR push in `.exit_or_block`.
- **Scheduler**: kill-and-re-select loop in `scheduler_tick` + `scheduler_switch_exit`.

### Bug Fixes & Features
- **sys_getcwd (syscall 27)**: Implemented `sys_getcwd()` handler. Copies cwd
  from per-process `[u8; 256]` buffer to user space with NUL termination.
- **WNOHANG**: `sys_waitpid` now respects the WNOHANG flag — returns 0
  immediately when a child is still running instead of blocking.
- **Userspace test suite**: NASM test program covering pipe, dup, dup2, getcwd,
  chdir+getcwd, fd error conventions, VFS/TTY validation, and dup2 refcount survival.
- **GPF #13 (SYSRETQ SS selector)**: STAR[63:48] changed from KERNEL_DS(0x10)
  to 0x13 so `SS = 0x13 + 8 = 0x1B` with correct RPL=3.
- **ELF after fork**: Removed `translate_in_pml4()` reuse — exec always
  allocates fresh pages, never writes onto parent's physical pages.
- **Current ELF overlap-loader fix**: `elf::load` records pages allocated during one load call,
  reuses shared PT_LOAD pages, and preserves later partial-page file bytes.
- **Descriptor error semantics**: covered close/dup/dup2 and VFS descriptor handlers reject
  out-of-range, closed, and stale descriptors with documented VIBIX results; `dup2` validates
  its source before same-fd no-op handling and DEBUG builds assert fd/OFT invariants.

### Userspace workflow: VIBIX → VIBIT → VISH → external GVIBU command
- `integration/manifest.json` + `integration/build.py` build VIBIT (flat), Rust VISH (ELF) and the
  GVIBU multicall ELF from their own repos, write a deterministic initramfs, build the kernel in a
  synced copy, and record commits, dirty state, tool versions and SHA-256 sums in
  `integration/out/build-record.json`.
- `integration/acceptance.py --accel kvm|tcg` boots the image and drives the real shell over serial:
  3 s idle, external `true`/`false`/`echo`/`printenv` with exact output, quoted arguments and exit
  codes, `export` + environment inheritance, `command not found` (127), clear rejection of
  pipelines/redirections with nothing run, 100 launch/wait cycles (PIDs > 99), `exit` and Ctrl-C
  (status 130) with VIBIT respawn, and `poweroff` through VIBIT with QEMU exiting by itself.
  Evidence is guest serial only (`VIBIX: PID n exited with code c`, VIBIT reap lines).
- Shell-requested shutdown uses an exit-status protocol (250 = poweroff, 251 = reboot) because
  forked processes do not share memory; see SYSCALL.md "Process startup and lifecycle contract".
- `reboot` reports `did not take effect` instead of falling through silently; Ctrl-C no longer
  leaves a stale newline for the next tty reader.

### Milestone 1: pipelines and redirection (2026-12-07)
- VISH runs `a | b | c` with one pipe per neighbour and `<`, `>`, `>>`, `2>`, `2>>`, `2>&1`, `>&2`,
  applied left to right after the pipe plumbing; the pipeline status is the last stage's. Shell
  builtins accept redirections (saved and restored with `dup`/`dup2`); builtins inside multi-stage
  pipelines and other `N>&M` forms are refused with nothing run. Empty pipeline stages are syntax
  errors.
- GVIBU ships VIBIX `cat`, `wc`, `head` (and `yes`, which now stops on write errors).
- Kernel: blocking pipes; descriptors close at exit (not at reap) so readers see end of file while
  the shell still waits; exec frees the replaced address space (free pages stay identical over 100
  fork/exec/exit cycles); first-fit contiguous page allocation (fork no longer fails on
  fragmented memory); `open` reports `EROFS`/`EISDIR`; `reboot` is PID 1 only.
- Redirection targets today: devices (`/dev/null`, ...) for output and read-only initramfs files for
  input. Creating files fails clearly with `Read-only file system` until milestone 2.
- Acceptance (KVM and TCG): `echo hello world | wc`, a three-stage pipe, `yes | head -n 5000 | wc`
  (10 000 bytes through 4 KiB pipes), `yes | head -n 3` (writer dies with SIGPIPE, 141),
  `cat < /etc/motd`, `wc -l < /etc/motd`, `nosuchcmd 2>&1 | wc -l`, `> /dev/null`, builtin
  redirection, clear errors for `> /tmp/x` and missing input files, Ctrl-D end of file and respawn,
  and the free-page leak check.

### Milestone 2: writable in-memory files (2026-12-08)
- `/tmp` is a tmpfs: one flat directory of regular files backed by physical pages (32 files,
  256 KiB per file, 2 MiB in total; `ENOSPC`/`EFBIG` beyond that). `open` creates (`O_CREAT`),
  truncates (`O_TRUNC`) and appends (`O_APPEND`, honoured by both write syscalls); relative paths
  resolve against the working directory. New `unlink` (31); `chdir` stores a canonical path.
  A file's pages are freed on truncation, or once it is unlinked and closed.
- Everything outside `/tmp` stays read-only (`EROFS`); directories give `EISDIR`.
- VISH `cd` works on VIBIX (kernel `chdir`, `PWD` from `getcwd`); GVIBU ships `rm [-f]`.
- Acceptance (KVM and TCG): `>` creates, `>>` appends, `>` truncates, `<` and `cat FILE` read back,
  a 12 000-byte (three-page) file from `yes | head -n 6000 > /tmp/big`; the kernel's reap lines show
  the two files holding exactly 4 pages and `rm` returning all of them (negative control: with
  page release disabled the check fails, 64790 → 64786). `cd /tmp`, relative redirects and
  relative paths in children; a file outlives the shell that wrote it; errors for `> /etc/x`,
  `> /tmp`, `rm /etc/motd`, `rm /tmp`, `cd /etc/motd`.

### tmpfs directories and ls (2026-12-08)
- `mkdir` (32) and `rmdir` (33): tmpfs directories nest; `rmdir` refuses non-empty directories
  (`ENOTEMPTY`) and mount points (`EBUSY`). `getdents` now continues across calls (it restarted at
  entry 0, so a reader looping to the end never finished) and reports real `d_type` values;
  `/bin`, `/sbin`, `/etc` list their initramfs files. GVIBU ships `ls [-aF]`, `mkdir`, `rmdir`.
- Kernel heap leak fixed: every initramfs lookup allocated a vnode that was never freed (80 bytes
  per command, measured through the new heap figure in the reap line). The acceptance test now
  requires an identical heap after each of the 100 cycles.

### Raw terminal mode and shell line editing (2026-12-08)
- `tcsetattr` applies ICANON, ECHO and ISIG; without ICANON bytes reach `read` as they arrive.
  `tcgetattr`/`tcsetattr` returned errors as positive numbers; they are negative now.
- VISH on VIBIX edits its own input line in raw mode (echo, backspace, Up/Down history, 32
  entries) and restores cooked mode before running a command. A history bug (browsing state
  survived a recalled line, so the next Up skipped an entry) was found by the acceptance run.
- Acceptance: Up recalls and runs the previous line, Up+Down gives an empty line, DEL edits, and
  `head -n 1` started from the shell reads an echoed cooked line. Negative controls: without
  kernel raw mode every line is echoed twice; without the shell's cooked restore `head`'s input
  is not echoed.

### Full-screen editor (2026-12-08)
- GVIBU `edit FILE`: a modeless screen editor on the raw terminal — arrows, Home/End,
  PgUp/PgDn, Backspace/Delete, Enter, tabs shown to 8 columns, horizontal scrolling, a status
  line; Ctrl-S saves (adding a missing final newline), Ctrl-Q quits and asks twice when there
  are unsaved changes. It uses the alternate screen and restores the terminal mode on exit.
- `ioctl` (34) reaches the terminal's `TIOCGWINSZ` (fixed 80x25) and termios requests.
- Found while building it: GVIBU flat binaries left `.bss` out of the file (so it shared the
  stack page) and needed more than the kernel's single 4 KiB stack page. `vibix.ld` now links
  `.bss` into the file and `_start` moves to a 64 KiB stack from `brk`.
- Acceptance: new file, cursor edits on an existing file, unsaved-quit warning, read-only save
  error, directory/usage/not-a-terminal errors, status line on row 25, and every page and heap
  byte returned. Negative control: without syscall 34 the editor falls back to 24 rows and the
  row-25 check fails.

### User faults kill the process, not the machine (2026-12-09)
- A CPU exception in ring 3 (page fault, #GP, #UD, divide error, ...) terminates only the
  faulting process with status 128 + signal (139 SIGSEGV, 132 SIGILL, 136 SIGFPE) and a
  `VIBIX: PID n killed by signal ...` line; the shell and the rest of the system keep running.
  Ring-0 faults, faults in init, NMI, double fault and machine check still halt.
- Acceptance probe `/bin/fault` (flat NASM binary from `integration/fault.asm`, acceptance
  image only): null read, kernel-memory read, `hlt`, `ud2`, divide by zero, and a faulting
  pipeline stage; every page and heap byte is returned. Negative control: with the old
  handler the first probe halts the guest (`VIBIX: EXCEPTION`).

### Milestone 4: persistent storage at /data (2026-12-09)
- Kernel: ATA PIO driver for the primary IDE master (`ata.rs`; polled, LBA28, write cache
  flushed once per operation) and VBFS (`vfs/diskfs.rs`), a small inode file system with
  4 KiB blocks, a block bitmap, 128 inodes, 12 direct blocks plus one indirect block per file,
  and 32-byte directory entries. Mounted at `/data` when the disk carries a VBFS superblock;
  otherwise `/data` is an empty read-only directory and the boot log says why.
- Every existing program works on it unchanged (shell redirections, `cat`, `wc`, `head`, `ls`,
  `mkdir`, `rmdir`, `rm`, `edit`): the VFS write paths now dispatch to any writable file system.
- `integration/vbfs.py` formats images (`mkfs`) and reads them back (`ls`, `tree`, `cat`, `df`).
- Acceptance: one fresh 16 MiB image, three boots. Boot 1 writes files, a directory and a
  60000-byte file (indirect block) and checks errors; boot 2 finds them intact after the
  power-off, rewrites one, removes the rest and renames files and directories (`mv`, rename
  syscall 35); boot 3 finds the rewrite, the renamed tree and every removed
  block and inode free again (kernel mount line). A host-side read of the image after boots 1
  and 2 must agree, and `vbfs.py check` must find no leak, orphan or damage after every boot.
- Mount check (`check_and_repair`): images with a block shared by two files or pointers outside
  the data area are refused; power-loss leftovers (including the second name of an interrupted
  rename) are repaired or reported. Four damaged copies of boot 1's disk are booted in every acceptance run. Negative controls: boot-2 checks against a fresh image fail; without a
  disk or with an unformatted one `/data` is read-only and the image is left untouched.

### Tests
- `make test` — 25 required integration markers (as defined by `test_kernel.py`)
- `make test_vibit` — 7 VIBIT init/shell fork/exec/blocking-read checks
- VIBIT/vish integration — external VIBIT init launches the NASM vish shell; bounded shell handoff and continuation checks pass
- `python3 integration/acceptance.py --accel kvm|tcg` — full VIBIT → Rust VISH → GVIBU workflow,
  pipelines and redirection (see above)
- `make test_tty_sigint` — deterministic no-reader, stale-reader, non-blocked-owner, and
  blocked-owner Ctrl-C cases pass without panic or exception (the DEBUG boot fixture
  `vfs::tty::self_test_ctrlc` exists since 2026-12-07; earlier claims had no fixture)
- `make test_vibit_rust_shell` — DEBUG Rust VISH help/exit/respawn/Ctrl-C sequence (passes since
  DEBUG frame dumps are capped at 64 scheduler events)
- `make test_vibit_rust` — readiness-aware KVM/TCG retries, Rust ELF `OK`, no exception,
  shared-page provenance, and three bounded PID/CR3/RIP-correlated scheduler round trips
  (final evidence: PID 3, CR3 `0x297000`, RIP range `0x2000000–0x2000019`, 10 events).
- `make test_vibit_rust_large` — test-time 257-page synthetic ELF, lower-level provenance-arena
  capacity/cleanup regression, VIBIT `/bin/vish` fork/exec handoff, clean child exit/reap,
  shell respawn, and a subsequent completion marker.
- `make test_elf_rollback` — DEBUG truncation, PMM exhaustion, metadata exhaustion, rollback,
  reuse, and no-panic/no-exception cases pass.

---

## 🧭 Userspace milestones (in order)

1. ~~**Pipelines and redirection**~~ — done 2026-12-07 (see "Milestone 1" above).
2. ~~**Writable in-memory files**~~ — done 2026-12-08 (see "Milestone 2" above).
3. ~~**Minimal editor**~~ — done 2026-12-08: GVIBU `edit` (see "Full-screen editor" above).
   Still missing: `c_cc`/VMIN/VTIME, a real window size (fixed 80x25), search, undo.
4. ~~**Persistent block storage**~~ — first slice done 2026-12-09: ATA PIO + VBFS at `/data`
   (see "Milestone 4" above). `rename` added 2026-12-09. Still missing: a journal,
   virtio-blk, a guest-side `mkfs`, more than 126 files, booting the root file system from disk.
5. **Terminal MVP** — raw-mode line editing with history in VISH is done (2026-12-08).
   2026-12-09: each pipeline is a process group in the terminal's foreground, so Ctrl-C stops
   every stage and leaves the shell running; VISH expands `$NAME`, `${NAME}` and `$?`; PATH
   is read on every lookup. Job control (`&`, `jobs`, `fg`, `bg`, Ctrl-Z) is deferred, see
   "Process groups and job control" below.
   2026-12-11: GVIBU ships `cp`, `pwd`, `env`, `grep`, `tail` and `ps` (on the new `getprocs`
   syscall 38), each acceptance-tested in the guest. Their limits: `cp` copies regular files
   only (no `-r`, modes or links); `grep` patterns are literals with `.`, `*`, `^`, `$` (no
   brackets, groups, `-E`), lines up to 4096 bytes; `env` prints (with `-i` and `NAME=value`)
   but cannot run a command; `tail` keeps the newest 256 KiB of input; `ps` takes no options.
6. **Graphics and a desktop** — framebuffer compositor and windowed apps.

Known gaps after milestone 2: tmpfs has no `O_EXCL`, and its pages must come from the low 32 MiB
the kernel identity-maps. Shell builtins cannot run inside multi-stage pipelines; no `<<`
here-documents; only `2>&1` and `>&2` descriptor duplications; the std
GVIBU `printenv` still prints an empty line for an unset variable (the VIBIX one is fixed).

---

## 📋 Short Tasks (Next)

### Known bugs (found 2026-12-09, not fixed yet)
- **nanosleep (5) hangs the system.** It busy-waits for PIT ticks inside the syscall, where
  interrupts are masked (FMASK clears IF), so the tick count never moves and the only CPU
  spins forever. Nothing in VIBIT, VISH or GVIBU calls it today; a `sleep` command needs it
  fixed first (block the caller until a wake tick instead of spinning).
- **Kernel heap high-water.** The first run of each new kind of command leaves 80 bytes of
  kernel heap unavailable for good (`true`, `false`, `fds`, `edit`, ...); repeats of a
  command are byte-stable (100 launch/wait cycles, repeated jobs). Cause not yet traced
  (allocator remnant or a lazily created table).

### Follow-up OpenSpec changes from PR #8 review
- **TTY foreground SIGINT** (`fix-tty-sigint-foreground-reader`): completed foreground-reader routing,
  wakeup, bounded integration coverage, and deterministic no-reader/stale/non-blocked/blocked-owner cases.
- **Rust vish probe prerequisite** (`build-rust-vish-test-prerequisite`): completed sibling ELF build,
  staging, and runtime Rust probe validation without sibling source changes.
- **Scalable ELF provenance** (`remove-elf-page-provenance-ceiling`): completed reclaimed metadata arena,
  cleanup, >256-page regression, and DEBUG failure-injection rollback coverage.

### 3. Signal handling — userspace test
- **File**: `userspace/vibix_signal_test.inc`
- **Why**: `sys_kill`, `sys_sigaction`, `sys_sigreturn` are kernel-complete but untested
- **Work**: NASM test program that installs SIGUSR1 handler, raises it via `sys_kill`, verifies
  the handler ran (flag check). Also test SIGINT termination and uncatchable SIGKILL.

### 5. mmap / munmap
- **Why**: Memory mapping for dynamic allocation
- **Work**: Implement file-backed and anonymous mmap. Heavy — involves page-level VMA tracking.

### 6. Process groups / session management
- **Why**: setsid, getpgid, setpgid, getpgrp exist but untested
- **Work**: Verify job-control primitives work end-to-end

### Validation limitations retained
- Correlated DEBUG evidence proves the target process's bounded scheduler round trips, not
  scheduler fairness, long-term liveness, or PID/range-correlated behavior for other processes.
- The large-ELF fixture is generated at test time and remains temporary/ignored; its lifecycle
  assertion now covers completion marker → VIBIT reap/respawn → subsequent marker.
- Running the ordinary `test_kernel.py` marker suite directly against a DEBUG image is not a
  required gate: DEBUG rollback self-tests can delay normal userspace markers beyond its bounded
  timeout. The dedicated DEBUG TTY and ELF rollback harnesses pass.
- Aggregate strict OpenSpec validation passes all 9 active changes. The archived
  `fix-multisegment-elf-iretq-gpf` change is intentionally outside the active aggregate and is
  not a current blocker.

---

## 🏗️ Medium Projects

### Signals (full implementation)
- Verify signal delivery on syscall return and interrupt return
- Signal masking, pending signal coalescing
- `sigprocmask`, `sigsuspend`, `sigpending`
- Test with a process that sets up a handler and raises SIGUSR1 to itself

### mmap (anonymous + file-backed)
- Virtual memory area (VMA) tracking
- Page-level allocation on first access (demand paging)
- Shared mappings between processes
- Test with allocation, access, and deallocation

### Process groups and job control
- ~~Foreground process group for TTY; SIGINT via Ctrl+C to the whole group~~ — done 2026-12-09
  (setpgid 36, getpgid 37, ioctl TIOCSPGRP/TIOCGPGRP; VISH makes each pipeline one group).
- Deferred: SIGTSTP via Ctrl+Z, background jobs (`&`), `jobs`/`fg`/`bg`. Stopping needs a
  Stopped process state, SIGCONT, `waitpid` reporting stopped children (WUNTRACED), and
  SIGTTIN/SIGTTOU for background readers of the tty; none of that exists yet.
  Safe behaviour today (acceptance-tested): Ctrl+Z stops nothing and the foreground job keeps
  running until it ends or Ctrl+C reaches it; `&` is not
  special in VISH, so a trailing `&` is passed to the program as an argument and the job
  still runs in the foreground, where Ctrl+C reaches it; the shell never leaves a child
  unreaped because it waits for every stage before the next prompt.

---

## 🚀 Longer-Term

### Dynamic linking (ELF interpreter)
- Load the dynamic linker as an ELF interpreter
- Pass AT_* auxiliary vector on stack
- Userspace `ld.so` implementation (NASM or Rust)

### SMP
- APIC init, IPI, per-CPU data
- Spinlocks, atomic ops
- Multi-core scheduler

### Network stack
- Simple NIC driver (e1000 / virtio)
- ARP, IP, UDP, TCP in Rust
- Socket API

### Extended filesystem
- FAT32 or ext2 driver (read+write)
- Block cache
- Mount from disk image

---

*Last updated: 2026-12-07*
