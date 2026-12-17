# VIBIX in 20 minutes

A guided tour of the VIBIX terminal OS release candidate, typed by you at the VIBIX
prompt. Every block below is what the guest really prints: `integration/walkthrough.py`
boots the pinned build, types each command from this file and compares the output
(see [Checking this document](#checking-this-document)).

| part | what | time |
|------|------|------|
| 0 | build, make a disk, boot | 3 min |
| 1 | the boot messages and the shell | 2 min |
| 2 | commands and files in `/tmp` | 4 min |
| 3 | pipelines and exit statuses | 3 min |
| 4 | the editor | 3 min |
| 5 | Ctrl-C and `ps` | 2 min |
| 6 | persistent files in `/data`, power off, boot again | 3 min |

## How to read the blocks

`vish$ ` lines are what you type (press Enter after each). The lines after one are its
output. After every program the kernel adds two lifecycle lines of its own, for example

```text
VIBIX: PID 7 exited with code 0
VIBIX: reaped PID 7, 64514 pages free, 1045992 heap bytes free, 0 serial bytes dropped
```

The blocks leave those out; where the exit code matters they show it as `[exit 1]`
(one number per process, in any order). Every other program in a block exits with 0. In `ps` output, `<N>` stands for a
number that differs from run to run and `<S>` for a process state letter.

## 0. Build, make a disk, boot (3 min)

On a Linux host with QEMU, Rust (the toolchain the repositories pin) and NASM, from a
VIBIX checkout whose siblings `../vibit`, `../vish` and `../gvibu` are clones of their
repositories:

```sh
python3 integration/build.py --pinned --out integration/out/rc
python3 integration/vbfs.py mkfs integration/out/rc/data.img --size-mib 16
```

The first command builds the kernel and the initramfs from the exact revisions in
`integration/pins.json`; the second makes an empty 16 MiB disk for `/data`. Boot:

```sh
qemu-system-x86_64 -accel kvm -m 512M -display none -no-reboot \
    -kernel integration/out/rc/vibix.elf \
    -drive file=integration/out/rc/data.img,format=raw,if=ide,index=0,media=disk \
    -serial mon:stdio
```

Your terminal is now the VIBIX console. `mon:stdio` passes Ctrl-C to VIBIX instead of
stopping QEMU; if you ever need to leave QEMU directly, press Ctrl-A, then X. Without
KVM, use `-accel tcg` (slower, same behaviour).

## 1. The boot messages and the shell (2 min)

The kernel reports its start-up, mounts the disk, and starts VIBIT (PID 1), which starts
the shell. Among the lines you see:

```boot
VIBIX: Kernel alive!
VIBIX: /data: VBFS on ata0, 4096 blocks of 4096 bytes, 4092 free, 126 inodes free
VIBIX: Boot sequence complete — spawning PID 1.
VIBIT v0.3.0: PID 1 init
vish -- VIBIX SHell
```

Programs live in `/bin`; the shell finds them through `PATH`:

```vish
vish$ echo hello, VIBIX
hello, VIBIX
vish$ printenv PATH
/bin
vish$ ls -F /
bin/
data/
dev/
etc/
sbin/
tmp/
vish$ cat /etc/motd
Welcome to VIBIX.
This file is read-only initramfs data.
```

The shell keeps a history: press Up to bring back `cat /etc/motd`, then Enter to run it
again. `$?` is the exit status of the last command; `export` sets a variable, which
`$NAME` and `${NAME}` expand (a bare `NAME=value` is not supported yet):

```vish
vish$ false
[exit 1]
vish$ echo $?
1
vish$ export GREETING=hi
vish$ echo "$GREETING there, ${GREETING}!"
hi there, hi!
vish$ nosuchcommand
nosuchcommand: command not found
[exit 127]
```

## 2. Commands and files in `/tmp` (4 min)

`/tmp` is writable memory; it is empty after every boot.

```vish
vish$ cd /tmp
vish$ pwd
/tmp
vish$ echo first > notes
vish$ echo second >> notes
vish$ cat notes
first
second
vish$ wc -l notes
      2 notes
vish$ mkdir box
vish$ cp notes box/
vish$ mv box/notes box/copy
vish$ ls box
copy
vish$ grep -n sec notes box/copy
notes:2:second
box/copy:2:second
vish$ cp notes notes
cp: 'notes' and 'notes' are the same file
[exit 1]
vish$ rm box/copy
vish$ rmdir box
vish$ ls
notes
```

Errors come from the kernel's error numbers, worded as in other UNIX-like systems:

```vish
vish$ cat /nope
cat: /nope: No such file or directory
[exit 1]
vish$ echo x > /etc/motd
vish: /etc/motd: Read-only file system
```

## 3. Pipelines and exit statuses (3 min)

`|` connects programs; every stage is its own process.

```vish
vish$ yes | head -n 3
y
y
y
[exit 141 0]
vish$ yes VIBIX | head -n 1000 | tail -n 2
VIBIX
VIBIX
[exit 141 0 0]
vish$ cat /etc/motd | grep -c VIBIX
1
```

`yes` never stops by itself: when `head` has its lines and exits, the next write of
`yes` fails and it ends with status 141 (killed by SIGPIPE), as on other UNIX-like
systems.

## 4. The editor (3 min)

`edit` is a small full-screen editor. Its status line, at the bottom of the screen,
shows the file, the cursor and the last action. Type the keys on the left; the status
line then shows the text on the right:

```edit
vish$ edit /tmp/todo → /tmp/todo | line 1, col 1 | New file
"buy milk", Enter, "call home" → /tmp/todo [modified] | line 2, col 10 | New file
Ctrl-S → /tmp/todo | line 2, col 10 | Wrote 19 bytes
Up, End, "!" → /tmp/todo [modified] | line 1, col 10 | Wrote 19 bytes
Ctrl-Q → /tmp/todo [modified] | line 1, col 10 | Unsaved: Ctrl-Q again to discard
Ctrl-Q → vish$
```

The second Ctrl-Q left without saving the `!`, so the file holds what Ctrl-S wrote:

```vish
vish$ cat /tmp/todo
buy milk
call home
```

## 5. Ctrl-C and `ps` (2 min)

Start a pipeline that would run forever and press Ctrl-C (shown as `^C`): every stage of
the foreground job stops with status 130, and the shell keeps running.

```vish
vish$ yes | cat > /dev/null
^C
[exit 130 130]
vish$ echo still here
still here
```

`ps` lists every process: PID, parent, process group, state (`R` running, `S`
sleeping, `Z` exited) and name. PID 1 is VIBIT, PID 2 the kernel's idle task:

```vish
vish$ ps
  PID  PPID  PGID S COMMAND
    1     0     1 <S> init
    2     <N>     <N> <S> idle
    <N>     1     <N> <S> vish
    <N>     <N>     <N> R ps
```

## 6. Persistent files in `/data`, power off, boot again (3 min)

`/data` is the disk you made in part 0. What you write there survives a power-off:

```vish
vish$ echo remember me > /data/note
vish$ mkdir /data/docs
vish$ ls -F /data
docs/
note
vish$ poweroff
vish: asking init to poweroff
VIBIT: shell requested poweroff
VIBIT: poweroff
VIBIX: power off requested by PID 1
[exit 250]
```

The shell asks for the power-off by exiting with status 250; VIBIT sees that and asks the
kernel to switch the machine off. QEMU exits by itself. Run the same `qemu-system-x86_64` command from part 0 again; the
boot line now counts the used blocks and inodes:

```boot
VIBIX: /data: VBFS on ata0, 4096 blocks of 4096 bytes, 4090 free, 124 inodes free
vish -- VIBIX SHell
```

```vish
vish$ cat /data/note
remember me
vish$ ls /tmp
vish$ rm /data/note
vish$ rmdir /data/docs
vish$ poweroff
vish: asking init to poweroff
VIBIT: shell requested poweroff
VIBIT: poweroff
VIBIX: power off requested by PID 1
[exit 250]
```

`/tmp` was empty again; `/data` kept the note until you removed it. That is the end of
the tour.

## What is not there yet

Job control (`&`, `fg`, `bg`, Ctrl-Z), networking, more than one CPU and dynamic linking
are out of scope for this release. `ROADMAP.md` lists the known limits of every command
and the known bugs.

## Checking this document

```sh
python3 integration/build.py --pinned --out integration/out/rc
python3 integration/walkthrough.py --accel kvm --kernel integration/out/rc/vibix.elf
```

`walkthrough.py` boots the kernel twice on a fresh disk, as in parts 0–6. It refuses a copy
of this file that lacks any part of the tour, types every `vish$` line, compares the output
and the `[exit …]` statuses with this file, drives the editor with the listed keys and
compares the whole status line, checks each boot's lines against that boot, and checks
that VIBIT reaps the shell with status 250 at each `poweroff`. It also runs the
`qemu-system-x86_64` command of part 0 in a pseudo-terminal, and checks that it boots to
the prompt, that Ctrl-C reaches VIBIX (status 130) instead of stopping QEMU, and that
`poweroff` ends QEMU with status 0.
