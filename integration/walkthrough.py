#!/usr/bin/env python3
"""Check docs/WALKTHROUGH.md against a real guest.

Boots the given kernel twice on a fresh VBFS disk and replays the walkthrough:
every `vish$` line of a ```vish block is typed and its output and exit
statuses compared, ```edit blocks drive the editor with the listed keys,
```boot blocks are looked for in the boot output, and `poweroff` must end the
boot. Then the document's own qemu-system-x86_64 command is run in a
pseudo-terminal to show that a person typing at it gets the prompt, that
Ctrl-C reaches VIBIX instead of stopping QEMU, and that poweroff ends QEMU.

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
import vbfs  # noqa: E402

DOC = HERE.parent / "docs" / "WALKTHROUGH.md"
FENCE = re.compile(r"^```(\w+)\n(.*?)^```", re.S | re.M)
EXIT_MARK = re.compile(r"^\[exit((?: \d+)+)\]$")
KEYS = {
    "Enter": b"\r", "Up": b"\x1b[A", "Down": b"\x1b[B", "Home": b"\x1b[H", "End": b"\x1b[F",
    "Delete": b"\x1b[3~", "Ctrl-S": b"\x13", "Ctrl-Q": b"\x11",
}


def blocks(text: str):
    return [(kind, body.splitlines()) for kind, body in FENCE.findall(text)]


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
        elif EXIT_MARK.match(line):
            out[-1][2] = [int(n) for n in EXIT_MARK.match(line).group(1).split()]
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
        for line in expected:
            A.expect(line in guest.text[start:], f"poweroff: {line!r} not printed")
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


def run_edit(guest, lines, seen):
    first, *rest = lines
    command, status = (part.strip() for part in first.split("→"))
    A.expect(command.startswith(A.PROMPT), f"edit block must start with a command: {first!r}")
    start = len(guest.text)
    guest.send(command[len(A.PROMPT):])
    guest.wait_for(f"editor status {status!r}",
                   lambda t: status in A.SCREEN_CONTROL.sub("", t[start:]), 10 * guest.scale)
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
        guest.wait_for(f"editor status {shown!r} after {spec}",
                       lambda t: shown in A.SCREEN_CONTROL.sub("", t[mark:]), 10 * guest.scale)


def replay(args, doc_blocks, log):
    disk = Path(tempfile.mkdtemp(prefix="walkthrough-")) / "data.img"
    vbfs.mkfs(disk, 16)
    guest, state, boots, typed = None, "off", 0, 0
    seen = set()
    try:
        for kind, lines in doc_blocks:
            if kind == "boot":
                if state == "off":
                    guest = A.Guest(args.qemu, args.accel, args.kernel,
                                    scale=1.0 if args.accel == "kvm" else 3.0, disk=disk)
                    guest.start()
                    A.boot(guest)
                    state, boots = "on", boots + 1
                    log(f"boot {boots}")
                for line in lines:
                    A.expect(line in guest.text, f"boot output lacks {line!r}")
            elif kind == "vish":
                A.expect(state == "on", "a vish block before the guest booted")
                for command, expected, statuses, interrupt in commands(lines):
                    state = run_command(guest, command, expected, statuses, interrupt, seen, log)
                    typed += 1
            elif kind == "edit":
                run_edit(guest, lines, seen)
                typed += 1
        A.expect(state == "off", "the walkthrough must end with poweroff")
        log(f"replayed {typed} commands over {boots} boots; {len(seen)} processes")
    finally:
        if guest is not None:
            guest.stop()


def qemu_command(text: str):
    for kind, lines in blocks(text):
        joined = " ".join(l.rstrip("\\").strip() for l in lines)
        if kind == "sh" and joined.startswith("qemu-system-x86_64"):
            return shlex.split(joined)
    raise A.Failure("no qemu-system-x86_64 command in the document")


def console(args, text: str, log):
    """Run the document's QEMU command in a pseudo-terminal, as a person would."""
    argv = qemu_command(text)
    argv[0] = args.qemu
    if "-accel" in argv:
        argv[argv.index("-accel") + 1] = args.accel
    work = Path(tempfile.mkdtemp(prefix="walkthrough-console-"))
    (work / "out" / "rc").mkdir(parents=True)
    os.symlink(args.kernel.resolve(), work / "out" / "rc" / "vibix.elf")
    vbfs.mkfs(work / "out" / "rc" / "data.img", 16)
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
        replay(args, blocks(text), print)
        console(args, text, print)
    except A.Failure as error:
        print(f"FAIL ({args.accel}): {error}")
        return 1
    print(f"PASS ({args.accel}): {args.doc.name} matches the guest")
    return 0


if __name__ == "__main__":
    sys.exit(main())
