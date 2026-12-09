# AGENTS.md
*Guidelines for coding agents (OpenCode) working with VIBIX.*

---

## **General Rules**
1. **Primary workflow**: OpenCode agents handle all development — Rust kernel code, NASM assembly, build system, and testing.
2. **Orchestration**: High-level planning, architecture, and multi-phase refactors use the orchestrator with deepwork skill. Implementation is delegated to specialist agents (fixer, coder).
3. **Changelog**: All agents must log every change to `CHANGELOG.md` at the end of each session. The changelog entry must include: date, a brief description of what was changed, files modified, and test results. This keeps the project history accessible to all agents (and humans).
4. **Avoid**:
   - Copying foreign kernel source code verbatim (anti-plagiarism checker scans for Linux/BSD patterns).
   - Re-using any GPL-licensed source code.
   - Using Mistral models (known flaky behavior with low-level kernel code).

---

## **Agent Workflow**

### New feature / syscall
1. **Orchestrator** plans interface (arguments, return type, error handling)
2. **Fixer/Coder** implements Rust handler in `kernel_rust/src/syscall.rs`
3. **Orchestrator** verifies via `make run` in QEMU

### New assembly routine
1. **Orchestrator** designs the calling convention and register protocol
2. **Fixer/Coder** writes `.asm` file under `kernel/`
3. **Fixer/Coder** wires the Rust ↔ asm interface

### Testing
```bash
make        # Build the kernel (no debug output)
make DEBUG=1 # Build with debug output enabled
make run    # Run in QEMU (serial output)
make test   # Automated boot test
```

---

## **Critical Kernel Knowledge**

### 64-bit Mode iretq Always Pops SS:RSP
In IA-32e (long) mode, `iretq` **always** pops and validates SS:RSP — even for a
same-privilege-level return (CS.RPL == current CPL). This differs from 32-bit
mode where SS:RSP are only popped on CPL changes.

**Consequence**: When building a synthetic iretq frame for kernel-mode execution
(e.g., idle process), both **CS and SS must match the target CPL**:
- CPL=0: CS=0x08 (kernel code), SS=0x10 (kernel data)
- CPL=3: CS=0x23 (user code),  SS=0x1B (user data)

A mismatch (e.g., CS=0x08, SS=0x1B) causes **GPF #13** with error code pointing
at the SS selector. In our case: error=0x0018 = GDT index 3 = USER_DATA
descriptor.

**Relevant files**: `kernel_rust/src/process.rs` (spawn_init), `kernel/syscall_entry.asm`

### Register Frame Layout (kernel stack, offsets from kernel_rsp)
```
+168: SS         (0x1B for user, 0x10 for kernel idle)
+160: user RSP
+152: RFLAGS     (0x202 — IF set)
+144: CS         (0x23 for user, 0x08 for kernel idle)
+136: RIP
+128: err_code
+120: int_no     (0 for synthetic frames)
+112: R15
+104: R14
 +96: R13
 +88: R12
 +80: R11
 +72: R10
 +64: R9
 +56: R8
 +48: RDI
 +40: RSI
 +32: RBP
 +24: RBX
 +16: RDX
  +8: RCX
  +0: RAX        <-- kernel_rsp points here
```

`build_init_frame()` (process.rs) builds this frame from the top-of-stack down.
After construction, overrides for kernel-mode idle set CS=0x08 and SS=0x10.

### Debug Output System (`make DEBUG=1`)
A Cargo feature `debug` gates verbose debug prints:

- `Cargo.toml`: `[features] debug = []`
- `Makefile`: `DEBUG ?= 0`, passes `--features debug` when `DEBUG=1`
- Rust code: `if cfg!(feature = "debug") { ... }` — compiler optimizes away the
  block when not enabled (constant-folds `cfg!()` to `false`)

Usage:
- `make` → no debug output
- `make DEBUG=1` → verbose frame/stack dumps on exceptions + idle process details

To add new debug-only output, wrap it in `if cfg!(feature = "debug") { }`.
To delete all debug state and rebuild clean: `make clean && make DEBUG=1`.

### Common Debug Flow for New Exceptions
1. Add `if cfg!(feature = "debug") { ... }` block in the exception handler
2. Build with `make DEBUG=1`
3. Run with `make run`, capture serial output
4. Compare frame values against known valid state (see frame layout above)

---

## **Critical Kernel Knowledge — Phase 2 Additions**

### TLB Must Be Flushed After load_flat_binary
When `exec()` maps new pages via `load_flat_binary()`, the CPU may have stale
TLB entries from the previous process. Always call `paging::invlpg()` after
each `paging::map_4k()` call in `load_flat_binary()`. Without this, the CPU
may execute stale code from the old mapping after `sysretq`, causing
unpredictable crashes.

**Relevant files**: `kernel_rust/src/process.rs` (`load_flat_binary`)

### Blocking Read/Write Protocol (tty and pipes)
A call that has to wait blocks the process and **returns `-EAGAIN`**; the
process resumes with that value after the wakeup and retries. `read` returns 0
only at end of file (Ctrl-D on the tty, pipe without writers). See SYSCALL.md
"Blocking calls".
- TTY: `tty.read()` records `waiting_pid`, sets `Blocked`, `should_schedule = 1`,
  returns `-EAGAIN`; `push_byte()` / Ctrl-D wake that PID.
- Pipes: `process::block_current_on(channel)` / `process::wake_channel(channel)`
  with the pipe buffer address as the channel; every transfer and close wakes
  all sleepers.
- Descriptors are closed in `mark_zombie` (exit or signal death), not at reap,
  so pipe readers see end of file while the parent still waits.

### TTY modes
`vfs/tty.rs`: `set_lflag` (TCSETS 0x5402–0x5404) applies ICANON/ECHO/ISIG;
raw mode pushes each byte to the ring on arrival. The mode is global and
outlives the process that set it — VISH switches to raw for its prompt and
back to cooked before every command. The anti-plagiarism check rejects the
word "Linux" in comments; say "common termios values".

### Writable files: tmpfs at /tmp
`vfs/tmpfs.rs` is one of two writable file systems (VBFS below): a flat directory with a static
node table; file data lives in PMM pages that must lie below 32 MiB (the kernel
only identity-maps that range). Creation goes through `vfs_create` (O_CREAT in
`sys_open`), O_APPEND through `vfs::write_description` (used by both write
syscalls — keep it that way). The open/close vnode ops count open descriptions;
a node is freed when unlinked and closed. Nodes record their parent slot;
directory inodes encode the slot (`TMPFS_INO_BASE + 1 + slot`), so
`dir_id(vnode)` finds the children. Initramfs vnodes are cached per archive
entry — never allocate per lookup (the reap line reports heap bytes; the
acceptance test requires them constant). See SYSCALL.md 2.3.

### Persistent files: VBFS at /data
`ata.rs` is a polled ATA PIO driver (primary master, LBA28, interrupts off);
`vfs/diskfs.rs` is VBFS, mounted at `/data` by `vfs_init` when the disk has a
VBFS superblock. `vfs::writable()` lists the writable file systems: route new
write paths (create, unlink, mkdir, rmdir) through it, never test for TmpFS
alone. VBFS keeps all state in static buffers (no PMM or heap use) and one
in-memory Vnode per on-disk inode (`NODES[ino]`), so vnode references stay
valid. Write-through: every mutating operation ends with `sync_meta()`
(dirty bitmap/inode sectors, then one drive flush). Write only changed
sectors: under KVM each 16-bit PIO word is a port access, and whole-block
writes made `yes | head -n 30000 > /data/big` take 4 s instead of 1 s.
`integration/vbfs.py` formats and reads images on the host; keep it in step
with the format comment at the top of `diskfs.rs`. The allocator trusts the
bitmap, so `check_and_repair` runs at every mount and refuses images whose
blocks or names are shared (they would mix data between files); `vbfs.py
check` is the same check, read-only. Keep the two in step as well.

### Initramfs Layout for `INIT=vibit`
When building with `INIT=vibit`:
- `sbin/init` = VIBIT init system (from `../vibit/vibit.bin`)
- `bin/vish` = NASM flat binary shell (from `../vish/vish.bin`)
- `bin/vish_rust` = Rust ELF shell (from `../vish/target/.../vibix`, experimental)
- The end-to-end image with the Rust shell and GVIBU commands
  (`true`, `false`, `echo`, `printenv`, `cat`, `wc`, `head`, `yes`, `rm`, `ls`, `mkdir`, `rmdir`, `edit` from
  `../gvibu/vibix-lib/`) is built by `integration/build.py` from
  `integration/manifest.json`, not by `INIT=vibit`.

VIBIT spawns vish via `fork()` + `exec("/bin/vish")`. The vish binary is a
flat NASM binary at USER_CODE_ADDR (0x2000000). The Rust ELF is at `/bin/vish_rust`.

### `make test` Now Includes Anti-Plagiarism Check
```bash
make test   # Runs anti_cheat.py first, then test_kernel.py
make INIT=vibit run  # Interactive shell with VIBIT + vish + GVIBU
make INIT=vibit test # Same but automated (times out — shell waits for input)
```

### User/Userspace Separation
Source code for userspace programs lives in their own repos:
- `../vibit` — PID 1 init system (NASM)
- `../vish` — Cross-platform shell (Rust + NASM flat binary)
- `../gvibu` — Coreutils (Rust + NASM)

**Rules:**
1. **All source code changes** to VIBIT, vish, or GVIBU must be made in their
   respective repos (not in the VIBIX repo). Commit and push to their own
   feature branches, then file PRs to their `main` branches.
2. **Only binaries** (`.bin` or compiled ELFs) are copied to the VIBIX repo's
   `userspace/` directory for integration testing. The Makefile's `INIT=vibit`
   target handles this automatically — it runs `make` in each external repo
   and copies the output binary.
3. **The VIBIX kernel repo ships without userspace binaries.** In production,
   the kernel and userspace programs are packaged separately (distro model),
   just like other UNIXoid operating systems. The `userspace/` directory and
   its contents exist only for development and testing.
4. **Kernel source code** stays in `kernel_rust/src/` and `kernel/`. Never mix
   userspace source code into these directories.
5. **Anti-plagiarism**: The `anti_cheat.py` check runs as part of `make test`
   and scans ALL source files (including `.rs`, `.asm`, `.inc`) for
   Linux/BSD/GPL patterns. False positives for ABI compatibility references
   are handled via the exception system in `anti_cheat.py`.

### exec() Caveats
- `exec()` does NOT reset `sig_pending`. The child inherits the parent's
  signal mask. Currently fork() sets `sig_pending = 0` for the child, so
  exec'd processes start clean.
- `exec()` does NOT use argv/envp yet (the function signature accepts them
  but they're ignored).
- After `exec`, the syscall return path reads `syscall_state.rip/rsp/rflags`
  directly. These MUST be updated before the assembly return reads them.
  Use `core::ptr::write_volatile` to prevent the release-mode compiler from
  reordering or caching these writes.
- `syscall_entry.asm` now zeros `rdi`/`rsi`/`rdx` before `sysretq` to prevent
  leaking stale kernel or old-process pointers to the restored process.

### ELF Loader: Map RW Then Relax
The ELF loader (`elf.rs`) must map pages as writable first, copy segment data,
then relax to read-only. Mapping directly as read-only causes a page fault when
the loader tries to write segment data to the virtual address.

**NX bit caution**: `PAGE_NO_EXEC` (bit 63) causes a reserved-bit Page Fault
(#PF with ERR bit 3) unless `EFER.NXE` is enabled. Currently NX is not enabled,
so the ELF loader does NOT use the NX bit. All pages remain executable.

**Relevant files**: `kernel_rust/src/elf.rs`

### TCG Triple Fault: Idle Process RSP
The idle process's register frame (built by `build_init_frame`) had `user_rsp=0`.
In 64-bit mode, `iretq` always pops SS:RSP even for same-privilege returns.
With RSP=0, the first interrupt (PIT timer) tries to push to address 0 and
causes a page fault. On KVM this is masked by VM entry/exit TLB handling, but
on TCG it triggers a triple fault (page fault → double fault → triple fault).

**Fix**: Pass `idle_ktop` (a valid kernel stack address) as the RSP value when
building the idle process frame.

### `make test_vibit`
```bash
make test_vibit   # Build with INIT=vibit, run 7 extra checks
```
Checks fork, exec, waitpid, blocking TTY read via VIBIT + vish markers.

---

## **Phase 2 Implementation (Per-Process Page Tables)**

### Architecture
Each process has its own PML4 (`pml4_phys: u64` on `Process`). The kernel uses `map_4k_target()`
to map pages into a target process's PML4 by temporarily switching CR3. On context switch,
`scheduler_tick()` and `scheduler_switch_exit()` call `write_cr3(next.pml4_phys)`.

### create_pml4(pmm, copy_user) → phys addr
Creates a per-process PML4:
1. Allocates new PML4 page, copies PML4[1..511] from active (kernel upper-half entries)
2. For PML4[0]: allocates new PDPT, then for each PDPT entry allocates new PD
3. Copies kernel PD entries (vaddr < USER_CODE_ADDR = 0x2000000) from active table
4. For user PD entries (vaddr ≥ 0x2000000):
   - If `!copy_user`: leaves as 0 (not present) — used for `spawn_init`, `exec`
   - If `copy_user`: deep-copies the PT page (new PT, copies all 512 entries) — used for fork

The deep-copy in `copy_user=true` prevents the parent and child from sharing PT pages.
When the child execs an ELF and the loader changes page permissions, the parent's mappings
are not affected.

### map_4k_target(vaddr, paddr, flags, pmm, target_pml4_phys)
Switches CR3 to target_pml4_phys (if different from current), calls `map_4k`, flushes TLB
with `invlpg`, then restores CR3. If target == current CR3, the switch is skipped (no-op).

### ELF Loader (`elf.rs`)
- Pages are zeroed via virtual address in target PML4 (`write_bytes(vaddr_page, ...)`)
  NOT via physical address (no identity-map dependency)
- ELF segment overlap is handled by reusing only the immediately preceding page
  allocated during the current load; `translate_in_pml4` is not used by the loader
- Pages remain RW because permission relaxation and NX are not enabled

### Current Status: Multi-Segment Rust ELF Probe
The historical Candidate/Active/Retired paging rewrite is absent from this tree and must not be
reconstructed or inferred from these notes. The current baseline uses load-local page provenance
for overlapping PT_LOAD pages. `test_vibit_rust` reaches Rust ELF entry output, preserves the
shared entry-page frame, and reports no exception. PID/range-correlated Rust-process scheduling
round trips remain unproven because the harness only observes global DEBUG IRQ lines.
NASM flat binaries remain covered by `make test_vibit`.

### translate_in_pml4(vaddr, pml4_phys) → Option(u64)
Walks a specific PML4 table (not the active CR3). It is retained as a general paging
helper; the current ELF loader does not call it.

---

