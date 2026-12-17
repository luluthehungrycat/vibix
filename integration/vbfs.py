#!/usr/bin/env python3
"""Host tool for VBFS disk images (the file system VIBIX mounts at /data).

  vbfs.py mkfs IMAGE [--size-mib N]   create a fresh, empty image (default 16 MiB)
  vbfs.py ls IMAGE [PATH]             list a directory (type, inode, size, name)
  vbfs.py tree IMAGE                  every path below the root, depth first
  vbfs.py cat IMAGE PATH              write a file's bytes to stdout
  vbfs.py df IMAGE                    blocks, free blocks, free inodes
  vbfs.py check IMAGE                 the kernel's mount check, read-only; exit 1
                                      unless the image is fully clean

The format is specified at the top of kernel_rust/src/vfs/diskfs.rs. This
tool only formats images and reads them back: guests write them.
"""
import argparse
import struct
import sys
from pathlib import Path

BLOCK = 4096
MAGIC = b"VBFS0001"
INODES = 128
INODE_SIZE = 64
INODE_BLOCKS = INODES * INODE_SIZE // BLOCK
INODE_START = 2
DATA_START = INODE_START + INODE_BLOCKS
NDIRECT = 12
DIRENT = 32
S_IFDIR = 0o040000
S_IFREG = 0o100000


def mkfs(path: Path, size_mib: float):
    blocks = int(size_mib * 1024 * 1024) // BLOCK
    if not DATA_START < blocks <= BLOCK * 8:
        raise SystemExit(f"size must give {DATA_START + 1}..{BLOCK * 8} blocks")
    image = bytearray(blocks * BLOCK)
    struct.pack_into("<8s9I", image, 0, MAGIC, BLOCK, blocks, INODES, 1, 1,
                     INODE_START, INODE_BLOCKS, DATA_START, 1)
    for b in range(DATA_START):  # metadata blocks are in use
        image[BLOCK + b // 8] |= 1 << (b % 8)
    root = INODE_START * BLOCK + 1 * INODE_SIZE
    struct.pack_into("<HHI", image, root, S_IFDIR | 0o755, 1, 0)
    path.write_bytes(image)


class Image:
    def __init__(self, path: Path):
        self.data = path.read_bytes()
        fields = struct.unpack_from("<8s9I", self.data, 0)
        if fields[0] != MAGIC:
            raise SystemExit(f"{path}: not a VBFS image")
        (_, self.block_size, self.blocks, self.inodes, _bitmap_start, _bitmap_blocks,
         self.inode_start, _inode_blocks, self.data_start, self.root) = fields

    def block(self, b: int) -> bytes:
        if not self.data_start <= b < self.blocks:
            raise SystemExit(f"bad block pointer {b}")
        return self.data[b * BLOCK:(b + 1) * BLOCK]

    def inode(self, ino: int):
        off = self.inode_start * BLOCK + ino * INODE_SIZE
        mode, _links, size = struct.unpack_from("<HHI", self.data, off)
        direct = struct.unpack_from(f"<{NDIRECT}I", self.data, off + 8)
        indirect = struct.unpack_from("<I", self.data, off + 8 + 4 * NDIRECT)[0]
        return mode, size, list(direct), indirect

    def contents(self, ino: int) -> bytes:
        _, size, direct, indirect = self.inode(ino)
        pointers = direct + (list(struct.unpack_from(f"<{BLOCK // 4}I", self.block(indirect)))
                             if indirect else [])
        out = bytearray()
        for i in range((size + BLOCK - 1) // BLOCK):
            out += self.block(pointers[i]) if pointers[i] else bytes(BLOCK)
        return bytes(out[:size])

    def entries(self, ino: int):
        raw = self.contents(ino)
        for at in range(0, len(raw) - DIRENT + 1, DIRENT):
            child = struct.unpack_from("<I", raw, at)[0]
            if child:
                yield raw[at + 4:at + DIRENT].split(b"\0")[0].decode(), child

    def lookup(self, path: str) -> int:
        ino = self.root
        for part in [p for p in path.split("/") if p]:
            found = dict(self.entries(ino)).get(part)
            if found is None:
                raise SystemExit(f"{path}: no such file or directory")
            ino = found
        return ino

    def free(self):
        bitmap = self.data[BLOCK:2 * BLOCK]
        blocks = sum(1 for b in range(self.data_start, self.blocks) if not bitmap[b // 8] >> (b % 8) & 1)
        inodes = sum(1 for i in range(2, self.inodes) if self.inode(i)[0] == 0)
        return blocks, inodes

    def check(self):
        """The kernel's mount check (diskfs.rs check_and_repair), without
        repairing. Returns (fatal error or None, counts of what the kernel
        would repair or keep: blocks_marked, entries_removed, names_removed,
        orphan_inodes, leaked_blocks)."""
        report = dict(blocks_marked=0, entries_removed=0, names_removed=0, orphan_inodes=0,
                      leaked_blocks=0)
        bitmap = self.data[BLOCK:2 * BLOCK]
        used = lambda b: bitmap[b // 8] >> (b % 8) & 1
        seen = set()

        def claim(b):
            if b == 0:
                return None
            if not self.data_start <= b < self.blocks:
                return "block pointer outside the data area"
            if b in seen:
                return "a block is referenced twice"
            seen.add(b)
            if not used(b):
                report["blocks_marked"] += 1
            return None

        live = {}
        for ino in range(1, self.inodes):
            mode, size, direct, indirect = self.inode(ino)
            if mode == 0:
                continue
            kind = mode & 0o170000
            if kind not in (S_IFDIR, S_IFREG):
                return "inode with an unknown file type", report
            if size > (NDIRECT + BLOCK // 4) * BLOCK or (kind == S_IFDIR and size % DIRENT):
                return "impossible inode size", report
            pointers = list(direct)
            if indirect:
                pointers.append(indirect)
                if not self.data_start <= indirect < self.blocks:
                    return "block pointer outside the data area", report
                pointers += struct.unpack_from(f"<{BLOCK // 4}I", self.data, indirect * BLOCK)
            for b in pointers:
                error = claim(b)
                if error:
                    return error, report
            live[ino] = kind
        refs = {}
        for ino, kind in live.items():
            if kind != S_IFDIR:
                continue
            for _name, child in self.entries(ino):
                if child >= self.inodes or child == self.root:
                    return "bad directory entry", report
                if child not in live:
                    report["entries_removed"] += 1
                else:
                    refs[child] = refs.get(child, 0) + 1
        for ino in live:
            if ino == self.root:
                continue
            if refs.get(ino, 0) > 1:
                report["names_removed"] += refs[ino] - 1
            if refs.get(ino, 0) == 0:
                report["orphan_inodes"] += 1
        report["leaked_blocks"] = sum(1 for b in range(self.data_start, self.blocks)
                                      if used(b) and b not in seen)
        return None, report

    def tree(self, ino=None, prefix=""):
        ino = self.root if ino is None else ino
        for name, child in sorted(self.entries(ino)):
            mode, size, _, _ = self.inode(child)
            if mode & S_IFDIR == S_IFDIR:
                yield f"{prefix}/{name}/"
                yield from self.tree(child, f"{prefix}/{name}")
            else:
                yield f"{prefix}/{name} {size}"


def parser() -> argparse.ArgumentParser:
    """Command-line options; walkthrough.py parses the documented mkfs command with it."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=("mkfs", "ls", "tree", "cat", "df", "check"))
    parser.add_argument("image", type=Path)
    parser.add_argument("path", nargs="?", default="/")
    parser.add_argument("--size-mib", type=int, default=16)
    return parser


def main():
    args = parser().parse_args()
    if args.command == "mkfs":
        mkfs(args.image, args.size_mib)
        return
    img = Image(args.image)
    if args.command == "ls":
        for name, child in sorted(img.entries(img.lookup(args.path))):
            mode, size, _, _ = img.inode(child)
            kind = "d" if mode & S_IFDIR == S_IFDIR else "-"
            print(f"{kind} {child:4} {size:8} {name}")
    elif args.command == "tree":
        for line in img.tree():
            print(line)
    elif args.command == "cat":
        sys.stdout.buffer.write(img.contents(img.lookup(args.path)))
    elif args.command == "check":
        error, report = img.check()
        print(f"error: {error}" if error else "no fatal inconsistency", report)
        sys.exit(1 if error or any(report.values()) else 0)
    else:
        blocks, inodes = img.free()
        print(f"{img.blocks} blocks of {img.block_size} bytes, {blocks} free, {inodes} inodes free")


if __name__ == "__main__":
    main()
