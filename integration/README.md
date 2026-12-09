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
  process dies, with the right signal status and kill line), a kernel heap that must not drift across cycles, a single terminal echo per line, Ctrl-D and
  Ctrl-C respawn, and a leak check: free pages after each of the 100
  fork/exec/exit cycles must not drift. The run ends with `poweroff` through
  VIBIT and QEMU exiting by itself. The serial log and step timings go to
  `out/serial-<accel>.log`.

`out/` is ignored by git.
