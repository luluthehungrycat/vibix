#!/usr/bin/env python3
"""Build the VIBIX shell-workflow image described by integration/manifest.json.

Steps:
  1. Record the revision and dirty state of every repository in the manifest.
  2. Build each userspace artifact from source in its own repository.
  3. Stage a deterministic USTAR initramfs (sorted, uid/gid 0, mtime 0).
  4. Build the kernel in a private copy of this repository
     (integration/out/kernel-src) so the checkout's generated files are
     never touched.
  5. Write integration/out/build-record.json with SHAs, formats,
     destinations, build commands and sha256 checksums.

Usage: python3 integration/build.py [--out DIR] [--pinned]

Developer mode (default) builds the sibling checkouts as found in ../vibit,
../vish and ../gvibu and records their state, dirty or not.

--pinned builds a release candidate from exact revisions only: the commits in
integration/pins.json for VIBIT, VISH and GVIBU, and this repository's HEAD,
which must be clean. Every repository is exported with `git archive` into
out/src/<repo> and built there from scratch, so no working-tree edit or stale
build output can reach the image. This is the developer integration target;
image release ownership stays with the separate integration owner (GVIBU
ROADMAP "Ownership decision").
"""

import argparse
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
VIBIX = HERE.parent


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run(command, cwd: Path, env=None, log=None):
    print(f"+ (cd {cwd} && {' '.join(command)})", flush=True)
    result = subprocess.run(command, cwd=cwd, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    if log is not None:
        log.write(f"$ (cd {cwd} && {' '.join(command)})\n{result.stdout}\n")
    if result.returncode != 0:
        sys.stdout.write(result.stdout)
        raise SystemExit(f"build step failed ({result.returncode}): {' '.join(command)}")


def git(repo: Path, *args) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], check=True,
                          stdout=subprocess.PIPE, text=True).stdout.strip()


def repo_state(repo: Path) -> dict:
    if not (repo / ".git").exists():
        raise SystemExit(f"missing repository checkout: {repo}")
    # Porcelain lines start with a meaningful status column (" M"), so split
    # the raw output instead of the stripped one.
    status = subprocess.run(["git", "-C", str(repo), "status", "--porcelain", "--untracked-files=no"],
                            check=True, stdout=subprocess.PIPE, text=True).stdout
    dirty = [line for line in status.splitlines() if line]
    return {
        "path": str(repo),
        "commit": git(repo, "rev-parse", "HEAD"),
        "branch": git(repo, "rev-parse", "--abbrev-ref", "HEAD"),
        "dirty": dirty,
        # Untracked, non-ignored paths can still feed a build (the kernel copy
        # syncs them), so they are recorded next to modified tracked files.
        "untracked": git(repo, "ls-files", "--others", "--exclude-standard",
                         "--directory").splitlines(),
    }


def describe_format(data: bytes) -> str:
    if data[:4] == b"\x7fELF":
        klass = {1: "ELF32", 2: "ELF64"}.get(data[4], "ELF?")
        machine = int.from_bytes(data[18:20], "little")
        arch = {0x3E: "x86-64", 0x03: "i386"}.get(machine, hex(machine))
        return f"{klass} {arch}"
    return "flat binary"


def tool_version(command) -> str:
    try:
        out = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True).stdout
        return out.splitlines()[0].strip() if out else "unknown"
    except OSError:
        return "missing"


def build_initramfs(entries) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for path, data in sorted(entries.items()):
            info = tarfile.TarInfo(path)
            info.size = len(data)
            info.mode = 0o755
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mtime = 0
            tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def sync_kernel_tree(destination: Path):
    """Copy the tracked and untracked-but-not-ignored VIBIX sources."""
    files = git(VIBIX, "ls-files", "--cached", "--others", "--exclude-standard", "-z")
    wanted = {name for name in files.split("\0") if name and not name.startswith("integration/")}
    destination.mkdir(parents=True, exist_ok=True)
    for name in sorted(wanted):
        source = VIBIX / name
        if not source.is_file():
            continue  # deleted in the working tree
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        if not target.exists() or target.read_bytes() != source.read_bytes():
            shutil.copy2(source, target)
    # Remove sources that disappeared, but keep cargo's target dir and build outputs.
    for path in destination.rglob("*"):
        rel = path.relative_to(destination).as_posix()
        if rel.startswith("kernel_rust/target") or not path.is_file():
            continue
        if rel.endswith((".rs", ".asm", ".inc", ".ld", ".toml", ".py")) and rel not in wanted:
            path.unlink()


def export(repo: Path, commit: str, destination: Path):
    """Fresh copy of `commit` (tracked files only) at `destination`."""
    if destination.exists():
        shutil.rmtree(destination)
    destination.mkdir(parents=True)
    archive = subprocess.run(["git", "-C", str(repo), "archive", "--format=tar", commit],
                             check=True, stdout=subprocess.PIPE).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(destination, filter="tar")


def pinned_sources(manifest, checkouts, out: Path):
    """Export every repository at its pinned commit; return (paths, states)."""
    pins = json.loads((HERE / "pins.json").read_text())["pins"]
    vibix_state = repo_state(VIBIX)
    if vibix_state["dirty"] or vibix_state["untracked"]:
        raise SystemExit("--pinned needs a clean vibix checkout (commit or stash first): "
                         f"{vibix_state['dirty'] + vibix_state['untracked']}")
    commits = {"vibix": vibix_state["commit"]}
    for name in manifest["repos"]:
        if name == "vibix":
            continue
        if name not in pins:
            raise SystemExit(f"integration/pins.json has no pin for {name}")
        resolved = subprocess.run(["git", "-C", str(checkouts[name]), "rev-parse", "--verify",
                                   "--quiet", pins[name] + "^{commit}"],
                                  stdout=subprocess.PIPE, text=True)
        if resolved.returncode != 0:
            raise SystemExit(f"pinned {name} commit {pins[name]} is not in {checkouts[name]} (git fetch?)")
        commits[name] = resolved.stdout.strip()
    paths, states = {}, {}
    for name, commit in commits.items():
        destination = out / "src" / name
        export(checkouts[name], commit, destination)
        paths[name] = destination
        states[name] = {"path": str(destination), "commit": commit, "branch": "(pinned export)",
                        "dirty": [], "untracked": [], "source": f"git archive {commit} from {checkouts[name]}"}
    return paths, states


def parser() -> argparse.ArgumentParser:
    """Command-line options; walkthrough.py parses the documented build command with it."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=HERE / "out")
    parser.add_argument("--pinned", action="store_true",
                        help="build from integration/pins.json and a clean vibix HEAD via git archive")
    return parser


def main() -> int:
    args = parser().parse_args()
    out: Path = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)

    manifest = json.loads((HERE / "manifest.json").read_text())
    checkouts = {name: (VIBIX / rel).resolve() for name, rel in manifest["repos"].items()}
    if args.pinned:
        repos, states = pinned_sources(manifest, checkouts, out)
    else:
        repos, states = checkouts, {name: repo_state(path) for name, path in checkouts.items()}
    record = {
        "schema": 2,
        "mode": "pinned" if args.pinned else "developer (sibling checkouts as found)",
        "image": manifest["image"],
        "built_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "tools": {
            "nasm": tool_version(["nasm", "-v"]),
            "cargo": tool_version(["cargo", "+stable", "--version"]),
            "rustc": tool_version(["rustc", "+stable", "--version"]),
        },
        "repos": states,
        "artifacts": {},
        "initramfs": {},
        "kernel": {},
    }

    with open(out / "build.log", "w") as log:
        artifact_bytes = {}
        for name, spec in manifest["artifacts"].items():
            repo = repos[spec["repo"]]
            output = repo / spec["output"]
            output.parent.mkdir(parents=True, exist_ok=True)  # gitignored dirs are absent in exports
            run(spec["build"], cwd=repo, log=log)
            data = output.read_bytes() if output.is_file() else b""
            if not data:
                raise SystemExit(f"artifact {name} missing or empty: {output}")
            artifact_bytes[name] = data
            record["artifacts"][name] = {
                "repo": spec["repo"],
                "build": spec["build"],
                "output": spec["output"],
                "declared_format": spec["format"],
                "detected_format": describe_format(data),
                "size": len(data),
                "sha256": sha256(data),
            }

        entries = {item["path"]: artifact_bytes[item["artifact"]] for item in manifest["initramfs"]}
        # Plain data files (for example /etc/motd for `<` redirections) come
        # from this repository and are recorded with their own checksums.
        data_files = []
        for item in manifest.get("files", []):
            data = (repos["vibix"] / item["source"]).read_bytes()
            entries[item["path"]] = data
            data_files.append({"path": item["path"], "source": item["source"], "sha256": sha256(data)})
        archive = build_initramfs(entries)
        (out / "initramfs.tar").write_bytes(archive)
        record["initramfs"] = {
            "format": "USTAR, sorted, mode 0755, uid/gid 0, mtime 0",
            "sha256": sha256(archive),
            "size": len(archive),
            "entries": [
                {"path": item["path"], "artifact": item["artifact"],
                 "sha256": record["artifacts"][item["artifact"]]["sha256"]}
                for item in manifest["initramfs"]
            ],
            "files": data_files,
        }

        if args.pinned:
            tree = repos["vibix"]  # fresh export of HEAD
        else:
            tree = out / "kernel-src"
            sync_kernel_tree(tree)
        (tree / "userspace").mkdir(exist_ok=True)
        shutil.copyfile(out / "initramfs.tar", tree / "userspace" / "initramfs.tar")
        env = os.environ.copy()
        env["VIBIX_STAGED_INITRAMFS"] = "1"
        run(manifest["kernel"]["build"], cwd=tree, env=env, log=log)
        kernel = (tree / manifest["kernel"]["output"]).read_bytes()
        (out / "vibix.elf").write_bytes(kernel)
        record["kernel"] = {
            "build": manifest["kernel"]["build"],
            "declared_format": manifest["kernel"]["format"],
            "detected_format": describe_format(kernel),
            "size": len(kernel),
            "sha256": sha256(kernel),
            "path": str(out / "vibix.elf"),
        }

    (out / "build-record.json").write_text(json.dumps(record, indent=2) + "\n")
    print(f"kernel:    {out / 'vibix.elf'}  sha256 {record['kernel']['sha256']}")
    print(f"initramfs: {out / 'initramfs.tar'}  sha256 {record['initramfs']['sha256']}")
    for name, state in record["repos"].items():
        flag = " (dirty)" if state["dirty"] else ""
        print(f"{name:6} {state['commit'][:12]} {state['branch']}{flag}")
    print(f"record:    {out / 'build-record.json'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
