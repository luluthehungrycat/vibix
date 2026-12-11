# VIBIX Syscall ABI Specification

**Version:** 2.9  
**Status:** Stable  
**Last updated:** 2026-12-11

This document defines the VIBIX system call interface — the contract between
user-mode programs and the kernel.  Any program targeting VIBIX must follow
these conventions.

---

## Table of Contents

- [Calling Convention](#calling-convention)
- [Syscall Numbers](#syscall-numbers)
- [Return Values and Errors](#return-values-and-errors)
- [Executable Format](#executable-format)
- [Process Model](#process-model)
  - [Process startup and lifecycle contract](#process-startup-and-lifecycle-contract)
  - [Blocking calls](#blocking-calls)
- [Memory Layout](#memory-layout)
- [Syscall Reference](#syscall-reference)
  - [0 — exit](#0--exit)
  - [1 — write](#1--write)
  - [2 — read](#2--read)
  - [3 — getpid](#3--getpid)
  - [4 — brk](#4--brk)
  - [5 — nanosleep](#5--nanosleep)
  - [6 — uname](#6--uname)
  - [7 — reboot](#7--reboot)
  - [8 — fork](#8--fork)
  - [9 — exec](#9--exec)
  - [10 — waitpid](#10--waitpid)
  - [11 — mmap](#11--mmap)
  - [12 — open](#12--open)
  - [13 — close](#13--close)
  - [14 — read (VFS)](#14--read-vfs)
  - [15 — write (VFS)](#15--write-vfs)
  - [16 — lseek](#16--lseek)
  - [17 — getdents](#17--getdents)
  - [18 — dup](#18--dup)
  - [19 — dup2](#19--dup2)
  - [20 — pipe](#20--pipe)
   - [24 — isatty](#24--isatty)
   - [25 — tcgetattr](#25--tcgetattr)
   - [26 — tcsetattr](#26--tcsetattr)
- [Change Log](#change-log)

---

## Calling Convention

Syscalls use the `syscall` instruction (LSTAR MSR, Ring 3 → Ring 0).

### Argument registers

| Register | Role                                   |
|----------|----------------------------------------|
| `rax`    | Syscall number                         |
| `rdi`    | arg1                                   |
| `rsi`    | arg2                                   |
| `rdx`    | arg3                                   |
| `r8`     | arg4                                   |
| `r9`     | arg5 *(wired in dispatch but ignored)* |

### Return register

| Register | Role         |
|----------|--------------|
| `rax`    | Return value |

### Preserved registers

The kernel saves and restores `rcx` and `r11` (clobbered by `syscall`/`sysretq`).
**All other registers** (including `rbx`, `rbp`, `r12`–`r15`, `rsi`, `rdi`,
`rdx`, `r8`, `r9`, `r10`) are **clobbered** — the kernel does not save or
restore them on syscall entry/exit.  Userspace must treat every syscall as a
full register clobber.

> **Note for compilers:** When generating syscall wrappers, save any live
> registers before `syscall` and restore them after.
>
> **Fixture invariant:** VIBIX assembly regression fixtures follow the same
> rule. A descriptor, pointer, length, loop counter, or comparison value that
> remains live after a syscall is reloaded from memory or saved on the stack;
> fixture helpers do not rely on any non-preserved register surviving a call.

### Example

```asm
; write(1, msg, 15)
mov rax, 1          ; syscall number
mov rdi, 1          ; arg1: fd = stdout
lea rsi, [rel msg]  ; arg2: buffer
mov rdx, 15         ; arg3: length
syscall             ; ⟶ rax = bytes written
```

---

## Syscall Numbers

| #  | Name       | Signature                                                     | Status |
|----|------------|---------------------------------------------------------------|--------|
| 0  | `exit`     | `void exit(int code)`                                         | ✅     |
| 1  | `write`    | `ssize_t write(int fd, const void *buf, size_t len)`          | ✅ VFS |
| 2  | `read`     | `ssize_t read(int fd, void *buf, size_t len)`                 | ✅ VFS |
| 3  | `getpid`   | `pid_t getpid(void)`                                          | ✅     |
| 4  | `brk`      | `int brk(void *addr)`                                         | ✅     |
| 5  | `nanosleep`| `int nanosleep(unsigned int sec, unsigned int nsec)`          | ✅     |
| 6  | `uname`    | `int uname(struct utsname *buf)`                              | ✅     |
| 7  | `reboot`   | `int reboot(int magic, int magic2, int cmd)`                  | ✅     |
| 8  | `fork`     | `pid_t fork(void)`                                            | ✅     |
| 9  | `exec`     | `int exec(const char *path, char *const argv[], char *const envp[])` | ✅ |
| 10 | `waitpid`  | `pid_t waitpid(pid_t pid, int *wstatus, int flags)`           | ✅     |
| 11 | `mmap`     | `void *mmap(void *addr, size_t length, int prot, int flags, int fd, off_t offset)` | ✅ Anonymous |
| 12 | `open`     | `int open(const char *path, int flags, ...)`                  | ✅     |
| 13 | `close`    | `int close(int fd)`                                           | ✅     |
| 14 | `read`     | `ssize_t read(int fd, void *buf, size_t len)`                 | ✅ VFS |
| 15 | `write`    | `ssize_t write(int fd, const void *buf, size_t len)`          | ✅ VFS |
| 16 | `lseek`    | `off_t lseek(int fd, off_t offset, int whence)`               | ✅     |
| 17 | `getdents` | `int getdents(int fd, struct dirent *dirp, int count)`        | ✅     |
| 18 | `dup`      | `int dup(int oldfd)`                                          | ✅     |
| 19 | `dup2`     | `int dup2(int oldfd, int newfd)`                              | ✅     |
| 20 | `pipe`     | `int pipe(int pipefd[2])`                                     | ✅     |
| 23 | `chdir`    | `int chdir(const char *path)`                                 | ✅     |
| 24 | `isatty`   | `int isatty(int fd)`                                         | ✅     |
| 25 | `tcgetattr`| `int tcgetattr(int fd, void *termios)`                       | ✅     |
| 26 | `tcsetattr`| `int tcsetattr(int fd, const void *termios)`                 | ✅     |
| 27 | `getcwd`   | `char *getcwd(char *buf, size_t size)`                        | ✅     |
| 31 | `unlink`   | `int unlink(const char *path)`                                | ✅     |
| 32 | `mkdir`    | `int mkdir(const char *path, int mode)`                       | ✅     |
| 33 | `rmdir`    | `int rmdir(const char *path)`                                 | ✅     |
| 34 | `ioctl`    | `int ioctl(int fd, unsigned long request, void *arg)`         | ✅ TTY |
| 35 | `rename`   | `int rename(const char *old, const char *new)`                | ✅     |
| 36 | `setpgid`  | `int setpgid(int pid, int pgid)`                              | ✅     |
| 37 | `getpgid`  | `int getpgid(int pid)`                                        | ✅     |
| 38 | `getprocs` | `int getprocs(void *buf, size_t len)`                         | ✅     |

Slots 21–22 (stat/fstat) and 28–30 (signals) are in use but not yet
documented here; 39–63 are reserved for future expansion.

---

## Return Values and Errors

- **Success:** Returns a non-negative value (typically `>= 0`).
- **Error:** Returns a negative errno value cast to `u64` (i.e. `-errno as u64`).
- **Unknown syscall number:** Returns `u64::MAX`.

A per-process `errno` value is maintained and set by syscalls on error.
Userspace **must** check the return value — a negative value (or `u64::MAX`)
indicates an error, and `errno` contains the specific error code.

### Error codes

| Code | Name            | Meaning                              |
|------|-----------------|--------------------------------------|
| 1    | `EPERM`         | Operation not permitted              |
| 2    | `ENOENT`        | No such file or directory            |
| 3    | `ESRCH`         | No such process                      |
| 5    | `EIO`           | I/O error (disk transfer failed, or a VBFS block pointer is out of range) |
| 9    | `EBADF`         | Bad file descriptor                  |
| 11   | `EAGAIN`        | The call blocked; retry it (see [Blocking calls](#blocking-calls)) |
| 12   | `ENOMEM`        | Out of memory                        |
| 13   | `EACCES`        | Permission denied                    |
| 14   | `EFAULT`        | Bad address                          |
| 16   | `EBUSY`         | Busy (mount point, root)             |
| 17   | `EEXIST`        | File exists                          |
| 18   | `EXDEV`         | Cross-device link (rename between file systems) |
| 19   | `ENODEV`        | No such device                      |
| 20   | `ENOTDIR`       | Not a directory                      |
| 21   | `EISDIR`        | Is a directory                       |
| 22   | `EINVAL`        | Invalid argument                     |
| 23   | `ENFILE`        | File table overflow                  |
| 24   | `EMFILE`        | Too many open files                  |
| 25   | `ENOTTY`        | Inappropriate ioctl for device       |
| 27   | `EFBIG`         | File too large (tmpfs: 256 KiB; VBFS: 4 243 456 bytes) |
| 28   | `ENOSPC`        | No space left (tmpfs: 32 files, 2 MiB; VBFS: free blocks or inodes) |
| 29   | `ESPIPE`        | Illegal seek                         |
| 30   | `EROFS`         | Read-only filesystem                 |
| 32   | `EPIPE`         | Broken pipe (no reader left)         |
| 36   | `ENAMETOOLONG`  | File name too long                   |
| 38   | `ENOSYS`        | Function not implemented             |
| 39   | `ENOTEMPTY`     | Directory not empty                  |

Each syscall defines its own specific return convention (see
[Syscall Reference](#syscall-reference)).

### User pointers

Every buffer the kernel copies into or out of (read/write 1, 2, 14, 15,
getdents, stat, fstat, getcwd, uname, pipe, waitpid's status, sigaction,
tcgetattr/TIOCGWINSZ, exec's vectors) must lie entirely in user space
(`0x2000000` up to `0x0000_8000_0000_0000`) on present, user-accessible pages
of the caller. Otherwise the call fails with `-EFAULT` before anything is
copied or changed.

---

## Executable Format

VIBIX supports:

- **Flat binaries** — output of `nasm -f bin`. The first byte of the binary is
  the first instruction executed (equivalent to `_start`). Used for the built-in
  init program.
- **ELF64 executables** — standard `ET_EXEC` files. The loader parses `PT_LOAD`
  segments, allocates physical pages, maps them at the requested virtual addresses
  with appropriate permissions, and zero-fills BSS.

Programs are loaded from the embedded initramfs at `/sbin/init` (PID 1) or via
the `exec` syscall from any VFS path.

### Building for VIBIX

**ELF64 executable:**
```makefile
my_program: my_program.asm
    nasm -f elf64 $< -o my_program.o
    ld -o my_program my_program.o
```

ELF executables can be loaded at runtime via `exec()` from any path the VFS
can resolve (currently initramfs and devfs).

---

## Process Model

VIBIX supports **multi-process preemptive multitasking** with:

- **Up to 64 processes** in a fixed-size process table.
- **Round-robin scheduling** — the PIT timer (100 Hz) triggers context switches
  via `scheduler_tick()`.
- **Process states:** Ready, Running, Blocked (waiting on child), Zombie
  (exited, waiting for parent to reap).
- **Idle process (PID 2):** HLT loop that runs when no other process is ready.
- **Per-process kernel stacks** (4 KiB each) switched atomically during context
  switch. TSS.RSP0 is updated on every switch for correct syscall entry.
- **`fork()`** creates a child with a copy of the parent's kernel stack and
  shared file descriptors (OpenFileTable refcounted).
- **`exec()`** replaces the current process image from a VFS path (ELF64 or
  flat binary), frees the replaced address space, resets brk, and closes
  fds >= 3.
- **`waitpid()`** blocks the parent until a child exits, then reaps the zombie
  (kernel stack and address space).
- **`exit()`** (and death by signal) closes all of the process's descriptors,
  marks it Zombie, wakes the parent if blocked, and triggers a reschedule.

### Process startup and lifecycle contract

This is the one contract VIBIT, VISH (Rust and NASM) and GVIBU programs rely
on. It is exercised end to end by `integration/acceptance.py`.

**Entry registers and stack (after a successful `exec`):**

| Item  | Value |
|-------|-------|
| `rdi` | `argc` |
| `rsi` | `argv` — pointer to `argc` string pointers followed by NULL |
| `rdx` | `envp` — pointer to `NAME=value` string pointers followed by NULL |
| `rsp` | 16-byte aligned; points at `argc`, followed by the argv and envp arrays |

Vectors and strings are copied into the new image's stack and live as long as
the image. NULL input vectors become empty (non-NULL) arrays. Limits: 32
entries per vector, 2048 bytes of strings in total. The same contract holds for
flat binaries and ELF64. PID 1 is launched by the kernel, not by `exec`, and
keeps its separate `rdi` command-selector convention.

**Clobbers:** every syscall clobbers every GPR except `rax` (result), `rcx`,
and `r11` are saved by the kernel. A syscall that blocks (`read` on the tty,
`waitpid`, `nanosleep`) resumes with the other GPRs cleared, so wrappers must
save callee-saved registers (`rbx`, `rbp`, `r12`–`r15`) themselves.

**Errors:** `exec` returns a negative errno and leaves the caller's image
untouched: `-2` (ENOENT, path not found), `-14` (EFAULT, bad pointer), `-7`
(E2BIG, vector limits). Shells map ENOENT for every `PATH` candidate to exit
status 127 (`name: command not found`) and any other exec failure to 126.

**File descriptors:** `fork` shares the parent's open files (refcounted, shared
offsets). `exec` closes fds ≥ 3; fds 0–2 are inherited, so a shell builds a
pipeline by `dup2`-ing pipe ends onto 0/1 in the child before `exec`. A
process's descriptors are closed when it exits or is killed, not when it is
reaped, so a pipe reader sees end of file as soon as the last writer is gone.

**Waiting:** `waitpid` stores the raw exit code in a u64 and returns 0 after a
blocking wait, so callers loop (see [10 — waitpid](#10--waitpid)). A shell waits
for the exact PID it forked and reports that child's code as its `$?`.

**Signals from the tty:** when the terminal has a foreground process group
(`ioctl` TIOCSPGRP) with a live member, Ctrl-C sends SIGINT to every live
member of that group, whatever each one is doing (reading the tty, a pipe,
or computing), wakes the blocked ones and discards pending terminal input.
A shell gives each pipeline its own group and makes it the foreground for
the pipeline's lifetime, so Ctrl-C stops the whole job and not the shell.
PID 1 is never signalled this way.

Without a foreground group (or once it has no live member), the older rule
applies: Ctrl-C while a process is blocked reading the tty
sends SIGINT to that reader, discards pending terminal input, and wakes the
reader without queuing data. With the default action the reader exits with
status 130. With no blocked reader, Ctrl-C queues a newline instead. Ctrl-D on
an empty line makes the next `read` return 0 (end of file); on a partial line
it delivers the typed bytes without a newline.

**Signals from pipes:** writing to a pipe whose read end is closed raises
SIGPIPE and returns `-EPIPE`. The default action terminates the writer with
status 141 before it runs again (`yes | head -n 3` ends).

**User faults:** a CPU exception raised in ring 3 terminates the faulting
process, as the default action of the matching signal would: page fault,
general protection, stack-segment, segment-not-present, alignment, bound,
overflow and control-protection faults → SIGSEGV (status 139); invalid opcode
→ SIGILL (132); divide error and x87/SIMD exceptions → SIGFPE (136);
debug/breakpoint → SIGTRAP (133). Installed handlers are not run for these
faults. Descriptors close and the parent is woken exactly as for `exit`, and
`waitpid` reclaims the address space. The kernel prints
`VIBIX: PID <pid> killed by signal <sig>: <exception> (#<vector>) at RIP 0x<rip>, CR2 0x<cr2>, error 0x<err>`
before the exit line. Exceptions in ring 0, in init (PID 1), and NMI,
double fault and machine check still print the full register dump and halt.
Kernel memory, including page 0, is mapped in every address space but
supervisor-only: user access faults with a protection-violation error code
(`0x5`).

**Lifecycle serial lines (kernel):**
- `VIBIX: PID <pid> exited with code <code>` for every termination, by
  `exit` or by signal (code 128 + signal number);
- `VIBIX: reaped PID <pid>, <n> pages free, <h> heap bytes free, <d> serial
  bytes dropped` when a parent reaps a child (leak evidence: identical
  fork/exec/exit cycles must return to the same counts; `d` counts bytes the
  serial driver gave up on after its busy-wait timeout, so lost output can be
  told from wrong output). These lines can fall between two writes of another
  running process, inside its output line.
- `VIBIX: fork by PID <pid> failed: <reason>` when `fork` returns an error;
- `VIBIX: reboot refused for PID <pid> ...` and the `reboot` markers.

Test harnesses use these lines and VIBIT's own lines as evidence; they never
print success markers from the host.

**Shell-requested shutdown (exit-status protocol):** processes do not share
memory after `fork`, so the shell cannot set a flag that PID 1 reads. Instead
the shell's `poweroff` / `reboot` builtins **exit** with status 250 / 251.
VIBIT reaps the shell, prints `VIBIT: reaped child <pid> status <code>`, and for
250/251 calls `reboot(POWER_OFF)` / `reboot(RESTART)`. Any other status makes
VIBIT respawn the shell (`VIBIT: respawning shell...`). If the reboot call
returns, VIBIT prints `VIBIT: shutdown request failed` and respawns the shell.
Only PID 1 may call `reboot`; anyone else gets `-EPERM`.

### Blocking calls

`read` and `write` on the tty and on pipes can make the caller wait. VIBIX does
not restart the syscall in the kernel. The call **returns `-EAGAIN` (-11) after
blocking the caller**, and the caller resumes with that value once something
changed; it then simply issues the same call again:

| Result  | `read` means | `write` means |
|---------|--------------|---------------|
| `> 0`   | bytes read | bytes written (may be short; write the rest) |
| `0`     | end of file: pipe with no writer left, or Ctrl-D on the tty | — |
| `-EAGAIN` | blocked until input arrived; retry | blocked until the pipe had space; retry |
| `-EPIPE` | — | pipe has no reader left (SIGPIPE was raised) |

A woken caller may find the condition unchanged (several sleepers on one pipe
are woken together); retrying handles that. Before 2026-12-07 a blocked tty
read returned 0, so 0 was "retry" and the tty never reported end of file.
Readers that still treat 0 as "retry" spin on Ctrl-D but otherwise work;
readers that treat every non-positive result as end of file now stop on
`-EAGAIN` too (the legacy NASM test shells already did so for 0).

`waitpid` keeps its own convention (returns 0 after blocking).

---

## Memory Layout

### User address space

Flat binaries:

```
0x2000000  ┌──────────────────┐  ← _start (entry point)
           │  the file image  │  ← ceil(size / 4 KiB) pages (at least 2), user r/w
image end  ├──────────────────┤
           │  user stack      │  ← one 4 KiB page, grows downward
           └──────────────────┘  ← initial RSP (argv/envp strings at the top)
```

- All pages have `PAGE_USER_RW` (present + writable + user-accessible).
- Only the file's bytes are loaded: a `.bss` that `objcopy -O binary` leaves
  out of the file is **not mapped**, and its addresses fall on the stack page.
  Link `.bss` into the file (GVIBU's `vibix.ld` does).
- There are **no guard pages** — a stack deeper than 4 KiB silently overwrites
  the end of the image. Programs that need more should move to a stack of
  their own (GVIBU's `_start` takes 64 KiB from `brk`).
- A fault in user code terminates only the faulting process (see "User
  faults" below); a stack that overruns the image into unmapped memory dies
  with SIGSEGV instead of halting the machine.

ELF binaries get 16 stack pages below `0x2201000` and their segments as the
program headers describe.

### User heap (brk area)

```
0x500_0000  ┌──────────────────┐  ← initial program break (BRK_START)
            │  heap (brk)      │  ← dynamically allocated pages
            ⋮                  ⋮
            ⋮                  ⋮
0x1000_0000 └──────────────────┘  ← BRK_MAX (256 MiB)
```

The heap is managed by the `brk` syscall (#4). Pages are allocated and mapped
on demand, zeroed to prevent kernel-data leaks. The `mmap` syscall (#11) can
also allocate anonymous memory outside the brk area.

### Kernel address space

The kernel resides at `0x200000` (2 MiB) and is mapped with supervisor-only
pages.  Userspace code cannot access kernel memory.

---

## Syscall Reference

### 0 — exit

```c
void exit(int code);
```

**Description:** Terminates the calling process. The process is marked Zombie
with the given exit code. If the parent is blocked in `waitpid()` waiting for
this process, the parent is woken and made Ready. The scheduler then picks the
next runnable process.

**Arguments:**
- `rdi` = `code`: Exit status (convention: `0` = success).

**Return:** Never returns (reschedules).

**Example:**
```asm
mov rax, 0
mov rdi, 0    ; code = 0 (success)
syscall
```

---

### 1 — write

```c
ssize_t write(int fd, const void *buf, size_t count);
```

**Description:** Writes up to `count` bytes from `buf` to the file descriptor
`fd`. Dispatches through the VFS layer: fd → OpenFileTable → vnode → vnode write op.

For `/dev/ttyS0` (fd 0/1/2 by default), writes go to the serial console
(COM1 at 115200 8N1).

**Arguments:**
- `rdi` = `fd`: File descriptor.
- `rsi` = `buf`: Pointer to buffer in user address space.
- `rdx` = `count`: Number of bytes to write.

**Return:** Number of bytes written on success. Errors reported by the
device or pipe pass through as negative errno: `-EAGAIN` (blocked on a full
pipe, retry) and `-EPIPE` (no reader). For compatibility, invalid descriptors,
invalid pointers, and zero-length writes return `0`.

**Example:**
```asm
mov rax, 1
mov rdi, 1
lea rsi, [rel message]
mov rdx, 13
syscall          ; ⟶ rax = 13
```

---

### 2 — read

```c
ssize_t read(int fd, void *buf, size_t count);
```

**Description:** Reads up to `count` bytes from file descriptor `fd` into
`buf`. Dispatches through VFS (same as write).

For the tty (fd 0/1/2 by default), reads return completed lines from the
canonical line discipline (keyboard and serial input, echoed by the kernel).
With no completed line the caller blocks and the call returns `-EAGAIN`; 0
means Ctrl-D (end of file). Pipes follow the same contract; see
[Blocking calls](#blocking-calls).

**Arguments:**
- `rdi` = `fd`: File descriptor.
- `rsi` = `buf`: Pointer to buffer in user address space.
- `rdx` = `count`: Maximum number of bytes to read.

**Return:** Number of bytes read, 0 at end of file, or a negative errno from
the device (`-EAGAIN` after blocking). For compatibility, invalid descriptors,
invalid pointers, and zero-length reads return `u64::MAX`.

---

### 3 — getpid

```c
pid_t getpid(void);
```

**Description:** Returns the process ID of the calling process.

**Arguments:** None.

**Return:** Process ID (PID 1 = init, PID 2 = idle, 3+ for forked children).

**Example:**
```asm
mov rax, 3
syscall          ; ⟶ rax = pid
```

### 4 — brk

```c
int brk(void *addr);
```

**Description:** Changes the program break (end of the data segment / start of
the heap). Per-process — each process has its own brk.

- **`addr == 0` (brk(0) / sbrk(0)):** Returns the current program break address
  without changing it.
- **`addr < BRK_START` (0x201_0000) or `addr > BRK_MAX` (0x1000_0000):**
  Returns `-1` and sets `errno` to `ENOSYS` (no change).
- **Otherwise:** Sets the new break. If the break moves past the last mapped
  page, the kernel allocates and maps new pages (zeroed, user r/w). Shrinking
  the break does not unmap pages (for simplicity).

**Arguments:**
- `rdi` = `addr`: New program break address, or `0` to query.

**Return:** The new (or current) program break address on success, or `-1` on
error.

**Example:**
```asm
; Query current break (sbrk(0))
mov rax, 4
mov rdi, 0
syscall          ; ⟶ rax = current break (e.g., 0x2010000)
```

---

### 5 — nanosleep

```c
int nanosleep(unsigned int sec, unsigned int nsec);
```

**Description:** Busy-waits for the specified duration using PIT ticks
(100 Hz tick rate = 10 ms resolution). If `nsec >= 1_000_000_000`, returns -1.

**Arguments:**
- `rdi` = `sec`: Seconds.
- `rsi` = `nsec`: Nanoseconds (must be < 1_000_000_000).

**Return:** 0 on success, `u64::MAX` on error.

---

### 6 — uname

```c
int uname(struct utsname *buf);
```

**Description:** Fills a fixed-size structure with system identification
strings. Structure layout (each field is 65 bytes):

```c
struct utsname {
    char sysname[65];    // "VIBIX"
    char nodename[65];   // "vibix"
    char release[65];    // "0.1.0"
    char version[65];    // "#1 PREEMPT Tue Jun 23 2026"
    char machine[65];    // "x86_64"
    char domainname[65]; // "VIBIX"
};
```

**Arguments:**
- `rdi` = `buf`: Pointer to a 390-byte buffer in user space.

**Return:** 0 on success.

---

### 7 — reboot

```c
int reboot(int magic, int magic2, int cmd);
```

**Description:** Restarts or powers off the machine.
Requires `magic == 0xfee1dead` and `magic2 == 0x28121969`.

Supported commands:
- `0xcdef0123` (LINUX_REBOOT_CMD_RESTART): prints
  `VIBIX: restart requested by PID <pid>` and pulses the CPU reset line through
  the 8042 controller (`outb 0xFE` to port 0x64).
- `0x4321fedc` (LINUX_REBOOT_CMD_POWER_OFF): prints
  `VIBIX: power off requested by PID <pid>` and writes `0x2000` to the
  QEMU/Bochs ACPI PM1a control port (`outw` to 0x604).

After the hardware request the kernel spins for about one second (100 PIT
ticks). If the machine is still running it prints
`VIBIX: restart did not take effect` / `VIBIX: power off did not take effect`
and returns `u64::MAX`, so the caller can report the failure. Under QEMU
`-no-reboot`, a restart makes QEMU exit instead of rebooting.

Any process may call `reboot` today; restricting it to PID 1 is open work. By
convention only VIBIT (PID 1) calls it, on behalf of the shell (see
[Process startup and lifecycle contract](#process-startup-and-lifecycle-contract)).

**Arguments:**
- `rdi` = `magic`: Must be `0xfee1dead`.
- `rsi` = `magic2`: Must be `0x28121969`.
- `rdx` = `cmd`: Command constant.

**Return:** Does not return when the request takes effect. `-EPERM` when the
caller is not PID 1 (other processes ask init, see the exit-status protocol).
`u64::MAX` on invalid magic/command or when the machine did not stop.

---

### 8 — fork

```c
pid_t fork(void);
```

**Description:** Creates a new process (child) that is a copy of the calling
process (parent). The child gets a new PID, a new kernel stack (copied from
parent), and shares the parent's open file descriptors (OFT refcounts
incremented). The child's return value from `fork()` is 0; the parent receives
the child's PID.

**Address space:** the child gets its own PML4. Every present user page is
copied eagerly into a fresh frame during `fork()` (no copy-on-write), so parent
and child do **not** share user memory afterwards. A store in one process is
never visible to the other; use exit status and `waitpid` (or a pipe) to
communicate.

**Limitations (MVP):**
- No copy-on-write — fork cost grows with the parent's mapped user pages.
- No process group or session support.
- File descriptors are shared (same offset — correct Unix semantics).

**Arguments:** None.

**Return:** Child PID (>= 3) to parent, 0 to child, or a negative errno:
`-ENOMEM` (no contiguous kernel stack or page-table memory) or `-EAGAIN`
(process table full). The kernel prints `VIBIX: fork by PID <pid> failed:
<reason>`. Callers test for a negative result.

---

### 9 — exec

```c
int exec(const char *path, char *const argv[], char *const envp[]);
```

**Description:** Replaces the current process image with a new program loaded
from the VFS path. Supports both ELF64 executables and flat binaries.

**Behavior:**
1. Copies the path string from user space.
2. Resolves the path through VFS (`vfs_resolve`).
3. Loads the binary — ELF64 loader or flat binary loader.
4. Closes all file descriptors >= 3.
5. Resets brk to `BRK_START`.
6. Updates the in-flight syscall return state to redirect to the new entry point.

**Arguments:**
- `rdi` = `path`: Pointer to path string (e.g. "/sbin/init").
- `rsi` = `argv`: Null-terminated array of argument string pointers.
- `rdx` = `envp`: Null-terminated array of environment string pointers.

On successful `exec`, the replacement image begins with `rdi = argc`, `rsi =
argv`, and `rdx = envp`. Both vector arrays and their NUL-terminated strings
are copied into the new image's user stack; they remain valid for the lifetime
of that image. The stack begins with the matching word layout
`argc, argv[0..argc], NULL, envp[0..], NULL`, followed by the strings, and
`rsp` is 16-byte aligned. Flat and ELF images use this same entry contract.
NULL input vectors are accepted as empty vectors and become non-NULL arrays
containing only a NULL pointer. At most 32 entries per vector and 2048 total
bytes of argument and environment strings (including terminators) are accepted;
larger inputs fail with `E2BIG`. Unmapped or out-of-range user pointers fail
with `EFAULT`. The initial PID 1 launch keeps its separate `rdi` command
selector convention; this `argc/argv/envp` register contract applies to exec.

**Return:** 0 on success, negative errno on error (process image is not replaced
on error). Programs are loaded from initramfs only: any other file (for
example in `/tmp`) fails with `-EACCES`.

---

### 10 — waitpid

```c
pid_t waitpid(pid_t pid, int *wstatus, int flags);
```

**Description:** Waits for a child process to change state. Currently only
supports waiting for termination.

**Behavior:**
- If a matching child is already Zombie, reaps it immediately (returns child PID).
- If the child is still running, blocks the parent (`ProcessState::Blocked`)
  and reschedules. The parent is woken when the child exits.
- If `pid == -1`, waits for any child.
- If no matching child exists, returns -1 (ECHILD).

**Arguments:**
- `rdi` = `pid`: Specific child PID, or -1 for any child.
- `rsi` = `wstatus`: Pointer to a **u64** that receives the child's exit code
  (can be 0 to ignore). The value is the raw code passed to `exit` (or
  `128 + signo` for a signal-terminated child, e.g. 130 after SIGINT); it is
  **not** POSIX `WEXITSTATUS`-encoded.
- `rdx` = `flags`: `WNOHANG` (1) returns 0 immediately when the child is still
  running; all other bits are ignored and the call blocks.

**Return:** Child PID when a zombie was reaped; **0** when the call blocked and
was woken (the caller must call `waitpid` again to collect the child); or
`u64::MAX` (-1) when there is no matching child. Callers therefore loop until
they get a positive PID or -1.

---

### 11 — mmap

```c
void *mmap(void *addr, size_t length, int prot, int flags, int fd, off_t offset);
```

**Description:** Memory-mapped files and anonymous mappings. MVP supports
only `MAP_ANONYMOUS` (with or without `MAP_FIXED`). `fd` and `offset` are
ignored (must be -1 and 0 for MAP_ANONYMOUS).

**Arguments:**
- `rdi` = `addr`: Hint address (ignored without MAP_FIXED).
- `rsi` = `length`: Size of mapping (rounded up to page boundary).
- `rdx` = `prot`: Protection flags (PROT_READ=1, PROT_WRITE=2, PROT_EXEC=4).
- `r8`  = `flags`: MAP_SHARED=0x01, MAP_PRIVATE=0x02, MAP_FIXED=0x10, MAP_ANONYMOUS=0x20.

**Return:** Mapped address on success, or `MAP_FAILED` (`u64::MAX`) on error.
Sets `errno` to `EINVAL` (invalid args/unaligned fixed address), `ENOSYS`
(non-anonymous), or `ENOMEM` (out of memory).

---

### 12 — open

```c
int open(const char *path, int flags, ...);
```

**Description:** Opens a file or device by VFS path. Resolves the path,
allocates an OpenFileTable entry, and returns the lowest available file
descriptor.

**File systems:** `/` (rootfs + initramfs) is read-only; `/dev` holds the
devices; `/tmp` is a writable in-memory tmpfs: directories (`mkdir`/`rmdir`)
and regular files whose data lives in physical pages (at most 32 files and
directories together, 256 KiB per file, 2 MiB in total). A tmpfs file's pages are freed when the file is truncated,
or when it has been unlinked and its last open description is closed.
`/data` is VBFS, a persistent file system on the primary ATA disk (see
"Persistent storage at /data" below); without a formatted disk it is an
empty read-only directory.

**Persistent storage at /data:** the kernel mounts VBFS at boot when an ATA
disk is attached to the primary IDE channel (QEMU:
`-drive file=IMAGE,format=raw,if=ide,index=0`) and carries a VBFS
superblock; the boot log says `VIBIX: /data: VBFS on ata0, <n> blocks of
4096 bytes, <f> free, <i> inodes free` or `VIBIX: /data: not mounted: <why>`.
`integration/vbfs.py mkfs IMAGE` formats an image; the format is specified in
`kernel_rust/src/vfs/diskfs.rs`. Files and directories behave as in tmpfs
(create, append, truncate, unlink while open, mkdir, rmdir, rename), with these limits:
126 files and directories, names of at most 27 bytes (`-ENAMETOOLONG`),
4 243 456 bytes per file (`-EFBIG`), the disk size (`-ENOSPC`). Writes are
write-through: when a call that changed `/data` returns, its data and
metadata are on the disk and the drive cache is flushed. A directory keeps
its blocks when entries are removed. There is no journal: a power loss
during a call can lose that call's data or leak blocks; a rename is ordered
so that the moved file keeps at least one of its two names (see rename).
Mounting checks the disk first: an image in which two files share a block
or a pointer leaves the data area is not mounted (`VIBIX: /data: not
mounted: inconsistent: ...`), since using it would mix data between files.
What a power loss can leave is repaired (a used block marked free is marked
used, an entry naming a freed inode is removed, the second name of an inode
left by an interrupted rename is removed) or kept (orphan inodes, leaked
blocks), and reported in
`VIBIX: /data: check repaired <m> block marks, <e> stale entries and <d> second names; <o> orphan inodes, <l> leaked blocks kept`.
When the disk is full, a write stores what fits and returns that count; the
next write returns `-ENOSPC`. Every write call ends with a drive cache flush,
so writes are slow under KVM (about 0.1 s per 4 KiB call in the acceptance VM;
the same calls are over ten times faster under TCG).

**Arguments:**
- `rdi` = `path`: Path string; a relative path is resolved against the
  caller's working directory (see `chdir`).
- `rsi` = `flags`: Open flags (O_RDONLY=0, O_WRONLY=1, O_RDWR=2, O_APPEND=0x8,
  O_CREAT=0x200, O_TRUNC=0x400). O_CREAT creates a missing file in a tmpfs
  or VBFS directory. O_TRUNC empties a writable file opened for writing. O_APPEND makes
  every write on this description (syscalls 1 and 15) start at the current end
  of file. O_EXCL is not supported.
- `rdx` = `mode`: Permission bits (ignored for MVP).

**Return:** File descriptor (>= 0) on success, or negative errno on error:
- `-ENOENT`: Path not found (or, with O_CREAT, its directory not found).
- `-EROFS`: O_CREAT for a missing path outside tmpfs and VBFS, or write access to a
  vnode without a write operation (initramfs files).
- `-EISDIR`: Write access to a directory.
- `-ENOTDIR`: A path component that must be a directory is not one.
- `-ENOSPC`: O_CREAT with all 32 tmpfs file slots (or all VBFS inodes) in use.
- `-ENAMETOOLONG`: Path longer than 255 bytes, or a name longer than 63 bytes
  (tmpfs) or 27 bytes (VBFS).
- `-EIO`: The disk transfer failed (VBFS).
- `-ENFILE`: Open file table full.
- `-EMFILE`: Process fd table full.

---

### 13 — close

```c
int close(int fd);
```

**Description:** Closes a file descriptor. The underlying OpenFileTable
entry's refcount is decremented; the entry is freed when refcount reaches 0.

**Arguments:**
- `rdi` = `fd`: File descriptor to close.

**Return:** 0 on success, or `-EBADF` if fd is invalid.

---

### 14 — read (VFS)

```c
ssize_t read(int fd, void *buf, size_t count);
```

**Description:** VFS-dispatched read (same as syscall 2 but through the VFS
layer). Reads up to `count` bytes from the file descriptor's vnode read op.

**Arguments:**
- `rdi` = `fd`: File descriptor.
- `rsi` = `buf`: User-space buffer.
- `rdx` = `count`: Maximum bytes to read.

**Return:** Number of bytes read, or negative errno on error. Invalid, closed,
or stale descriptors return `-EBADF` before buffer validation.

---

### 15 — write (VFS)

```c
ssize_t write(int fd, const void *buf, size_t count);
```

**Description:** VFS-dispatched write (same as syscall 1 but through VFS).
Writes up to `count` bytes through the vnode write op. Both write syscalls
honour O_APPEND. A tmpfs write may be short when a limit is reached; the next
write then fails with `-EFBIG` (256 KiB per file) or `-ENOSPC` (2 MiB for all
files, or no free low memory).

**Arguments:**
- `rdi` = `fd`: File descriptor.
- `rsi` = `buf`: User-space buffer.
- `rdx` = `count`: Number of bytes to write.

**Return:** Number of bytes written, or negative errno on error. Invalid,
closed, or stale descriptors return `-EBADF` before buffer validation.

---

### 16 — lseek

```c
off_t lseek(int fd, off_t offset, int whence);
```

**Description:** Repositions the file offset for the open file description
associated with `fd`. Supports `SEEK_SET` (0), `SEEK_CUR` (1), and `SEEK_END`
(2). For character devices that don't support seeking, returns `-ESPIPE`.

**Arguments:**
- `rdi` = `fd`: File descriptor.
- `rsi` = `offset`: Offset in bytes.
- `rdx` = `whence`: 0=SEEK_SET, 1=SEEK_CUR, 2=SEEK_END.

**Return:** New offset on success, or negative errno on error.

---

### 17 — getdents

```c
int getdents(int fd, struct dirent *dirp, int count);
```

**Description:** Reads directory entries from a directory file descriptor.
Each call returns up to `count` entries and continues after the last entry
the previous call on the same open description returned; 0 means the listing
is complete (`lseek(fd, 0, SEEK_SET)` starts over). Records are fixed-size
`struct Dirent` (280 bytes: `d_ino` u64, `d_off` i64, `d_reclen` u16, `d_type`
u8 at offset 18, NUL-terminated `d_name` at 19). `d_type` is DT_CHR 2,
DT_DIR 4 or DT_REG 8. `/bin`, `/sbin` and `/etc` list their initramfs files;
`count * 280` bytes must be a valid user buffer.

**Arguments:**
- `rdi` = `fd`: Directory file descriptor.
- `rsi` = `dirp`: Pointer to dirent buffer (see `open_file::Dirent`).
- `rdx` = `count`: Maximum number of entries to read.

**Return:** Number of entries written on success, or negative errno on error.

---

### 18 — dup

```c
int dup(int oldfd);
```

**Description:** Duplicates a file descriptor. The new fd is the lowest
available number. The underlying OpenFileTable entry's refcount is incremented.

**Arguments:**
- `rdi` = `oldfd`: Existing file descriptor.

**Return:** New fd on success, or `-EBADF` / `-EMFILE` on error.

---

### 19 — dup2

```c
int dup2(int oldfd, int newfd);
```

**Description:** Duplicates a file descriptor to a specific fd number.
VIBIX semantics:
- If `oldfd == newfd`, returns `newfd` (no-op).
- If `newfd` is already open, closes it first.
- Source validation happens before the same-fd no-op, so closed or stale
  descriptors return `-EBADF` without mutation.

**Arguments:**
- `rdi` = `oldfd`: Existing file descriptor.
- `rsi` = `newfd`: Target fd number.

**Return:** `newfd` on success, or `-EBADF` on error.

---

### 20 — pipe

```c
int pipe(int pipefd[2]);
```

**Description:** Creates a unidirectional data pipe. `pipefd[0]` is the read
end, `pipefd[1]` is the write end. Data written to the write end can be read
from the read end.

Uses a shared 4 KiB ring buffer (kmalloc'd; 4095 bytes usable). The two ends
have separate vnodes with separate VnodeOps tables. The PipeBuf has a refcount
of 2 — the buffer is freed when both ends are closed. An end counts as closed
when its last descriptor in any process is closed (descriptors are shared
across `fork` and `dup`), including on exit.

- `read` on an empty pipe blocks and returns `-EAGAIN` while a writer exists,
  and returns 0 (end of file) once the write end is closed.
- `write` to a full pipe blocks and returns `-EAGAIN`; otherwise it copies as
  much as fits. With the read end closed it raises SIGPIPE and returns
  `-EPIPE`.
- Every data transfer and every close wakes all processes sleeping on the
  pipe.

**Arguments:**
- `rdi` = `pipefd`: Pointer to a user-space array of two `i32`s.

**Return:** 0 on success, or negative errno on error.

---

### 24 — isatty

```c
int isatty(int fd);
```

Returns `1` for a TTY descriptor and `0` for another valid descriptor. Invalid,
closed, or stale descriptors return `-EBADF`.

---

### 25 — tcgetattr

```c
int tcgetattr(int fd, void *termios);
```

Reads terminal attributes into a 60-byte termios (`c_iflag`, `c_oflag`,
`c_cflag`, `c_lflag` as u32 at offsets 0, 4, 8, 12). `c_lflag` reports the
current ISIG (0x1), ICANON (0x2) and ECHO (0x8) bits. Invalid, closed, or stale
descriptors return `-EBADF`; non-TTY descriptors return `-ENOTTY`; a bad buffer
returns `-EFAULT` (errors are negative, like every other call).

---

### 26 — tcsetattr

```c
int tcsetattr(int fd, const void *termios);
```

Writes terminal attributes. Only `c_lflag` (offset 12) is applied:
- ICANON set: canonical mode — the kernel buffers and edits lines (backspace,
  Ctrl-D end of file) and `read` returns whole lines.
- ICANON clear: raw mode — every byte reaches `read` as it arrives (`read`
  returns as soon as one byte is available; `c_cc` VMIN/VTIME are not
  interpreted). Switching to raw mode hands a partly typed line to the reader.
- ECHO: the kernel echoes input (in both modes).
- ISIG: Ctrl-C raises SIGINT for the blocked reader; without it Ctrl-C is the
  byte 0x03.

The mode is a property of the one system terminal and survives the process
that set it; a shell is expected to restore cooked mode for the programs it
starts (VISH does). Invalid, closed, or stale descriptors return `-EBADF`;
non-TTY descriptors return `-ENOTTY`; a bad buffer returns `-EFAULT`.

---

### 23 — chdir

```c
int chdir(const char *path);
```

**Description:** Sets the caller's working directory. Relative paths given to
`open`, `stat`, `chdir` and `unlink` are resolved against it, and `fork`
copies it to the child. The stored directory is canonical: `.`, `..`, repeated
and trailing slashes are removed, so `getcwd` reports the directory itself.

**Return:** 0, `-ENOENT`, `-ENOTDIR` (not a directory) or `-ENAMETOOLONG`.

---

### 27 — getcwd

```c
char *getcwd(char *buf, size_t size);
```

**Description:** Copies the working directory (NUL-terminated, truncated to
`size - 1` bytes) into `buf`.

**Return:** `buf` on success, `-EFAULT` for a null buffer.

---

### 31 — unlink

```c
int unlink(const char *path);
```

**Description:** Removes a file name. Only tmpfs and VBFS files can be removed;
an open file stays readable and writable through its descriptors until the last
one is closed, and its pages or disk blocks are freed then.

**Return:** 0 on success, or negative errno:
- `-ENOENT`: No such file.
- `-EISDIR`: The path is a directory.
- `-EROFS`: The file is on a read-only file system (rootfs, initramfs, devfs).

---

### 32 — mkdir

```c
int mkdir(const char *path, int mode);
```

**Description:** Creates an empty directory. Only tmpfs and VBFS directories
accept new entries; `mode` is ignored (directories are 0755).

**Return:** 0, or `-EEXIST` (the path exists), `-ENOENT` (parent missing),
`-ENOTDIR`, `-EROFS` (outside tmpfs and VBFS), `-ENOSPC` (no free tmpfs slot
or VBFS inode or block), `-ENAMETOOLONG`, `-EIO`.

---

### 33 — rmdir

```c
int rmdir(const char *path);
```

**Description:** Removes an empty tmpfs or VBFS directory. A directory that is still
open stays usable through its descriptors until closed.

**Return:** 0, or `-ENOENT`, `-ENOTDIR` (not a directory), `-ENOTEMPTY`,
`-EBUSY` (`/` or a mount point such as `/tmp` or `/data`), `-EROFS` (outside
tmpfs and VBFS), `-EIO`.

---

### 34 — ioctl

```c
int ioctl(int fd, unsigned long request, void *arg);
```

**Description:** Device control. The request goes to the operation of the
descriptor's vnode, which checks `arg` itself. The terminal understands:
- `TIOCGWINSZ` (0x5413): writes `struct winsize` (8 bytes: `ws_row`,
  `ws_col`, two unused u16). The size is fixed at 25 rows × 80 columns; the
  serial line carries no size information.
- `TCGETS` (0x5401), `TCSETS`/`TCSETSW`/`TCSETSF` (0x5402–0x5404): the same
  60-byte termios as `tcgetattr`/`tcsetattr`; `TCSETSF` also discards unread
  input.
- `TIOCGPGRP` (0x540F): writes the foreground process group as a 4-byte
  unsigned integer (0 = none).
- `TIOCSPGRP` (0x5410): reads a 4-byte group ID and makes it the foreground
  group, which receives Ctrl-C (see "Signals from the tty"). The group must
  exist (a member not yet reaped); 0 clears the foreground group. There is one terminal
  and one user, so any process may set it.

**Return:** 0, or `-EBADF`, `-ENOTTY` (no ioctl for this descriptor or an
unknown request), `-EFAULT` (bad `arg`), `-EPERM` (TIOCSPGRP: no unreaped
process in that group).

---

### 35 — rename

```c
int rename(const char *old, const char *new);
```

**Description:** Gives the file or directory `old` the name `new` on the same
file system (tmpfs or VBFS). If `new` exists it is replaced: a file by a file,
an empty directory by a directory; a replaced file that is still open keeps
its data until the last close. Renaming a path to itself does nothing. A
directory moves with its contents.

On VBFS the change is on the disk when the call returns. A rename within one
directory rewrites the entry's name in one sector. Any other rename writes the
new name first and clears the old one second, then frees a replaced file; a
power loss in between leaves the file with both names (the mount check keeps
the first one found and removes the other) or the replaced file as an orphan
inode (kept and reported). The file's data is never lost by a rename.

**Return:** 0, or negative errno:
- `-ENOENT`: `old`, or the parent directory of `new`, does not exist.
- `-EXDEV`: `old` and `new` are on different file systems (`/tmp` and `/data`).
- `-EROFS`: `old` is on a read-only file system.
- `-EBUSY`: `old` or `new` is `/` or a mount point (`/tmp`, `/data`, `/dev`).
- `-EINVAL`: a directory would move into its own subtree.
- `-EISDIR`: `new` is a directory and `old` is not.
- `-ENOTDIR`: `old` is a directory and `new` is not, or a parent is not a directory.
- `-ENOTEMPTY`: `new` is a directory that is not empty.
- `-ENAMETOOLONG`, `-ENOSPC` (VBFS: no block to grow the target directory), `-EIO`.

---

### 36 — setpgid

```c
int setpgid(int pid, int pgid);
```

**Description:** Puts process `pid` (0 = the caller) into process group
`pgid` (0 = a new group whose ID is `pid`). Every process starts in its
parent's group (`fork` copies it); PID 1 is group 1. The target must be the
caller or one of its children and not PID 1. A group other than the target's
own ID must already exist with a member that is the caller or one of its
children, so a shell can collect the stages of one pipeline. A process that
moves itself (`pid` 0 or its own PID) may also join a group with a member that
is its sibling (same parent, other than PID 1), so a later pipeline stage can
join its first stage's group before the shell gets to it. A member that has
exited but is not reaped yet counts: a first stage that finishes before the
next one is forked still holds its group. Both the shell
and the child may make the same call; the second one changes nothing.

**Return:** 0, or `-ESRCH` (3: no such process, not the caller or its child,
already exited, or PID 1), `-EPERM` (1: no such group to join).

---

### 37 — getpgid

```c
int getpgid(int pid);
```

**Description:** Returns the process group of `pid` (0 = the caller).

**Return:** the group ID, or `-ESRCH` (no such live process).

---

### 38 — getprocs

```c
int getprocs(void *buf, size_t len);
```

**Description:** Describes every process in the kernel's table (at most 64),
including the idle task (PID 2) and exited processes not yet reaped. Writes as
many 48-byte records as fit in `len` bytes, in table order (not sorted):

| Offset | Size | Field |
|--------|------|-------|
| 0  | 4  | PID (little-endian) |
| 4  | 4  | parent PID (0 for PID 1 and the idle task) |
| 8  | 4  | process group |
| 12 | 4  | state: 0 ready, 1 running, 2 blocked, 3 zombie (exited, unreaped) |
| 16 | 32 | program name, NUL-padded |

The program name is the last component of the path given to `exec`, cut to 31
bytes. `fork` copies the parent's name, so a child shows its parent's name until
it execs. PID 1 is `init` and the idle task `idle`.

**Return:** the number of processes in the table, which is larger than the
number of records written when the buffer is too small; `-EFAULT` if the buffer
is not user memory. GVIBU `ps` prints the records.

---

## Change Log

| Date       | Version | Changes                                                |
|------------|---------|--------------------------------------------------------|
| 2026-12-11 | 2.9     | getprocs (38); exec names the process after its program; stat reports a per-file-system `st_dev` (1 + file-system type) |
| 2026-12-09 | 2.8     | setpgid (36), getpgid (37); ioctl TIOCGPGRP/TIOCSPGRP; Ctrl-C signals every member of the terminal's foreground group |
| 2026-12-09 | 2.7     | rename (35), EXDEV; VBFS mount check removes a second name left by an interrupted rename instead of refusing the disk |
| 2026-12-09 | 2.6     | Persistent VBFS at /data on the ATA disk (open/unlink/mkdir/rmdir; EIO); a CPU exception in ring 3 terminates only that process (status 128 + signal) |
| 2026-12-08 | 2.5     | ioctl (34): TIOCGWINSZ and TCGETS/TCSETS* on the terminal; memory layout corrected (flat stack after the image, brk from 0x5000000) |
| 2026-12-08 | 2.4     | tcsetattr applies ICANON/ECHO/ISIG (raw mode); tcgetattr reports them; tcgetattr/tcsetattr errors are negative |
| 2026-12-08 | 2.3     | tmpfs directories: mkdir (32), rmdir (33), EBUSY, ENOTEMPTY; getdents continues across calls and reports real d_type; /bin, /sbin, /etc list their files |
| 2026-12-08 | 2.2     | User pointers validated (EFAULT); exec only from initramfs (EACCES). Writable tmpfs at /tmp: open creates (O_CREAT), truncates (O_TRUNC) and appends (O_APPEND); relative paths in open; canonical chdir; documented chdir/getcwd; new unlink (31); EEXIST, EFBIG, ENOSPC |
| 2026-12-07 | 2.1     | Blocking calls return -EAGAIN; blocking pipes with EOF, EPIPE and SIGPIPE; tty Ctrl-D EOF; fds closed at exit; exec frees the old image; open reports EROFS/EISDIR; reboot is PID 1 only |
| 2026-06-25 | 2.0     | Full rewrite: 19 syscalls, multi-process, VFS, pipes  |
| 2026-06-22 | 1.1     | Added brk (#4), keyboard-backed read, errno, ELF loader |
| 2026-06-20 | 1.0     | Initial release (exit, write, read, getpid)            |
