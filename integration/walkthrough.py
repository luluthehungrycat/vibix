#!/usr/bin/env python3
"""Check docs/WALKTHROUGH.md against a real guest.

Boots the given kernel twice on a fresh VBFS disk and replays the walkthrough.
The document must contain the whole tour (TOUR_LAYOUT: the boot, vish and edit
blocks in order, with their command and line counts), so a renamed or dropped
block fails instead of being skipped. Every `vish$` line is typed and its
output lines and exit statuses compared; ```edit blocks drive the editor and
compare the whole status row; each ```boot block starts a new boot and its
lines must be whole lines of that boot's output; `poweroff` must end the boot,
and its `[exit N]` is the status VIBIT reaped the shell with (QEMU must exit 0).
Then the document's own qemu-system-x86_64 command is run in a pseudo-terminal
to show that a person typing at it gets the prompt, that Ctrl-C reaches VIBIX
instead of stopping QEMU, and that poweroff ends QEMU.

Block grammar (see the document's "How to read the blocks"):
  vish$ CMD      a command; the following lines up to the next one are its output
  [exit A B]     exit statuses of its processes (any order); without it, all 0
  ^C             press Ctrl-C after the command has run for a moment
  <N> / <S>      in an output line: any number / a state letter R, S or Z
  edit lines     KEYS → STATUS: after KEYS the screen shows STATUS
"""
import argparse
import os
import pty
import re
import select
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import acceptance as A  # noqa: E402  (Guest, boot, run_keys, poweroff, ...)
import build  # noqa: E402  (its option parser)
import vbfs  # noqa: E402

DOC = HERE.parent / "docs" / "WALKTHROUGH.md"
FENCE = re.compile(r"^```([^\n`]*)\n(.*?)^```", re.S | re.M)
EXIT_MARK = re.compile(r"^\[exit((?: \d+)+)\]$")
EDITOR_STATUS = re.compile(r"\x1b\[25;1H\x1b\[7m([^\x1b\r\n]*)\x1b\[m")
SHELL_REAP = re.compile(r"VIBIT: reaped child \d+ status (\d+)")
RC_OUT = Path("integration/out/rc")
# The checked tour is parts 1–6, not an arbitrary Markdown transcript.
# Count commands in shell blocks and lines in boot/editor blocks, in order.
TOUR_LAYOUT = (
    ("boot", 5), ("vish", 4), ("vish", 5),          # 1. Boot and shell
    ("vish", 15), ("vish", 2),                       # 2. /tmp
    ("vish", 3),                                    # 3. Pipelines
    ("edit", 6), ("vish", 1),                         # 4. Editor
    ("vish", 2), ("vish", 1),                         # 5. Ctrl-C and ps
    ("vish", 4), ("boot", 2), ("vish", 5),            # 6. Persistence
)
KEYS = {
    "Enter": b"\r", "Up": b"\x1b[A", "Down": b"\x1b[B", "Home": b"\x1b[H", "End": b"\x1b[F",
    "Delete": b"\x1b[3~", "Ctrl-S": b"\x13", "Ctrl-Q": b"\x11",
}


def blocks(text: str):
    """(label, lines) of every fenced block; an unlabelled fence has label ""."""
    return [(info.strip(), body.splitlines()) for info, body in FENCE.findall(text)]


def keys_of(spec: str) -> bytes:
    out = b""
    for token in spec.split(", "):
        token = token.strip()
        if token.startswith('"') and token.endswith('"'):
            out += token[1:-1].encode()
        elif token in KEYS:
            out += KEYS[token]
        else:
            raise A.Failure(f"unknown key {token!r} in an edit block")
    return out


def line_matches(expected: str, actual: str) -> bool:
    if "<N>" not in expected and "<S>" not in expected:
        return expected == actual
    pattern = r"\s+".join(re.escape(word) for word in expected.split())
    pattern = pattern.replace(re.escape("<N>"), r"\d+").replace(re.escape("<S>"), "[RSZ]")
    return re.fullmatch(r"\s*" + pattern + r"\s*", actual) is not None


def commands(lines):
    """Split a vish block into (command, expected lines, statuses, interrupt)."""
    out = []
    for line in lines:
        if line.startswith(A.PROMPT):
            out.append([line[len(A.PROMPT):], [], None, False])
        elif not out:
            raise A.Failure(f"vish block starts with output: {line!r}")
        elif line == "^C":
            out[-1][3] = True
        elif match := EXIT_MARK.fullmatch(line):
            A.expect(out[-1][2] is None, f"duplicate exit marker for {out[-1][0]!r}")
            out[-1][2] = [int(n) for n in match.group(1).split()]
        else:
            out[-1][1].append(line)
    return out


def check_output(command, expected, actual):
    ok = len(expected) == len(actual) and all(line_matches(e, a) for e, a in zip(expected, actual))
    A.expect(ok, f"{command!r}: expected {expected!r}, got {actual!r}")


def run_command(guest, command, expected, statuses, interrupt, seen, log):
    if command == "poweroff":
        start = len(guest.text)
        A.poweroff(guest, log, seen)
        segment = guest.text[start:]
        lines = segment.replace("\r", "").splitlines()
        reaps = [int(m.group(1)) for line in lines if (m := SHELL_REAP.fullmatch(line))]
        A.expect(reaps == statuses, f"poweroff: VIBIT reaped VISH with {reaps}, expected {statuses}")
        # The whole transcript, in order: kernel lifecycle lines are left out as in every
        # block, and VIBIT's reap line is the block's [exit N].
        shown = [l for l in A.output_lines(segment)
                 if l.strip() != command and l != A.PROMPT + command and not SHELL_REAP.fullmatch(l)]
        A.expect(shown == expected, f"poweroff: expected {expected!r}, got {shown!r}")
        return "off"
    if interrupt:
        start = len(guest.text)
        guest.send(command)
        end = time.monotonic() + 1.5 * guest.scale
        while time.monotonic() < end:
            guest.pump(0.05)
        guest.conn.sendall(b"\x03")
        want = len(statuses or [])
        guest.wait_for(f"prompt after Ctrl-C of {command!r}",
                       lambda t: t[start:] if len(A.EXIT_LINE.findall(t[start:])) >= want
                       and t[start:].endswith(A.PROMPT) else None, 10 * guest.scale)
        guest.settle(0.3)
        segment = guest.text[start:]
        exits = [(int(m.group(1)), int(m.group(2))) for m in A.EXIT_LINE.finditer(segment)]
        body = [l for l in A.output_lines(segment) if l.strip() not in (command, "^C", A.PROMPT.strip())]
        A.expect(segment.endswith(A.PROMPT), f"{command!r}: no prompt after Ctrl-C")
        A.expect("VIBIT: reaped child" not in segment, f"{command!r}: Ctrl-C killed the shell")
    else:
        body, exits = guest.run(command, timeout=10 * guest.scale)
    check_output(command, expected, body)
    codes = sorted(code for _, code in exits)
    want = sorted(statuses) if statuses is not None else [0] * len(exits)
    A.expect(codes == want, f"{command!r}: exit statuses {codes}, expected {want}")
    seen.update(pid for pid, _ in exits)
    return "on"


def wait_editor_status(guest, expected, start):
    def matches(text):
        rows = EDITOR_STATUS.findall(text[start:])
        return bool(rows) and rows[-1].strip() == expected

    guest.wait_for(f"editor status {expected!r}", matches, 10 * guest.scale)
    # Keys may be drawn one at a time; the row that stays must be the expected one.
    guest.settle(0.3)
    rows = EDITOR_STATUS.findall(guest.text[start:])
    A.expect(rows[-1].strip() == expected,
             f"editor status {expected!r} was only passing; it ends as {rows[-1].strip()!r}")


def run_edit(guest, lines, seen):
    first, *rest = lines
    command, status = (part.strip() for part in first.split("→"))
    A.expect(command.startswith(A.PROMPT), f"edit block must start with a command: {first!r}")
    start = len(guest.text)
    guest.send(command[len(A.PROMPT):])
    wait_editor_status(guest, status, start)
    for line in rest:
        spec, shown = (part.strip() for part in line.split("→"))
        keys = keys_of(spec)
        if shown == A.PROMPT.strip():
            _, exits = A.run_keys(guest, keys, 1, 10 * guest.scale)
            A.expect([code for _, code in exits] == [0], f"edit: expected exit 0, got {exits!r}")
            seen.update(pid for pid, _ in exits)
            continue
        mark = len(guest.text)
        guest.conn.sendall(keys)
        wait_editor_status(guest, shown, mark)


def tour_blocks(doc_blocks):
    for kind, lines in doc_blocks:
        if kind not in ("vish", "edit") and any(l.startswith(A.PROMPT) for l in lines):
            raise A.Failure(f"a ```{kind or '(unlabelled)'} block holds shell commands the checker would skip: "
                            f"{next(l for l in lines if l.startswith(A.PROMPT))!r}")
    tour = [(kind, commands(lines) if kind == "vish" else lines)
            for kind, lines in doc_blocks if kind in ("boot", "vish", "edit")]
    layout = tuple((kind, len(items)) for kind, items in tour)
    A.expect(layout == TOUR_LAYOUT, f"incomplete walkthrough: expected {TOUR_LAYOUT}, got {layout}")
    return tour


def replay(args, doc_blocks, disk_mib, log):
    tour = tour_blocks(doc_blocks)
    disk = Path(tempfile.mkdtemp(prefix="walkthrough-")) / "data.img"
    vbfs.mkfs(disk, disk_mib)
    guest, state, boots, typed, processes = None, "off", 0, 0, 0
    seen = set()
    try:
        for kind, items in tour:
            if kind == "boot":
                A.expect(state == "off", "boot block requires the previous guest to be off")
                if guest is not None:
                    guest.stop()
                processes += len(seen)
                seen.clear()
                guest = A.Guest(args.qemu, args.accel, args.kernel,
                                scale=1.0 if args.accel == "kvm" else 3.0, disk=disk)
                guest.start()
                A.boot(guest)
                state, boots = "on", boots + 1
                log(f"boot {boots}")
                boot_lines = guest.text.replace("\r", "").splitlines()
                for line in items:
                    A.expect(line in boot_lines, f"boot {boots} output lacks {line!r}")
            elif kind == "vish":
                for command, expected, statuses, interrupt in items:
                    A.expect(state == "on", f"{command!r}: guest is off")
                    state = run_command(guest, command, expected, statuses, interrupt, seen, log)
                    typed += 1
            elif kind == "edit":
                A.expect(state == "on", "edit block requires a running guest")
                run_edit(guest, items, seen)
                typed += 1
        A.expect(state == "off", "the walkthrough must end with poweroff")
        processes += len(seen)
        log(f"replayed {typed} commands over {boots} boots; {processes} processes")
    finally:
        if guest is not None:
            guest.stop()


def qemu_command(text: str):
    for kind, lines in blocks(text):
        joined = " ".join(l.rstrip("\\").strip() for l in lines)
        if kind == "sh" and joined.startswith("qemu-system-x86_64"):
            return shlex.split(joined)
    raise A.Failure("no qemu-system-x86_64 command in the document")


def setup_paths(text: str, argv) -> int:
    """Part 0's build output, disk image and QEMU command must name the same files.

    Part 0's commands are parsed with the tools' own option parsers, so the checker sees
    the values the tools will use (repeated options, `--opt=value`, defaults). Returns
    the disk size part 0 formats, in MiB: both boots use a disk of that size."""
    part0 = [lines for kind, lines in blocks(text)
             if kind == "sh" and any("build.py" in l for l in lines)]
    A.expect(len(part0) >= 1, "part 0 has no build.py command")
    builds, disks = [], []
    for line in part0[0]:
        words = shlex.split(line.rstrip("\\"))
        A.expect(len(words) >= 2 and words[0] == "python3", f"part 0: unexpected command {line!r}")
        tool, rest = words[1], words[2:]
        try:
            if tool == "integration/build.py":
                builds.append(build.parser().parse_args(rest))
            elif tool == "integration/vbfs.py":
                disks.append(vbfs.parser().parse_args(rest))
            else:
                raise A.Failure(f"part 0: unexpected command {line!r}")
        except SystemExit:
            raise A.Failure(f"part 0: the tool would reject {line!r}")
    A.expect(len(builds) == 1 and builds[0].pinned, "part 0 must run build.py --pinned once")
    A.expect(len(disks) == 1 and disks[0].command == "mkfs", "part 0 must run vbfs.py mkfs once")
    out, disk, size = builds[0].out, disks[0].image, disks[0].size_mib
    for flag in ("-kernel", "-drive"):
        A.expect(argv.count(flag) == 1, f"the QEMU command must give {flag} exactly once")
    kernel = Path(argv[argv.index("-kernel") + 1])
    drive = dict(f.split("=", 1) for f in argv[argv.index("-drive") + 1].split(",") if "=" in f)
    A.expect(out == RC_OUT, f"part 0 builds into {out}, expected {RC_OUT}")
    A.expect(kernel == out / "vibix.elf", f"QEMU boots {kernel}, but part 0 builds {out / 'vibix.elf'}")
    A.expect(Path(drive.get("file", "")) == disk, f"QEMU uses disk {drive.get('file')}, but part 0 formats {disk}")
    A.expect(size > 0, f"part 0 formats a disk of {size} MiB")
    return size


def console(args, text: str, disk_mib, log):
    """Run the document's QEMU command in a pseudo-terminal, as a person would."""
    argv = qemu_command(text)
    argv[0] = args.qemu
    if "-accel" in argv:
        argv[argv.index("-accel") + 1] = args.accel
    work = Path(tempfile.mkdtemp(prefix="walkthrough-console-"))
    (work / RC_OUT).mkdir(parents=True)
    os.symlink(args.kernel.resolve(), work / RC_OUT / "vibix.elf")
    vbfs.mkfs(work / RC_OUT / "data.img", disk_mib)
    master, slave = pty.openpty()
    proc = subprocess.Popen(argv, cwd=work, stdin=slave, stdout=slave, stderr=slave, close_fds=True)
    os.close(slave)
    seen = bytearray()
    scale = 1.0 if args.accel == "kvm" else 3.0

    def wait(what, pattern, start, timeout):
        deadline = time.monotonic() + timeout * scale
        while time.monotonic() < deadline:
            if re.search(pattern, bytes(seen[start:])):
                return
            if proc.poll() is not None:
                raise A.Failure(f"console: QEMU exited (status {proc.returncode}) waiting for {what}")
            ready, _, _ = select.select([master], [], [], 0.1)
            if ready:
                try:
                    seen.extend(os.read(master, 4096))
                except OSError:
                    break
        raise A.Failure(f"console: timeout waiting for {what}: {bytes(seen[-300:])!r}")

    try:
        wait("the first prompt", rb"vish\$ ", 0, 60)
        mark = len(seen)
        os.write(master, b"yes > /dev/null\r")
        time.sleep(1.5 * scale)
        os.write(master, b"\x03")
        wait("status 130 after Ctrl-C", rb"exited with code 130", mark, 10)
        wait("a prompt after Ctrl-C", rb"vish\$ ", mark + 1, 10)
        A.expect(proc.poll() is None, "console: Ctrl-C stopped QEMU")
        mark = len(seen)
        os.write(master, b"poweroff\r")
        wait("the power-off", rb"power off requested by PID 1", mark, 15)
        proc.wait(timeout=15 * scale)
        A.expect(proc.returncode == 0, f"console: QEMU exit status {proc.returncode}")
        log("console: documented QEMU command boots, passes Ctrl-C to VIBIX, powers off (status 0)")
    finally:
        if proc.poll() is None:
            proc.kill()
        os.close(master)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--accel", choices=("kvm", "tcg"), required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--qemu", default=os.environ.get("QEMU", "/usr/bin/qemu-system-x86_64"))
    parser.add_argument("--doc", type=Path, default=DOC, help="walkthrough to check (default: %(default)s)")
    args = parser.parse_args()
    text = args.doc.read_text()
    try:
        disk_mib = setup_paths(text, qemu_command(text))
        replay(args, blocks(text), disk_mib, print)
        console(args, text, disk_mib, print)
    except A.Failure as error:
        print(f"FAIL ({args.accel}): {error}")
        return 1
    print(f"PASS ({args.accel}): {args.doc.name} matches the guest")
    return 0


if __name__ == "__main__":
    sys.exit(main())
