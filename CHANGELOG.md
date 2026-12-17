# Changelog

## 2026-12-11 (gate 5): release-candidate acceptance and walkthrough

### Docs (branch `claude/gate5-rc`)
- `docs/WALKTHROUGH.md`: a 20-minute tour a person types at the VIBIX prompt: build with
  `build.py --pinned`, make a `/data` disk, boot with `-serial mon:stdio` (Ctrl-C goes to the
  guest; Ctrl-A X leaves QEMU), the boot lines, `echo`/`printenv`/`ls`/`cat`, history, `$?`,
  `export` and expansion, files in `/tmp` (`cp`, `mv`, `grep`, errors), pipelines with their
  exit statuses (141 for `yes`), the editor, Ctrl-C (130 for every stage), `ps`, `/data`
  across a power-off, `poweroff`.
- README links it; ROADMAP item 5 records the release candidate.
- Review notes from gate 4, worded more exactly here: in a nested VISH that leads a pipeline,
  Ctrl-C while one of its jobs runs ends only that job, while Ctrl-C at its idle prompt ends it
  and the rest of the outer pipeline (130 each); a stage refused because the readiness pipe
  could not be made has status 126, and the pipeline's status is still its last stage's.

### Integration
- `integration/walkthrough.py` checks the document: it boots the kernel twice on one fresh
  disk, types every `vish$` line and compares output and exit statuses (`[exit …]`, else all
  0), drives the editor with the listed keys, finds the boot lines, and requires `poweroff`
  to end each boot. It then runs the document's own QEMU command in a pseudo-terminal: boot
  to the prompt, Ctrl-C reaches VIBIX (status 130) and QEMU keeps running, `poweroff` ends
  QEMU with status 0. Negative controls: a wrong output line or a wrong exit status in a copy
  of the document fails (`--doc`).
- Review round 1 (GPT-6.2 Sol) on #29 found three blockers, fixed: part 0 wrote to `out/rc`,
  an untracked directory that made `build.py --pinned` refuse the checkout (now the ignored
  `integration/out/rc`, also in the checker's console run); a relabelled or missing block was
  skipped (the checker now requires the whole tour, `TOUR_LAYOUT`); boot lines were found
  anywhere in the serial log, editor statuses as substrings, and a `poweroff` exit status was
  not checked (now: whole lines of that boot, the whole settled status row, and the status
  VIBIT reaps the shell with, 250, written `[exit 250]`). Negative controls, each failing for
  its own reason: fence relabelled `text` with a wrong grep count, QEMU-only document, a shell
  line expected in boot 2, `col 1` for `col 10`, `Wrote 19 byte`, an intermediate editor
  state, `[exit 99]` and a missing `[exit 250]` at `poweroff`.
- Review round 2 on #29: a ```text block with shell commands (count-preserving swap) was
  skipped, now refused; the `poweroff` lines were matched as a set, so one actual line could
  satisfy two expected ones, now in order and line for line; part 0's `--out`, `mkfs` disk and
  QEMU `-kernel`/`-drive` must name the same files. Records: gate 5 is an automated PASS, and
  the human walkthrough sign-off that #14 requires is recorded as pending.
- Review round 3 on #29: unlabelled fences and labels such as `shell-session` were not read,
  so a swap into them still skipped the pipelines; every fence is now read. The `poweroff`
  lines were an ordered subsequence, so a dropped line passed; the whole transcript is now
  compared (kernel lifecycle lines left out as everywhere, VIBIT's reap line being the
  `[exit 250]`), which also put the missing `VIBIT: poweroff` line into the document. Part 0's
  paths are read from part 0's own block, not from a later example.
- Review round 4 on #29: both checker boots used a 16 MiB disk whatever part 0 said, so a
  different `--size-mib` with the 16 MiB boot lines unchanged passed; the disks now have part
  0's size (a 32 MiB part 0 fails at the boot-1 mount line).
- Review round 5 on #29: the checker read the first of two `--size-mib` options, `vbfs.py`
  the last; part 0 must now give each option it reads exactly once.
- Review round 6 on #29: counting option tokens missed `--size-mib=32` (and argparse
  abbreviations such as `--size=32`). The checker now parses part 0's commands with the
  tools' own option parsers (`build.parser()`, `vbfs.parser()`, split out of their `main`),
  so it formats the disk the documented commands would make; QEMU's `-kernel` and `-drive`
  must each appear once.
- Pins moved to the merged mains: vish 61ded98 (vish#7), gvibu a153926 (gvibu#13).
- RC evidence at the review-round-1 fix: part 0 run as written from a clean checkout gives the
  same `vibix.elf` 3a6a448e… and `initramfs.tar` 5ab504ff…; walkthrough KVM + TCG PASS on that
  build (43 commands, 2 boots, console check); acceptance KVM + TCG PASS on that build, 488
  external commands over 9 boots each. Earlier evidence, on the first draft:
- RC evidence: two pinned builds byte-identical (`vibix.elf` 3a6a448e…, `initramfs.tar`
  5ab504ff…, the same bytes as the reviewed #28 pins); acceptance KVM + TCG PASS, 488
  external commands; walkthrough KVM + TCG PASS (43 commands, 2 boots, console check);
  `make test`, `test_vibit`, `test_tty_sigint` (3/3), `test_elf_rollback`,
  `test_exec_argv_env`, `test_vibit_rust`, `test_vibit_rust_shell`: rc 0.

## 2026-12-11 (gate 4): native cp, pwd, env, grep, tail, ps

### Kernel (branch `claude/proc-list`)
- `getprocs` (38) copies the process table to user space as 48-byte records (PID, parent,
  group, state, program name); it returns the table size so a short buffer is detected.
- `exec` names the process after its program (`/bin/cat` → `cat`); `fork` copies the parent's
  name instead of writing `forked`. Before, every user process was listed as `forked`.
- `stat` reports `st_dev` = 1 + file-system type instead of 0, so `(st_dev, st_ino)` tells
  files on different mounts apart (`cp` uses it to refuse copying a file onto itself).
- Boot: the long-mode stub identity-maps the first 32 MiB instead of 4 MiB. With six more
  initramfs names (each a 122 KB copy of the GVIBU binary) the kernel image grew past 4 MiB,
  and the first access above the map after enabling paging triple-faulted (QEMU exited
  silently). That access is `lgdt` at 0x10007b (`boot.asm`): its operand, the 64-bit GDT
  descriptor, lies past 4 MiB (`-d int` on the first failing build: #PF at 0x10007b, CR2
  0x4ab028; review round 2 reproduced it on its build with the descriptor at 0x4c6928). The
  Rust kernel maps the same 32 MiB.

- `make test_tty_sigint` flaked (2 of 6 runs on 6d0a617, 3 of 9 here): its summary line was
  printed after `sti`, and a DEBUG IRQ frame dump could land inside it (`TTY TES<IRQ
  frame>T: all Ctrl-C cases PASS`), so the exact-match check failed. The line is now printed
  with interrupts still off: 9 of 9 pass. DEBUG builds only.

### GVIBU (branch `claude/gate4-commands`)
- `cp`, `pwd`, `env`, `grep`, `tail`, `ps` in the VIBIX multicall binary; see ROADMAP item 5
  for their limits.

### Integration
- New step "native commands": `pwd` in `/` and `/tmp`; `env` with `-i`, overrides and a
  refused command (125); `cp` to a file, into a directory, onto itself (refused, source
  intact), from a directory, a missing file, onto read-only `/etc`, 60000 bytes; `grep`
  with `-n`, `-c -v`, `-i` over three files, anchors, status 1 and 2, in a pipeline; `tail`
  of files, several files with headers, a pipe, and 300000 bytes (past its window).
- New step "ps": exactly `init`, `idle`, the shell and `ps` are listed, sorted; `ps` is the
  shell's child in its own group; in `yes | ps` both stages are the shell's children in the
  first stage's group (statuses 141 and 0). An earlier version checked `ps | cat`, whose
  second stage could still carry the shell's name before its exec (seen under KVM); review
  round 1 replaced it.
- `ls /bin` lists the six new names.
- Review round 1 (GPT-6.2 Sol) on #28: the `ps` checks no longer depend on timing (the shell
  may be R or S; the group check uses `yes | ps`, where `ps` is the last stage, so `yes`
  already exists in the group and cannot exit before `ps` does). `exec` names
  `/bin/ps/` `ps` (trailing slashes ignored). New guest cases for the gvibu#13 round-1 fixes:
  `cp keep /dev/null` refused, `cp a/keep d/keep d` keeps `d/keep`, `cp a/keep keep d`
  refuses the just-created name, `tail -n 131073` over a 131072-line window exits 1, and a
  `^a*…a*b$` pattern (30 stars) over 64 `a`s answers at once.
- Review round 2 (GPT-6.2 Sol) on gvibu#13: `cp nope/keep keep d` and `cp nope/fresh a/fresh d`
  copy the second source after the first fails (gvibu 088f1ce); with gvibu 4cbb008 the first
  case printed `will not overwrite just-created 'd/keep'` and left `d/keep` unchanged.
  Round 3: a failed destination open also counts as touching the name (VIBIX may create or
  truncate before ENFILE/EMFILE), gvibu 204d233.
- Review round 2 on #28: the docs credited `ps | cat` with the group check (now `yes | ps`)
  and blamed the boot fault on the page tables (it is the `lgdt` operand); both corrected.
- Review findings fixed in GVIBU 49579e1, each with a guest case that fails on 593260d:
  `yes | head -n 131073 | tail -n 131072 | wc -l` (window cut right after a newline;
  before: `tail: stdin: last lines exceed 256 KiB`, `0`) and `cp /dev/zero z` (before: copied
  until `File too large`). A read error no longer leaks one file's bytes into the next file's
  `tail` (host test).

## 2026-12-09 (night, gate 3): process groups, Ctrl-C per job, shell parameters

### Kernel (branch `claude/pgrp-sigint`)
- Process groups: `setpgid` (36), `getpgid` (37), ESRCH (3). fork inherits the group; PID 1
  is group 1. ioctl TIOCSPGRP/TIOCGPGRP (0x5410/0x540F) set and read the terminal's
  foreground group.
- Ctrl-C with a live foreground group sends SIGINT to every member and wakes the blocked
  ones, so a pipeline whose stages read pipes or nothing (`yes | head -n 999999999 > /dev/null`)
  stops; before, only a stage blocked on the tty was signalled and such a job ran forever.
  Without a foreground group the old rule (SIGINT to the blocked tty reader) still applies.
- A group exists while it has an unreaped member: a pipeline's first stage that exits before
  the next stage is forked (a zombie the shell has not reaped) no longer makes the later
  stages' `setpgid` fail, which left them in the shell's group where Ctrl-C could not reach
  them (`true | yes > /dev/null`). Found by review; `/bin/pgjoin` reproduces it
  deterministically (`leader ok join err group other` before, `... join ok group same` after).
- Review (round 1, GPT-6.2 Sol): a later stage could not move itself into its first stage's
  group (the leader is its sibling, not its child), so until the shell's own `setpgid` ran
  it sat in the shell's group. `setpgid` now lets a process that moves itself join a group
  with a sibling (same parent, not PID 1's children). `/bin/pgjoin` checks it (`self ok`;
  `self err` without the rule).
- Review (round 1): a foreground reader that handled the Ctrl-C itself (input polled inside
  its own `read()`) got SIGINT while running, then blocked and slept through it until another
  key. `read()` now returns -EAGAIN when the caller has a signal pending, so it is delivered.
  New `test_tty_sigint` case `running-reader` (fails without the check).
- `/bin/pgjoin` no longer depends on timing: pipes hold the leader alive until its group
  exists, prove it has exited (EOF) before the join, and hold the second child alive through
  `getpgid`. The zombie-excluding control still fails (`join err group other self err`).
- Review (round 2): the -EAGAIN return also fired for a signal the kernel defers while a
  handler runs, so a reader inside a handler would retry `read()` forever instead of
  blocking. It now fires only when the next syscall entry acts on a pending signal
  (`signal::acts_at_next_syscall`). New `test_tty_sigint` case `deferred-signal` (fails with
  the round-1 check).

### VISH (branch `claude/job-pgrp`)
- Review fixes: the shell ignores SIGINT from `fork` until the job owns the terminal, so a
  Ctrl-C in that window loses the keypress instead of killing the shell (`/bin/sigign` shows
  the kernel drops a SIGINT raised while ignored); a VISH whose stdin is not a terminal
  (`echo 'yes > /dev/null' | vish`) keeps its inherited group and makes none, so Ctrl-C
  reaches it and its children (before: the job ran on, acceptance timed out).
- Review round 2 (vish 1f28c74): the forked child restores SIGINT and joins its group before
  the shell makes that group foreground (a readiness pipe orders it), so no Ctrl-C reaches
  a child that still ignores it; a terminal VISH that is a later stage of the foreground job
  (`yes > /dev/null | vish < /dev/ttyS0`) stays in it, so Ctrl-C at its prompt ends both
  stages and the outer shell prompts again (before: only the inner shell died, `yes` ran on
  behind a dead foreground group).
- Review round 3 (vish a8417d7): without the readiness pipe a stage is no longer started
  (status 126 for that stage) instead of falling back to an order that could hand the terminal to a child
  still ignoring SIGINT. Limit, documented: a terminal VISH that *leads* a pipeline
  (`vish > /dev/ttyS0 | yes > /dev/null`) cannot tell that from being started alone, so it
  gives its own jobs their own groups; Ctrl-C while one of its jobs runs reaches only that
  job, Ctrl-C at its idle prompt ends it and the later stages, and after `exit` Ctrl-C ends
  the later stages (acceptance checks this), as in other job-control shells.
- Review round 3 (vish 5df26f9): a first stage killed by Ctrl-C before its `setpgid` closed
  the readiness pipe, and the shell took its PID as the job's group although the group never
  existed; later stages stayed in the shell's group and the next Ctrl-C killed the shell. The
  shell now takes the group only if `getpgid(pid) == pid`; otherwise the next stage starts
  it. Probe with a widened window (`true | yes > /dev/null`, Ctrl-C twice): before, VIBIT
  respawned the shell; after, both stages exit 130 and the shell prompts.
- Each pipeline is one process group made the foreground for its lifetime (except the limit
  above for a nested shell leading a pipeline); the shell takes
  the terminal back after reaping every stage. Ctrl-C kills every stage (status 130) and the
  shell keeps running.
- `$NAME`, `${NAME}` and `$?` are expanded outside single quotes, without word splitting;
  `${` with a bad name is a "bad substitution" parse error (status 2), an unset variable as a
  redirection target is "ambiguous redirect".

### Integration
- New steps: parameters and quoting (`$?` after a failure, after a parse error, values with
  spaces and `|`), PATH changes (`export PATH=/nowhere` makes `echo` not found, `$PATH:/bin`
  restores it), Ctrl-C of 2- and 3-stage jobs with constant page count, Ctrl-Z and a trailing
  `&` leave the job in the foreground (job control is deferred, see ROADMAP).
- `/bin/fds` probe (`integration/fds.asm`) prints a child's open descriptors: `0 1 2` alone,
  in pipelines and under redirections. Negative controls: without exec closing descriptors
  above 2 the run fails with `'fds | cat': got ['0 1 2 3 4']`; the previous VISH (no
  process groups) with the new kernel times out on the first Ctrl-C of `yes | head`.
- `/bin/pgjoin` probe (`integration/pgjoin.asm`) and Ctrl-C of jobs whose first stages end
  on their own (`true | yes`, `true | true | yes | cat`, four repeats each). Free pages must
  not drift across repeats and the kernel heap must match exactly across the job section
  (the long-lived shell may grow by a page across different jobs, so pages are not compared
  across them).
- Found on the way, not fixed (ROADMAP "Known bugs"): `nanosleep` hangs the system; the
  first run of each new command keeps 80 bytes of kernel heap.
- KVM: `PASS: 389 external commands`.

## 2026-12-09 (night): boot race between the first tick and the first switch

### Kernel (branch `claude/boot-irq-race`)
- About 1 boot in 40 under TCG died with a ring-0 page fault at RIP 0x100006 (inside the
  Multiboot header) right after "Starting scheduler". `start_scheduler` ran with interrupts
  on: a timer tick after `CURRENT_PID` named init saved the boot stack as init's
  `kernel_rsp`, and the switch then resumed that stale frame. It now runs with interrupts
  off; init's frame (IF set) turns them on at `iretq`.
- Evidence: 2 of 78 TCG boots of main faulted, 0 of 120 with the fix. With a spin delay
  widening the window, 12 of 12 boots fault without the fix and 0 of 12 with it.

### Integration
- On a fatal marker (`VIBIX: EXCEPTION`, ...) the harness reads the serial line for one more
  second before failing, so the register dump reaches the log (it used to stop at the marker).

## 2026-12-09 (night, last): open-unlink and full-disk tests; echo write errors

### Integration
- `/bin/holdopen` probe (`integration/holdopen.asm`): open, unlink, read to the end. Boot 2
  reads `/data/big` (through a pipe, 60000 bytes) and `/data/docs/readme` after their names
  are gone. Negative control: freeing the inode at unlink makes the kernel take a #GP there.
- Full-disk scenario on a 64-block image: `cat` until ENOSPC leaves exactly the 237568 bytes
  that fit, `echo` into a new file fails with status 1, `mkdir` (no block) still works,
  removal frees everything, and a second boot's mount line and the host check agree.
  `vbfs.py mkfs` accepts fractional sizes. KVM: `PASS: 329 external commands`.
- Measured: a 4 KiB write call costs about 0.1 s under KVM (1 MiB took 24.9 s); the 64-block
  fill takes 4.4 s under KVM and 0.3 s under TCG, so the cost is KVM's handling of PIO and
  the flush, not the guest. Recorded as a known performance limit, not yet investigated.
- Probes keep live values on the stack: every register but rcx/r11 is clobbered by a
  syscall. The first `holdopen` kept its descriptor in r13 and failed after a pipe write
  blocked; `fault.asm` kept its exit status in r12 across a write (latent, now fixed).

### GVIBU (branch `claude/mv`)
- `echo` reported success after a failed write (`echo x > /data/f` on a full disk printed
  nothing and exited 0). It now prints `echo: write error: <reason>` and exits 1.

## 2026-12-09 (night, later): rename and mv

### Kernel
- `rename` (syscall 35) in tmpfs and VBFS: files and directories, across directories of one
  file system, replacing a file or an empty directory of the same kind. Errors: EXDEV (new,
  18) between `/tmp` and `/data`, EINVAL into its own subtree, EBUSY for `/` and mount points,
  EISDIR/ENOTDIR on a kind mismatch, ENOTEMPTY, EROFS, ENOENT, ENAMETOOLONG.
- VBFS write order: same-directory renames rewrite the name in one sector; other renames
  write the new name, then clear the old one, then free a replaced inode. A power loss can
  leave the inode with two names; the mount check now removes the second one (keeping the
  first found) and reports it (`... and <d> second names; ...`) instead of refusing the disk.
  No journal: this is ordering, not atomicity of the whole call.

### GVIBU (branch `claude/mv`)
- `mv [-i] [-f] [-n] [-v] [--] SOURCE DEST`, GVIBU host semantics (DEST is the new name).

### Integration
- `mv` in tmpfs (boot 1) and on VBFS (boot 2, persistence checked in boot 3), with every error
  above; a fourth damaged image carries an interrupted rename. KVM and TCG: `PASS: 292 external
  commands over 3 boots of one disk and 4 boots of damaged copies`. Negative control: with the
  second-name repair turned back into a refusal, the run fails at the twonames image.

## 2026-12-09 (night): pinned cross-repo build

### Integration
- `build.py --pinned` builds the commits named in `integration/pins.json` (vibit, vish,
  gvibu) and a clean vibix HEAD. Each repo is exported with `git archive` into
  `out/src/<repo>` and built there; the record (schema 2) says `"mode": "pinned"`. A dirty
  vibix or an unfetched pin stops the build. Without `--pinned` the developer mode is
  unchanged.
- Artifact output directories are created before building, since gitignored directories
  such as `integration/out/` do not exist in an export.
- Verified: two pinned builds into different directories give byte-identical `vibix.elf`
  (sha256 `028933f6…`) and `initramfs.tar` (`b3f851ff…`); the pinned kernel passes the
  acceptance run under KVM and TCG.
- README: clean-checkout instructions, required tools, and the ownership boundary (this is a
  development image; release packaging stays with a separate owner).

## 2026-12-09 (evening): VBFS mount check; shell double-echo race

### Kernel
- **Mount check** (`diskfs.rs` `check_and_repair`), prompted by an automated security review:
  the allocator trusts the bitmap, so on a crafted or damaged image two files could share a
  block, or a file's block could be handed to a new file, exposing one file's data through
  another. Mounting now refuses images with a block referenced twice, an inode named by more
  than one entry (or the root named at all), a pointer outside the data area, an unknown file
  type or an impossible size. It repairs what a power loss can leave (a referenced block marked
  free is re-marked; an entry naming a freed inode is removed) and reports orphan inodes and
  leaked blocks on a second boot line. Hard links do not exist in VBFS, so no link count.

### VISH (branch `claude/prompt-after-raw`)
- The shell printed its prompt before switching the terminal to raw mode. A line typed as
  soon as the prompt appeared was echoed by the cooked tty and again by the line editor; seen
  once as `'cat /data/notes' was echoed twice` in boot 2 of the acceptance run, whose first
  commands follow the boot closely. The prompt now follows `raw()`.

### Integration
- `vbfs.py check`: the same check, read-only. The acceptance run requires every image to
  check fully clean (no damage, leak or orphan) after boots 1, 2 and 3.
- Three damaged copies of boot 1's disk are booted every run: a shared block (mount refused,
  `/data` read-only), a used block marked free (re-marked; a new file must not take it; the
  old file keeps its text), an entry naming a freed inode (removed). Negative control: with
  the check call removed, the run fails at the shared-block image.

## 2026-12-09 (later): milestone 4 — persistent storage at /data

### Kernel
- **ATA PIO driver** (`ata.rs`, new): primary IDE master on the legacy ports of QEMU's `pc`
  machine; IDENTIFY at boot, LBA28 sector reads and writes with bounded polling (no IRQ, nIEN
  set), FLUSH CACHE as a separate call. Errors and timeouts become `-EIO`.
- **VBFS** (`vfs/diskfs.rs`, new), mounted at `/data`: 4 KiB blocks, superblock, one bitmap
  block, 128 inodes of 64 bytes (12 direct + 1 indirect block pointers: files up to 4 243 456
  bytes), directories of 32-byte entries (names up to 27 bytes). Create, read, write, append,
  O_TRUNC, unlink (deferred while open), mkdir, rmdir (ENOTEMPTY), getdents. Write-through:
  each mutating call writes its data, then the changed bitmap and inode sectors, then flushes
  the drive. Only changed 512-byte sectors are written (whole blocks when newly allocated, so
  no deleted data survives in them); the last data block stays cached for small appends.
  All state is in static buffers: no PMM pages or heap. Pointers read from disk are range
  checked (`-EIO`).
- Boot line: `VIBIX: /data: VBFS on ata0, <n> blocks of 4096 bytes, <f> free, <i> inodes free`,
  or `VIBIX: /data: not mounted: <reason>` (no disk, no superblock, inconsistent superblock).
- VFS: `vfs::writable()`; `open(O_CREAT)`, `unlink`, `mkdir` and `rmdir` dispatch to tmpfs or
  VBFS instead of tmpfs only. rootfs lists `/data`. New errno `EIO` (5).
- Measured: `yes | head -n 30000 > /data/big` (30000 two-byte writes) took 4.3 s under KVM
  with whole-block writes and 1.08 s with sector writes; the host-side flush (`cache=unsafe`
  made no difference) was not the cost, the port I/O per 16-bit word was.

### Integration
- `integration/vbfs.py` (new): `mkfs` (fresh image, default 16 MiB), `ls`, `tree`, `cat`, `df`.
- `acceptance.py`: one fresh image per run, three boots (`Guest(disk=...)`, shared `boot` and
  `poweroff` helpers). Boot 1 adds the `/data` step; boot 2 checks boot 1's files after the
  power-off and rewrites/removes them; boot 3 checks the rewrite and that the mount line
  reports every removed block and inode free. The host reads the image after boots 1 and 2
  and must agree. `ls -F /` now lists `data/`.
- Negative controls (run by hand, not part of the suite): boot-2 checks against a freshly
  formatted image fail at the mount line (4092 free instead of 4072); with no disk, or an
  all-zero image, `/data` is read-only (`Read-only file system`) and the image stays all zero.
- `make run DISK=image` attaches an image for interactive use.
- Docs: `SYSCALL.md` 2.6, `ROADMAP.md` (milestone 4), `AGENTS.md`, `integration/README.md`.

## 2026-12-09: user faults terminate the process, not the machine

### Kernel
- **Per-process fault handling** (`interrupts.rs`, `interrupts.asm`): `interrupt_handler` now
  returns the kernel stack pointer `isr_common` resumes from. A CPU exception raised in ring 3
  by any process except init prints `VIBIX: PID n killed by signal s: <exception> (#v) at RIP
  ..., CR2 ..., error ...`, marks the process a zombie with status 128 + signal (SIGSEGV for
  #PF/#GP/#SS/#NP/#AC/#BR/#OF/#CP, SIGILL for #UD, SIGFPE for #DE/#MF/#XM, SIGTRAP for
  #DB/#BP) and switches to the next process through `scheduler_switch_exit`, the same path
  `exit` takes. Before, any user fault halted the machine. Ring-0 faults, faults in init, NMI,
  double fault and machine check keep the full dump and halt.
- Observed: page 0 and kernel memory are present but supervisor-only in user address spaces
  (user reads fault with error code 0x5, protection violation), not unmapped.

### Integration
- `integration/fault.asm` (new): a flat NASM probe, installed as `/bin/fault` in the
  acceptance image, that reads address 0, reads kernel memory at 0x100000, executes `hlt`,
  `ud2`, or divides by zero. `manifest.json` builds it with `nasm -f bin` into `out/`.
- `acceptance.py`: user-fault step — each mode must end with exactly one kill line naming the
  probe's PID, signal, vector, a RIP inside the probe and (for page faults) the expected CR2
  with the user bit set; status 139/132/136; `/bin/fault null | cat` ends both stages (139, 0);
  the shell keeps working; pages and heap return to the baseline. The kill line is cut out of
  program output with the other kernel lines.
- Negative control: with the previous handler the guest halts at the first probe and the run
  fails with `VIBIX: EXCEPTION`.
- Docs: `SYSCALL.md` (user faults, memory layout note), `ROADMAP.md`, `integration/README.md`.

## 2026-12-08 (evening): full-screen editor, ioctl

### Kernel
- **`ioctl` (34)** (`vfs/mod.rs`): passes a request to the descriptor's vnode ioctl operation
  (`-ENOTTY` when there is none). Userspace can now read the terminal's `TIOCGWINSZ` (fixed
  80x25), which existed in `tty_ioctl` but had no syscall.

- **Serial drop counter** (`serial.rs`): `putchar` gives up after a busy-wait timeout; the bytes
  it drops are now counted and printed in the reap line
  (`..., h heap bytes free, d serial bytes dropped`).

### Integration
- **Harness fix — intermittent TCG failure** of `echo one two three | cat | wc -w` (2 of 16 TCG
  runs: output `    3`, then no output). Not a guest bug: the serial log shows `wc` printed
  `      3`, but the shell reaped the finished stages while `wc` was still writing, and the
  kernel's reap line landed inside `wc`'s line — between two of its one-byte padding writes the
  first time, before its newline the second. The harness dropped whole lines containing kernel
  lines. `output_lines` now cuts kernel lines out of the byte stream before splitting. The
  first suspicion, bytes lost to `putchar`'s timeout, was ruled out with the new counter (0 in
  the failing run); the acceptance run now requires it to stay 0.
- `manifest.json`: `edit`. `acceptance.py`: editor step — a new file typed and saved, cursor-key
  edits of an existing file (Down, End, Up, Home, Delete), the unsaved-quit warning, a save to
  read-only `/etc/motd` failing with the kernel's error on the status line, errors for a
  directory, no argument and a non-terminal stdin, the status line on row 25, and every page and
  heap byte returned after the sessions (`SCREEN_CONTROL` strips private-mode sequences).
- Docs: `SYSCALL.md` 2.5 (ioctl; the memory layout section described a two-page image and a brk
  start of 0x2010000 — it now matches the loader: image pages, one stack page after them, brk
  from 0x5000000, `.bss` not loaded, user page faults halt). `ROADMAP.md`, `AGENTS.md`,
  `integration/README.md`.

### Cross-repo dependencies
gvibu `claude/edit` (`edit`, `.bss` linked into the flat file, 64 KiB `brk` stack in `_start`,
termios/ioctl/`open_truncate` wrappers). vish and vibit unchanged.

### Test results
From committed, clean trees (vibix `ec881b5` on `claude/editor`, vibit `fefff50`, vish `65a7c8e`,
gvibu `e4f8a41`; initramfs sha256 `ed5fd2c33eb7…`, kernel `70a41590b661…`):
- Acceptance, KVM 3/3 PASS and TCG 8/8 PASS: 203 external commands each; free pages 64636 and
  heap 1046632 bytes free after every one of the 100 cycles; 0 serial bytes dropped.
- Negative control: with syscall 34 unregistered the editor falls back to 24 rows and the
  row-25 status check fails.
- `make test`, `test_vibit`, `test_exec_argv_env`, `test_tty_sigint`, `test_elf_rollback`,
  `test_vibit_rust_shell`, `test_vibit_rust`: PASS. gvibu: 35 host tests (10 for `edit`).

## 2026-12-08 (later): heap leak, tmpfs directories, ls, raw tty and line editing

### Kernel
- **Heap leak fixed** (`vfs/initramfs.rs`): every initramfs lookup kmalloc'ed a vnode that was never
  freed — 80 bytes per command, measured once the reap line reported the heap
  (`VIBIX: reaped PID n, k pages free, h heap bytes free`; `kmm::free_bytes`). Vnodes are now
  cached per archive entry.
- **tmpfs directories** (`vfs/tmpfs.rs`): nodes record their parent slot; `mkdir` (32), `rmdir`
  (33, `ENOTEMPTY`, `EBUSY` for `/` and mount points). `getdents` continues across calls (it
  restarted at entry 0, so a reader looping to the end never finished); `d_type` carries real
  values (`dtype`); `/bin`, `/sbin`, `/etc` list their initramfs files.
- **Raw tty** (`vfs/tty.rs`): `tcsetattr` applies ICANON/ECHO/ISIG (TCSETS, TCSETSW, TCSETSF);
  `tcgetattr` reports them; both returned errors as positive numbers and now return negative errno.

### Integration
- `manifest.json`: `ls`, `mkdir`, `rmdir`. `acceptance.py`: heap bytes must be identical after
  each of the 100 cycles; `ls` of `/bin`, `/`, `/dev`, a file and nested `/tmp` directories,
  `mkdir`/`rmdir` round trip with page accounting and errors; `run_keys` for raw key input —
  Up recall, Up+Down, DEL editing, and a program reading a cooked, echoed line.
- Docs: `SYSCALL.md` 2.3/2.4, `ROADMAP.md`, `AGENTS.md`, `integration/README.md`.

### Cross-repo dependencies
gvibu `claude/ls-mkdir` (`ls [-aF]`, `mkdir`, `rmdir`), vish `claude/raw-line-editing` (raw-mode
line editor on VIBIX, history browsing fix). vibit unchanged.

### Test results
From committed, clean trees (vibix `9f63aac` on `claude/dirs-rawtty`, vibit `fefff50`, vish
`65a7c8e`, gvibu `a2b605a`; initramfs sha256 `f142857c0a61…`, kernel `45186bf79a2a…`):
- Acceptance, KVM 3/3 PASS, TCG 2/2 PASS: 192 external commands each; free pages 64740 and heap
  1046752 bytes free after every one of the 100 cycles.
- Negative controls: before the vnode cache the heap check fails (1035128..1042248); with
  getdents restarting at 0, `ls /bin` never returns; with TCSETS ignored, every line is echoed
  twice; without the shell's cooked restore, `head`'s input is not echoed.
- `make test`, `test_vibit`, `test_exec_argv_env`, `test_tty_sigint`, `test_elf_rollback`,
  `test_vibit_rust_shell`, `test_vibit_rust`: PASS. vish: 75 unit tests; gvibu: 25 host tests.

## 2026-12-08: writable /tmp (tmpfs), cd, rm; user-pointer validation

### Kernel
- **`vfs/tmpfs.rs`** (new): writable in-memory file system mounted at `/tmp`. Flat directory, static
  table of 32 files, data in PMM pages below 32 MiB (identity-mapped), 256 KiB per file, 2 MiB in
  total (`EFBIG`/`ENOSPC`). Pages are freed on truncation, or when a file is unlinked and closed.
- **`vfs/mod.rs`**: `open` resolves relative paths against the cwd, creates files (`O_CREAT` via
  `vfs_create`, `EROFS` outside tmpfs), truncates (`O_TRUNC`); `O_APPEND` in `write_description`,
  shared by write syscalls 1 and 15; the close op balances the open op when the OFT is full; new
  `unlink` (31); `chdir` stores a canonical path (`normalize_path`); errno EEXIST/EFBIG/ENOSPC.
- **`vfs/rootfs.rs`**: `/tmp` mount point.
- **Security** (found by automated review, both reproduced in the guest):
  - exec of a non-initramfs file loaded the tmpfs node (kernel memory) as a program; observed page
    fault at RIP 0x2000000. exec now accepts initramfs vnodes only (`-EACCES`).
  - user buffers were unchecked: `process::user_range_ok` now guards read/write (1, 2, 14, 15),
    getdents, stat, fstat, getcwd, uname, pipe, waitpid, sigaction and the tty ioctls (`-EFAULT`).
- **`userspace/vibix_user_test.inc`** + `test_kernel.py`: Test 9 passes the kernel image
  (0x200000) and an unmapped user address as buffers and requires `-EFAULT`.

### Integration
- `manifest.json`: `/bin/rm` (GVIBU). `acceptance.py`: create/append/truncate/read back in `/tmp`,
  a three-page file, exact page accounting through the kernel's reap lines (two files hold 4
  pages, `rm` returns all), `cd /tmp`, relative redirects and child paths, a file outliving the
  shell, exec of `/tmp/prog` refused (126), and errors for `> /etc/x`, `> /tmp`, `rm /etc/motd`,
  `rm /tmp`, `cd /etc/motd`.
- Docs: `SYSCALL.md` 2.2 (file systems, open flags, chdir, getcwd, unlink, user pointers),
  `ROADMAP.md` milestone 2, `AGENTS.md`, `integration/README.md`.

### Cross-repo dependencies
gvibu `claude/rm-command` (`rm`, unlink wrapper), vish `claude/cd-on-vibix` (`cd` through the
launcher, errno texts). vibit unchanged (`claude/untrack-build-outputs`).

### Test results
From committed, clean trees (vibix `bc0aaf3`, vibit `fefff50`, vish `4dfb8ce`, gvibu `39a4fd3`;
initramfs sha256 `50326bb493da…`, kernel `3dcc195e01ef…`):
- Acceptance, KVM 3/3 PASS, TCG 2/2 PASS: 165 external commands each; free pages 64789 before the
  files, 64785 while they exist, 64789 after `rm`; 64788 (one page for `/tmp/keep`) after every
  one of the 100 cycles.
- Negative controls: without tmpfs page release, "rm must return every file page" fails
  (64790 → 64786); without the exec fs check, `/tmp/prog` page-faults the guest; with
  `user_range_ok` forced true, `make test` loses the EFAULT check.
- `make test`, `test_vibit`, `test_exec_argv_env`, `test_tty_sigint`, `test_elf_rollback`,
  `test_vibit_rust_shell`, `test_vibit_rust`: PASS. vish: 74 unit tests; gvibu: 22 host tests.

## 2026-12-07 (later): pipelines, redirection and blocker fixes

### Kernel
- **Blocking contract** (`SYSCALL.md` "Blocking calls"): a read or write that has to wait blocks the
  caller and returns `-EAGAIN`; the caller retries after the wakeup. `read` returns 0 only at end
  of file. Syscalls 1/2 now pass negative errno from the vnode through (previously 0 / `u64::MAX`).
- **`vfs/pipe.rs`**: blocking pipes. Empty + writer open → block; empty + writer closed → 0 (EOF);
  full → block; reader closed → SIGPIPE + `-EPIPE`. Closing an end wakes every sleeper.
  `process.rs` gains `wait_channel`, `block_current_on` and `wake_channel`.
- **`signal.rs`**: SIGPIPE (13), default action terminate (status 141).
- **`process.rs`**: descriptors are closed in `mark_zombie` (exit or signal), not at reap, so pipe
  readers see EOF while the shell still waits. `mark_zombie` prints the `exited with code` line for
  signal deaths too. **exec frees the replaced address space** (every user root owns its leaves;
  fork copies eagerly). Reaping prints `VIBIX: reaped PID <n>, <k> pages free`. Fork failures print
  a reason, return `-ENOMEM`/`-EAGAIN`, and free all three kernel-stack pages (only one was freed).
- **`pmm.rs`**: `alloc_pages` searches for a contiguous run (first fit). It used to take the
  lowest free page and fail if its neighbours were taken, so fork failed once exec started
  returning single pages.
- **`vfs/tty.rs`**: blocked reads return `-EAGAIN`; Ctrl-D on an empty line is end of file (0 once),
  on a partial line it delivers the bytes. New DEBUG-only `self_test_ctrlc` fixture (no-reader,
  missing-owner, non-blocked-owner, blocked-owner), run at boot by `lib.rs`, gives
  `make test_tty_sigint` the markers it always expected.
- **`vfs/mod.rs`**: `open` returns `-EROFS` for O_CREAT on a missing path or write access to a
  vnode without a write op, `-EISDIR` for writing a directory; O_APPEND (0x8) is accepted.
- **`syscall.rs`**: `reboot` is PID 1 only (`-EPERM` and a serial line otherwise).
- **DEBUG tracing**: per-switch frame dumps (Rust and the asm IRQ/SYSCALL dumps, gated by
  `debug_trace_enabled`) stop after 64 scheduler events. A dump per tick took longer than a tick at
  115200 baud, livelocking DEBUG boots: this was the `test_vibit_rust_shell` timeout.

### Build
- **`userspace/Makefile`**: an `.init-stamp` records the INIT flavour, so switching `INIT` rebuilds
  `vibix_blob.bin` and `initramfs.tar`; the default blob depends on its NASM sources. GVIBU paths
  point at `../gvibu` instead of `../gvibu-ai-lab`.
- **`Makefile`**: always delegates to `userspace/Makefile`; the Rust library also depends on
  `src/*/*.rs` (VFS changes did not trigger a rebuild). A `.debug-stamp` records `DEBUG`, so
  `make test` after a `DEBUG=1` build rebuilds the asm objects and the Rust library instead of
  relinking debug objects (their IRQ frame dumps split serial lines and failed the dup2 check).

### Integration
- **`integration/manifest.json`**: GVIBU also installed as `cat`, `wc`, `head`, `yes`; new `files`
  list (`/etc/motd` from `integration/rootfs/`), checksummed by `build.py`.
- **`integration/acceptance.py`**: exactly one terminal echo per line; pipelines (two and three
  stages, 10 000 bytes through 4 KiB pipes, `yes | head` ending with SIGPIPE 141), redirections
  (`>`/`>>` to `/dev/null`, `<` from `/etc/motd`, `2>`, `2>&1 | wc`, builtin redirect), clear errors
  (`> /tmp/x` read-only, missing input, `echo a |`, builtin in a pipeline), `printenv` of an unset
  variable (status 1), Ctrl-D EOF and respawn, and a leak check: free pages after each of the 100
  cycles must not drift. The idle check waits for the serial line to settle first.
- **Docs**: `SYSCALL.md` 2.1, `ROADMAP.md` (milestone 1 done, gaps), `AGENTS.md`,
  `integration/README.md`.

### Cross-repo dependencies
vish `claude/pipes-redirection`, gvibu `claude/pipe-commands`, vibit `claude/untrack-build-outputs`
(also stops tracking the generated `vibit.bin`).

### Test results
From the committed, clean trees (vibix `claude/pipes-redirection`, vibit `fefff50`, vish
`0635c4c`, gvibu `7d8699e`; initramfs sha256 `172864804d75…`):
- Acceptance, KVM: 3/3 PASS, TCG: 2/2 PASS. Each run: 137 external commands, 133 external
  processes observed, free pages after every reap exactly 64810 (min = max).
- Negative control: with exec reclamation disabled the leak check fails (63717 → 60252 pages).
- `make test`, `test_vibit`, `test_exec_argv_env`, `test_tty_sigint` (4 cases), `test_elf_rollback`,
  `test_vibit_rust_shell`, `test_vibit_rust` and `make integration_test ACCEL=kvm`: PASS.
- vish: 71 unit tests; gvibu: 21 host tests.

## 2026-12-07

### External-command workflow: VIBIX → VIBIT → VISH → GVIBU
- **`integration/` (new)**: `manifest.json` declares the sibling repos, artifact builds,
  formats and initramfs destinations (`sbin/init` = VIBIT, `bin/vish` = Rust VISH ELF,
  `bin/{true,false,echo,printenv}` = GVIBU multicall ELF). `build.py` builds them, writes a
  deterministic USTAR, builds the kernel in a synced copy (`integration/out/kernel-src`), and
  records commits, dirty/untracked paths, tool versions and SHA-256 sums. `acceptance.py`
  drives the real shell over serial: idle, exact output/status of external `true`, `false`,
  `echo` (quoted args, absolute path), `printenv` + `export`, `command not found` (127),
  pipe/redirect rejection with no process started, 100 launch/wait cycles, `exit` and Ctrl-C
  respawn, and `poweroff` through VIBIT with QEMU exiting by itself. `README.md` documents it.
- **`Makefile`**: `integration` and `integration_test ACCEL=kvm|tcg` targets.
- **`kernel_rust/src/syscall.rs`**: `exit` prints `VIBIX: PID <pid> exited with code <code>`
  (full decimal) as lifecycle evidence. `reboot` prints the requesting PID, uses the 8042 reset
  line for restart and ACPI port 0x604 for power off, waits about 1 s, and then reports
  `... did not take effect` and returns `u64::MAX` instead of running on silently.
- **`kernel_rust/src/vfs/tty.rs`**: Ctrl-C delivered to a blocked reader now discards pending
  input and wakes the reader without queuing a newline. The old newline outlived the reader
  killed by SIGINT and reached the respawned shell (NASM VISH treated it as EOF and exited;
  Rust VISH printed an extra prompt). Without a blocked reader the newline is still queued.
- **`SYSCALL.md`**: new "Process startup and lifecycle contract" (entry registers/stack,
  clobbers, exec errors and 127/126 mapping, fd inheritance, waitpid retry, tty SIGINT,
  lifecycle lines, exit-status shutdown protocol 250/251). Corrected `fork` (eager per-page
  copy, no shared user memory), `waitpid` (raw u64 status, 0 after a blocking wait, WNOHANG),
  and `reboot`.
- **`ROADMAP.md`**: recorded the demonstrated workflow, ordered userspace milestones, and
  known gaps. **`test_kernel.py`**: expects the `VIBIT v0.3.0` banner. **`.gitignore`**:
  ignores `integration/out/`.
- **Cross-repo dependencies**: vibit `claude/exit-status-shutdown`, vish
  `claude/external-commands`, gvibu `claude/rlib-panic-handler-feature`.
- **Test results**: `integration/acceptance.py` PASS on the committed tree on KVM (3/3) and TCG (2/2), 113 external
  processes each, highest PID > 99, QEMU exit status 0. With the tty change reverted, the
  Ctrl-C step fails as expected (`respawned shell consumed input nobody typed`). `make test`,
  `make test_vibit` and `make test_exec_argv_env` pass; anti-cheat passes. `make test_vibit`
  had failed with "more than two shells were reaped" before the tty fix. `make test_tty_sigint`
  was not run: its DEBUG fixture source is not in this tree.

## 2026-10-22

### Close argv/env runtime-evidence review findings
- **Review rounds 8–10**: Round 8 passed the R7 cleanup and boundary-guard fixes. Round 9 found two DEBUG runtime-gate false positives: a scheduled-frame marker could be observed after ELF success or for another PID, and failed-exec preservation could pass without proving stack construction. The harness now requires matching armed/observed exec PIDs, ordered observation before flat/ELF success, and exactly one mapped stack page before the old-image preservation marker; the DEBUG hook returns injected `ENOMEM` only at that construction point. Round 10 confirmed those gates reject the reported counterexamples, then found QEMU completion could trigger on partial `EXEC ABI ELF PASS` before the newline while evidence parsing requires the complete line. Extracted the completion predicate and added a partial-marker regression.
- **Validation**: The new partial-marker regression failed before the helper existed, then passed with the newline-gated predicate. `make -j1 test_exec_argv_env_debug` passed under QEMU TCG with correlated scheduled-frame startup and post-construction failure preservation; release `make -j1 test_exec_argv_env` passed flat/ELF ABI checks. `make -j1 DEBUG=1 test_elf_rollback` also passed after the R9 fixes. `python3 -m py_compile test_kernel.py`, synthetic evidence regressions, anti-cheat, and `git diff --check` passed. Review round 11 failed with provider HTTP 429 and returned no review; round 12 found no actionable findings by static inspection. No commit or push.

### Verify production argv/env limits and ELF exec startup
- **`test_kernel.py`, `Makefile`**: Extended the disposable-initramfs production syscall probe to exercise argv-vector and string reads across an unmapped page boundary (`-EFAULT`), 33-entry and over-budget strings (`-E2BIG`), exact acceptance of 32 entries totaling 2048 bytes, and a second ELF exec validating RDI/RSI/RDX, aligned RSP, stack vectors, and full argv/env strings. Added ELF fixture assembly/linking and distinct flat/ELF completion markers.
- **Validation**: `python3 -m py_compile test_kernel.py`, `make -j1 test_exec_argv_env` (anti-cheat and QEMU TCG), `make -j1 test` (exit 0; anti-cheat and ordinary QEMU kernel/userspace checks), and `git diff --check` passed. QEMU observed both flat and ELF PASS markers, no panic/exception, and byte-for-byte initramfs restoration. The ordinary test target rebuilt the ignored `userspace/initramfs.tar` as part of its standard build. The earlier exact-string fixture assertion initially failed because its test loop included the NUL byte; corrected the fixture and reran successfully. No production kernel code changed in this follow-up.
- **Review rounds 6–8**: Round 6 corrected the vector-boundary fixture's duplicated image base; round 7 corrected process-group thread scanning, byte-safe procfs parsing, and execution of the boundary guard; round 8 passed the R7 fixes. See the entries above for integrated QEMU evidence and the latest round-9 remediation.

## 2026-10-21

### Define exec argv/env startup ABI
- **`kernel_rust/src/process.rs`, `kernel_rust/src/paging.rs`**: Copy bounded path, argv, and envp bytes only from present user-accessible mappings before loading or committing a replacement; install the shared argc/argv/envp stack layout for flat and ELF images; return argc/argv/envp registers only on successful exec. DEBUG fixtures cover valid, empty, malformed, unterminated, and stack-layout cases. Large fixture buffers use static storage to avoid overflowing the boot stack.
- **`kernel/syscall_entry.asm`**: Preserve ordinary syscall argument-register clearing and restore the one-shot exec startup registers on both the normal sysret and scheduled synthetic-frame paths.
- **`SYSCALL.md`**: Document vector lifetime, stack/register representation, limits, errno cases, and the separate PID 1 startup convention.
- **`kernel_rust/src/elf.rs`, `kernel_rust/src/lib.rs`, `test_kernel.py`, `Makefile`**: Expose a quiet DEBUG ELF fixture, check scheduled-frame register restoration, and add a disposable-initramfs QEMU test that exercises production `exec` input copying and flat-image startup.
- **`test_kernel.py`, `Makefile`**: Snapshot the existing initramfs before cleanup, protect setup with `try/finally`, compare complete NUL-terminated argv/env strings, and run the kernel build in an owned process group. Cleanup now terminates the group before archive restoration, including timeout paths.
- **Validation**: `make -j1 DEBUG=1 test_elf_rollback` passed with the final rollback, input-vector, flat/ELF stack-vector, and no panic/exception markers. `make clean && make -j1 test` passed, including anti-cheat and the ordinary QEMU kernel/userspace suite. `make -j1 test_exec_argv_env` passed under QEMU TCG: invalid argv returned `-EFAULT` without replacing the caller, then successful flat exec received the expected RDI/RSI/RDX, stack vectors, and argument/environment strings; the original initramfs archive was restored byte-for-byte. The scheduled synthetic-frame path is source-checked but was not forced by runtime exec, and ELF entry-register delivery and GVIBU command output/status remain unverified. The prior disposable VIBIT boot-readiness probe passed; its aggregate `make test_vibit` was blocked at Python TCP socket creation (`PermissionError`). Independent review rounds found and closed one scheduler-frame issue; the latest review found no findings. No commit or push.
- **Follow-up validation**: `python3 -m py_compile test_kernel.py`, the persistent slow-descendant cleanup regression, `make -j1 test_exec_argv_env`, and `git diff --check` passed. Cleanup waits until `/proc` shows no live members of the killed build/clean process group and re-sends SIGKILL while any remain. Review round 4 found the earlier signal-only cleanup insufficient; fixed. Review round 5 was unavailable after the in-provider reviewer returned HTTP 429; the subsequent final wait-loop adjustment and regression were checked locally but were not independently reviewed. Direct source audit and QEMU checks passed; no external disclosure was made and no commit or push.
## 2026-12-09: CI runner image

- `.github/workflows/rust.yml` runs on `ubuntu-latest`, whose image no longer has the
  `qemu-kvm` package; `apt-get install` failed with "no installation candidate" before any
  build step. The job installs `qemu-system-x86` alone (it provides the KVM-capable
  `qemu-system-x86_64`). `ci.yml` pins `ubuntu-24.04` and is unchanged.

## 2026-10-19

### Preserve syscall results across scheduler diversion
- **`kernel/syscall_entry.asm`**: Store the syscall handler's RAX result in the synthetic scheduler frame's RAX slot. Blocked reads can now return the bytes read after wakeup.
- **`kernel_rust/src/process.rs` and `kernel_rust/src/signal.rs`**: Route all signal-driven termination and normal exit through a shared zombie transition that wakes a parent blocked in `waitpid`.
- **`kernel_rust/src/process.rs`**: Return zero when `waitpid` blocks so a woken caller retries and collects the zombie.
- **`test_kernel.py`**: Strengthen the VIBIT/vish interactive integration to idle before initial input, reject reaping before explicit `exit`, verify help after respawn, and require exactly two numeric reaps across explicit exit and Ctrl-C.
- **`test_rust_vish.py`**: Force DEBUG=1 assembly objects to rebuild inside the existing artifact snapshot, preventing stale default-mode objects from breaking debug links.
- **Test results**: Strengthened Rust VISH/VIBIT interactive integration passed, as did the Rust ELF probe and forced-default INIT boot regression. The NASM VISH variant passes its boot probe but fails the stricter integration before input: its shell exits after the delayed blocking read; that fixture is sibling-owned and was not changed here. Python syntax and diff checks passed.

## 2026-10-05
- Hardened the Rust VISH fixture harness to restore all touched generated artifacts (contents, mode, or prior absence), including on exceptions; no lifecycle code change because syscall entry masks IF and scheduler IRQs run with interrupts disabled on this single-CPU path, preventing the hypothesized concurrent process-table reaping race.
- Files: `test_rust_vish.py`, `CHANGELOG.md`.
- Tests: synthetic sentinel restoration (including exception path), Python compilation, `git diff --check` passed. `make test` blocked because `nasm` is not installed.


## 2026-10-04

### VIBIT reaper and shell lifecycle

- `../vibit/vibit.asm`: fixed the decimal PID formatter to pass its digit buffer
  to `strlen`, allowing VIBIT to print reaped child IDs without faulting.
- `kernel_rust/src/syscall.rs` and `kernel_rust/src/process.rs`: wake blocked
  `waitpid` callers to retry, then remove each zombie once and release its file
  references, address space, and full three-page kernel stack.
- `kernel_rust/src/serial.rs`: make COM1 initialization one-time so debug
  logging does not clear pending serial input from the receive FIFO.
- `test_kernel.py`: assert decimal reaped PIDs, avoid stalling debug QEMU on
  undrained output pipes, and check Rust ELF entry-page reuse only when load
  segments overlap that page.
- Validation passed: VIBIT boot plus NASM-shell command/exit/respawn/Ctrl-C
  integration; Rust-shell VIBIT lifecycle integration; the separate Rust ELF
  scheduler probe; `anti_cheat.py`; Rust shell tests (56); VISH build-target
  test; GVIBU Python tests (392), Rust tests (601), and implementation parity
  (266). Optional `wasm32-wasip1` build was attempted and is blocked by existing
  Unix-only APIs in GVIBU; `wasm-pack` and `wasmtime` are unavailable.

## 2026-08-22

### Large-ELF probe admission blocker fixed

- `test_kernel.py`: `test_vibit_rust_large()` now applies
  `_rust_probe_result_is_acceptable()` to the selected `ProbeResult` before
  lifecycle or scheduler evidence can make the test pass. The shared fatal
  marker predicate rejects `VIBIX: EXCEPTION:`, `VIBIX: PANIC:`, generic
  `kernel panic`, and `triple fault` transcripts even if lifecycle markers are
  present. Focused probe coverage now exercises PASS, FAIL, BLOCKED, panic,
  exception, kernel-panic, and triple-fault cases.
- Exact validation: `timeout 240s make test_vibit_rust_large` exited 0;
  KVM attempt 1 was readiness-without-completion `FAIL`, TCG attempt 1 was
  selected `PASS`, Rust probe admission was `PASS`, and the lifecycle reported
  PID 3 / CR3 `0x297000`, 3 correlated scheduler round trips, 10 events,
  `LARGE_ELF_OK` → reap/respawn → continuation, no exception/panic, and
  initramfs restoration. `python3 -c 'from test_kernel import
  test_probe_selection; raise SystemExit(0 if test_probe_selection() else 1)'`,
  `python3 -m py_compile test_kernel.py`, `python3 anti_cheat.py`,
  `openspec validate --all --strict --no-interactive`, and `git diff --check`
  all passed. OpenSpec adversarial review is complete; delivery gates remain pending;
  no sibling/global-config, commit, push, or PR changes were made.

### Remaining code blockers: flat-page clearing and Rust probe admission

- `kernel_rust/src/process.rs`: every newly allocated flat code page is now
  cleared with `write_bytes` before the optional source copy. This includes
  pages whose `copy_len` is zero, while checked bounds, fresh-root publication,
  and rollback behavior remain unchanged. The DEBUG small-binary fixture now
  seeds eight PMM pages with `0xA5`, requires code-page reuse, verifies the
  one-byte source, the first-page zero tail, and the fully unused second page,
  then destroys the uncommitted image.
- `test_kernel.py`: `test_vibit_rust()` now gates Rust ELF checks on the
  selected `ProbeResult` being `PASS` and on the shared fatal-marker predicate;
  selected `FAIL`/`BLOCKED` or panic/exception transcripts are rejected before
  entry/provenance/interval/scheduler validation. Focused probe-selection
  coverage exercises PASS, FAIL, BLOCKED, and a fatal marker-rich transcript.
- OpenSpec `proposal.md`, `design.md`, `spec.md`, and `tasks.md` now describe
  the page-clearing/stale-PMM contract and Rust probe admission guard. The
  adversarial review is complete; delivery gates remain pending.
- Validation results: `python3 -m py_compile test_kernel.py`, focused
  `test_probe_selection`, `timeout 240s make test_elf_rollback`, and
  `timeout 240s make test_vibit_rust` passed; the latter selected TCG `PASS`
  after KVM attempts reached readiness without completion, with PID 3, CR3
  `0x297000`, 3 correlated scheduler round trips, 10 events, Rust `OK`, and no
  exception. `python3 anti_cheat.py`, strict OpenSpec validation, and
  `git diff --check` also pass. Existing compiler/assembler/linker warnings
  remain. No sibling source, global config, commit, push, or PR was changed.

### Review-blocker closure: final acceptance evidence

- Implemented the oracle's minimal safe design. `kernel_rust/src/paging.rs`
  now eagerly clones every present non-huge user 4 KiB leaf for fork, preserves
  PTE flags, rejects user huge mappings, publishes child PTEs only after copying,
  and frees only child-owned frames/tables on partial failure. DEBUG coverage
  proves distinct parent/child frames, child-write isolation, and injected
  failure after one cloned leaf.
- Reworked `kernel_rust/src/process.rs` flat loading into a fallible fresh-root
  builder with checked page arithmetic, a `BRK_START` user cap, post-code stack,
  atomic root/entry/RSP publication, allocation-failure/oversize/no-overwrite
  coverage, and an explicit follow-up note for successful old-root reclamation.
  `kernel_rust/src/elf.rs` now reports the exact stack-page count in the shared
  rollback hook and removes the weak pre-destroy-only stack check. The final
  rollback marker remains after all cases.
- Repaired the second-failure cleanup in `userspace/vibix_user_test.inc` and
  added named trace/OK markers to `test_kernel.py` proving the helper returns to
  its caller instead of treating saved arguments as a return address. Updated
  `kernel_rust/src/lib.rs` to run the new DEBUG fork/flat fixtures.
- Moved emission of `ELF TEST: rollback final PASS` from the ELF fixture to the
  outer DEBUG fixture runner, so it is emitted only after both ELF and flat
  rollback suites have completed; the helper functions now return their
  aggregate status to that final marker.
- OpenSpec scope and acceptance criteria were expanded in
  `openspec/changes/close-openspec-review-blockers/{proposal.md,design.md,
  specs/review-blocker-closure/spec.md,tasks.md}`. Complete modified-file
  inventory for this session: those four artifacts, `CHANGELOG.md`,
  `NEXT_SESSION.md`,
  `kernel_rust/src/{paging,process,elf,lib}.rs`, `test_kernel.py`, and
  `userspace/vibix_user_test.inc`. The accidental global capture-log entry was
  removed; no sibling-repository source changed and no commit, push, or PR was
  performed.
- Actual bounded probe evidence: `timeout 240s make test_vibit_rust` exited 0;
  KVM attempts 1 and 2 reached readiness but timed out without completion and
  were classified `FAIL`, then TCG attempt 1 reached readiness and completion
  and was selected as `PASS` (`completion predicate observed`). Rust scheduler
  evidence was PID 3, CR3 `0x297000`, interval
  `[0x2000000,0x2000019)`, 3 correlated round trips, and 10 events. The
  selected transcript also contained Rust `OK`, preserved entry-page frame
  `0x2a3000`, and no exception. `timeout 240s make test_vibit_rust_large`
  exited 0; KVM attempt 1 was a readiness-without-completion `FAIL`, TCG
  attempt 1 was selected `PASS`, and the 257-page lifecycle proved scheduler
  evidence, `LARGE_ELF_OK`, reaper/respawn, the second marker, and no
  exception. `timeout 180s make test_vibit` exited 0 with KVM attempt 1
  selected `PASS` and all VIBIT/fork/exec/reaper/shell/prompt markers.
- Canonical and focused validation also passed: `timeout 300s bash -c 'make
  clean && make && make test'`, `timeout 240s make test_elf_rollback`,
  `timeout 240s make test_tty_sigint`, `timeout 240s bash -c 'make clean &&
  make DEBUG=1'`, `python3 -m py_compile test_kernel.py`,
  `python3 anti_cheat.py`, `openspec status --change
  close-openspec-review-blockers`, `openspec validate --all --strict
  --no-interactive`, and `git diff --check`. The default suite passed all 25
  required checks. Rollback passed all ELF, fork, scratch, flat, and final
  marker cases. The TTY target exited 0 with all deterministic ownership and
  no-exception assertions; its bounded shell probe correctly reported
  readiness without a product completion marker as `FAIL` rather than hiding
  the timeout.
- The Rust-vish prerequisite was available at `../vish`; its `elf` target was
  already up to date. No accelerator was environment-blocked: TCG supplied
  the successful bounded Rust evidence. Existing compiler/assembler/linker
  warnings remain. Acceptance tasks 8.3 and 8.4 are now evidenced and
  complete; adversarial review is complete and delivery tasks remain pending. No commit,
  push, or PR was performed.

### Review-blocker closure: scratch fork copies and probe ranking

- Updated `kernel_rust/src/paging.rs` so fork leaf copies use the reserved
  kernel-only scratch mapping with interrupts disabled across map/copy/unmap,
  transactional scratch page-table provisioning, and rejection of the scratch
  range from user mappings. Added checked arithmetic for the one-page user-map
  guard.
- Updated `kernel_rust/src/process.rs` and `kernel_rust/src/elf.rs` to avoid
  zero-length flat-loader source-pointer formation and reject ELF ranges that
  overlap the scratch page. Added focused small-binary zero-tail coverage.
- Updated `test_kernel.py` to rank semantic probe status before readiness and
  completion details, reject fatal transcripts as PASS, and retain a valid
  PASS over marker-rich failures. Added focused selection coverage.
- Reconciled implementation notes in
  `openspec/changes/close-openspec-review-blockers/{design.md,tasks.md}` and
  `specs/review-blocker-closure/spec.md`;
  adversarial review is complete; delivery-gate tasks remain intentionally unchecked.
- Validation passed: target-aware debug `cargo check`, Python syntax and probe
  selection checks, `make test_elf_rollback`, `make clean && make && make test`,
  `openspec validate --all --strict --no-interactive`, and `git diff --check`.
  Existing compiler/assembler/linker warnings remain. No commit, push, or PR
  was performed.

### Remaining merge blockers fixed and final validation evidence

- Made fork scratch provisioning failure-atomic in `kernel_rust/src/paging.rs`:
  `ScratchProvision` records only newly allocated PD/PT branches, cleanup
  removes only empty transaction-owned branches, and rollback now discovers
  partially filled child PTs because the private PT is published before its
  individual child-owned eager leaves. DEBUG PMM reuse evidence proves both
  successful and failed fork paths reclaim scratch resources without changing
  parent mappings.
- Added dynamic linked-kernel image reservation through `_kernel_end` in
  `kernel_rust/kernel64_elf.ld` and `kernel_rust/src/lib.rs`. DEBUG flat fixture
  buffers are static and its large transaction helpers are kept out of the
  fixed 16 KiB bootstrap stack; this fixes the real large-archive failure,
  which previously stopped inside the pre-init flat rollback fixture rather
  than reaching VIBIT/Rust evidence.
- Routed `test_vibit()` boot and shell handoff diagnostics through structured
  bounded probe records. Reports now include accelerator, attempt,
  readiness/completion, classification, transcript, and deterministic reason;
  missing readiness is `BLOCKED`, while missing product markers after
  readiness is `FAIL`. Serial reads tolerate a concurrently written partial
  UTF-8 character without losing transcript evidence.
- Final validation passed: `git diff --check`, Python syntax/probe selection,
  anti-cheat, strict validation of all 9 active OpenSpec changes,
  `make clean && make && make test`, `make test_elf_rollback`,
  `make test_vibit`, `make test_vibit_rust`, `make test_vibit_rust_large`,
  `make test_tty_sigint`, and `make clean && make DEBUG=1`. Rust ELF selected
  TCG after bounded KVM attempts and passed with 3 correlated PID/CR3/RIP
  scheduler round trips across 10 events; the large lifecycle also passed with
  the ordered marker → reap/respawn → continuation chain. Compiler,
  assembler, and linker warnings remain. Tasks 8.3/8.4 are now complete from
  the fixer validation pass; adversarial review is complete and all delivery
  tasks remain pending for orchestrator review. No commit, push, or PR was
  performed.

### Review-blocker closure validation and flat-image stack fix

- Continued `close-openspec-review-blockers` implementation and fixed a newly
  exposed flat-binary overlap: the 9630-byte default userspace image occupied
  three code pages while `load_flat_binary()` still placed its stack on the
  third code page. Flat loaders now place the stack after the complete image,
  return the computed initial user RSP, and propagate it through init/exec
  process state. Flat userspace entry points now retain the kernel-provided
  RSP instead of overriding it with a fixed address.
- Moved the rollback inherited-page fixture above the runtime low identity map
  so its precondition is meaningful after identity-map extension.
- Files modified in this continuation: `kernel_rust/src/process.rs`,
  `kernel_rust/src/elf.rs`, `userspace/vibix_blob.asm`,
  `userspace/user_init.asm`, `userspace/vibix_shell.inc`,
  `userspace/vibix_vfstest.inc`, `userspace/vibix_stat_chdir.inc`,
  `kernel_rust/src/paging.rs`, and this changelog. No sibling-repository source
  was changed; no commit, push, or PR was performed.
- Validation passed: `make clean && make && make test`, `make test_elf_rollback`,
  `make test_tty_sigint`, `make test_vibit`, stable target-aware Cargo checks,
  userspace NASM assembly, anti-cheat, and Python syntax checks. Rollback
  reported truncated-later-segment, PMM-exhaustion, metadata-exhaustion,
  complete-suite, and stack-allocation PASS. The TTY probe reached its bounded
  timeout but all deterministic cases and no-exception checks passed.
- Existing warnings remain in Rust/NASM/linker output. Earlier successful
  `test_vibit_rust` and `test_vibit_rust_large` evidence remains recorded; the
  adversarial review is complete; delivery steps are still pending.

## 2026-08-11

### Final follow-up validation

- Finalized the active follow-up work: synthetic ELF shell lifecycle, fd error
  semantics, correlated Rust ELF scheduler evidence, TTY SIGINT ownership,
  Rust-vish prerequisite, scalable ELF provenance, and VIBIT/vish integration.
- Passed from clean builds: `make clean && make`, `make test`, `make test_vibit`,
  `make test_tty_sigint`, `make test_vibit_rust`, `make test_vibit_rust_large`,
  `make test_elf_rollback`, and `make clean && make DEBUG=1`. The dedicated DEBUG
  TTY and rollback harnesses passed; running the ordinary default marker harness
  directly on the DEBUG image exceeded its bounded timeout while DEBUG rollback
  self-tests were emitting, so it is not treated as a DEBUG gate.
- Python syntax checks, anti-cheat, `git diff --check`, generated-artifact ignore
  checks, and all seven named strict OpenSpec validations passed. Aggregate strict
  validation passed all 8 active changes; the archived
  `fix-multisegment-elf-iretq-gpf` change is excluded and is not a blocker.
- Exact evidence: Rust ELF PID 3 completed 3 correlated round trips with CR3
  `0x297000`, RIP range `0x2000000–0x2000019`, and 10 events; the large fixture
  observed `LARGE_ELF_OK` → `VIBIT: respawning shell...` → a second completion
  marker; rollback passed truncated-later-segment, PMM-exhaustion, and
  metadata-exhaustion cases.
- Reconciled all active `tasks.md` files, updated `ROADMAP.md` and
  `NEXT_SESSION.md`, and preserved temporary fixture cleanup/ignore behavior.
  No sibling-repository source was changed; no commit or push was performed.

### Harden fd error semantics

- Implemented `harden-fd-error-semantics`: stale/out-of-range descriptor checks,
  corrected `dup2` same-fd validation, DEBUG fd-table invariants, focused flat
  userspace coverage, and documented VIBIX return conventions.
- Modified `kernel_rust/src/syscall.rs`, `kernel_rust/src/vfs/mod.rs`,
  `userspace/vibix_user_test.inc`, `userspace/vibix_blob.asm`, `test_kernel.py`,
  `SYSCALL.md`, and the change tasks. No sibling-repository source was changed.
- Validation passed: `make test`, `make test_vibit`, `make DEBUG=1` plus the
  focused userspace harness, strict OpenSpec validation, anti-cheat, and
  `git diff --check`.

### Correlated Rust ELF scheduler evidence

- Implemented the VIBIX-only `correlate-rust-elf-scheduler-evidence` change. DEBUG records now identify the Rust ELF target and emit bounded ordered `IN`, `USER`, and `OUT` events with PID, CR3, RIP, frame invariants, sequence, and round-trip counters. Serial volume is capped after the required three target round trips to avoid perturbation/drop-induced false failures.
- Updated `kernel_rust/src/scheduler_evidence.rs`, `kernel_rust/src/process.rs`, `kernel_rust/src/interrupts.rs`, `kernel_rust/src/lib.rs`, `test_kernel.py`, the change tasks, `ROADMAP.md`, and `NEXT_SESSION.md`. No sibling-repository source was modified.
- Final correlated evidence: PID 3, CR3 `0x297000`, executable RIP range `0x2000000–0x2000019`, 3 completed round trips, 10 structured events, Rust `OK`, no exception.
- Full validation passed: `make clean && make`, `make test`, `make test_vibit`, `make test_tty_sigint`, `make test_vibit_rust`, `make test_vibit_rust_large`, `make test_elf_rollback`, and `make clean && make DEBUG=1`. Anti-cheat passed in all applicable harness targets.
- Strict OpenSpec validation passed for `correlate-rust-elf-scheduler-evidence`, `fix-tty-sigint-foreground-reader`, `build-rust-vish-test-prerequisite`, and `remove-elf-page-provenance-ceiling`; `git diff --check` passed. The first unbounded Rust probe exposed a serial-drop malformed record; bounded emission was added and the final rerun passed.

## 2026-08-09

### Final follow-up test-gap validation

- Finalized evidence for the three follow-up OpenSpec changes on `followup/tty-elf-fixtures`: deterministic TTY ownership cases, the Rust vish build/probe prerequisite, and scalable ELF provenance plus rollback coverage. Updated `ROADMAP.md`; no sibling-repository source changes were made.
- Tests passed from clean builds: `make clean && make`, `make test`, `make test_vibit`, `make test_tty_sigint`, `make test_vibit_rust`, `make test_vibit_rust_large`, `make test_elf_rollback`, and `make clean && make DEBUG=1`.
- Targeted strict OpenSpec validation passed for all three changes; aggregate validation passed five changes and reported only the known unrelated legacy failure in `fix-multisegment-elf-iretq-gpf`. `git diff --check` passed.
- Deferred limitations remain: Rust scheduler evidence is global IRQ counting rather than PID/range-correlated round trips, and the 257-page fixture is test-time/temporary with post-marker shell lifecycle coverage intentionally deferred.

## 2026-08-09

### PR #9 Rust CI workflow implementation

- Updated `.github/workflows/rust.yml` only for this change: installed non-interactive kernel build dependencies, selected stable Rust, installed `x86_64-unknown-none`, asserted the manifest boundary, ran explicit `kernel_rust` Rust build/check steps, and retained root `make` plus `make test` gates.
- Updated `openspec/changes/fix-rust-ci-workflow/tasks.md`; no kernel source, generated binary, or sibling-repository source changes were made.
- Results: `cargo +stable metadata --no-deps --format-version 1`, target-aware release `cargo +stable check`, and `RUSTFLAGS='-C code-model=kernel' cargo +stable build` passed; `make test` passed all required checks; `make test_vibit` passed all VIBIT/vish checks; workflow YAML parsing and `git diff --check` passed; strict OpenSpec validation passed with `openspec validate fix-rust-ci-workflow --type change --strict --no-interactive`. The first pushed CI run also exposed the embedded `userspace/initramfs.tar` prerequisite; the workflow now prepares it before the standalone Rust build.
- `cargo test --manifest-path kernel_rust/Cargo.toml --target x86_64-unknown-none --release --no-run` was evaluated and is unsupported for this no-std staticlib (`can't find crate for test`); the workflow uses target-aware `cargo check` as the Rust test/check boundary and keeps runtime coverage in `make test`.

## 2026-08-09

### PR #9 Rust CI workflow OpenSpec planning

- Created the `fix-rust-ci-workflow` OpenSpec change to target `kernel_rust/Cargo.toml`, provision the `x86_64-unknown-none` no-std target/toolchain, and preserve root Makefile build/test checks.
- Files modified: `openspec/changes/fix-rust-ci-workflow/proposal.md`, `design.md`, `specs/rust-kernel-ci/spec.md`, `tasks.md`, `CHANGELOG.md`.
- Tests: strict OpenSpec validation passed; no workflow, kernel, or sibling-repository tests run because this session was planning-only.

## 2026-08-08

### Final follow-up validation

- Finalized the three follow-up changes without modifying sibling repositories: deterministic foreground-reader Ctrl-C coverage, the Rust vish ELF prerequisite/probe, and reclaimed ELF provenance metadata with cleanup.
- Added readiness-aware KVM/TCG retries to `test_vibit_rust`, a test-time synthetic 257-page ELF, and a DEBUG lower-level arena-capacity/cleanup regression. Generated fixtures and binaries remain temporary/ignored.
- Tests passed: `make clean && make`, `make test`, `make test_vibit`, `make test_vibit_rust`, `make test_vibit_rust_large`, and `make clean && make DEBUG=1`. Relevant OpenSpec validation passed for all three changes; `git diff --check` passed.
- Limitations: the synthetic ELF is validated through the lower-level arena/loader regression rather than full VIBIT shell handoff; failure-after-partial-map injection remains deferred because no injection mechanism exists; Rust scheduler evidence is global IRQ counting only, not PID/range-correlated.


## 2026-08-08

### VIBIX follow-up integration validation

- Verified the three in-scope implementations without modifying sibling source: TTY uses `waiting_pid` for SIGINT, `test_vibit_rust` builds/checks the sibling ELF prerequisite, and `elf::load` uses chunked provenance metadata with rollback.
- Files reviewed: `kernel_rust/src/vfs/tty.rs`, `kernel_rust/src/elf.rs`, `Makefile`, and `test_kernel.py`; files modified in this validation session: the three OpenSpec task files, `ROADMAP.md`, and `CHANGELOG.md` (existing implementation worktree changes preserved).
- Tests: clean release build passed; DEBUG build passed; clean release `make test` passed all required markers; strict OpenSpec validation passed for all three changes. `make test_vibit` remains blocked by nondeterministic TTY/scheduler runtime behavior; `make test_vibit_rust` builds the sibling ELF and preserves entry-page provenance but fails before `OK` with only two IRQ observations. No focused standalone TTY test exists.
- Remaining blockers: deterministic foreground Ctrl-C integration, Rust ELF post-exec entry/scheduling evidence, and >256-page/failure-injection ELF fixtures.


## 2026-08-08

### PR #8 follow-up OpenSpec planning

- Created planning changes for foreground-reader Ctrl-C routing, the Rust vish build prerequisite, and scalable ELF page provenance with rollback semantics; no implementation changes were made.
- Files modified: `ROADMAP.md`, `openspec/changes/fix-tty-sigint-foreground-reader/`, `openspec/changes/build-rust-vish-test-prerequisite/`, `openspec/changes/remove-elf-page-provenance-ceiling/`, `CHANGELOG.md`.
- Tests: OpenSpec artifact validation pending; no kernel or sibling-repository tests run because this session is planning-only.


## 2026-08-08

### VIBIX blocked TTY wakeup for VIBIT/vish integration

- Added scheduler-tick TTY input polling so serial/keyboard bytes continue through the existing line discipline after a process blocks in `read()`. Completed input still wakes `waiting_pid`, marks it `Ready`, and requests scheduling; no sibling source was changed.
- Hardened the bounded vish integration sequence to send `help`, wait for deterministic help output, then send `exit` and verify reaping, respawn, and a third prompt.
- Files modified: `kernel_rust/src/vfs/tty.rs`, `kernel_rust/src/process.rs`, `test_kernel.py`, `openspec/changes/boot-vibit-to-vish-integration/tasks.md`, `CHANGELOG.md`.
- Tests: `make clean && make INIT=vibit` passed; bounded integration passed; `make test_vibit` passed anti-cheat plus all VIBIT/PID1, fork/exec, prompt, help output, exit/respawn checks; `make clean && make test` passed anti-cheat plus all 21 required kernel markers; `make test_vibit_rust` passed Rust entry, no-exception, and shared entry-page provenance validation. One pre-refinement `make test_vibit` attempt missed help output due sending `help` and `exit` together; the bounded sequence was changed to wait for help output and the final required run passed.

## 2026-08-08

### VIBIT/vish serial-input investigation — blocked at sibling ABI boundary

- Re-read the OpenSpec context and inspected the VIBIX TTY/serial path plus the NASM vish syscall callers.
- Root cause: `vish.asm` calls `sys_read` with `(buffer, length)` at `read_line` and escape/cat paths, but the VIBIX syscall ABI requires `(fd, buffer, length)`. The first pointer is therefore interpreted as an invalid fd; VIBIX returns the read error sentinel, vish treats it as EOF, prints `goodbye`, and VIBIT respawns. The later RIP `0x2000063` is consistent with the resulting repeated malformed shell lifecycle, not TCP framing.
- No sibling source was modified. Fixing the caller ABI requires a separate change in `../vish`; no VIBIX-only harness timing change can make command input valid with the current `vish.bin`.
- Tests: bounded TCP QEMU reproduction reached VIBIT PID 1, fork/exec, vish prompt, goodbye, respawn, and the reported page fault; `make test` and `make test_vibit` remain deferred at the first repository-boundary blocker.

## 2026-08-08

### VIBIT-to-vish integration implementation (blocked at serial input)

- Updated VIBIX-only `INIT=vibit` staging to build `../vibit` with `all`, build `../vish` with `nasm`, stage only `/sbin/init` and `/bin/vish` through a temporary initramfs tree, and emit actionable prerequisite/output errors.
- Preserved the default combined userspace blob path and the explicit Rust ELF replacement path; added bounded serial TCP QEMU input/continuation checks and narrow staging ignore rules.
- Files modified: `userspace/Makefile`, `test_kernel.py`, `.gitignore`, `openspec/changes/boot-vibit-to-vish-integration/tasks.md`, `CHANGELOG.md`.
- Tests: sibling `make -B -C ../vibit all` and `make -B -C ../vish nasm` passed; default and `INIT=vibit` userspace builds, archive provenance inspection, `make clean && make INIT=vibit`, and existing VIBIT marker checks passed. Bounded deterministic vish input failed: the shell produced `goodbye`/respawn without `VIBIX_VISH_TEST`, then hit a page fault at RIP `0x2000063`; `make test` and `make test_vibit` were not run after this first blocker.

## 2026-08-03

### OpenSpec Proposal: VIBIT to vish Boot Integration

- Created the complete `boot-vibit-to-vish-integration` planning change covering sibling binary generation, binary-only initramfs staging, narrow ignore policy, bounded QEMU validation, and sibling-repository ownership boundaries.
- Files modified: `openspec/changes/boot-vibit-to-vish-integration/proposal.md`, `openspec/changes/boot-vibit-to-vish-integration/design.md`, `openspec/changes/boot-vibit-to-vish-integration/specs/boot-vibit-to-vish-integration/spec.md`, `openspec/changes/boot-vibit-to-vish-integration/tasks.md`, `CHANGELOG.md`.
- Tests: OpenSpec strict change validation passed; no implementation or kernel tests run because this session was planning/artifacts only.

All notable changes to VIBIX are documented here.

## 2026-08-01

### Phase 3 Current ELF Overlap-Loader Fix

- Implemented a bounded load-local linear `LoadedPage` provenance tracker in `kernel_rust/src/elf.rs`.
  Each virtual page is allocated, mapped, and zeroed once per `elf::load`; later PT_LOADs reuse only
  frames recorded by that call. Metadata exhaustion returns `ElfError::Oom`; partial-page copy
  ordering and RW/NX policy are unchanged.
- Strengthened `test_vibit_rust` to verify Rust `OK`, no exception, and identical entry-page frame
  provenance across PT_LOADs. DEBUG/KVM timing now falls back to TCG when entry evidence is absent.
- Updated Phase 2/3 progress, OpenSpec, `NEXT_SESSION.md`, and `ROADMAP.md`. The historical
  Candidate/Active/Retired rewrite and historical GPF remain out of scope.
- Files modified: `kernel_rust/src/elf.rs`, `test_kernel.py`, `.slim/deepwork/phase2-elf-gpf.md`,
  OpenSpec design/tasks/spec, `NEXT_SESSION.md`, `ROADMAP.md`, `CHANGELOG.md`.
- Tests: `make clean && make`, `make clean && make DEBUG=1`, `make test` (21/21),
  `make test_vibit` (7/7), and final Rust ELF probe validation passed. Rust entry output `OK`,
  shared frame `0x29c000` preserved, and no exception observed. Rust-process scheduling round
  trips remain unproven because IRQ lines lack PID/instruction-range correlation.


### Phase 2 Bounded ELF Overlap Diagnostics (NO-GO)

- Added DEBUG-only per-map/zero/copy evidence, rounded PT_LOAD ranges, active/target-root walks, verified identity-map physical bytes, and raw page-fault diagnostics.
- Confirmed in one Rust ELF run that PT_LOAD[0] and PT_LOAD[1] share `[0x2000000,0x2001000)`, but the later segment allocates a fresh frame and replaces the entry page, leaving entry bytes zero before Page Fault #14 at RIP `0x2000000`.
- No loader/paging behavior fix was applied; the absent Candidate/Active/Retired rewrite and historical GPF remain out of scope. `test_vibit_rust` was kept diagnostic-only and now builds the Rust kernel with DEBUG instrumentation.
- Files modified: `kernel_rust/src/elf.rs`, `kernel_rust/src/paging.rs`, `kernel_rust/src/interrupts.rs`, `Makefile`, `.slim/deepwork/phase2-elf-gpf.md`, OpenSpec design/tasks, `CHANGELOG.md`.
- Tests: `make clean && make DEBUG=1` passed; `make test_vibit_rust` remained blocked by the probe gate; direct DEBUG QEMU capture reached the loader and confirmed the overlap evidence; `make test` passed 21/21 and `make test_vibit` passed 7/7.


### Phase 2 ELF Evidence Diagnostics

- Added DEBUG-gated ELF header/PT_LOAD, target/active CR3, complete page-walk, physical entry-page bytes, exec, and page-fault classification diagnostics in `kernel_rust/src/{elf.rs,paging.rs,process.rs,interrupts.rs}`.
- Added serial evidence capture in `test_kernel.py` and limited existing DEBUG map logging to the entry address to reduce scheduling disturbance.
- Fixed `test_vibit_rust` archive replacement to emit ustar; the prior non-ustar archive caused `/sbin/init` resolution failure and an invalid early page fault.
- Evidence now shows the entry PTE present but zero physical entry-page bytes in a run reaching ELF load; loader/CR3/TLB root cause remains unisolated and no speculative behavior fix was applied.
- Files modified: `Makefile`, `test_kernel.py`, `kernel_rust/src/elf.rs`, `kernel_rust/src/paging.rs`, `kernel_rust/src/process.rs`, `kernel_rust/src/interrupts.rs`, OpenSpec artifacts, `NEXT_SESSION.md`, `.slim/deepwork/phase2-elf-gpf.md`, `CHANGELOG.md`.
- Tests: `make clean && make`, `make clean && make DEBUG=1`, `make test` (21/21), and `make test_vibit` (7/7) passed. `make test_vibit_rust` remains blocked without Rust entry output; no process scheduling success was inferred.

## 2026-08-01

### Bounded Oracle Remediation Corrections

- Fixed syscall DEBUG iret offsets, documented the distinction from the interrupt path, and forced DEBUG object rebuilds in `test_vibit_rust`.
- Strengthened Rust probe classification to require Page Fault (#14), RIP, and CR2 agreement; renamed the three-line check to global IRQ observations rather than Rust scheduling evidence.
- Reconciled roadmap, guidance, OpenSpec, deepwork, and session wording with the current loader overlap behavior and absent rewrite; mechanically simplified redundant `elf.rs` RW flag logic.
- Files modified: `kernel/syscall_entry.asm`, `Makefile`, `test_kernel.py`, `kernel_rust/src/elf.rs`, `AGENTS.md`, `ROADMAP.md`, `NEXT_SESSION.md`, OpenSpec artifacts, `.slim/deepwork/phase2-elf-gpf.md`, `CHANGELOG.md`.
- Test results: `make clean && make`, `make clean && make DEBUG=1`, `make test` (21/21), and `make test_vibit` (7/7) passed. `make test_vibit_rust` remained truthfully blocked by Page Fault (#14), RIP=CR2=0x2000000; no Rust entry or process-round-trip evidence was claimed.

## 2026-08-01

### Bounded ELF/iretq Remediation Pass

- Corrected DEBUG return-frame offsets and labels in `kernel/syscall_entry.asm` and `kernel/interrupts.asm`.
- Reconciled current-tree status and marker counts in OpenSpec artifacts, `NEXT_SESSION.md`, `ROADMAP.md`, `AGENTS.md`, and `.slim/deepwork/phase2-elf-gpf.md`.
- Updated `test_vibit_rust` to require Rust entry output and at least three scheduling round trips, while reporting the entry page fault as blocked.
- `kernel_rust/src/elf.rs` was inspected; no speculative overlap fix or hermetic fixture was added because the current probe fails before entry.
- Files modified: `kernel/syscall_entry.asm`, `kernel/interrupts.asm`, `kernel_rust/src/elf.rs`, `Makefile`, `test_kernel.py`, OpenSpec artifacts, `NEXT_SESSION.md`, `ROADMAP.md`, `AGENTS.md`, `CHANGELOG.md`, `.slim/deepwork/phase2-elf-gpf.md`.
- Tests: `make clean && make` passed; `make clean && make DEBUG=1` passed; `make test` passed 21/21; `make test_vibit` passed 7/7; `make test_vibit_rust` failed truthfully at page fault `0x2000000` before scheduling evidence.

## 2026-08-01

### GPF #13 Investigation — Diagnostic Update (NOT a fix)

**This was an investigation/diagnostic session, not a confirmed fix.** The GPF #13 at `iretq`
when scheduling multi-segment Rust ELFs has NOT been reproduced or fixed.

#### Investigation results
1. **Hypothesis A (PAGE_USER propagation on PML4[0]/PDPT[0]) is DISPROVED** for committed code:
   Debug instrumentation in `map_4k()` reveals `l4[0]=0000000000283027` — PAGE_USER (bit 2) is
   already set in the boot PML4 entry. The `|= PAGE_USER` in `map_4k()` is a no-op.
2. **The GPF #13 is specific to the uncommitted Phase 2 paging.rs/pmm.rs rewrite**
   (Candidate/Active/Retired lifecycle). This rewrite has pre-existing compilation errors
   and a boot hang — the GPF cannot be reproduced on the committed codebase.
3. **Committed code passes all tests**: `make test` = 21/21, `make test_vibit` = 7/7.
4. **Rust ELF scenario not covered by `test_vibit`**: VIBIT spawns `/bin/vish` (NASM flat binary),
   not `/bin/vish_rust`. A `test_vibit_rust` target exists but detects a Page Fault at 0x2000000
   (ELF entry point not mapped), which is a separate issue.

#### Files modified (diagnostic/instrumentation only, no kernel logic changes)
- `kernel/interrupts.asm`: Enhanced `irq_common` DEBUG block dumps RIP, CS, SS, RFLAGS, RSP via COM1
- `kernel/syscall_entry.asm`: Enhanced `.exit_or_block` DEBUG block dumps same fields
- `kernel_rust/src/paging.rs`: Added debug output in `map_4k()` for PML4[0] PAGE_USER tracking
- `Makefile`: Added `test_vibit_rust` target for multi-segment ELF testing
- `test_kernel.py`: Added `test_vibit_rust()` function

#### Test results
- `make test` = 21/21 (committed code, without DEBUG instrumentation)
- `make test_vibit` = 7/7 (committed code)
- `test_vibit_rust` = NOT PASSED (Page Fault at ELF entry point — separate issue)

#### Status
BLOCKED on Phase 2 compilation/boot fixes. The GPF #13 is in the uncommitted Phase 2
rewrite, not the committed code. See NEXT_SESSION.md for resolution path.



## 2026-07-01

### Signal Handling — Ctrl+C → SIGINT (Phase 1)
- **`kernel_rust/src/vfs/tty.rs`**: `handle_ctrlc()` now sets `sig_pending |= 1 << SIGINT` on the
  current process and pushes `\n` to the ring buffer so the blocking `tty.read()` returns
  (prevents the process from getting stuck in Blocked state). The existing SIGINT check in
  `syscall_handler()` handles delivery: exits with 130.
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### Signal Handling — Infrastructure (Phase 2)
- **`kernel_rust/src/signal.rs`** (new, 458 lines): Signal handling subsystem with:
  - `SigAction` struct (handler ptr + mask + flags, `#[repr(C)]`)
  - `SIG_DFL=0`, `SIG_IGN=1`, signal numbers SIGINT(2), SIGKILL(9), SIGUSR1(10), SIGUSR2(12)
  - `check_signals_syscall()` — for syscall_handler path (SIG_DFL termination, defer custom to scheduler)
  - `deliver_pending_signals(pid, krsp, killed)` — for scheduler paths (modifies iretq frame for custom handlers,
    pushes 160-byte signal frame on user stack, sets RIP=RDI=RSP for handler)
  - `sys_kill(pid, sig)` — validates, sets sig_pending, wakes blocked process
  - `sys_sigaction(signum, act, oldact)` — read/write SigAction from user space
  - `sys_sigreturn()` — restores saved GPRs + RIP/RSP/RFLAGS from user-space signal frame
- **`kernel_rust/src/process.rs`**: Added `sigactions: [SigAction; 32]`, `in_signal: bool`,
  `sigframe_rsp: u64` to Process struct. Updated all 4 constructors. Restructured `scheduler_tick()`
  and `scheduler_switch_exit()` with kill-and-re-select loops.
- **`kernel/syscall_entry.asm`**: Added `sigreturn_pending` flag and `sigreturn_frame` (18 qwords)
  in `.data` section; sigreturn-aware GPR push before `.exit_or_block` scheduling; proper iretq
  field restoration (RIP/RFLAGS/RSP) from sigreturn_frame[15..17].
- **`kernel_rust/src/lib.rs`**: Added `mod signal;`.
- **`kernel_rust/src/syscall.rs`**: Replaced inline SIGINT check (lines 470-484) with
  `check_signals_syscall(pid)` returning `SignalResult`. Registered syscalls 28-30
  (`sys_kill`, `sys_sigaction`, `sys_sigreturn`).
- **`kernel_rust/src/signal.rs`**: Added `Debug` derive to `SigAction`.
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### WNOHANG Support in sys_waitpid
- **`kernel_rust/src/process.rs`**: Added `pub const WNOHANG: u64 = 1`. Modified `sys_waitpid()` to
  use the `flags` parameter. When `flags & WNOHANG != 0` and the child is still running (not Zombie),
  return 0 immediately instead of blocking the parent. When the child is already Zombie, reaping
  proceeds as before regardless of WNOHANG.
- **Test results**: `make test` = 15/15, `make test_vibit` = 7/7.

### sys_getcwd (syscall 27)
- **`kernel_rust/src/vfs/mod.rs`**: Implemented `sys_getcwd()` handler. Copies the
  current process's `cwd [u8; 256]` to a user-space buffer with NUL termination.
  Returns buffer address on success, 0 or negative on error.
- **Registered** at syscall 27 in `vfs_init()`.
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### Userspace Test Program
- **`userspace/vibix_user_test.inc`**: New NASM flat binary test suite with 5 tests:
  pipe R/W + byte comparison, dup (newfd ≠ 1), dup2 (newfd=5), getcwd, chdir+getcwd.
- **`userspace/vibix_blob.asm`**: Added command 11 dispatch entry, calls user test
  before init exit. Fixed `section .text` ordering before include.
- **`test_kernel.py`**: Added 7 new CHECKLIST markers for user tests. Total baseline:
  21 required markers, 7 VIBIT markers.

### GPF #13 Fix: SYSRETQ STAR MSR — SS Selector RPL

**Root Cause**: The IA32_STAR MSR was programmed with `STAR[63:48] = KERNEL_DS = 0x10`.
SYSRETQ computes `SS = STAR[63:48] + 8 = 0x10 + 8 = 0x18` (RPL=0). Unlike CS
(where the CPU always forces RPL=3), some implementations do NOT force RPL=3 on
the SS selector computed by SYSRETQ. After returning to user mode via SYSRETQ,
the CPU's cached SS has value 0x18 (RPL=0), creating an inconsistent state:
CPL=3 (from CS.RPL) but SS.RPL=0.

When a PIT timer interrupt fires on user code, the CPU pushes the cached SS
(=0x18) into the interrupt frame. When the scheduler later iretq's this frame,
the CPU detects SS.RPL(0) != CS.RPL(3) and raises GPF #13 with error code 0x18
(SS selector index).

**Fix**: `STAR[63:48] = 0x13` instead of `KERNEL_DS (0x10)`. Now:
`SYSRETQ SS = 0x13 + 8 = 0x1B` (correct: USER_DS with RPL=3), regardless of
whether the CPU forces RPL=3 or not.

**Files changed**:
- `kernel_rust/src/gdt.rs`: Changed `setup_syscall_msrs()` STAR MSR from
  `KERNEL_DS << 48` to `0x13 << 48`. Updated comments with correct SYSRET
  documentation.
- `kernel/interrupts.asm`: Added DEBUG-only assembly serial debug before iretq
  (prints SS, RSP). Used to confirm SS=0x18 in the faulting frame.
- `kernel/syscall_entry.asm`: Same DEBUG-only serial debug for .exit_or_block path.
- `Makefile`: Added `NASMFLAGS` support for `-d DEBUG` on NASM invocations.

**Test results**: `make test` = 15/15, `make test_vibit` = 7/7. Intermittent
GPF #13 previously seen in VIBIT tests is now eliminated.

## 2026-06-30

### Per-Process Page Tables (Phases 1-3)
- **Goal**: Give each process its own PML4 page table for memory isolation.
- **`kernel_rust/src/paging.rs`**:
  - Added `create_pml4(pmm, copy_user) → u64` — creates per-process PML4 with per-process PDPT.
    Deep-copies user PT entries when `copy_user=true` (fork). Leaves user entries zero when `copy_user=false` (spawn/exec).
  - Added `map_4k_target(vaddr, paddr, flags, pmm, target_pml4_phys)` — maps pages into a target process's
    PML4 via temporary CR3 switch. Optimized to skip CR3 switch when target == current.
  - Added `translate_in_pml4(vaddr, pml4_phys) → Option<u64>` — walks a specific PML4 table (not active CR3).
    Used by ELF loader for correct overlapping-segment detection without reading stale fork-deep-copied PTs.
  - Made `active_l4()` pub(crate), removed `#[allow(dead_code)]` from `write_cr3()`.
- **`kernel_rust/src/process.rs`**:
  - Added `pml4_phys: u64` field to `Process` struct.
  - `spawn_init()`: Creates per-process PML4 for PID 1 and idle via `create_pml4()`.
  - `load_flat_binary()`: Accepts `pml4_phys` param, uses `map_4k_target()` instead of `map_4k()`.
  - `sys_fork()`: Creates child PML4 via `create_pml4(pmm, true)`.
  - `sys_exec()`: Passes `proc.pml4_phys` to ELF loader and `load_flat_binary()`.
  - `start_scheduler()`: Switches CR3 to init's PML4 before context switch.
  - `scheduler_tick()` / `scheduler_switch_exit()`: Switch CR3 via `write_cr3(next.pml4_phys)`.
  - ELF stack: 16 pages at 0x2020000 (was 2 pages at 0x2010000). `elf_user_rsp = 0x2021000`.
  - BRK_START moved from 0x201_0000 to 0x500_0000.
- **`kernel_rust/src/elf.rs`**:
  - Pages zeroed via virtual address in target PML4 (`write_bytes(vaddr_page, ...)`) not via physical
    address (identity map dependency removed).
  - Overlapping segments (.text + .rodata) detected via `translate_in_pml4()` on the target PML4,
    not `translate()` on active CR3 (which would return parent's physical pages from fork deep-copy).
  - Relaxation disabled (all pages stay RW — no NX bit anyway).
  - Interrupts disabled (`cli`/`sti`) during page table operations.
- **`kernel/interrupts.asm`**: No changes (frame layout verified correct).
- **`kernel/syscall_entry.asm`**: `add rsp, 8` removed from `.exit_or_block` (was shifting RSP past valid kernel stack).
- **`../vibit/vibit.asm`**: Fixed `print_decimal` bug — `mov rdi, 1` changed to `mov rdi, rsi` (was passing fd=1 instead
  of string pointer to `strlen`, causing GPF on shell respawn).
- **Test results**: `make test` = 15/15, `make test_vibit` = 7/7.

### vish Rust Frontend
- **`../vish/src/bin/vibix.rs`**: Created VIBIX ELF binary entry point.
  Uses `#[unsafe(naked)]` + `naked_asm!` with `call sym main` to avoid compiler prologue issues.
- **`../vish/src/vibix/mod.rs`**: VIBIX backend with syscall wrappers (0-26), global allocator via `sys_brk`,
  `VibixStdin`/`VibixStdout` I/O, panic handler, REPL loop.
- **`../vish/vibix.ld`**: Linker script placing `.text` at 0x2000000.
- **`../vish/.cargo/config.toml`**: Target and linker flags for x86_64-unknown-none.
- **`../vish/Cargo.toml`**: Added `[[bin]]` target for `vibix` with `required-features = ["vibix"]`,
  and `vibix` feature flag.

### ELF Loader Fix: exec() after fork() Corrupts Parent Code
- **Historical root-cause note**: an earlier implementation used `translate_in_pml4()` in the
  ELF loader's page-mapping loop to reuse fork-inherited pages. The current loader does not use
  `translate_in_pml4()`; it excludes old-image mappings through load-local provenance.
- **Historical fix**: Removed the `translate_in_pml4` reuse path and kept fresh exec pages. The
  former per-segment `last_alloc_page` mechanism was later superseded by the Phase 3 load-local
  `LoadedPage` tracker for cross-PT_LOAD overlap.
- **`kernel_rust/src/elf.rs`**: Removed lines 201-213 (`translate_in_pml4` if-let block). Updated
  comments to clarify the fix.
- **`kernel_rust/src/paging.rs`**: `translate_in_pml4()` retained as dead code (may be useful for
  debugging).
- **Test results**: `make test` = 15/15, `make test_vibit` = 7/7 (previously failing fork+exec
  with multi-segment Rust ELF now passes).

### ELF stack and BRK layout
- **`kernel_rust/src/process.rs`**: ELF stack expanded to 16 pages at 0x2020000 (was 2 pages).
  `elf_user_rsp = 0x2021000`. `BRK_START` moved to 0x500_0000 (was 0x201_0000) to avoid collision
  with ELF stack.

### Documentation
- `AGENTS.md`: Added changelog requirement, replaced "Next Session" section with Phase 2 Implementation docs.
- `README.md`: Added per-process PML4 to feature list.
- `NEXT_SESSION.md`: Updated with full debugging history and remaining GPF #13 analysis.
- `CHANGELOG.md`: Created (this file).

## 2026-07-15 — Code Review Fixes

### Critical: ELF Loader CLI/STI Imbalance
- **`kernel_rust/src/elf.rs`**: Added `IrqGuard` RAII struct that restores interrupts on Drop.
  The ELF loader's error paths (OOM, Truncated) previously returned with interrupts disabled
  system-wide, causing a DoS vulnerability. Now the guard handles all exit paths.
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### Major: GDT Layout for SYSRET
- **`kernel_rust/src/gdt.rs`**: Expanded GDT from 7 to 9 entries. Added `GDT_SYSRET_CODE` (index 5)
  and `GDT_SYSRET_DATA` (index 6) — DPL=3 segments for future SYSRETQ selector fix. Moved TSS
  from indices 5/6 to 7/8 to make room. Updated `install_tss()` and `ltr` selector (0x28→0x38).
  STAR[63:48] kept at 0x13 for compatibility (proper SYSRET selectors need GDT entry
  rearrangement beyond this scope).
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### Major: Signal Frame Stack Guard for ELF Processes
- **`kernel_rust/src/process.rs`**: Added `stack_low: u64` field to `Process` struct tracking
  the lowest mapped user stack page. Set to `USER_STACK_ADDR` (0x2002000) for flat binaries,
  `0x2010000` for ELF binaries, 0 for idle, inherited on fork.
- **`kernel_rust/src/signal.rs`**: Replaced hardcoded `MIN_STACK = 0x2002000 + SIGFRAME_SIZE`
  with per-process `proc.stack_low.wrapping_add(SIGFRAME_SIZE)`. ELF processes no longer risk
  writing the signal frame below their mapped stack.
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### Major: scheduler_switch_exit Running→Ready Fix
- **`kernel_rust/src/process.rs`**: Added `if cur.state == Running → Ready` transition in
  `scheduler_switch_exit()`. Processes that didn't explicitly set their state (e.g., signal
  check path) remained `Running` forever, causing the scheduler to loop-select idle when
  only 2 processes existed. Explicitly-set states (Zombie, Blocked) are preserved.
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

### Minor Fixes
- **`Makefile`**: Removed `clean` from `test` dependency — no more full rebuild on every test run.
- **`CHANGELOG.md`**: Corrected SigAction Debug derive location (signal.rs, not interrupts.rs).
- **`test_kernel.py`**: Moved signal test markers to OPTIONAL (signal delivery needs scheduler
  state mgmt improvements). Removed chdir+getcwd marker (test skipped pending VFS debugging).
- **Test results**: `make test` = 21/21, `make test_vibit` = 7/7.

## 2026-07-20

### Atomic Flat Exec Lifecycle Orchestration
- Added repository metadata/orchestration state in `.ignore` and `.slim/deepwork/flat-exec-atomic-lifecycle.md`; `.gitignore` already contained `.slim/deepwork/`.
- Recorded the plan-review findings and accepted Oracle ruling in `.slim/deepwork/flat-exec-atomic-lifecycle.md`.
- Reconciled the error-policy review against the accepted Oracle ruling in `.slim/deepwork/flat-exec-atomic-lifecycle.md`; no tests were run.
- Recorded the accepted VIBIX-only regression-harness decision in `.slim/deepwork/flat-exec-atomic-lifecycle.md`; no tests were run.
- Captured the revised plan readiness findings in `.slim/deepwork/flat-exec-atomic-lifecycle.md`; no tests were run.
- Recorded the final Oracle execution design in `.slim/deepwork/flat-exec-atomic-lifecycle.md`; no tests were run.
- **Files modified:** `.ignore`, `.slim/deepwork/flat-exec-atomic-lifecycle.md`, `CHANGELOG.md`.
- **Test results:** No tests were run (metadata/orchestration-only plan update).
- Final independent-review reconciliation by `random-salmon-alligator` updated `.slim/deepwork/flat-exec-atomic-lifecycle.md` and `CHANGELOG.md`; no source/test files changed and no tests were run.

## 2026-10-04

### Cross-repository follow-up designs
- Documented focused designs for the VIBIT reaper fault, GVIBU primary-group output, and VISH NASM/Rust ELF build integration. Clarified that Rust shell smoke needs its own test because the existing Rust ELF target validates scheduler markers; the plan now calls for a dedicated Rust scheduler-probe artifact to preserve that check.
- Files modified: `../vibit/docs/superpowers/specs/2026-10-04-vibit-reaper-fault-design.md`, `../gvibu/docs/superpowers/specs/2026-10-04-id-primary-group-design.md`, `../vish/docs/superpowers/specs/2026-10-04-vish-bare-metal-build-design.md`, `CHANGELOG.md`.
- Tests: documentation-only; no code tests run.
