//==============================================================================
// vfs/diskfs.rs — VBFS, a persistent file system on the ATA disk at /data
//
// On-disk format (little-endian, 4096-byte blocks; `integration/vbfs.py`
// formats and reads the same layout on the host):
//
//   block 0            superblock: magic "VBFS0001", block size, block count,
//                      inode count, bitmap start/blocks, inode table
//                      start/blocks, first data block, root inode
//   block 1            block bitmap, bit b set = block b in use
//   blocks 2..         inode table, 64 bytes per inode
//   data_start..       file and directory data
//
//   inode (64 bytes):  mode u16 (0 = free), links u16, size u32,
//                      direct[12] u32, indirect u32, reserved u32
//   directory entry:   ino u32 (0 = empty slot), name [u8; 28] NUL-padded
//
// Inode 0 is never used; inode 1 is the root directory. Directories store no
// "." or ".." entries (readdir synthesises them). A file has 12 direct
// blocks and one indirect block of 1024 pointers: at most 4 243 456 bytes.
//
// Write policy: write-through. File data is written to the disk as it
// arrives; the bitmap and inode table are kept in memory and their changed
// sectors are written at the end of every mutating operation (sync_meta),
// followed by one drive cache flush, so everything an operation changed is
// on the medium when its system call returns. The block last read or
// written stays in DATA_BUF, so small appends do not re-read it. A power
// loss inside an operation can leak blocks or lose that operation's data;
// there is no journal. diskfs_rename orders its writes so a moved inode
// always keeps a name. Mounting runs check_and_repair: images whose blocks
// are shared, or whose pointers leave the data area, are refused (they would
// mix data between files); what a power loss can leave behind is repaired
// or reported.
//
// Every on-disk inode has one in-memory Vnode (NODES[ino]), so vnode
// references stay valid as long as the inode exists. A file or directory
// that is removed while open keeps its inode and blocks until the last
// close, as in tmpfs.
//
// Mutable statics follow the PROCESS_TABLE pattern: accessed only with
// interrupts disabled (boot or syscall context).
//==============================================================================

#![allow(static_mut_refs)]

use core::ptr;
use crate::vfs::*;
use crate::vfs::open_file::Dirent;

pub const BLOCK: usize = 4096;
const SECTORS_PER_BLOCK: usize = BLOCK / crate::ata::SECTOR;
pub const MAX_INODES: usize = 128;
const INODE_SIZE: usize = 64;
const INODES_PER_BLOCK: usize = BLOCK / INODE_SIZE;
const SECTOR: usize = crate::ata::SECTOR;
const INODES_PER_SECTOR: usize = SECTOR / INODE_SIZE;
const NDIRECT: usize = 12;
const NINDIRECT: usize = BLOCK / 4;
const MAX_FILE_BYTES: u64 = ((NDIRECT + NINDIRECT) * BLOCK) as u64;
const DIRENT_SIZE: usize = 32;
pub const NAME_MAX: usize = 27;
const ROOT_INO: u32 = 1;
/// Vnode inode numbers: INO_BASE + on-disk inode number.
const INO_BASE: u64 = 0x1000;
const MAGIC: &[u8; 8] = b"VBFS0001";

#[derive(Clone, Copy)]
#[repr(C)]
struct DiskInode {
    mode: u16,
    links: u16,
    size: u32,
    direct: [u32; NDIRECT],
    indirect: u32,
    reserved: u32,
}

const FREE_INODE: DiskInode = DiskInode {
    mode: 0, links: 0, size: 0, direct: [0; NDIRECT], indirect: 0, reserved: 0,
};

struct Super {
    total_blocks: u32,
    inode_count: u32,
    inode_start: u32,
    inode_blocks: u32,
    data_start: u32,
}

struct Node {
    /// Open file descriptions referring to this inode.
    opens: u32,
    /// Removed from its directory while open: freed at the last close.
    unlinked: bool,
    vnode: Vnode,
}

const EMPTY_NODE: Node = Node {
    opens: 0,
    unlinked: false,
    vnode: Vnode {
        ops: ptr::null(),
        mode: 0,
        ino: 0,
        size: 0,
        fs_type: FsType::DiskFS,
        data: ptr::null_mut(),
        mount: None,
    },
};

#[repr(C, align(8))]
struct Block([u8; BLOCK]);

static mut SB: Super = Super { total_blocks: 0, inode_count: 0, inode_start: 0, inode_blocks: 0, data_start: 0 };
static mut BITMAP: Block = Block([0; BLOCK]);
/// Changed 512-byte sectors of the bitmap and the inode table: metadata is
/// written back per sector, so a size update writes 512 bytes, not 4 KiB.
static mut BITMAP_DIRTY: [bool; BLOCK / SECTOR] = [false; BLOCK / SECTOR];
static mut INODES: [DiskInode; MAX_INODES] = [FREE_INODE; MAX_INODES];
static mut INODE_DIRTY: [bool; MAX_INODES / INODES_PER_SECTOR] = [false; MAX_INODES / INODES_PER_SECTOR];
static mut NODES: [Node; MAX_INODES] = [EMPTY_NODE; MAX_INODES];
/// Scratch blocks: file data, indirect pointers, directory scans, and
/// inode-table write-back (each user keeps its own, so none clobbers another).
static mut DATA_BUF: Block = Block([0; BLOCK]);
static mut META_BUF: Block = Block([0; BLOCK]);
/// Data block whose current contents are in DATA_BUF (0 = none).
static mut CACHED: u32 = 0;
/// Blocks were written since the last drive cache flush.
static mut UNFLUSHED: bool = false;
static mut IND_BUF: Block = Block([0; BLOCK]);
static mut DIR_BUF: Block = Block([0; BLOCK]);
/// Mount check: one bit per block, set when an inode references it.
static mut SEEN: Block = Block([0; BLOCK]);

static DISKFS_DIR_OPS: VnodeOps = VnodeOps {
    open:    Some(diskfs_open as VnOpen),
    close:   Some(diskfs_close as VnClose),
    read:    None,
    write:   None,
    lseek:   None,
    readdir: Some(diskfs_readdir as VnReaddir),
    ioctl:   None,
};

static DISKFS_FILE_OPS: VnodeOps = VnodeOps {
    open:    Some(diskfs_open as VnOpen),
    close:   Some(diskfs_close as VnClose),
    read:    Some(diskfs_read as VnRead),
    write:   Some(diskfs_write as VnWrite),
    lseek:   None, // generic lseek uses vnode.size for SEEK_END
    readdir: None,
    ioctl:   None,
};

//==============================================================================
// Block and metadata I/O
//==============================================================================

fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

unsafe fn read_block(b: u32, buf: &mut Block) -> Result<(), i32> {
    if b >= SB.total_blocks {
        return Err(EIO);
    }
    crate::ata::read(b * SECTORS_PER_BLOCK as u32, SECTORS_PER_BLOCK, &mut buf.0).map_err(|_| EIO)
}

unsafe fn write_block(b: u32, buf: &Block) -> Result<(), i32> {
    if b >= SB.total_blocks {
        return Err(EIO);
    }
    UNFLUSHED = true;
    crate::ata::write(b * SECTORS_PER_BLOCK as u32, SECTORS_PER_BLOCK, &buf.0).map_err(|_| EIO)
}

/// Write sectors `first..first + count` of block `b` from the same sectors
/// of `buf`. Small updates write only what changed: every 512-byte sector
/// written is a polled PIO transfer, one port access per 16-bit word.
unsafe fn write_sectors(b: u32, buf: &Block, first: usize, count: usize) -> Result<(), i32> {
    if b >= SB.total_blocks || first + count > SECTORS_PER_BLOCK {
        return Err(EIO);
    }
    UNFLUSHED = true;
    let lba = b * SECTORS_PER_BLOCK as u32 + first as u32;
    crate::ata::write(lba, count, &buf.0[first * SECTOR..]).map_err(|_| EIO)
}

/// Load data block `b` into DATA_BUF unless it is already there.
unsafe fn load_data(b: u32) -> Result<(), i32> {
    if CACHED != b {
        CACHED = 0;
        read_block(b, &mut DATA_BUF)?;
        CACHED = b;
    }
    Ok(())
}

/// A block pointer read from disk must name a data block.
unsafe fn data_block(b: u32) -> Result<u32, i32> {
    if b != 0 && (b < SB.data_start || b >= SB.total_blocks) {
        return Err(EIO);
    }
    Ok(b)
}

fn inodes_bytes(first: usize) -> *const u8 {
    unsafe { (INODES.as_ptr() as *const u8).add(first * INODE_SIZE) }
}

/// Write the dirty sectors of the inode table and the bitmap, then flush.
unsafe fn sync_meta() -> Result<(), i32> {
    for i in 0..SB.inode_blocks as usize * SECTORS_PER_BLOCK {
        if INODE_DIRTY[i] {
            ptr::copy_nonoverlapping(inodes_bytes(i * INODES_PER_SECTOR), META_BUF.0.as_mut_ptr(), SECTOR);
            let lba = (SB.inode_start as usize * SECTORS_PER_BLOCK + i) as u32;
            UNFLUSHED = true;
            crate::ata::write(lba, 1, &META_BUF.0).map_err(|_| EIO)?;
            INODE_DIRTY[i] = false;
        }
    }
    for i in 0..SECTORS_PER_BLOCK {
        if BITMAP_DIRTY[i] {
            write_sectors(1, &BITMAP, i, 1)?;
            BITMAP_DIRTY[i] = false;
        }
    }
    if UNFLUSHED {
        crate::ata::flush().map_err(|_| EIO)?;
        UNFLUSHED = false;
    }
    Ok(())
}

fn mark_inode(ino: u32) {
    unsafe { INODE_DIRTY[ino as usize / INODES_PER_SECTOR] = true; }
}

unsafe fn alloc_block() -> Result<u32, i32> {
    for b in SB.data_start..SB.total_blocks {
        let (byte, bit) = ((b / 8) as usize, b % 8);
        if BITMAP.0[byte] & (1 << bit) == 0 {
            BITMAP.0[byte] |= 1 << bit;
            BITMAP_DIRTY[byte / SECTOR] = true;
            return Ok(b);
        }
    }
    Err(ENOSPC)
}

unsafe fn free_block(b: u32) {
    if b == CACHED {
        CACHED = 0;
    }
    if b >= SB.data_start && b < SB.total_blocks {
        BITMAP.0[(b / 8) as usize] &= !(1 << (b % 8));
        BITMAP_DIRTY[(b / 8) as usize / SECTOR] = true;
    }
}

/// Free data blocks and inodes, for the mount line.
pub fn free_counts() -> (u32, u32, u32) {
    unsafe {
        let blocks = (SB.data_start..SB.total_blocks)
            .filter(|&b| BITMAP.0[(b / 8) as usize] & (1 << (b % 8)) == 0)
            .count() as u32;
        let inodes = (2..SB.inode_count as usize).filter(|&i| INODES[i].mode == 0).count() as u32;
        (SB.total_blocks, blocks, inodes)
    }
}

//==============================================================================
// Inodes and block mapping
//==============================================================================

/// Disk block holding byte `fb * BLOCK` of inode `ino`; 0 for a hole. With
/// `alloc`, a missing block (and the indirect block) is allocated; a newly
/// allocated data block is NOT zeroed on disk, the caller writes it whole.
unsafe fn bmap(ino: u32, fb: usize, alloc: bool) -> Result<u32, i32> {
    let inode = &mut INODES[ino as usize];
    if fb < NDIRECT {
        let mut b = data_block(inode.direct[fb])?;
        if b == 0 && alloc {
            b = alloc_block()?;
            inode.direct[fb] = b;
            mark_inode(ino);
        }
        return Ok(b);
    }
    let idx = fb - NDIRECT;
    if idx >= NINDIRECT {
        return Err(EFBIG);
    }
    let mut ind = data_block(inode.indirect)?;
    if ind == 0 {
        if !alloc {
            return Ok(0);
        }
        ind = alloc_block()?;
        IND_BUF.0.fill(0);
        write_block(ind, &IND_BUF)?;
        inode.indirect = ind;
        mark_inode(ino);
    } else {
        read_block(ind, &mut IND_BUF)?;
    }
    let mut b = data_block(le32(&IND_BUF.0, idx * 4))?;
    if b == 0 && alloc {
        b = alloc_block()?;
        IND_BUF.0[idx * 4..idx * 4 + 4].copy_from_slice(&b.to_le_bytes());
        write_sectors(ind, &IND_BUF, idx * 4 / SECTOR, 1)?;
    }
    Ok(b)
}

/// Free every block of `ino` and set its size to 0.
unsafe fn truncate_all(ino: u32) -> Result<(), i32> {
    let inode = &mut INODES[ino as usize];
    for slot in inode.direct.iter_mut() {
        free_block(*slot);
        *slot = 0;
    }
    if inode.indirect != 0 {
        let ind = data_block(inode.indirect)?;
        read_block(ind, &mut IND_BUF)?;
        for i in 0..NINDIRECT {
            free_block(le32(&IND_BUF.0, i * 4));
        }
        free_block(ind);
        inode.indirect = 0;
    }
    inode.size = 0;
    NODES[ino as usize].vnode.size = 0;
    mark_inode(ino);
    Ok(())
}

unsafe fn alloc_inode(mode: u16) -> Result<u32, i32> {
    for i in 2..SB.inode_count {
        if INODES[i as usize].mode == 0 {
            INODES[i as usize] = DiskInode { mode, links: 1, ..FREE_INODE };
            mark_inode(i);
            return Ok(i);
        }
    }
    Err(ENOSPC)
}

unsafe fn free_inode(ino: u32) -> Result<(), i32> {
    truncate_all(ino)?;
    INODES[ino as usize] = FREE_INODE;
    NODES[ino as usize] = EMPTY_NODE;
    mark_inode(ino);
    Ok(())
}

/// The vnode of a live inode, refreshed from the inode table.
unsafe fn vnode_for(ino: u32) -> Result<&'static mut Vnode, i32> {
    if ino == 0 || ino >= SB.inode_count || INODES[ino as usize].mode == 0 {
        return Err(EIO);
    }
    let di = INODES[ino as usize];
    let is_dir = di.mode & V_DIR == V_DIR;
    let vn = &mut NODES[ino as usize].vnode;
    vn.ops = if is_dir { ptr::addr_of!(DISKFS_DIR_OPS) } else { ptr::addr_of!(DISKFS_FILE_OPS) };
    vn.mode = di.mode;
    vn.ino = INO_BASE + ino as u64;
    vn.size = di.size as u64;
    vn.fs_type = FsType::DiskFS;
    vn.data = ino as usize as *mut ();
    Ok(vn)
}

fn ino_of(vnode: *const Vnode) -> u32 {
    unsafe { (*vnode).data as usize as u32 }
}

//==============================================================================
// File contents
//==============================================================================

/// Read up to `len` bytes at `off` into `dst`.
unsafe fn read_at(ino: u32, dst: *mut u8, len: usize, off: u64) -> Result<usize, i32> {
    let size = INODES[ino as usize].size as u64;
    if off >= size {
        return Ok(0);
    }
    let total = len.min((size - off) as usize);
    let mut done = 0usize;
    while done < total {
        let pos = off as usize + done;
        let (fb, in_block) = (pos / BLOCK, pos % BLOCK);
        let chunk = (BLOCK - in_block).min(total - done);
        let b = bmap(ino, fb, false)?;
        if b == 0 {
            ptr::write_bytes(dst.add(done), 0, chunk);
        } else {
            load_data(b)?;
            ptr::copy_nonoverlapping(DATA_BUF.0.as_ptr().add(in_block), dst.add(done), chunk);
        }
        done += chunk;
    }
    Ok(done)
}

/// Write `len` bytes from `src` at `off`, extending the file. Returns the
/// bytes written; a failure after some bytes were written ends the write
/// short (the next call reports the error).
unsafe fn write_at(ino: u32, src: *const u8, len: usize, off: u64) -> Result<usize, i32> {
    if off >= MAX_FILE_BYTES {
        return Err(EFBIG);
    }
    let total = len.min((MAX_FILE_BYTES - off) as usize);
    let mut done = 0usize;
    let mut failure = 0;
    while done < total {
        let pos = off as usize + done;
        let (fb, in_block) = (pos / BLOCK, pos % BLOCK);
        let chunk = (BLOCK - in_block).min(total - done);
        let step = (|| -> Result<(), i32> {
            let mut b = bmap(ino, fb, false)?;
            // A newly allocated block is written whole (zeros around the
            // new bytes), so no data of a deleted file survives in it;
            // otherwise only the sectors the chunk touches are written.
            let (first, count) = if b == 0 {
                b = bmap(ino, fb, true)?;
                CACHED = 0;
                DATA_BUF.0.fill(0);
                (0, SECTORS_PER_BLOCK)
            } else {
                if chunk < BLOCK {
                    load_data(b)?;
                }
                let first = in_block / SECTOR;
                (first, (in_block + chunk - 1) / SECTOR + 1 - first)
            };
            CACHED = 0; // DATA_BUF differs from the disk until the write succeeds
            ptr::copy_nonoverlapping(src.add(done), DATA_BUF.0.as_mut_ptr().add(in_block), chunk);
            write_sectors(b, &DATA_BUF, first, count)?;
            CACHED = b;
            Ok(())
        })();
        if let Err(e) = step {
            failure = e;
            break;
        }
        done += chunk;
    }
    let end = off + done as u64;
    if end > INODES[ino as usize].size as u64 {
        INODES[ino as usize].size = end as u32;
        NODES[ino as usize].vnode.size = end;
        mark_inode(ino);
    }
    sync_meta()?;
    if done == 0 && failure != 0 {
        return Err(failure);
    }
    Ok(done)
}

//==============================================================================
// Directories
//==============================================================================

/// Inode number of a VBFS directory vnode.
fn dir_ino(dir: &Vnode) -> Result<u32, i32> {
    if dir.fs_type != FsType::DiskFS || dir.mode & V_DIR != V_DIR {
        return Err(ENOTDIR);
    }
    Ok(ino_of(dir))
}

/// Call `f(offset, ino, name)` for every used entry of directory `dir`
/// until it returns true. Returns whether it stopped early.
unsafe fn dir_scan(dir: u32, mut f: impl FnMut(u64, u32, &[u8]) -> bool) -> Result<bool, i32> {
    let size = INODES[dir as usize].size as usize;
    let mut fb = 0usize;
    while fb * BLOCK < size {
        let b = bmap(dir, fb, false)?;
        if b != 0 {
            read_block(b, &mut DIR_BUF)?;
            let end = (size - fb * BLOCK).min(BLOCK);
            let mut at = 0usize;
            while at + DIRENT_SIZE <= end {
                let ino = le32(&DIR_BUF.0, at);
                if ino != 0 {
                    let raw = &DIR_BUF.0[at + 4..at + DIRENT_SIZE];
                    let n = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                    if f((fb * BLOCK + at) as u64, ino, &raw[..n]) {
                        return Ok(true);
                    }
                }
                at += DIRENT_SIZE;
            }
        }
        fb += 1;
    }
    Ok(false)
}

unsafe fn dir_find(dir: u32, name: &[u8]) -> Result<Option<(u64, u32)>, i32> {
    let mut found = None;
    dir_scan(dir, |off, ino, n| {
        if n == name {
            found = Some((off, ino));
            true
        } else {
            false
        }
    })?;
    Ok(found)
}

/// Store entry (`ino`, `name`) in the first free slot of `dir`, or append.
unsafe fn dir_add(dir: u32, name: &[u8], ino: u32) -> Result<(), i32> {
    let mut entry = [0u8; DIRENT_SIZE];
    entry[..4].copy_from_slice(&ino.to_le_bytes());
    entry[4..4 + name.len()].copy_from_slice(name);
    // Look for a slot freed by an earlier removal.
    let size = INODES[dir as usize].size as u64;
    let mut off = 0u64;
    let mut word = [0u8; 4];
    while off < size {
        read_at(dir, word.as_mut_ptr(), 4, off)?;
        if u32::from_le_bytes(word) == 0 {
            break;
        }
        off += DIRENT_SIZE as u64;
    }
    let n = write_at(dir, entry.as_ptr(), DIRENT_SIZE, off)?;
    if n != DIRENT_SIZE {
        return Err(ENOSPC);
    }
    Ok(())
}

unsafe fn dir_remove(dir: u32, off: u64) -> Result<(), i32> {
    let zero = [0u8; 4];
    write_at(dir, zero.as_ptr(), 4, off).map(|_| ())
}

unsafe fn check_name(name: &[u8]) -> Result<(), i32> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return Err(EINVAL);
    }
    if name.len() > NAME_MAX {
        return Err(ENAMETOOLONG);
    }
    Ok(())
}

fn fill_dirent(de: &mut Dirent, ino: u64, kind: u16, name: &[u8]) {
    de.d_ino = ino;
    de.d_off = 0;
    de.d_reclen = core::mem::size_of::<Dirent>() as u16;
    de.d_type = (kind >> 12) as u8;
    let n = name.len().min(255);
    de.d_name[..n].copy_from_slice(&name[..n]);
    for b in de.d_name[n..].iter_mut() {
        *b = 0;
    }
}

/// Entry `index`: 0 = ".", 1 = "..", then each used entry in disk order.
unsafe fn diskfs_readdir(vnode: *mut Vnode, dirent: *mut Dirent, index: u32) -> i32 {
    if dirent.is_null() {
        return -EFAULT;
    }
    let Ok(dir) = dir_ino(&*vnode) else { return -ENOTDIR };
    let de = &mut *dirent;
    match index {
        0 => { fill_dirent(de, (*vnode).ino, V_DIR, b"."); return 1; }
        1 => { fill_dirent(de, 0, V_DIR, b".."); return 1; }
        _ => {}
    }
    let mut want = (index - 2) as usize;
    let mut hit: Option<(u32, [u8; NAME_MAX + 1], usize)> = None;
    let scan = dir_scan(dir, |_, ino, name| {
        if want == 0 {
            let mut copy = [0u8; NAME_MAX + 1];
            let n = name.len().min(NAME_MAX + 1);
            copy[..n].copy_from_slice(&name[..n]);
            hit = Some((ino, copy, n));
            return true;
        }
        want -= 1;
        false
    });
    if let Err(e) = scan {
        return -e;
    }
    match hit {
        Some((ino, name, n)) => {
            let mode = if (ino as usize) < MAX_INODES { INODES[ino as usize].mode } else { 0 };
            let kind = if mode & V_DIR == V_DIR { V_DIR } else { V_FILE };
            fill_dirent(de, INO_BASE + ino as u64, kind, &name[..n]);
            1
        }
        None => 0,
    }
}

//==============================================================================
// Name operations (called from the VFS layer)
//==============================================================================

pub unsafe fn diskfs_lookup(dir: &Vnode, name: &[u8]) -> Result<&'static mut Vnode, i32> {
    let d = dir_ino(dir)?;
    match dir_find(d, name)? {
        Some((_, ino)) => vnode_for(ino),
        None => Err(ENOENT),
    }
}

unsafe fn new_node(dir: &Vnode, name: &[u8], mode: u16) -> Result<&'static mut Vnode, i32> {
    let d = dir_ino(dir)?;
    check_name(name)?;
    if dir_find(d, name)?.is_some() {
        return Err(EEXIST);
    }
    let ino = alloc_inode(mode)?;
    if let Err(e) = dir_add(d, name, ino) {
        let _ = free_inode(ino);
        let _ = sync_meta();
        return Err(e);
    }
    sync_meta()?;
    vnode_for(ino)
}

pub unsafe fn diskfs_create(dir: &Vnode, name: &[u8]) -> Result<&'static mut Vnode, i32> {
    new_node(dir, name, V_FILE | 0o644)
}

pub unsafe fn diskfs_mkdir(dir: &Vnode, name: &[u8]) -> Result<&'static mut Vnode, i32> {
    new_node(dir, name, V_DIR | 0o755)
}

/// Free `ino` now, or at its last close if it is still open.
unsafe fn release(ino: u32) -> Result<(), i32> {
    if NODES[ino as usize].opens == 0 {
        free_inode(ino)?;
    } else {
        NODES[ino as usize].unlinked = true;
    }
    sync_meta()
}

pub unsafe fn diskfs_unlink(dir: &Vnode, name: &[u8]) -> i32 {
    let run = || -> Result<(), i32> {
        let d = dir_ino(dir)?;
        let (off, ino) = dir_find(d, name)?.ok_or(ENOENT)?;
        if INODES[ino as usize].mode & V_DIR == V_DIR {
            return Err(EISDIR);
        }
        dir_remove(d, off)?;
        release(ino)
    };
    match run() { Ok(()) => 0, Err(e) => -e }
}

pub unsafe fn diskfs_rmdir(dir: &Vnode, name: &[u8]) -> i32 {
    let run = || -> Result<(), i32> {
        let d = dir_ino(dir)?;
        let (off, ino) = dir_find(d, name)?.ok_or(ENOENT)?;
        if INODES[ino as usize].mode & V_DIR != V_DIR {
            return Err(ENOTDIR);
        }
        if dir_scan(ino, |_, _, _| true)? {
            return Err(ENOTEMPTY);
        }
        dir_remove(d, off)?;
        release(ino)
    };
    match run() { Ok(()) => 0, Err(e) => -e }
}

/// Move entry `old_name` of `old_dir` to `new_name` in `new_dir`, replacing
/// a file with a file or an empty directory with a directory.
///
/// Write order, so a power loss never loses the moved inode's name:
///   same directory, no target   the entry's name is rewritten in place
///                               (one sector: old or new name, never neither)
///   otherwise                   the new name is written first (a new entry,
///                               or the target's entry now naming the source),
///                               then the old entry is cleared, then a
///                               replaced inode is released
/// A crash between the first two writes leaves the inode with two names;
/// the mount check keeps the first one it finds and removes the others. A
/// crash before the release leaves the replaced inode as a reported orphan.
pub unsafe fn diskfs_rename(old_dir: &Vnode, old_name: &[u8], new_dir: &Vnode, new_name: &[u8]) -> i32 {
    let run = || -> Result<(), i32> {
        let od = dir_ino(old_dir)?;
        let nd = dir_ino(new_dir)?;
        check_name(new_name)?;
        let (old_off, ino) = dir_find(od, old_name)?.ok_or(ENOENT)?;
        let is_dir = INODES[ino as usize].mode & V_DIR == V_DIR;
        match dir_find(nd, new_name)? {
            Some((_, target)) if target == ino => Ok(()),
            Some((target_off, target)) => {
                let target_dir = INODES[target as usize].mode & V_DIR == V_DIR;
                if is_dir && !target_dir {
                    return Err(ENOTDIR);
                }
                if !is_dir && target_dir {
                    return Err(EISDIR);
                }
                if target_dir && dir_scan(target, |_, _, _| true)? {
                    return Err(ENOTEMPTY);
                }
                let word = ino.to_le_bytes();
                write_at(nd, word.as_ptr(), 4, target_off)?;
                dir_remove(od, old_off)?;
                release(target)
            }
            None if od == nd => {
                let mut name = [0u8; DIRENT_SIZE - 4];
                name[..new_name.len()].copy_from_slice(new_name);
                write_at(od, name.as_ptr(), name.len(), old_off + 4)?;
                sync_meta()
            }
            None => {
                dir_add(nd, new_name, ino)?;
                dir_remove(od, old_off)?;
                sync_meta()
            }
        }
    };
    match run() { Ok(()) => 0, Err(e) => -e }
}

//==============================================================================
// Vnode operations
//==============================================================================

unsafe fn diskfs_open(vnode: *mut Vnode, flags: u32, _mode: u32) -> i32 {
    let ino = ino_of(vnode);
    NODES[ino as usize].opens += 1;
    if (*vnode).mode & V_DIR != V_DIR && flags & O_TRUNC != 0 && flags & O_ACCMODE != O_RDONLY {
        if let Err(e) = truncate_all(ino).and_then(|_| sync_meta()) {
            NODES[ino as usize].opens -= 1;
            return -e;
        }
    }
    0
}

unsafe fn diskfs_close(vnode: *mut Vnode) -> i32 {
    let ino = ino_of(vnode);
    let node = &mut NODES[ino as usize];
    node.opens = node.opens.saturating_sub(1);
    if node.unlinked && node.opens == 0 {
        if free_inode(ino).and_then(|_| sync_meta()).is_err() {
            return -EIO;
        }
    }
    0
}

unsafe fn diskfs_read(vnode: *mut Vnode, buf: *mut u8, len: usize, offset: &mut u64) -> isize {
    match read_at(ino_of(vnode), buf, len, *offset) {
        Ok(n) => {
            *offset += n as u64;
            n as isize
        }
        Err(e) => -(e as isize),
    }
}

unsafe fn diskfs_write(vnode: *mut Vnode, buf: *const u8, len: usize, offset: &mut u64) -> isize {
    match write_at(ino_of(vnode), buf, len, *offset) {
        Ok(n) => {
            *offset += n as u64;
            n as isize
        }
        Err(e) => -(e as isize),
    }
}

//==============================================================================
// Mount
//==============================================================================

/// What the mount check changed or tolerated (all zero on a clean disk).
#[derive(Default, Clone, Copy)]
pub struct CheckReport {
    /// Referenced blocks the bitmap had as free: now marked used.
    pub blocks_marked: u32,
    /// Directory entries naming a free inode: removed.
    pub entries_removed: u32,
    /// Second names of an inode (an interrupted rename): removed.
    pub names_removed: u32,
    /// Live inodes no directory names (unreachable, kept).
    pub orphan_inodes: u32,
    /// Blocks marked used that no inode references (unreachable, kept).
    pub leaked_blocks: u32,
}

static mut REPORT: CheckReport = CheckReport {
    blocks_marked: 0, entries_removed: 0, names_removed: 0, orphan_inodes: 0, leaked_blocks: 0,
};

pub fn check_report() -> CheckReport {
    unsafe { REPORT }
}

/// Record that an inode references block `b`.
unsafe fn claim(b: u32) -> Result<(), &'static str> {
    if b == 0 {
        return Ok(());
    }
    if b < SB.data_start || b >= SB.total_blocks {
        return Err("inconsistent: block pointer outside the data area");
    }
    let (byte, bit) = ((b / 8) as usize, 1u8 << (b % 8));
    if SEEN.0[byte] & bit != 0 {
        return Err("inconsistent: a block is referenced twice");
    }
    SEEN.0[byte] |= bit;
    if BITMAP.0[byte] & bit == 0 {
        BITMAP.0[byte] |= bit;
        BITMAP_DIRTY[byte / SECTOR] = true;
        REPORT.blocks_marked += 1;
    }
    Ok(())
}

/// Mount-time consistency check. The kernel trusts the bitmap when it
/// allocates and frees, so a block that two files share, or that a file
/// uses while the bitmap calls it free, would let one file's data appear in
/// another. Such images are refused; the states a power loss between a data
/// and a metadata write can leave are repaired (referenced block marked
/// free, entry naming a freed inode, second name from an interrupted
/// rename) or reported (orphan inode, leaked block).
unsafe fn check_and_repair() -> Result<(), &'static str> {
    REPORT = CheckReport::default();
    SEEN.0.fill(0);
    for ino in 1..SB.inode_count {
        let di = INODES[ino as usize];
        if di.mode == 0 {
            continue;
        }
        let kind = di.mode & 0o170000;
        if kind != V_DIR && kind != V_FILE {
            return Err("inconsistent: inode with an unknown file type");
        }
        if di.size as u64 > MAX_FILE_BYTES || (kind == V_DIR && di.size as usize % DIRENT_SIZE != 0) {
            return Err("inconsistent: impossible inode size");
        }
        for &b in di.direct.iter() {
            claim(b)?;
        }
        if di.indirect != 0 {
            claim(di.indirect)?;
            read_block(di.indirect, &mut IND_BUF).map_err(|_| "cannot read an indirect block")?;
            for i in 0..NINDIRECT {
                claim(le32(&IND_BUF.0, i * 4))?;
            }
        }
    }
    // Every live inode but the root must be named exactly once.
    let mut refs = [0u8; MAX_INODES];
    for dir in 1..SB.inode_count {
        if INODES[dir as usize].mode & 0o170000 != V_DIR {
            continue;
        }
        let mut bad = false;
        let mut stale = [0u64; 16];
        let mut nstale = 0usize;
        let scanned = dir_scan(dir, |off, ino, _| {
            if ino >= SB.inode_count || ino == ROOT_INO {
                bad = true;
                return true;
            }
            if INODES[ino as usize].mode == 0 {
                if nstale == stale.len() {
                    bad = true;
                    return true;
                }
                stale[nstale] = off;
                nstale += 1;
                return false;
            }
            refs[ino as usize] = refs[ino as usize].saturating_add(1);
            false
        });
        if scanned.is_err() {
            return Err("cannot read a directory");
        }
        if bad {
            return Err("inconsistent: bad directory entry");
        }
        for &off in &stale[..nstale] {
            dir_remove(dir, off).map_err(|_| "cannot repair a directory")?;
            REPORT.entries_removed += 1;
        }
    }
    // A rename interrupted between writing the new name and clearing the
    // old one leaves an inode with two names. Keep the first entry found
    // (directories in inode order, entries in disk order), remove the rest.
    let mut kept = [false; MAX_INODES];
    for dir in 1..SB.inode_count {
        if INODES[dir as usize].mode & 0o170000 != V_DIR {
            continue;
        }
        let mut extra = [0u64; 16];
        let mut nextra = 0usize;
        let mut full = false;
        let scanned = dir_scan(dir, |off, ino, _| {
            if refs[ino as usize] < 2 {
                return false;
            }
            if !kept[ino as usize] {
                kept[ino as usize] = true;
                return false;
            }
            if nextra == extra.len() {
                full = true;
                return true;
            }
            extra[nextra] = off;
            nextra += 1;
            false
        });
        if scanned.is_err() {
            return Err("cannot read a directory");
        }
        if full {
            return Err("inconsistent: too many duplicate names");
        }
        for &off in &extra[..nextra] {
            dir_remove(dir, off).map_err(|_| "cannot repair a directory")?;
            REPORT.names_removed += 1;
        }
    }
    for ino in 2..SB.inode_count as usize {
        if INODES[ino].mode != 0 && refs[ino] == 0 {
            REPORT.orphan_inodes += 1;
        }
    }
    for b in SB.data_start..SB.total_blocks {
        let (byte, bit) = ((b / 8) as usize, 1u8 << (b % 8));
        if BITMAP.0[byte] & bit != 0 && SEEN.0[byte] & bit == 0 {
            REPORT.leaked_blocks += 1;
        }
    }
    sync_meta().map_err(|_| "cannot write the repaired metadata")
}

/// Detect the disk, check the superblock and load the bitmap and inode
/// table. Returns the root directory, or why nothing was mounted.
pub unsafe fn diskfs_mount() -> Result<&'static mut Vnode, &'static str> {
    let sectors = crate::ata::init();
    if sectors == 0 {
        return Err("no ATA disk on the primary channel");
    }
    if crate::ata::read(0, SECTORS_PER_BLOCK, &mut DATA_BUF.0).is_err() {
        return Err("cannot read the superblock");
    }
    let sb = &DATA_BUF.0;
    if &sb[..8] != MAGIC {
        return Err("no VBFS superblock (format the image with integration/vbfs.py mkfs)");
    }
    let (block_size, total, inodes) = (le32(sb, 8), le32(sb, 12), le32(sb, 16));
    let (bitmap_start, bitmap_blocks) = (le32(sb, 20), le32(sb, 24));
    let (inode_start, inode_blocks, data_start, root) = (le32(sb, 28), le32(sb, 32), le32(sb, 36), le32(sb, 40));
    if block_size as usize != BLOCK
        || total as u64 * SECTORS_PER_BLOCK as u64 > sectors as u64
        || total as usize > BLOCK * 8
        || bitmap_start != 1 || bitmap_blocks != 1
        || inode_start != 2
        || inodes as usize > MAX_INODES
        || inodes != inode_blocks * INODES_PER_BLOCK as u32
        || data_start != inode_start + inode_blocks
        || data_start >= total
        || root != ROOT_INO
    {
        return Err("unsupported or inconsistent VBFS superblock");
    }
    SB = Super { total_blocks: total, inode_count: inodes, inode_start, inode_blocks, data_start };
    if read_block(1, &mut BITMAP).is_err() {
        return Err("cannot read the block bitmap");
    }
    for i in 0..inode_blocks {
        if read_block(inode_start + i, &mut DIR_BUF).is_err() {
            return Err("cannot read the inode table");
        }
        let dst = (INODES.as_mut_ptr() as *mut u8).add(i as usize * BLOCK);
        ptr::copy_nonoverlapping(DIR_BUF.0.as_ptr(), dst, BLOCK);
    }
    if INODES[ROOT_INO as usize].mode & 0o170000 != V_DIR {
        return Err("root inode is not a directory");
    }
    check_and_repair()?;
    vnode_for(ROOT_INO).map_err(|_| "root inode is not valid")
}
