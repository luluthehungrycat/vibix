# VIBIX shell workflow integration

Builds and tests the smallest end-to-end userspace path:
VIBIX kernel → VIBIT (PID 1) → Rust VISH → external GVIBU commands.

```sh
make integration_test ACCEL=kvm   # or ACCEL=tcg
# equivalent to:
python3 integration/build.py
python3 integration/acceptance.py --accel kvm
```

## Pinned build from a clean checkout

`build.py --pinned` builds exactly the commits in `pins.json`, not whatever the
sibling checkouts happen to have checked out:

```sh
git clone https://github.com/luluthehungrycat/vibix
git clone https://github.com/luluthehungrycat/vibit
git clone https://github.com/luluthehungrycat/vish
git clone https://github.com/luluthehungrycat/gvibu
cd vibix && git checkout <vibix ref>          # pins.json lives in this commit
(cd ../vibit && git fetch origin)              # pinned commits must be fetched,
(cd ../vish  && git fetch origin)              # not checked out
(cd ../gvibu && git fetch origin)
python3 integration/build.py --pinned
python3 integration/acceptance.py --accel kvm  # or tcg
```

- vibix must be clean (no modified or untracked files); its HEAD is the kernel
  and integration revision. Every repo is exported with `git archive` to
  `out/src/<repo>` and built there, so local edits, untracked files and build
  leftovers in the checkouts cannot leak in. A pin that is not fetched fails
  the build with a `git fetch?` hint.
- `out/build-record.json` (schema 2, `"mode": "pinned"`) records each commit,
  tool versions and SHA-256 of every artifact, the initramfs and the kernel.
- Two pinned builds of the same commits produce byte-identical `vibix.elf`
  and `initramfs.tar`, including from different `--out` directories.
- Tools: `nasm`, `make`, `cargo +stable` with the `x86_64-unknown-none` target,
  Python 3.12+ (`tarfile` extraction filter), QEMU for the test. Verified with
  NASM 3.02 and rustc/cargo 1.96.0.
  Cargo runs `--offline`/`--locked`, so the crates in each `Cargo.lock` must be
  in the local cargo cache; tool versions are recorded but not pinned.
- Ownership: this target builds a development image for these tests. A release
  image and its packaging belong to a separate integration owner (see #14);
  pins here are the input such a repo would consume.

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
- Damaged disks: four copies of boot 1's disk are damaged on purpose and
  booted (`out/disk-<accel>-{shared,unmarked,stale,twonames}.img`). A block shared by
  two files must make the kernel refuse the mount (`/data` read-only); a used
  block marked free must be re-marked (a new file must not take it); an entry
  naming a freed inode must be removed; a second name of `/notes` in `/docs`
  (what an interrupted `mv` leaves) must be removed, keeping `/notes`. The
  kernel's check line must report
  exactly that repair, and the repaired images must check clean on the host.
  Serial logs: `out/serial-<accel>.log` for boot 1, then `-run2.log` ...
  `-run7.log` for the four damaged-disk boots and boots 2 and 3, in that order.
- Rename: `mv` (GVIBU, syscall 35) in tmpfs during boot 1 and on VBFS during
  boot 2: across directories, directory moves with contents, replacement of a
  file and of an empty directory, `-v`/`-n`, and the errors (into its own
  subtree, across file systems, kind mismatch, not empty, read-only, mount
  point, name too long, usage). Boot 3 must find the renamed tree.
- Open-unlink lifetime: `/bin/holdopen PATH` (from `integration/holdopen.asm`)
  opens a file, unlinks it, then reads it to the end. Boot 2 reads the
  60000-byte `/data/big` (indirect block) through a pipe and `/data/docs/readme`
  this way; the names are gone at once, the blocks are free by boot 3's
  mount line. Negative control: freeing the inode at unlink crashes the kernel
  (#GP) at the first `holdopen`.
- Full disk: a separate 64-block image (`out/disk-<accel>-full.img`) is filled
  with `cat` until `No space left on device`. The partial file keeps exactly the
  237568 bytes that fit, `echo` into a new file reports the error with status 1,
  removing the file frees every block, and a reboot's mount line and the host
  check confirm it (`-run8.log`, `-run9.log`). Under KVM a 4 KiB write call
  costs about 0.1 s (the same fill takes 4.4 s under KVM and 0.3 s under TCG,
  so it is the KVM exit path for PIO and flush, not the guest), hence the small image.
- `vbfs.py mkfs|ls|tree|cat|df IMAGE` is also the tool for looking at a disk
  by hand; `make run DISK=path/to/image` boots the kernel with one attached.

`out/` is ignored by git.
