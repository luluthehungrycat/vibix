#!/usr/bin/env python3
"""Finite QEMU acceptance test for the VIBIX -> VIBIT -> VISH -> GVIBU workflow.

Every check reads the guest's own serial output: shell output, VIBIT's
reaper log, the kernel's "VIBIX: PID <n> exited with code <c>" lifecycle line
(printed for exit() and signal deaths alike) and its "VIBIX: reaped PID <n>,
<k> pages free" line. The harness never prints a success marker into the guest
stream.

The run fails on any timeout, kernel panic or CPU exception, unexpected
serial EOF, unexpected QEMU exit, or missing completion. QEMU is always
terminated, and the full serial transcript is written to --log.

Usage:
  python3 integration/acceptance.py --accel kvm --kernel integration/out/vibix.elf \
      --log integration/out/serial-kvm.log
"""

import argparse
import os
import re
import selectors
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path

import vbfs  # integration/vbfs.py: formats the /data disk image, reads it back

HERE = Path(__file__).resolve().parent
PROMPT = "vish$ "
EXIT_LINE = re.compile(r"VIBIX: PID (\d+) exited with code (\d+)")
REAP_LINE = re.compile(r"VIBIX: reaped PID (\d+), (\d+) pages free, (\d+) heap bytes free, (\d+) serial bytes dropped")
# The kernel prints its lifecycle lines whenever a process exits or is reaped,
# which can fall between two writes of a still-running pipeline stage (wc
# writes each padding space separately). Cut them out of the byte stream
# before splitting lines, so program output stays intact around them.
KERNEL_LINE = re.compile(r"VIBIX: (?:PID \d+ exited with code \d+|reaped PID \d+, \d+ pages free, "
                         r"\d+ heap bytes free, \d+ serial bytes dropped|PID \d+ killed by signal [^\n]*)\n\r?")
# A CPU exception in ring 3 terminates only the faulting process.
KILL_LINE = re.compile(r"VIBIX: PID (\d+) killed by signal (\d+): [^\n]* \(#(\d+)\) at RIP 0x([0-9a-f]+), "
                       r"CR2 0x([0-9a-f]+), error 0x([0-9a-f]+)")


def output_lines(segment: str):
    """Program and shell output lines of `segment`, kernel lines removed."""
    text = KERNEL_LINE.sub("", segment)
    lines = [ANSI.sub("", l).replace("\r", "") for l in re.split(r"\r?\n", text)]
    return [l for l in lines if l]
FATAL = (
    "VIBIX: PANIC",
    "VIBIX: EXCEPTION",
    "VIBIT: respawn failed",
    "VIBIT: shutdown request failed",
    "did not take effect",
    "vish: lost track of child process",
    "vish: fork failed",
)
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
# Full-screen output also uses private modes such as ESC [ ? 25 l.
SCREEN_CONTROL = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
CYCLES = 100  # more launches than MAX_PROCS (64); also drives PIDs past 99
# Boot line of the VBFS mount at /data: blocks, free blocks, free inodes.
MOUNT_LINE = re.compile(r"VIBIX: /data: VBFS on ata0, (\d+) blocks of 4096 bytes, (\d+) free, (\d+) inodes free")
DISK_MIB = 16


class Failure(Exception):
    pass


class Guest:
    def __init__(self, qemu: str, accel: str, kernel: Path, scale: float, disk: Path = None):
        self.qemu, self.accel, self.kernel, self.scale = qemu, accel, kernel, scale
        self.disk = disk  # raw VBFS image attached as the primary IDE master
        self.output = bytearray()
        self.proc = None
        self.conn = None
        self.selector = selectors.DefaultSelector()
        self.eof = False
        self.expect_shutdown = False
        self.reaps = []  # (pid, free pages) from the kernel's reap lines
        self.heap = []   # kernel heap bytes free, from the same lines

    # ── process management ────────────────────────────────────────────────
    def start(self):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        command = [
            self.qemu, "-accel", self.accel, "-kernel", str(self.kernel),
            "-serial", f"tcp:127.0.0.1:{port},server=on,wait=on",
            "-display", "none", "-m", "512M", "-no-reboot",
            # No -no-shutdown: an ACPI power-off must make QEMU exit by itself.
        ]
        if self.disk is not None:
            command += ["-drive", f"file={self.disk},format=raw,if=ide,index=0,media=disk"]
        self.command = command
        self.proc = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        deadline = time.monotonic() + 10
        while self.conn is None:
            try:
                self.conn = socket.create_connection(("127.0.0.1", port), timeout=0.2)
            except OSError:
                if self.proc.poll() is not None:
                    raise Failure(f"QEMU exited before serial connect: {self.stderr()}")
                if time.monotonic() > deadline:
                    raise Failure("serial TCP connection was not established")
                time.sleep(0.05)
        self.conn.setblocking(False)
        self.selector.register(self.conn, selectors.EVENT_READ)

    def stderr(self) -> str:
        try:
            return self.proc.stderr.read().decode(errors="replace").strip() if self.proc else ""
        except Exception:
            return ""

    def stop(self):
        if self.conn is not None:
            try:
                self.conn.close()
            except OSError:
                pass
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()

    # ── serial I/O ────────────────────────────────────────────────────────
    @property
    def text(self) -> str:
        return self.output.decode("utf-8", errors="replace")

    @property
    def dropped(self) -> int:
        """Serial bytes the kernel gave up on, from the latest reap line."""
        counts = [int(m.group(4)) for m in REAP_LINE.finditer(self.text)]
        return counts[-1] if counts else 0

    def pump(self, timeout: float):
        if not self.eof:
            for key, _ in self.selector.select(timeout):
                try:
                    chunk = key.fileobj.recv(65536)
                except BlockingIOError:
                    continue
                if not chunk:
                    self.eof = True
                    self.selector.unregister(self.conn)
                    break
                self.output.extend(chunk)
        else:
            time.sleep(timeout)
        text = self.text
        for marker in FATAL:
            if marker in text:
                # Keep the rest of the report (registers, fault address) for
                # the serial log before giving up.
                end = time.monotonic() + 1.0
                while not self.eof and time.monotonic() < end:
                    for key, _ in self.selector.select(0.1):
                        try:
                            chunk = key.fileobj.recv(65536)
                        except BlockingIOError:
                            continue
                        if not chunk:
                            self.eof = True
                            self.selector.unregister(self.conn)
                            break
                        self.output.extend(chunk)
                raise Failure(f"guest reported fatal condition: {marker!r}")
        if not self.expect_shutdown:
            if self.eof:
                raise Failure("serial EOF before shutdown was requested")
            if self.proc.poll() is not None:
                raise Failure(f"QEMU exited unexpectedly with {self.proc.returncode}")

    def wait_for(self, what: str, predicate, timeout: float):
        deadline = time.monotonic() + timeout * self.scale
        while True:
            result = predicate(self.text)
            if result:
                return result
            if time.monotonic() > deadline:
                raise Failure(f"timeout waiting for {what}")
            self.pump(0.05)

    def settle(self, quiet: float, limit: float = 5.0):
        """Pump until no byte has arrived for `quiet` seconds."""
        deadline = time.monotonic() + limit * self.scale
        last_size, last_change = len(self.output), time.monotonic()
        while time.monotonic() - last_change < quiet:
            if time.monotonic() > deadline:
                raise Failure("serial output did not settle")
            self.pump(0.05)
            if len(self.output) != last_size:
                last_size, last_change = len(self.output), time.monotonic()

    def send(self, line: str):
        self.conn.sendall(line.encode() + b"\n")

    def run(self, command: str, timeout: float = 10.0):
        """Send one command line and return (output lines, exit records).

        Output lines are the shell/program lines between the echoed command
        and the next prompt, with kernel lifecycle lines removed and listed
        separately as (pid, code) tuples.
        """
        start = len(self.text)
        self.send(command)
        segment = self.wait_for(
            f"prompt after {command!r}",
            lambda t: t[start:t.index(PROMPT, start)] if PROMPT in t[start:] else None,
            timeout,
        )
        exits = [(int(m.group(1)), int(m.group(2))) for m in EXIT_LINE.finditer(segment)]
        self.reaps.extend((int(m.group(1)), int(m.group(2))) for m in REAP_LINE.finditer(segment))
        self.heap.extend(int(m.group(3)) for m in REAP_LINE.finditer(segment))
        body = output_lines(segment)
        # The canonical-mode TTY echoes the line exactly once; vish reads
        # cooked lines and must not echo it again.
        if not body or body[0] != command:
            raise Failure(f"terminal did not echo {command!r}; got {body[:1]!r}")
        body.pop(0)
        if body and body[0] == command:
            raise Failure(f"{command!r} was echoed twice")
        return body, exits


def expect(condition: bool, message: str):
    if not condition:
        raise Failure(message)


def check_external(guest: Guest, command: str, lines, code: int, seen_pids: set):
    return check_pipeline(guest, command, lines, [code], seen_pids)[0]


def check_pipeline(guest: Guest, command: str, lines, codes, seen_pids: set):
    """Run a command line whose stages are all external programs.

    Requires exact output and one kernel exit record per stage with the
    expected statuses. Stages run concurrently, so statuses are compared as a
    multiset; every PID must be new.
    """
    out, exits = guest.run(command)
    expect(out == lines, f"{command!r}: expected output {lines!r}, got {out!r}")
    expect(len(exits) == len(codes), f"{command!r}: expected {len(codes)} exit records, got {exits!r}")
    statuses = sorted(status for _, status in exits)
    expect(statuses == sorted(codes), f"{command!r}: expected exit codes {sorted(codes)}, kernel reported {statuses}")
    pids = [pid for pid, _ in exits]
    for pid in pids:
        expect(pid not in seen_pids, f"{command!r}: PID {pid} was reported twice")
        seen_pids.add(pid)
    return pids


def run_keys(guest: Guest, keys: bytes, exits_expected: int, timeout: float = 10.0):
    """Type raw key bytes at the prompt and return (output lines, exits).

    The shell's line editor redraws the prompt itself (history recall), so
    the end of the command is detected by the expected number of kernel exit
    records followed by a fresh prompt that stays the last output.
    """
    start = len(guest.text)
    guest.conn.sendall(keys)

    def finished(text):
        segment = text[start:]
        if len(EXIT_LINE.findall(segment)) >= exits_expected and segment.endswith(PROMPT):
            return segment
        return None

    guest.wait_for(f"prompt after keys {keys!r}", finished, timeout)
    guest.settle(0.3)
    segment = guest.text[start:]
    expect(segment.endswith(PROMPT), f"output continued after keys {keys!r}: {segment[-80:]!r}")
    exits = [(int(m.group(1)), int(m.group(2))) for m in EXIT_LINE.finditer(segment)]
    for m in REAP_LINE.finditer(segment):
        guest.reaps.append((int(m.group(1)), int(m.group(2))))
        guest.heap.append(int(m.group(3)))
    body = output_lines(segment)
    if body and body[-1] == PROMPT:
        body.pop()  # the fresh prompt that ended the command
    return body, exits


def interrupt_job(guest: Guest, command: str, stages: int, seen: set, running: float = 1.0,
                  ignored: bytes = b"", finished: int = 0):
    """Start a job that runs until interrupted, press Ctrl-C after `running`
    seconds, and require every stage to die of SIGINT (status 130) while the
    shell itself keeps running (VIBIT reaps nothing) and prompts again.
    `ignored` keys are typed first and must leave every stage running.
    `finished` leading stages end by themselves (status 0) before Ctrl-C;
    the `stages` others must still be in the job when it comes."""
    start = len(guest.text)
    guest.send(command)
    end = time.monotonic() + running
    while time.monotonic() < end:
        guest.pump(0.05)
    if ignored:
        guest.conn.sendall(ignored)
        end = time.monotonic() + running
        while time.monotonic() < end:
            guest.pump(0.05)
    early = [int(m.group(2)) for m in EXIT_LINE.finditer(guest.text[start:])]
    expect(early == [0] * finished,
           f"{command!r}: expected {finished} stage(s) to finish with 0 before Ctrl-C, got {early!r}")
    guest.conn.sendall(b"\x03")
    segment = guest.wait_for(
        f"every stage of {command!r} and a new prompt after Ctrl-C",
        lambda t: t[start:] if len(EXIT_LINE.findall(t[start:])) >= stages + finished
        and t[start:].endswith(PROMPT) else None, 10)
    # The whole prompt, trailing space included, must be in before the next
    # command is typed, or that space lands in the next command's echo.
    guest.settle(0.3)
    segment = guest.text[start:]
    expect(segment.endswith(PROMPT), f"{command!r}: output continued after the prompt: {segment[-80:]!r}")
    exits = [(int(m.group(1)), int(m.group(2))) for m in EXIT_LINE.finditer(segment)]
    expect([code for _, code in exits] == [0] * finished + [130] * stages,
           f"{command!r}: every stage must exit with 130 after Ctrl-C, got {exits!r}")
    expect("VIBIT: reaped child" not in segment, f"{command!r}: Ctrl-C of a job killed the shell")
    for pid, _ in exits:
        expect(pid not in seen, f"{command!r}: PID {pid} was reported twice")
        seen.add(pid)


def check_refused(guest: Guest, command: str, lines):
    """The shell reports an error and starts no process."""
    out, exits = guest.run(command)
    expect(out == lines, f"{command!r}: expected {lines!r}, got {out!r}")
    expect(exits == [], f"{command!r}: must not start a process, got {exits!r}")


def boot(guest: Guest):
    guest.wait_for("VIBIT banner", lambda t: "VIBIT v0.3.0: PID 1 init" in t, 30)
    guest.wait_for("first prompt", lambda t: PROMPT in t, 30)
    # PID 1 and the shell run concurrently, so VIBIT's own boot line may land
    # after the first prompt. Idle checking starts once both are visible.
    guest.wait_for("VIBIT reaper loop", lambda t: "VIBIT: reaper loop\n" in t, 10)
    # The serial driver ends kernel/VIBIT lines with "\n\r"; let the trailing
    # byte of that line arrive before the idle window starts.
    guest.settle(0.3)


def expect_mount(guest: Guest, free_blocks: int, free_inodes: int, total: int = DISK_MIB * 256):
    """The kernel's /data mount line must report these free counts."""
    m = MOUNT_LINE.search(guest.text)
    expect(m is not None, "no '/data: VBFS on ata0' mount line in the boot output")
    counts = tuple(int(g) for g in m.groups())
    expect(counts == (total, free_blocks, free_inodes),
           f"/data mount line: expected {total} blocks, {free_blocks} free, "
           f"{free_inodes} inodes free; got {m.group(0)!r}")


def poweroff(guest: Guest, log, seen: set):
    guest.expect_shutdown = True
    start = len(guest.text)
    guest.send("poweroff")
    guest.wait_for("shell poweroff request",
                   lambda t: "vish: asking init to poweroff" in t[start:], 10)
    guest.wait_for(
        "VIBIT reaping the shell with status 250",
        lambda t: re.search(r"VIBIT: reaped child (\d+) status 250", t[start:]), 10)
    guest.wait_for("VIBIT poweroff", lambda t: "VIBIT: shell requested poweroff" in t[start:], 10)
    guest.wait_for("kernel poweroff", lambda t: "VIBIX: power off requested by PID 1" in t[start:], 10)
    deadline = time.monotonic() + 15 * guest.scale
    while guest.proc.poll() is None:
        if time.monotonic() > deadline:
            raise Failure("QEMU did not exit after the guest powered off")
        guest.pump(0.05)
    expect(guest.proc.returncode == 0, f"QEMU exit status {guest.proc.returncode}")
    log(f"          QEMU exited by itself with status 0; external processes this boot {len(seen)}")


def scenario(guest: Guest, log):
    def step(name):
        log(f"[{time.monotonic() - t0:7.2f}s] {name}")

    t0 = time.monotonic()
    seen = set()
    step("boot: waiting for VIBIT banner and first prompt")
    boot(guest)

    step("idle: shell must stay quiet and alive for 3 s")
    before = len(guest.output)
    end = time.monotonic() + 3
    while time.monotonic() < end:
        guest.pump(0.1)
    expect(len(guest.output) == before, f"unexpected output while idle: {guest.text[before:]!r}")

    step("external true/false/echo with exact output and exit codes")
    check_external(guest, "true", [], 0, seen)
    check_external(guest, "false", [], 1, seen)
    check_external(guest, "echo hello", ["hello"], 0, seen)
    check_external(guest, "echo 'a  b' \"c d\"", ["a  b c d"], 0, seen)
    check_external(guest, "/bin/echo absolute path", ["absolute path"], 0, seen)

    step("environment via printenv and export")
    check_external(guest, "printenv PATH", ["/bin"], 0, seen)
    check_external(guest, "printenv HOME", ["/"], 0, seen)
    out, exits = guest.run("export GREETING='hello  world'")
    expect(out == [] and exits == [], f"export must be a builtin with no output: {out!r} {exits!r}")
    check_external(guest, "printenv GREETING", ["hello  world"], 0, seen)

    step("unknown command is rejected and the shell keeps working")
    check_external(guest, "nosuchcmd --flag", ["nosuchcmd: command not found"], 127, seen)
    check_external(guest, "echo still alive", ["still alive"], 0, seen)
    check_external(guest, "printenv NOT_SET_ANYWHERE", [], 1, seen)

    step("parameters, quoting and PATH lookup in the shell")
    check_external(guest, "echo $?", ["1"], 0, seen)
    check_external(guest, "nosuchcmd", ["nosuchcmd: command not found"], 127, seen)
    check_external(guest, "echo $? ${?}", ["127 127"], 0, seen)
    # Values are one word and never re-parsed: the double space survives
    # unquoted, and `|` inside a value is text, not a pipeline.
    check_external(guest, "echo $HOME ${GREETING}x \"$GREETING\" '$HOME' \\$HOME",
                   ["/ hello  worldx hello  world $HOME $HOME"], 0, seen)
    out, exits = guest.run("export BAR='a | b'")
    expect(out == [] and exits == [], f"export BAR: {out!r} {exits!r}")
    check_external(guest, "echo $BAR", ["a | b"], 0, seen)
    # Unset or empty expansions vanish unless quoted; a lone `$` is literal.
    check_external(guest, "echo $NOT_SET_ANYWHERE end $ 5$", ["end $ 5$"], 0, seen)
    check_external(guest, "echo a\\ \\ b \"\" c", ["a  b  c"], 0, seen)
    check_refused(guest, "echo ${bad", ["parse error: bad substitution"])
    check_external(guest, "echo $?", ["2"], 0, seen)
    check_refused(guest, "echo x > $NOT_SET_ANYWHERE", ["parse error: ambiguous redirect"])
    # PATH is read on every lookup: without /bin only absolute names run.
    out, exits = guest.run("export PATH=/nowhere")
    expect(out == [] and exits == [], f"export PATH: {out!r} {exits!r}")
    check_external(guest, "echo hi", ["echo: command not found"], 127, seen)
    check_external(guest, "/bin/printenv PATH", ["/nowhere"], 0, seen)
    out, exits = guest.run("export PATH=$PATH:/bin")
    expect(out == [] and exits == [], f"export PATH: {out!r} {exits!r}")
    check_external(guest, "printenv PATH", ["/nowhere:/bin"], 0, seen)
    out, exits = guest.run("export PATH=/bin")
    expect(out == [] and exits == [], f"export PATH: {out!r} {exits!r}")

    step("descriptor ownership: children see only 0, 1 and 2")
    check_external(guest, "fds", ["0 1 2"], 0, seen)
    check_pipeline(guest, "fds | cat", ["0 1 2"], [0, 0], seen)
    check_pipeline(guest, "echo x | fds | cat", ["0 1 2"], [0, 0, 0], seen)
    check_pipeline(guest, "fds < /etc/motd 2>&1 | cat | cat", ["0 1 2"], [0, 0, 0], seen)
    check_external(guest, "fds > /tmp/fds 2>> /tmp/fds", [], 0, seen)
    check_external(guest, "cat /tmp/fds", ["0 1 2"], 0, seen)
    check_external(guest, "rm /tmp/fds", [], 0, seen)

    step("pipelines between external programs")
    check_pipeline(guest, "echo hello world | wc", ["      1       2      12"], [0, 0], seen)
    check_pipeline(guest, "echo one two three | cat | wc -w", ["      3"], [0, 0, 0], seen)
    # 10000 bytes through two 4 KiB pipes: writers block on full pipes and
    # readers block on empty ones before the final count arrives.
    check_pipeline(guest, "yes | head -n 5000 | wc", ["   5000    5000   10000"], [0, 0, 141], seen)
    # head exits after three lines; the blocked writer is woken, gets EPIPE
    # and dies from SIGPIPE (status 141) instead of running forever.
    check_pipeline(guest, "yes | head -n 3", ["y", "y", "y"], [0, 141], seen)
    false_pids = check_pipeline(guest, "echo ignored | false", [], [0, 1], seen)
    expect(len(false_pids) == 2, "both stages of a pipeline are separate processes")

    step("redirections to devices and from read-only files")
    check_external(guest, "echo hidden > /dev/null", [], 0, seen)
    check_external(guest, "echo appended >> /dev/null", [], 0, seen)
    check_external(guest, "cat < /etc/motd",
                   ["Welcome to VIBIX.", "This file is read-only initramfs data."], 0, seen)
    check_external(guest, "wc -l < /etc/motd", ["      2"], 0, seen)
    check_pipeline(guest, "cat /etc/motd | head -n 1", ["Welcome to VIBIX."], [0, 0], seen)
    # Child error messages go to stderr: 2> discards them, 2>&1 sends them
    # down the pipe where wc counts them.
    check_external(guest, "nosuchcmd 2> /dev/null", [], 127, seen)
    check_pipeline(guest, "nosuchcmd 2>&1 | wc -l", ["      1"], [127, 0], seen)
    out, exits = guest.run("help > /dev/null")
    expect(out == [] and exits == [], f"builtin output must follow its redirect: {out!r} {exits!r}")
    check_external(guest, "echo builtin output restored", ["builtin output restored"], 0, seen)

    step("writable /tmp: create, append, truncate, read back, remove")
    # Free pages after a reap are exact (see the cycle check below), so the
    # pages a file holds are visible in the kernel's own reap lines.
    base = guest.reaps[-1][1]
    check_external(guest, "echo first > /tmp/notes", [], 0, seen)
    check_external(guest, "cat /tmp/notes", ["first"], 0, seen)
    check_external(guest, "echo second >> /tmp/notes", [], 0, seen)
    check_external(guest, "cat < /tmp/notes", ["first", "second"], 0, seen)
    check_external(guest, "wc -l /tmp/notes", ["      2 /tmp/notes"], 0, seen)
    check_external(guest, "echo replaced > /tmp/notes", [], 0, seen)
    check_external(guest, "cat /tmp/notes", ["replaced"], 0, seen)
    # 12000 bytes span three 4 KiB pages; head closes the pipe early, so yes
    # dies from SIGPIPE as in the pipeline step.
    check_pipeline(guest, "yes | head -n 6000 > /tmp/big", [], [0, 141], seen)
    check_external(guest, "wc -c < /tmp/big", ["  12000"], 0, seen)
    check_pipeline(guest, "cat /tmp/big | wc -l", ["   6000"], [0, 0], seen)
    holding = guest.reaps[-1][1]
    log(f"          free pages: {base} before, {holding} with /tmp/notes + /tmp/big")
    expect(base - holding == 4,
           f"two files of 1 and 3 pages should hold 4 pages, held {base - holding}")
    check_external(guest, "rm /tmp/notes /tmp/big", [], 0, seen)
    after_rm = guest.reaps[-1][1]
    expect(after_rm == base, f"rm must return every file page: {base} before, {after_rm} after")
    check_external(guest, "cat /tmp/notes",
                   ["cat: /tmp/notes: No such file or directory"], 1, seen)

    step("working directory: cd into /tmp, relative redirect, relative paths in children")
    out, exits = guest.run("cd /tmp")
    expect(out == [] and exits == [], f"cd must be a quiet builtin: {out!r} {exits!r}")
    check_external(guest, "printenv PWD", ["/tmp"], 0, seen)
    check_external(guest, "echo relative > rel", [], 0, seen)
    check_external(guest, "cat /tmp/rel", ["relative"], 0, seen)
    out, exits = guest.run("cd ..")
    expect(out == [] and exits == [], f"cd .. must be quiet: {out!r} {exits!r}")
    check_external(guest, "printenv PWD", ["/"], 0, seen)
    check_external(guest, "cat tmp/rel", ["relative"], 0, seen)
    check_external(guest, "rm tmp/rel", [], 0, seen)
    # Created now, read again after the shell has been replaced by a new one.
    check_external(guest, "echo kept across shells > /tmp/keep", [], 0, seen)

    step("line editing at the prompt: raw tty, history, backspace, cooked programs")
    # The shell edits the line in raw mode, so the kernel no longer echoes:
    # every run() above already requires exactly one echo of each line.
    check_external(guest, "echo history check", ["history check"], 0, seen)
    # Up arrow (ESC [ A) recalls the previous line; a canonical tty would have
    # turned the escape sequence into the literal text "[A".
    out, exits = run_keys(guest, b"\x1b[A\n", 1)
    expect(len(exits) == 1 and exits[0][1] == 0, f"recalled command must run once: {exits!r}")
    expect(out[-2:] == ["vish$ echo history check", "history check"],
           f"Up must redraw and run the previous line: {out!r}")
    seen.update(pid for pid, _ in exits)
    # Up then Down returns to an empty line: nothing runs.
    out, exits = run_keys(guest, b"\x1b[A\x1b[B\n", 0)
    expect(exits == [], f"an empty recalled line must not run anything: {exits!r}")
    # Backspace (DEL) is handled by the shell's editor.
    out, exits = run_keys(guest, b"echo abX\x7fc\n", 1)
    expect(out[-1:] == ["abc"] and len(exits) == 1, f"backspace must edit the line: {out!r} {exits!r}")
    seen.update(pid for pid, _ in exits)
    # Programs get a cooked tty back: head reads a line typed after it
    # started, which the kernel echoes once before head prints it.
    start = len(guest.text)
    guest.send("head -n 1")
    guest.wait_for("head blocked on the tty",
                   lambda t: re.search(r"head -n 1\r?\n", t[start:]), 10)
    guest.settle(0.5)
    out, exits = run_keys(guest, b"typed line\n", 1)
    expect(out.count("typed line") == 2 and len(exits) == 1 and exits[0][1] == 0,
           f"cooked tty must echo the line once and head must print it: {out!r} {exits!r}")
    seen.update(pid for pid, _ in exits)

    step("directories: ls, mkdir, rmdir")
    check_external(guest, "ls /bin", ["cat", "cp", "echo", "edit", "env", "false", "fault", "fds", "grep", "head", "holdopen",
                                      "ls", "mkdir", "mv", "pgjoin", "printenv", "ps", "pwd", "rm", "rmdir", "sigign",
                                      "tail", "true", "vish", "wc", "yes"], 0, seen)
    check_external(guest, "ls -F /", ["bin/", "data/", "dev/", "etc/", "sbin/", "tmp/"], 0, seen)
    check_external(guest, "ls /dev", ["null", "ttyS0", "zero"], 0, seen)
    check_external(guest, "ls /etc/motd", ["/etc/motd"], 0, seen)
    check_external(guest, "ls /tmp", ["keep"], 0, seen)
    base = guest.reaps[-1][1]
    check_external(guest, "mkdir /tmp/d", [], 0, seen)
    check_external(guest, "echo x > /tmp/d/f", [], 0, seen)
    check_external(guest, "echo y > /tmp/d/g", [], 0, seen)
    check_external(guest, "ls /tmp/d", ["f", "g"], 0, seen)
    check_external(guest, "ls -F /tmp", ["d/", "keep"], 0, seen)
    out, exits = guest.run("cd /tmp/d")
    expect(out == [] and exits == [], f"cd into a tmpfs directory: {out!r} {exits!r}")
    check_external(guest, "ls", ["f", "g"], 0, seen)
    check_external(guest, "cat f", ["x"], 0, seen)
    check_external(guest, "ls -a ..", [".", "..", "d", "keep"], 0, seen)
    out, exits = guest.run("cd /")
    expect(out == [] and exits == [], f"cd /: {out!r} {exits!r}")
    check_external(guest, "rmdir /tmp/d", ["rmdir: /tmp/d: Directory not empty"], 1, seen)
    check_external(guest, "rm /tmp/d", ["rm: /tmp/d: Is a directory"], 1, seen)
    step("rename in tmpfs: files, directories, replacement, errors")
    check_external(guest, "mv /tmp/d/f /tmp/d/h", [], 0, seen)
    check_external(guest, "ls /tmp/d", ["g", "h"], 0, seen)
    check_external(guest, "mv -v /tmp/d/h /tmp/h", ["renamed '/tmp/d/h' -> '/tmp/h'"], 0, seen)
    check_external(guest, "mv /tmp/h /tmp/d/g", [], 0, seen)
    check_external(guest, "cat /tmp/d/g", ["x"], 0, seen)
    check_external(guest, "ls -F /tmp", ["d/", "keep"], 0, seen)
    check_external(guest, "mv -n /tmp/d/g /tmp/keep", [], 0, seen)
    check_external(guest, "ls /tmp/d", ["g"], 0, seen)
    check_external(guest, "mv /tmp/d /tmp/d/sub", ["mv: cannot move '/tmp/d' to '/tmp/d/sub': Invalid argument"], 1, seen)
    check_external(guest, "mv /tmp/d /tmp/e", [], 0, seen)
    check_external(guest, "cat /tmp/e/g", ["x"], 0, seen)
    check_external(guest, "mv /tmp/e /tmp/keep", ["mv: cannot move '/tmp/e' to '/tmp/keep': Not a directory"], 1, seen)
    check_external(guest, "mv /tmp/keep /tmp/e", ["mv: cannot move '/tmp/keep' to '/tmp/e': Is a directory"], 1, seen)
    check_external(guest, "mv /tmp/e/g /data/g", ["mv: cannot move '/tmp/e/g' to '/data/g': Invalid cross-device link"], 1, seen)
    check_external(guest, "mv /tmp/nope /tmp/x", ["mv: cannot move '/tmp/nope' to '/tmp/x': No such file or directory"], 1, seen)
    check_external(guest, "mv /etc/motd /tmp/motd", ["mv: cannot move '/etc/motd' to '/tmp/motd': Read-only file system"], 1, seen)
    check_external(guest, "mv /tmp /tmp/x", ["mv: cannot move '/tmp' to '/tmp/x': Device or resource busy"], 1, seen)
    check_external(guest, "mv /tmp/e /tmp/d /tmp/f", ["mv: extra operand '/tmp/f'"], 1, seen)
    check_external(guest, "mv /tmp/e", ["mv: missing operand"], 1, seen)
    check_external(guest, "mv /tmp/e /tmp/d", [], 0, seen)
    check_external(guest, "rm /tmp/d/g", [], 0, seen)
    check_external(guest, "rmdir /tmp/d", [], 0, seen)
    check_external(guest, "ls /tmp", ["keep"], 0, seen)
    after = guest.reaps[-1][1]
    expect(after == base, f"directory round trip must return every page: {base} before, {after} after")
    check_external(guest, "mkdir /etc/x", ["mkdir: /etc/x: Read-only file system"], 1, seen)
    check_external(guest, "mkdir /tmp/keep", ["mkdir: /tmp/keep: File exists"], 1, seen)
    check_external(guest, "rmdir /tmp", ["rmdir: /tmp: Device or resource busy"], 1, seen)
    check_external(guest, "rmdir /tmp/keep", ["rmdir: /tmp/keep: Not a directory"], 1, seen)
    check_external(guest, "ls /nope", ["ls: /nope: No such file or directory"], 2, seen)

    step("native commands: pwd, env, cp, grep, tail")
    check_external(guest, "pwd", ["/"], 0, seen)
    out, exits = guest.run("cd /tmp")
    expect(out == [] and exits == [], f"cd /tmp: {out!r} {exits!r}")
    check_external(guest, "pwd -P", ["/tmp"], 0, seen)
    check_external(guest, "pwd extra", ["pwd: too many arguments"], 1, seen)
    check_pipeline(guest, "env | grep ^PATH=", ["PATH=/bin"], [0, 0], seen)
    check_pipeline(guest, "env PATH=/x NEW=1 | grep ^PATH=/x$", ["PATH=/x"], [0, 0], seen)
    check_pipeline(guest, "env PATH=/x NEW=1 | tail -n 1", ["NEW=1"], [0, 0], seen)
    check_external(guest, "env -i A=1 B=2 A=3", ["A=3", "B=2"], 0, seen)
    check_external(guest, "env -i", [], 0, seen)
    check_external(guest, "env ls", ["env: 'ls': running a command is not supported"], 125, seen)
    # cp: files, into a directory, relative names, errors; the source is kept.
    check_external(guest, "cp /etc/motd motd", [], 0, seen)
    check_external(guest, "cat /tmp/motd", ["Welcome to VIBIX.", "This file is read-only initramfs data."], 0, seen)
    check_external(guest, "mkdir d", [], 0, seen)
    check_external(guest, "cp motd keep d/", [], 0, seen)
    check_external(guest, "ls /tmp/d", ["keep", "motd"], 0, seen)
    check_external(guest, "cat d/keep keep", ["kept across shells", "kept across shells"], 0, seen)
    check_external(guest, "echo changed > d/keep", [], 0, seen)
    check_external(guest, "cp d/keep keep", [], 0, seen)
    check_external(guest, "cat keep", ["changed"], 0, seen)
    check_external(guest, "cp keep /tmp/keep", ["cp: 'keep' and '/tmp/keep' are the same file"], 1, seen)
    check_external(guest, "cat keep", ["changed"], 0, seen)
    check_external(guest, "cp d e", ["cp: -r not specified; omitting directory 'd'"], 1, seen)
    check_external(guest, "cp nope e", ["cp: cannot stat 'nope': No such file or directory"], 1, seen)
    check_external(guest, "cp keep /etc/keep", ["cp: cannot create '/etc/keep': Read-only file system"], 1, seen)
    check_external(guest, "cp keep motd e", ["cp: target 'e' is not a directory"], 1, seen)
    check_external(guest, "cp keep", ["cp: missing destination file operand after 'keep'"], 1, seen)
    check_external(guest, "cp /dev/zero z", ["cp: '/dev/zero' is not a regular file"], 1, seen)
    # Review round 1: no device destinations; into a directory, never write a
    # source that is still to be copied, nor a name created by this command.
    check_external(guest, "cp keep /dev/null", ["cp: cannot overwrite non-regular file '/dev/null'"], 1, seen)
    check_external(guest, "mkdir a", [], 0, seen)
    check_external(guest, "echo other > a/keep", [], 0, seen)
    check_external(guest, "cp a/keep d/keep d",
                   ["cp: will not overwrite 'd/keep': it is also a later source operand",
                    "cp: 'd/keep' and 'd/keep' are the same file"], 1, seen)
    check_external(guest, "cat d/keep", ["changed"], 0, seen)
    check_external(guest, "cp a/keep keep d", ["cp: will not overwrite just-created 'd/keep'"], 1, seen)
    check_external(guest, "cat d/keep", ["other"], 0, seen)
    # Review round 2: a source that fails before its destination is opened
    # does not block a later source with the same name (existing or new).
    check_external(guest, "cp nope/keep keep d", ["cp: cannot stat 'nope/keep': No such file or directory"], 1, seen)
    check_external(guest, "cat d/keep", ["changed"], 0, seen)
    check_external(guest, "echo fresh > a/fresh", [], 0, seen)
    check_external(guest, "cp nope/fresh a/fresh d", ["cp: cannot stat 'nope/fresh': No such file or directory"], 1, seen)
    check_external(guest, "cat d/fresh", ["fresh"], 0, seen)
    check_external(guest, "rm a/fresh d/fresh", [], 0, seen)
    check_external(guest, "rm a/keep", [], 0, seen)
    check_external(guest, "rmdir a", [], 0, seen)
    # 60000 bytes: many 4 KiB chunks.
    check_pipeline(guest, "yes | head -n 30000 > big", [], [141, 0], seen)
    check_external(guest, "cp big d/big", [], 0, seen)
    check_external(guest, "wc -c d/big", ["  60000 d/big"], 0, seen)
    # grep: basic patterns, flags, several files, status 1 and 2.
    check_external(guest, "grep VIBIX /etc/motd", ["Welcome to VIBIX."], 0, seen)
    check_external(guest, "grep -n 'read-only' /etc/motd", ["2:This file is read-only initramfs data."], 0, seen)
    check_external(guest, "grep -c -v VIBIX /etc/motd", ["1"], 0, seen)
    check_external(guest, "grep -i 'WEL.*x' /etc/motd d/motd keep",
                   ["/etc/motd:Welcome to VIBIX.", "d/motd:Welcome to VIBIX."], 0, seen)
    check_external(guest, "grep '^ch.*d$' keep", ["changed"], 0, seen)
    check_external(guest, "grep nothing /etc/motd", [], 1, seen)
    check_external(guest, "grep x nope", ["grep: nope: No such file or directory"], 2, seen)
    check_pipeline(guest, "yes | head -n 3 | grep -c y", ["3"], [141, 0, 0], seen)
    # tail: files, pipes, several files, and more input than its 256 KiB window.
    check_external(guest, "tail -n 1 /etc/motd", ["This file is read-only initramfs data."], 0, seen)
    check_external(guest, "tail -n 0 /etc/motd", [], 0, seen)
    check_external(guest, "tail -n 1 /etc/motd keep",
                   ["==> /etc/motd <==", "This file is read-only initramfs data.", "==> keep <==", "changed"], 0, seen)
    check_pipeline(guest, "cat big | tail -n 2", ["y", "y"], [0, 0], seen)
    check_pipeline(guest, "yes | head -n 150000 | wc -c", [" 300000"], [141, 0, 0], seen)
    check_pipeline(guest, "yes | head -n 150000 | tail -n 3", ["y", "y", "y"], [141, 0, 0], seen)
    # 262146 bytes: the 256 KiB window drops exactly the first line, so it holds the last
    # 131072 lines whole (review finding: this used to be reported as too long).
    check_pipeline(guest, "yes | head -n 131073 | tail -n 131072 | wc -l", [" 131072"], [141, 0, 0, 0], seen)
    # One line more than the window holds whole: an error, not a short answer.
    check_pipeline(guest, "yes | head -n 131073 | tail -n 131073 | wc -l",
                   ["tail: stdin: last lines exceed 256 KiB", "      0"], [141, 0, 1, 0], seen)
    # A pattern that makes a backtracking matcher explore ~2^30 paths.
    stars = "a*" * 30
    check_pipeline(guest, f"echo {'a' * 64} | grep '^{stars}b$'", [], [0, 1], seen)
    check_pipeline(guest, f"echo {'a' * 64}b | grep -c '^{stars}b$'", ["1"], [0, 0], seen)
    check_external(guest, "tail -n x keep", ["tail: invalid number of lines"], 1, seen)
    check_external(guest, "rm big d/big d/keep d/motd motd", [], 0, seen)
    check_external(guest, "rmdir d", [], 0, seen)
    out, exits = guest.run("cd /")
    expect(out == [] and exits == [], f"cd /: {out!r} {exits!r}")
    check_external(guest, "ls /tmp", ["keep"], 0, seen)
    check_external(guest, "echo kept across shells > /tmp/keep", [], 0, seen)

    step("ps: the process table as the kernel reports it")
    def ps_rows(command, codes):
        out, exits = guest.run(command)
        expect(sorted(code for _, code in exits) == sorted(codes),
               f"{command!r}: expected exit codes {codes}, got {exits!r}")
        for pid, _ in exits:
            expect(pid not in seen, f"{command!r}: PID {pid} was reported twice")
            seen.add(pid)
        expect(out and out[0] == "  PID  PPID  PGID S COMMAND", f"{command!r}: header missing: {out!r}")
        rows = []
        for line in out[1:]:
            fields = line.split()
            expect(len(fields) == 5, f"{command!r}: malformed row {line!r}")
            rows.append((int(fields[0]), int(fields[1]), int(fields[2]), fields[3], fields[4]))
        expect([r[0] for r in rows] == sorted(r[0] for r in rows), f"{command!r}: rows not sorted by PID: {out!r}")
        return rows, [pid for pid, _ in exits]
    rows, (ps_pid,) = ps_rows("ps", [0])
    by_name = {}
    for row in rows:
        by_name.setdefault(row[4], []).append(row)
    expect(sorted(by_name) == ["idle", "init", "ps", "vish"] and all(len(v) == 1 for v in by_name.values()),
           f"ps must list exactly init, idle, vish and itself: {rows!r}")
    init, idle, vish, ps = (by_name[n][0] for n in ("init", "idle", "vish", "ps"))
    expect(init[:3] == (1, 0, 1) and idle[0] == 2, f"init and idle rows: {init!r} {idle!r}")
    # The shell may not have reached waitpid yet when ps takes its snapshot.
    expect(vish[1] == 1 and vish[3] in ("R", "S"), f"the shell is VIBIT's child: {vish!r}")
    expect(ps == (ps_pid, vish[0], ps_pid, "R", "ps"),
           f"ps runs as the shell's child in its own group: {ps!r} (pid {ps_pid}, shell {vish[0]})")
    # `yes | ps`, not `ps | cat`: when ps (the last stage) runs, the shell
    # has already forked `yes` and put it in the job's group, and ps joined
    # that group itself before exec. `yes` cannot exit before ps does (it
    # blocks on the full pipe, then dies of SIGPIPE), so the snapshot always
    # holds both stages. Review round 1: `ps | cat` could be snapshotted
    # before `cat` existed or before it was grouped.
    rows, pids = ps_rows("yes | ps", [141, 0])
    first, second = sorted(pids)
    stages = {r[0]: r for r in rows if r[0] in (first, second)}
    expect(len(stages) == 2 and len(rows) == 5, f"both stages are listed under their exit PIDs: {rows!r} {pids}")
    # `yes` may not have reached exec yet: a forked child keeps its parent's
    # name until it execs.
    expect(stages[second][4] == "ps" and stages[second][3] == "R" and stages[first][4] in ("yes", "vish"),
           f"stage names: {rows!r}")
    expect(all(r[1] == vish[0] and r[2] == first for r in stages.values()),
           f"both stages are the shell's children in the first stage's group: {rows!r}")
    # exec names the process after the file, trailing slashes or not.
    rows, (slash_pid,) = ps_rows("/bin/ps/", [0])
    expect([r[4] for r in rows if r[0] == slash_pid] == ["ps"], f"/bin/ps/ is listed as ps: {rows!r}")
    check_external(guest, "ps x", ["ps: no options or operands are supported: x"], 1, seen)

    step("full-screen editor: raw keys, save, quit with unsaved changes, errors")
    # The first exec of /bin/edit caches its initramfs vnode in the kernel
    # heap for good; take the baseline after it, so the comparison at the
    # end catches anything an editor session itself fails to return.
    check_external(guest, "edit", ["usage: edit FILE"], 2, seen)
    base_pages, base_heap = guest.reaps[-1][1], guest.heap[-1]

    def edit_session(path, ready, steps, quit_keys=b"\x11"):
        """Start `edit path` and wait for its first screen to show `ready`.
        Each step types keys and waits for the redrawn screen to show the
        given text; `quit_keys` must end the editor. Returns the exits."""
        start = len(guest.text)
        guest.send(f"edit {path}")
        guest.wait_for(f"editor screen for {path}",
                       lambda t: ready in SCREEN_CONTROL.sub("", t[start:]), 10)
        for keys, shown in steps:
            mark = len(guest.text)
            guest.conn.sendall(keys)
            guest.wait_for(f"editor showing {shown!r} after {keys!r}",
                           lambda t: shown in SCREEN_CONTROL.sub("", t[mark:]), 10)
        _, exits = run_keys(guest, quit_keys, 1)
        raw = guest.text[start:]
        expect("\x1b[?1049h" in raw and "\x1b[?1049l" in raw,
               f"edit must enter and leave the alternate screen: {raw[-200:]!r}")
        expect(len(exits) == 1 and exits[0][1] == 0, f"edit {path}: expected exit 0, got {exits!r}")
        # The status line sits on the last row of the 80x25 terminal the
        # kernel reports through ioctl(TIOCGWINSZ); without it edit assumes 24.
        expect("\x1b[25;1H\x1b[7m" in raw, f"status line must be on row 25: {raw[-300:]!r}")
        seen.update(pid for pid, _ in exits)
        return exits

    # A new file: type two lines (Enter is CR from a terminal), save, quit.
    # Saving adds the missing final newline: 11 typed bytes, 12 written.
    edit_session("/tmp/notes", "/tmp/notes | line 1, col 1 | New file", [
        (b"hello\rworld", "/tmp/notes [modified] | line 2, col 6"),
        (b"\x13", "/tmp/notes | line 2, col 6 | Wrote 12 bytes"),
    ])
    check_external(guest, "cat /tmp/notes", ["hello", "world"], 0, seen)
    # Cursor keys on an existing file: Down, End, type; Up, Home, Delete, type.
    edit_session("/tmp/notes", "/tmp/notes | line 1, col 1", [
        (b"\x1b[B\x1b[F!", "/tmp/notes [modified] | line 2, col 7"),
        (b"\x1b[A\x1b[H\x1b[3~H", "/tmp/notes [modified] | line 1, col 2"),
        (b"\x13", "Wrote 13 bytes"),
    ])
    check_external(guest, "cat /tmp/notes", ["Hello", "world!"], 0, seen)
    # Ctrl-Q with unsaved changes warns first; the second Ctrl-Q discards.
    edit_session("/tmp/notes", "/tmp/notes | line 1, col 1", [
        (b"x", "/tmp/notes [modified] | line 1, col 2"),
        (b"\x11", "Unsaved: Ctrl-Q again to discard"),
    ])
    check_external(guest, "cat /tmp/notes", ["Hello", "world!"], 0, seen)
    # Saving a read-only file reports the kernel's error on the status line.
    edit_session("/etc/motd", "/etc/motd | line 1, col 1", [
        (b"\x13", "Save failed: Read-only file system"),
    ])
    check_external(guest, "edit /tmp", ["edit: /tmp: Is a directory"], 1, seen)
    check_external(guest, "edit /tmp/notes < /etc/motd",
                   ["edit: standard input is not a terminal"], 1, seen)
    check_external(guest, "rm /tmp/notes", [], 0, seen)
    # Text buffer, screen buffer and stack come from brk: all returned at exit.
    expect(guest.reaps[-1][1] == base_pages and guest.heap[-1] == base_heap,
           f"editor sessions must return every page and heap byte: "
           f"{base_pages}/{base_heap} before, {guest.reaps[-1][1]}/{guest.heap[-1]} after")

    step("user faults: the faulting process dies with a signal status, the system keeps running")
    # The first exec caches /bin/fault's initramfs vnode; baseline after it.
    check_external(guest, "/bin/fault", ["usage: fault null|kernel|priv|ud|div"], 2, seen)
    base_pages, base_heap = guest.reaps[-1][1], guest.heap[-1]
    # mode -> (signal, exception vector, status); CR2 only for page faults.
    faults = {
        "null": (11, 14, 139, 0x0),
        "kernel": (11, 14, 139, 0x100000),
        "priv": (11, 13, 139, None),
        "ud": (4, 6, 132, None),
        "div": (8, 0, 136, None),
    }
    for mode, (sig, vector, status, cr2) in faults.items():
        start = len(guest.text)
        pid = check_external(guest, f"/bin/fault {mode}", [], status, seen)
        kills = KILL_LINE.findall(guest.text[start:])
        expect(len(kills) == 1, f"fault {mode}: expected one kill line, got {kills!r}")
        kpid, ksig, kvec, rip, kcr2, err = kills[0]
        expect((int(kpid), int(ksig), int(kvec)) == (pid, sig, vector),
               f"fault {mode}: expected PID {pid} signal {sig} vector {vector}, got {kills[0]!r}")
        expect(0x2000000 <= int(rip, 16) < 0x2001000, f"fault {mode}: RIP 0x{rip} outside the probe image")
        if cr2 is not None:
            expect(int(kcr2, 16) == cr2, f"fault {mode}: expected CR2 0x{cr2:x}, got 0x{kcr2}")
            # Error code bit 2: the access came from user mode.
            expect(int(err, 16) & 0x4, f"fault {mode}: page fault error 0x{err} lacks the user bit")
        if mode == "kernel":
            # Kernel memory is mapped in every address space (bit 0, a
            # protection violation) but not user-accessible.
            expect(int(err, 16) & 0x1, f"fault kernel: error 0x{err}: kernel page not present")
    # A faulting pipeline stage closes its descriptors like exit() does.
    check_pipeline(guest, "/bin/fault null | cat", [], [139, 0], seen)
    check_pipeline(guest, "echo still here | cat", ["still here"], [0, 0], seen)
    expect(guest.reaps[-1][1] == base_pages and guest.heap[-1] == base_heap,
           f"killed processes must return every page and heap byte: "
           f"{base_pages}/{base_heap} before, {guest.reaps[-1][1]}/{guest.heap[-1]} after")

    step("redirection and syntax errors are reported before anything runs")
    check_refused(guest, "echo data > /etc/x", ["vish: /etc/x: Read-only file system"])
    check_refused(guest, "echo data > /tmp", ["vish: /tmp: Is a directory"])
    check_external(guest, "rm /etc/motd", ["rm: /etc/motd: Read-only file system"], 1, seen)
    check_external(guest, "rm /tmp", ["rm: /tmp: Is a directory"], 1, seen)
    # Programs run only from initramfs: exec of a tmpfs file is refused
    # (EACCES) instead of loading the kernel's tmpfs node as an image.
    check_external(guest, "echo not a program > /tmp/prog", [], 0, seen)
    check_external(guest, "/tmp/prog", ["/tmp/prog: cannot execute"], 126, seen)
    check_external(guest, "rm /tmp/prog", [], 0, seen)
    out, exits = guest.run("cd /etc/motd")
    expect(out == ["cd: /etc/motd: Not a directory"] and exits == [],
           f"cd into a file must fail in the shell: {out!r} {exits!r}")
    check_refused(guest, "cat < /etc/nope", ["vish: /etc/nope: No such file or directory"])
    check_refused(guest, "echo data > /bin/echo", ["vish: /bin/echo: Read-only file system"])
    check_refused(guest, "echo a |", ["parse error: syntax error: missing command after `|`"])
    check_refused(guest, "export A=1 | cat",
                  ["vish: export: shell builtins cannot be part of a pipeline yet; nothing was run"])

    data_scenario(guest, step, seen)

    step(f"{CYCLES} launch/wait cycles")
    for i in range(CYCLES):
        kind = i % 3
        if kind == 0:
            check_external(guest, "true", [], 0, seen)
        elif kind == 1:
            check_external(guest, "false", [], 1, seen)
        else:
            check_external(guest, f"echo cycle {i}", [f"cycle {i}"], 0, seen)
    expect(max(seen) > 99, f"expected PIDs above 99 after the cycles, max was {max(seen)}")
    log(f"          external processes observed: {len(seen)}, highest PID {max(seen)}")
    # Every cycle forks the shell, execs a program (replacing the forked
    # image) and reaps it. Once warm, the free-page count after each reap must
    # not drift: a leaked exec image would cost dozens of pages per cycle.
    cycle_free = [free for _, free in guest.reaps[-CYCLES:]]
    warm = cycle_free[10:]
    log(f"          free pages after reaps: first {cycle_free[0]}, min {min(warm)}, "
        f"max {max(warm)}, last {warm[-1]}")
    expect(max(warm) - min(warm) <= 2,
           f"free pages drift across identical cycles (leak?): {min(warm)}..{max(warm)}")
    # The kernel heap holds vnodes, pipes and tables. Identical cycles must
    # leave it exactly where it was, or long sessions exhaust its 1 MiB.
    cycle_heap = guest.heap[-CYCLES:]
    warm_heap = cycle_heap[10:]
    log(f"          heap bytes free after reaps: first {cycle_heap[0]}, min {min(warm_heap)}, "
        f"max {max(warm_heap)}, last {warm_heap[-1]}")
    expect(max(warm_heap) == min(warm_heap),
           f"kernel heap drifts across identical cycles (leak?): {min(warm_heap)}..{max(warm_heap)}")

    # Output checks are only meaningful if the kernel sent every byte.
    expect(guest.dropped == 0, f"kernel serial output dropped {guest.dropped} bytes")

    step("shell exit and VIBIT respawn")
    start = len(guest.text)
    guest.send("exit")
    reaped = guest.wait_for(
        "VIBIT reaping the shell",
        lambda t: re.search(r"VIBIT: reaped child (\d+) status (\d+)", t[start:]), 10)
    expect(reaped.group(2) == "0", f"shell exit status should be 0, got {reaped.group(2)}")
    shell_pid = int(reaped.group(1))
    expect(shell_pid not in seen, "VIBIT reaped a PID that belonged to an external command")
    guest.wait_for("respawn message", lambda t: "VIBIT: respawning shell..." in t[start:], 10)
    guest.wait_for("prompt from the new shell", lambda t: PROMPT in t[start:], 15)
    check_external(guest, "printenv PATH", ["/bin"], 0, seen)
    check_external(guest, "echo after respawn", ["after respawn"], 0, seen)
    # /tmp is kernel state: a file outlives the shell that wrote it.
    check_external(guest, "cat /tmp/keep", ["kept across shells"], 0, seen)
    check_external(guest, "rm /tmp/keep", [], 0, seen)

    step("Ctrl-D at the prompt: end of file, shell exits 0, VIBIT respawns")
    start = len(guest.text)
    guest.conn.sendall(b"\x04")
    reaped = guest.wait_for(
        "VIBIT reaping the shell after end of file",
        lambda t: re.search(r"VIBIT: reaped child (\d+) status (\d+)", t[start:]), 10)
    expect(reaped.group(2) == "0", f"shell status after Ctrl-D should be 0, got {reaped.group(2)}")
    expect(int(reaped.group(1)) != shell_pid, "Ctrl-D reaped the already-exited shell PID")
    shell_pid = int(reaped.group(1))
    after_reap = start + reaped.end()
    guest.wait_for("prompt after Ctrl-D respawn", lambda t: PROMPT in t[after_reap:], 15)
    check_external(guest, "echo after eof", ["after eof"], 0, seen)

    step("Ctrl-C at the prompt: SIGINT, VIBIT respawn, no stale input")
    start = len(guest.text)
    guest.conn.sendall(b"\x03")
    reaped = guest.wait_for(
        "VIBIT reaping the interrupted shell",
        lambda t: re.search(r"VIBIT: reaped child (\d+) status (\d+)", t[start:]), 10)
    expect(reaped.group(2) == "130", f"interrupted shell status should be 130, got {reaped.group(2)}")
    expect(int(reaped.group(1)) != shell_pid, "Ctrl-C reaped the already-exited shell PID")
    shell_pid = int(reaped.group(1))
    after_reap = start + reaped.end()
    guest.wait_for("prompt after Ctrl-C respawn", lambda t: PROMPT in t[after_reap:], 15)
    # A newline left over from Ctrl-C would reach the new shell as an empty
    # line and make it print a second prompt. Stay idle and require the new
    # shell to print nothing after its first prompt.
    end = time.monotonic() + 1.5
    while time.monotonic() < end:
        guest.pump(0.1)
    first_prompt_end = guest.text.index(PROMPT, after_reap) + len(PROMPT)
    stray = guest.text[first_prompt_end:]
    expect(stray == "", f"respawned shell consumed input nobody typed: {stray!r}")
    check_external(guest, "echo after interrupt", ["after interrupt"], 0, seen)

    step("Ctrl-C interrupts every stage of the foreground job; the shell survives")
    # A stage that ends before the next one is forked is an unreaped zombie
    # in the job's group; later stages must still join it. The probe makes
    # that order deterministic: it forks a leader, waits on
    # a pipe until the leader has exited (unreaped), then forks again and
    # joins the leader's group (it forks 3 children of its own; the third
    # moves itself into its siblings' group, as a stage does before the
    # shell gets to it).
    out, exits = guest.run("pgjoin")
    expect(out == ["pgjoin: leader ok join ok group same self ok"],
           f"a stage must join a group whose leader exited but is not reaped yet: {out!r}")
    expect(sorted(code for _, code in exits) == [0, 0, 0, 0], f"pgjoin: exit records {exits!r}")
    # VISH ignores SIGINT from fork until the job owns the terminal; a SIGINT
    # raised meanwhile must be dropped, not kept for after the default is back.
    check_external(guest, "sigign", ["sigign: survived"], 0, seen)
    # A shell reading a pipe has no terminal of its own: it and its children
    # stay in the outer job's group, so Ctrl-C reaches the inner `yes` and the
    # inner shell (before: they left the group and the job ran on).
    interrupt_job(guest, "echo 'yes > /dev/null' | vish", 2, seen, finished=1)
    # A terminal shell that is a later stage of the foreground job stays in
    # it (review round 2: it made a group of its own, so Ctrl-C killed only
    # it, `yes` ran on behind a dead foreground group and the outer shell
    # never prompted again). Ctrl-C at the nested prompt ends both stages.
    interrupt_job(guest, "yes > /dev/null | vish < /dev/ttyS0", 2, seen)
    # A terminal shell that leads the pipeline makes groups for its own jobs
    # (documented limit). Once it exits, its group, still holding `yes`, is
    # the foreground again, so Ctrl-C ends the rest of the pipeline.
    interrupt_job(guest, "vish > /dev/ttyS0 | yes > /dev/null", 1, seen, ignored=b"exit\r", finished=1)
    check_external(guest, "echo before jobs", ["before jobs"], 0, seen)
    base_heap = guest.heap[-1]
    interrupt_job(guest, "yes | head -n 999999999 > /dev/null", 2, seen)   # no stage reads the tty
    interrupt_job(guest, "cat | wc -l", 2, seen)                            # only the first one does
    interrupt_job(guest, "yes | cat | wc -c", 3, seen)
    # Job control is deferred (ROADMAP): Ctrl-Z stops nothing and the job
    # keeps its terminal; `&` is an ordinary argument and the job still runs
    # in the foreground, where Ctrl-C reaches it.
    interrupt_job(guest, "yes | head -n 999999999 > /dev/null", 2, seen, ignored=b"\x1a")
    check_external(guest, "echo job &", ["job &"], 0, seen)
    interrupt_job(guest, "yes > /dev/null &", 1, seen)
    # Repeats of one job must end at the same free-page count: a per-job
    # leak drifts. (Across different jobs the long-lived shell's own heap may
    # grow by a page, e.g. while its history fills, so the page count is
    # compared only between repeats; the kernel heap must match exactly.)
    for command, stages, finished in (("true | yes > /dev/null", 1, 1),
                                      ("true | true | yes | cat > /dev/null", 2, 2)):
        pages = []
        for _ in range(4):
            interrupt_job(guest, command, stages, seen, finished=finished)
            pages.append(guest.reaps[-1][1])
        expect(len(set(pages[1:])) == 1, f"{command!r}: free pages drift across repeats: {pages}")
    check_external(guest, "echo after jobs", ["after jobs"], 0, seen)
    expect(guest.heap[-1] == base_heap,
           f"interrupted jobs must return all kernel heap: {base_heap} before, {guest.heap[-1]} after")

    step("poweroff through VIBIT")
    poweroff(guest, log, seen)
    return len(seen)


# What boot 1 leaves on the disk: root directory, /docs, two small files and
# the 60000-byte /big (15 data blocks + 1 indirect block): 20 blocks used.
FRESH_FREE = DISK_MIB * 256 - 4   # superblock, bitmap, two inode-table blocks
AFTER_BOOT1 = (FRESH_FREE - 20, 126 - 4)
# Boot 2 removes /big, /docs/readme and /docs and rewrites /notes. The root
# directory keeps its one data block (directories never shrink).
AFTER_BOOT2 = (FRESH_FREE - 5, 126 - 5)
HOST_TREE = {
    1: ["/big 60000", "/docs/", "/docs/readme 20", "/notes 23"],
    2: ["/q/", "/z/", "/z/b/", "/z/b/f 6", "/z/notes 9"],
}


def data_scenario(guest: Guest, step, seen: set):
    """Boot 1 part: the fresh /data disk is written through the shell."""
    step("persistent /data (boot 1): fresh VBFS disk, files, directories, errors")
    expect_mount(guest, FRESH_FREE, 126)
    check_external(guest, "ls /data", [], 0, seen)
    base_pages, base_heap = guest.reaps[-1][1], guest.heap[-1]
    check_external(guest, "echo first line > /data/notes", [], 0, seen)
    check_external(guest, "echo second line >> /data/notes", [], 0, seen)
    check_external(guest, "cat /data/notes", ["first line", "second line"], 0, seen)
    check_external(guest, "mkdir /data/docs", [], 0, seen)
    check_external(guest, "echo kept across reboots > /data/docs/readme", [], 0, seen)
    # 60000 bytes: past the 12 direct blocks, so the indirect block is used.
    check_pipeline(guest, "yes | head -n 30000 > /data/big", [], [141, 0], seen)
    check_external(guest, "wc -c /data/big", ["  60000 /data/big"], 0, seen)
    check_external(guest, "ls -F /data", ["big", "docs/", "notes"], 0, seen)
    check_external(guest, "rmdir /data/docs", ["rmdir: /data/docs: Directory not empty"], 1, seen)
    check_external(guest, "mkdir /data/docs", ["mkdir: /data/docs: File exists"], 1, seen)
    long_name = "/data/" + "n" * 28  # VBFS names hold at most 27 bytes
    check_refused(guest, f"echo x > {long_name}", [f"vish: {long_name}: File name too long"])
    check_external(guest, "/data/notes", ["/data/notes: cannot execute"], 126, seen)
    # A scratch file created and removed again returns its inode and block.
    check_external(guest, "echo scratch > /data/scratch", [], 0, seen)
    check_external(guest, "rm /data/scratch", [], 0, seen)
    # VBFS state lives in static kernel buffers: no page or heap byte moves.
    expect(guest.reaps[-1][1] == base_pages and guest.heap[-1] == base_heap,
           f"/data operations must not use kernel pages or heap: "
           f"{base_pages}/{base_heap} before, {guest.reaps[-1][1]}/{guest.heap[-1]} after")


def reboot_scenario(guest: Guest, log, phase: int):
    """Boots 2 and 3: what the previous boot wrote must be on the disk."""
    def step(name):
        log(f"[{time.monotonic() - t0:7.2f}s] {name}")
    t0 = time.monotonic()
    seen = set()
    step(f"boot {phase}: same disk image, waiting for the first prompt")
    boot(guest)
    if phase == 2:
        step("boot 2: files from boot 1 survived the power-off; change and remove them")
        expect_mount(guest, *AFTER_BOOT1)
        check_external(guest, "ls -F /data", ["big", "docs/", "notes"], 0, seen)
        check_external(guest, "cat /data/notes", ["first line", "second line"], 0, seen)
        check_external(guest, "cat /data/docs/readme", ["kept across reboots"], 0, seen)
        check_external(guest, "wc -c /data/big", ["  60000 /data/big"], 0, seen)
        check_external(guest, "head -n 2 /data/big", ["y", "y"], 0, seen)
        check_external(guest, "echo replaced > /data/notes", [], 0, seen)
        # Open-unlink lifetime: holdopen opens, unlinks, then reads to the end.
        check_pipeline(guest, "holdopen /data/big | wc -c", ["  60000"], [0, 0], seen)
        check_external(guest, "holdopen /data/docs/readme", ["kept across reboots"], 0, seen)
        check_external(guest, "ls /data/docs", [], 0, seen)
        check_external(guest, "holdopen /data/big", ["holdopen: open failed"], 1, seen)
        check_external(guest, "rmdir /data/docs", [], 0, seen)
        check_external(guest, "ls -F /data", ["notes"], 0, seen)
        step("boot 2: rename on VBFS: across directories, directories, replacement, errors")
        check_external(guest, "mkdir /data/a", [], 0, seen)
        check_external(guest, "mkdir /data/a/b", [], 0, seen)
        check_external(guest, "echo old > /data/a/b/f", [], 0, seen)
        check_external(guest, "mv /data/notes /data/a/notes", [], 0, seen)
        check_external(guest, "mv /data/a /data/z", [], 0, seen)
        check_external(guest, "ls -F /data/z", ["b/", "notes"], 0, seen)
        check_external(guest, "mv /data/z /data/z/b/c", ["mv: cannot move '/data/z' to '/data/z/b/c': Invalid argument"], 1, seen)
        check_external(guest, "mv /data/z/notes /tmp/notes",
                       ["mv: cannot move '/data/z/notes' to '/tmp/notes': Invalid cross-device link"], 1, seen)
        check_external(guest, "echo other > /data/o", [], 0, seen)
        check_external(guest, "mv /data/o /data/z", ["mv: cannot move '/data/o' to '/data/z': Is a directory"], 1, seen)
        check_external(guest, "mv /data/z/b /data/o", ["mv: cannot move '/data/z/b' to '/data/o': Not a directory"], 1, seen)
        check_external(guest, "mv /data/o /data/z/b/f", [], 0, seen)
        check_external(guest, "cat /data/z/b/f", ["other"], 0, seen)
        check_external(guest, "mkdir /data/e", [], 0, seen)
        check_external(guest, "mv /data/e /data/z/b", ["mv: cannot move '/data/e' to '/data/z/b': Directory not empty"], 1, seen)
        check_external(guest, "mv /data/e /data/y", [], 0, seen)
        check_external(guest, "mkdir /data/q", [], 0, seen)
        check_external(guest, "mv /data/y /data/q", [], 0, seen)
        check_external(guest, "mv /data /data/x", ["mv: cannot move '/data' to '/data/x': Device or resource busy"], 1, seen)
        check_external(guest, "mv /data/q /data/abcdefghijklmnopqrstuvwxyz0123",
                       ["mv: cannot move '/data/q' to '/data/abcdefghijklmnopqrstuvwxyz0123': File name too long"], 1, seen)
        check_external(guest, "ls -F /data", ["q/", "z/"], 0, seen)
    else:
        step("boot 3: boot 2's changes and renames survived; every removed block and inode is free")
        expect_mount(guest, *AFTER_BOOT2)
        check_external(guest, "ls -F /data", ["q/", "z/"], 0, seen)
        check_external(guest, "ls -F /data/z", ["b/", "notes"], 0, seen)
        check_external(guest, "cat /data/z/notes", ["replaced"], 0, seen)
        check_external(guest, "cat /data/z/b/f", ["other"], 0, seen)
        check_external(guest, "ls /data/q", [], 0, seen)
    step(f"boot {phase}: poweroff through VIBIT")
    poweroff(guest, log, seen)
    return len(seen)


CHECK_LINE = re.compile(r"VIBIX: /data: check repaired (\d+) block marks, (\d+) stale entries and "
                        r"(\d+) second names; (\d+) orphan inodes, (\d+) leaked blocks kept")


def damage(src: Path, dst: Path, kind: str):
    """Copy boot 1's disk and damage it the way a hostile image or a power
    loss could. Test-only: writes raw bytes at the offsets diskfs.rs defines."""
    img = vbfs.Image(src)
    data = bytearray(img.data)
    inode_off = lambda ino: img.inode_start * vbfs.BLOCK + ino * vbfs.INODE_SIZE
    notes, readme = img.lookup("/notes"), img.lookup("/docs/readme")
    notes_block, readme_block = img.inode(notes)[2][0], img.inode(readme)[2][0]
    clear_bit = lambda b: data.__setitem__(vbfs.BLOCK + b // 8, data[vbfs.BLOCK + b // 8] & ~(1 << (b % 8)))
    if kind == "shared":      # /notes reads /docs/readme's block
        struct.pack_into("<I", data, inode_off(notes) + 8, readme_block)
        clear_bit(notes_block)
    elif kind == "unmarked":  # /notes' block is free in the bitmap
        clear_bit(notes_block)
    elif kind == "stale":     # /docs/readme's inode was freed, its entry kept
        data[inode_off(readme):inode_off(readme) + vbfs.INODE_SIZE] = bytes(vbfs.INODE_SIZE)
        clear_bit(readme_block)
    elif kind == "twonames":  # `mv /data/notes /data/docs/notes` cut off after its first write
        docs = img.lookup("/docs")
        size = img.inode(docs)[1]
        assert size + vbfs.DIRENT <= vbfs.BLOCK
        entry = struct.pack("<I", notes) + b"notes".ljust(vbfs.DIRENT - 4, b"\0")
        at = img.inode(docs)[2][0] * vbfs.BLOCK + size
        data[at:at + vbfs.DIRENT] = entry
        struct.pack_into("<I", data, inode_off(docs) + 4, size + vbfs.DIRENT)
    dst.write_bytes(data)


def damaged_scenario(guest: Guest, log, kind: str):
    """Boot one damaged copy of boot 1's disk."""
    def step(name):
        log(f"[{time.monotonic() - t0:7.2f}s] {name}")
    t0 = time.monotonic()
    seen = set()
    step(f"damaged disk ({kind}): mount check")
    boot(guest)
    if kind == "shared":
        line = "VIBIX: /data: not mounted: inconsistent: a block is referenced twice"
        expect(line in guest.text, f"a block shared by two files must be refused: {line!r} missing")
        check_refused(guest, "echo x > /data/f", ["vish: /data/f: Read-only file system"])
    else:
        m = CHECK_LINE.search(guest.text)
        expect(m is not None, f"damaged disk ({kind}): no check line")
        counts = tuple(int(g) for g in m.groups())
        want = {"unmarked": (1, 0, 0, 0, 0), "stale": (0, 1, 0, 0, 0),
                "twonames": (0, 0, 1, 0, 0)}[kind]
        expect(counts == want, f"damaged disk ({kind}): check reported {counts}, expected {want}")
        if kind == "unmarked":
            # The re-marked block stays /notes': a new file must not get it.
            check_external(guest, "echo new file > /data/new", [], 0, seen)
            check_external(guest, "cat /data/notes", ["first line", "second line"], 0, seen)
            check_external(guest, "cat /data/new", ["new file"], 0, seen)
        elif kind == "stale":
            check_external(guest, "ls /data/docs", [], 0, seen)
            check_external(guest, "rmdir /data/docs", [], 0, seen)
        else:
            # The root directory is scanned first: /notes stays, /docs/notes goes.
            check_external(guest, "ls /data/docs", ["readme"], 0, seen)
            check_external(guest, "cat /data/notes", ["first line", "second line"], 0, seen)
            check_external(guest, "rm /data/notes", [], 0, seen)
    poweroff(guest, log, seen)
    return len(seen)


FULL_MIB = 0.25  # 64 blocks: 60 for data (each 4 KiB write is flushed: ~0.1 s under KVM)


def full_scenario(guest: Guest, log, phase: int):
    """A 1 MiB disk filled until ENOSPC (phase 1), then rebooted (phase 2)."""
    def step(name):
        log(f"[{time.monotonic() - t0:7.2f}s] {name}")
    t0 = time.monotonic()
    seen = set()
    total = int(FULL_MIB * 256)
    fresh = total - 4
    boot(guest)
    if phase == 1:
        step("full disk: write until ENOSPC, the partial file stays consistent, recover")
        expect_mount(guest, fresh, 126, total)
        # Build a 128 KiB file in tmpfs by doubling a 64-byte line, then write
        # it twice (256 KiB) to /data in cat's large writes. The 58 blocks
        # left (60, minus the root directory's and the indirect block) hold
        # 237568 bytes.
        check_external(guest, "echo " + "x" * 63 + " > /tmp/f0", [], 0, seen)
        for i in range(1, 12):
            check_external(guest, f"cat /tmp/f{i - 1} /tmp/f{i - 1} > /tmp/f{i}", [], 0, seen)
            check_external(guest, f"rm /tmp/f{i - 1}", [], 0, seen)
        check_external(guest, "wc -c /tmp/f11", [" 131072 /tmp/f11"], 0, seen)
        began = time.monotonic()
        out, exits = guest.run("cat /tmp/f11 /tmp/f11 > /data/fill", timeout=60)
        log(f"          fill: {time.monotonic() - began:.1f}s {out!r} {exits!r}")
        expect(out == ["cat: /tmp/f11: No space left on device"], f"filling the disk: {out!r}")
        expect([status for _, status in exits] == [1], f"fill status: {exits!r}")
        seen.update(pid for pid, _ in exits)
        check_external(guest, "wc -c /data/fill", [f" {(fresh - 2) * 4096} /data/fill"], 0, seen)
        check_external(guest, "echo more > /data/more",
                       ["echo: write error: No space left on device"], 1, seen)
        check_external(guest, "mkdir /data/d", [], 0, seen)
        check_external(guest, "rm /data/fill /data/more", [], 0, seen)
        check_external(guest, "rmdir /data/d", [], 0, seen)
        check_external(guest, "echo recovered > /data/ok", [], 0, seen)
        check_external(guest, "cat /data/ok", ["recovered"], 0, seen)
    else:
        step("full disk: after the reboot every block of the removed file is free")
        expect_mount(guest, fresh - 2, 125, total)
        check_external(guest, "ls /data", ["ok"], 0, seen)
        check_external(guest, "cat /data/ok", ["recovered"], 0, seen)
    poweroff(guest, log, seen)
    return len(seen)


def host_check(disk: Path, label: str, log):
    error, report = vbfs.Image(disk).check()
    expect(error is None and not any(report.values()),
           f"host check of the disk after {label}: {error or report}")


def host_view(disk: Path, after: int, log):
    """Supplementary: the host reads the image the guest wrote with vbfs.py
    (format and layout agree between kernel and host tool)."""
    img = vbfs.Image(disk)
    tree = list(img.tree())
    free = img.free()
    log(f"          host view of the disk after boot {after}: {tree}, free {free}")
    expect(tree == HOST_TREE[after], f"host view after boot {after}: expected {HOST_TREE[after]}, got {tree}")
    expected_free = AFTER_BOOT1 if after == 1 else AFTER_BOOT2
    expect(free == expected_free, f"host view after boot {after}: free {free}, expected {expected_free}")
    host_check(disk, f"boot {after}", log)


def main() -> int:
    parser = argparse.ArgumentParser(description="VIBIX shell workflow acceptance test")
    parser.add_argument("--accel", choices=("kvm", "tcg"), required=True)
    parser.add_argument("--kernel", type=Path, default=HERE / "out" / "vibix.elf")
    parser.add_argument("--log", type=Path)
    parser.add_argument("--qemu", default=os.environ.get("QEMU", "/usr/bin/qemu-system-x86_64"))
    args = parser.parse_args()
    log_path = args.log or HERE / "out" / f"serial-{args.accel}.log"
    if not args.kernel.is_file():
        print(f"FAIL: missing kernel {args.kernel}; run integration/build.py", file=sys.stderr)
        return 2
    if args.accel == "kvm" and not os.access("/dev/kvm", os.R_OK | os.W_OK):
        print("BLOCKED: /dev/kvm is not accessible", file=sys.stderr)
        return 3

    steps = []

    def log(line):
        steps.append(line)
        print(line, flush=True)

    # A fresh VBFS image per run, attached to all three boots.
    disk = log_path.parent / f"disk-{args.accel}.img"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    vbfs.mkfs(disk, DISK_MIB)
    scale = 1.0 if args.accel == "kvm" else 3.0
    guests = []
    verdict, code, launched = "FAIL", 1, 0
    try:
        for phase in (1, 2, 3):
            guest = Guest(args.qemu, args.accel, args.kernel, scale=scale, disk=disk)
            guests.append(guest)
            guest.start()
            launched += scenario(guest, log) if phase == 1 else reboot_scenario(guest, log, phase)
            guest.stop()
            if phase < 3:
                host_view(disk, phase, log)
            if phase == 1:
                # Damaged copies of boot 1's disk; boots 2 and 3 use the original.
                for kind in ("shared", "unmarked", "stale", "twonames"):
                    copy = disk.with_name(f"{disk.stem}-{kind}.img")
                    damage(disk, copy, kind)
                    guest = Guest(args.qemu, args.accel, args.kernel, scale=scale, disk=copy)
                    guests.append(guest)
                    guest.start()
                    launched += damaged_scenario(guest, log, kind)
                    guest.stop()
                    if kind != "shared":
                        host_check(copy, f"the {kind} repair boot", log)
            if phase == 3:
                host_check(disk, "boot 3", log)
        full = disk.with_name(f"{disk.stem}-full.img")
        vbfs.mkfs(full, FULL_MIB)
        for phase in (1, 2):
            guest = Guest(args.qemu, args.accel, args.kernel, scale=scale, disk=full)
            guests.append(guest)
            guest.start()
            launched += full_scenario(guest, log, phase)
            guest.stop()
            host_check(full, f"full-disk boot {phase}", log)
        verdict, code = "PASS", 0
        log(f"PASS ({args.accel}): {launched} external commands over 3 boots of one disk, "
            f"4 boots of damaged copies and 2 boots of a full disk")
    except Failure as error:
        log(f"FAIL ({args.accel}): {error}")
        if guests:
            log(f"          serial bytes dropped by the kernel so far: {guests[-1].dropped}")
    finally:
        for phase, guest in enumerate(guests, 1):
            guest.stop()
            path = log_path if phase == 1 else log_path.with_name(f"{log_path.stem}-run{phase}{log_path.suffix}")
            path.write_bytes(bytes(guest.output))
            print(f"serial log: {path}")
        with open(log_path.with_suffix(".steps"), "w") as fh:
            for guest in guests:
                fh.write(f"command: {' '.join(getattr(guest, 'command', []))}\n")
            fh.write(f"kernel: {args.kernel}\ndisk: {disk}\nverdict: {verdict}\n")
            fh.write("\n".join(steps) + "\n")
    return code


if __name__ == "__main__":
    raise SystemExit(main())
