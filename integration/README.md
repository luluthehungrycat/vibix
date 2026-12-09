# VIBIX shell workflow integration

Builds and tests the smallest end-to-end userspace path:
VIBIX kernel → VIBIT (PID 1) → Rust VISH → external GVIBU commands.

```sh
make integration_test ACCEL=kvm   # or ACCEL=tcg
# equivalent to:
python3 integration/build.py
python3 integration/acceptance.py --accel kvm
```

- `manifest.json` names the sibling repos (`../vibit`, `../vish`, `../gvibu`), the
  build command and output of each artifact, and where it goes in the initramfs
  (the GVIBU multicall ELF is installed as `true`, `false`, `echo`, `printenv`,
  `cat`, `wc`, `head` and `yes`). `files` adds plain data from
  `integration/rootfs/` (today `/etc/motd`, the input for `<` tests).
- `build.py` builds each artifact in its own repo, writes a deterministic USTAR
  initramfs, builds the kernel in a synced copy under `out/kernel-src` (the
  tracked `userspace/initramfs.tar` is never touched), and records commits,
  branches, dirty/untracked paths, tool versions and SHA-256 sums in
  `out/build-record.json`.
- `acceptance.py` boots `out/vibix.elf` in QEMU (`/usr/bin/qemu-system-x86_64`
  by default; pass `--qemu` to override) and drives the shell over a serial
  socket. It passes only on guest serial evidence — kernel
  `VIBIX: PID n exited with code c` and `VIBIX: reaped PID n, k pages free, h heap bytes free, d serial bytes dropped`
  lines and VIBIT reap/respawn/poweroff lines — and fails on timeout, EOF,
  panic, exception, or an unexpected QEMU exit. It covers external commands,
  pipelines (one exit record per stage, SIGPIPE status 141 for `yes | head`),
  redirections and their errors, files in the writable `/tmp` (create,
  append, truncate, read back, `rm`, exact page accounting, survival across a
  shell respawn), `cd` with relative paths, `ls`/`mkdir`/`rmdir` in nested
  tmpfs directories (kernel lines are cut out of the byte stream, since one
  can land inside a pipeline stage's output line; no serial byte may be
  dropped), the full-screen `edit` driven by raw keys (save,
  cursor edits, unsaved-quit warning, read-only save error, status line on
  the 25th row reported by `ioctl`), user faults (`/bin/fault`, built from
  `integration/fault.asm`, raises #PF/#GP/#UD/#DE in ring 3: only that
  process dies, with the right signal status and kill line), persistent
  files on `/data` (see below), a kernel heap that must not drift across cycles, a single terminal echo per line, Ctrl-D and
  Ctrl-C respawn, and a leak check: free pages after each of the 100
  fork/exec/exit cycles must not drift. The run ends with `poweroff` through
  VIBIT and QEMU exiting by itself. The serial log and step timings go to
  `out/serial-<accel>.log`.
- Persistence: every run formats a fresh 16 MiB VBFS image,
  `out/disk-<accel>.img`, with `vbfs.py mkfs` and attaches it as the primary
  IDE disk to three boots in a row. Boot 1 is the full run above plus a
  `/data` step (files, a directory, a 60000-byte file that needs the indirect
  block, error cases, no kernel page or heap use). Boot 2 must find all of it
  after the power-off, then rewrites and removes files; boot 3 must find the
  rewrite and the kernel's mount line must report every removed block and
  inode free again. After boots 1 and 2 the host reads the image with
  `vbfs.py` and must see the same tree and free counts (a check that kernel
  and host tool agree on the format; the pass/fail evidence is the guest's),
  and `vbfs.py check` must find the image fully clean after every boot.
- Damaged disks: three copies of boot 1's disk are damaged on purpose and
  booted (`out/disk-<accel>-{shared,unmarked,stale}.img`). A block shared by
  two files must make the kernel refuse the mount (`/data` read-only); a used
  block marked free must be re-marked (a new file must not take it); an entry
  naming a freed inode must be removed. The kernel's check line must report
  exactly that repair, and the repaired images must check clean on the host.
  Serial logs: `out/serial-<accel>.log` for boot 1, then `-run2.log` ...
  `-run6.log` for the three damaged-disk boots and boots 2 and 3, in that order.
- `vbfs.py mkfs|ls|tree|cat|df IMAGE` is also the tool for looking at a disk
  by hand; `make run DISK=path/to/image` boots the kernel with one attached.

`out/` is ignored by git.
