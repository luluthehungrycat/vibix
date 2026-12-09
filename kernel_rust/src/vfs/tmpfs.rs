//==============================================================================
// vfs/tmpfs.rs — Writable in-memory file system mounted at /tmp
//
// A tree of directories and regular files. File contents live in PMM pages
// (one page array per file), so the pages a file uses are visible in the
// PMM free-page count and return to it when the file is truncated or its
// last reference goes away.
//
// Lifetime: a node is freed when it is both unlinked (no name) and closed
// (no open file description references it), so a process can keep reading
// a file another process removed — the usual UNIX rule. A directory can only
// be removed when empty.
//
// Every node (file or directory) records its parent: a slot index, or
// ROOT_PARENT for /tmp itself. Inode numbers encode the slot
// (TMPFS_INO_BASE + 1 + slot), so a directory vnode identifies its children.
//
// Limits (all checked, never silently exceeded):
//   TMPFS_MAX_FILES      files and directories in /tmp         -> ENOSPC
//   TMPFS_NAME_MAX       bytes per file name                   -> ENAMETOOLONG
//   TMPFS_FILE_PAGES     pages per file (256 KiB)              -> EFBIG
//   TMPFS_QUOTA_PAGES    pages for all files together (2 MiB)  -> ENOSPC
//
// Pages must lie below USER_CODE_ADDR (32 MiB): the kernel reaches physical
// memory only through the low identity map. The PMM allocates first fit from
// low addresses; a page above the limit is returned and reported as ENOSPC.
//
// Mutable statics follow the PROCESS_TABLE pattern: accessed only with
// interrupts disabled (syscall context).
//==============================================================================

use core::ptr;
use crate::vfs::*;
use crate::vfs::open_file::Dirent;

pub const TMPFS_MAX_FILES: usize = 32;
pub const TMPFS_NAME_MAX: usize = 63;
pub const TMPFS_FILE_PAGES: usize = 64;
pub const TMPFS_QUOTA_PAGES: usize = 512;

const PAGE: usize = crate::pmm::PMM_PAGE_SIZE;
/// Highest exclusive physical address the kernel identity map covers.
const IDENTITY_LIMIT: usize = 0x0200_0000;
/// Inode numbers: root is TMPFS_INO_BASE, files follow.
const TMPFS_INO_BASE: u64 = 0x100;
/// Parent id of entries directly in /tmp.
const ROOT_PARENT: usize = usize::MAX;

//==============================================================================
// Node table
//==============================================================================

struct TmpNode {
    /// Slot holds a file (named, open, or both).
    used: bool,
    /// The node has a name in its parent directory.
    linked: bool,
    is_dir: bool,
    /// Slot of the parent directory, or ROOT_PARENT.
    parent: usize,
    /// Open file descriptions referring to this file.
    opens: u32,
    name: [u8; TMPFS_NAME_MAX + 1],
    name_len: usize,
    /// Data pages (identity-mapped kernel addresses), 0 = hole/not allocated.
    pages: [usize; TMPFS_FILE_PAGES],
    vnode: Vnode,
}

const EMPTY_NODE: TmpNode = TmpNode {
    used: false,
    linked: false,
    is_dir: false,
    parent: ROOT_PARENT,
    opens: 0,
    name: [0; TMPFS_NAME_MAX + 1],
    name_len: 0,
    pages: [0; TMPFS_FILE_PAGES],
    vnode: Vnode {
        ops: ptr::null(),
        mode: 0,
        ino: 0,
        size: 0,
        fs_type: FsType::TmpFS,
        data: ptr::null_mut(),
        mount: None,
    },
};

static mut NODES: [TmpNode; TMPFS_MAX_FILES] = [EMPTY_NODE; TMPFS_MAX_FILES];
static mut PAGES_USED: usize = 0;
static mut TMP_ROOT: Vnode = unsafe { core::mem::zeroed() };

static TMPFS_DIR_OPS: VnodeOps = VnodeOps {
    open:    Some(tmpfs_dir_open as VnOpen),
    close:   Some(tmpfs_dir_close as VnClose),
    read:    None,
    write:   None,
    lseek:   None,
    readdir: Some(tmpfs_readdir as VnReaddir),
    ioctl:   None,
};

static TMPFS_FILE_OPS: VnodeOps = VnodeOps {
    open:    Some(tmpfs_open as VnOpen),
    close:   Some(tmpfs_close as VnClose),
    read:    Some(tmpfs_read as VnRead),
    write:   Some(tmpfs_write as VnWrite),
    lseek:   None, // generic lseek uses vnode.size for SEEK_END
    readdir: None,
    ioctl:   None,
};

#[allow(static_mut_refs)]
unsafe fn node_of(vnode: *mut Vnode) -> &'static mut TmpNode {
    &mut *((*vnode).data as *mut TmpNode)
}

//==============================================================================
// Page management
//==============================================================================

/// Allocate one zeroed, identity-mapped page charged to the tmpfs quota.
unsafe fn alloc_page() -> Result<usize, i32> {
    if PAGES_USED >= TMPFS_QUOTA_PAGES {
        return Err(ENOSPC);
    }
    let pmm = crate::pmm::global_pmm();
    let page = pmm.alloc();
    if page.is_null() {
        return Err(ENOSPC);
    }
    if page as usize + PAGE > IDENTITY_LIMIT {
        pmm.free(page);
        return Err(ENOSPC);
    }
    ptr::write_bytes(page, 0, PAGE);
    PAGES_USED += 1;
    Ok(page as usize)
}

/// Free every page at or beyond `keep` and set the size to `new_size`.
/// The tail of the last kept page is zeroed so a later extension reads zeros.
unsafe fn truncate(node: &mut TmpNode, new_size: u64) {
    let keep = (new_size as usize + PAGE - 1) / PAGE;
    let pmm = crate::pmm::global_pmm();
    for slot in node.pages.iter_mut().skip(keep) {
        if *slot != 0 {
            pmm.free(*slot as *mut u8);
            *slot = 0;
            PAGES_USED -= 1;
        }
    }
    let tail = new_size as usize % PAGE;
    if tail != 0 && node.pages[keep - 1] != 0 {
        ptr::write_bytes((node.pages[keep - 1] + tail) as *mut u8, 0, PAGE - tail);
    }
    node.vnode.size = new_size;
}

/// Release a file that has neither a name nor an open description.
unsafe fn release_if_unused(node: &mut TmpNode) {
    if node.used && !node.linked && node.opens == 0 {
        truncate(node, 0);
        node.used = false;
        node.name_len = 0;
    }
}

//==============================================================================
// Directory operations
//==============================================================================

/// /tmp itself has no node (`data` is null); subdirectories count opens like
/// files so a removed directory that is still open stays valid.
unsafe fn tmpfs_dir_open(vnode: *mut Vnode, _flags: u32, _mode: u32) -> i32 {
    if !(*vnode).data.is_null() {
        node_of(vnode).opens += 1;
    }
    0
}

unsafe fn tmpfs_dir_close(vnode: *mut Vnode) -> i32 {
    if !(*vnode).data.is_null() {
        let node = node_of(vnode);
        node.opens = node.opens.saturating_sub(1);
        release_if_unused(node);
    }
    0
}

/// Parent id that the children of directory `dir` record.
fn dir_id(dir: &Vnode) -> Result<usize, i32> {
    if dir.fs_type != FsType::TmpFS || dir.mode & V_DIR != V_DIR {
        return Err(ENOTDIR);
    }
    if dir.ino == TMPFS_INO_BASE {
        Ok(ROOT_PARENT)
    } else {
        Ok((dir.ino - TMPFS_INO_BASE - 1) as usize)
    }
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

/// Entry `index`: 0 = ".", 1 = "..", then each linked child in slot order.
#[allow(static_mut_refs)]
unsafe fn tmpfs_readdir(vnode: *mut Vnode, dirent: *mut Dirent, index: u32) -> i32 {
    if dirent.is_null() {
        return -EFAULT;
    }
    let Ok(id) = dir_id(&*vnode) else { return -ENOTDIR };
    let de = &mut *dirent;
    match index {
        0 => { fill_dirent(de, (*vnode).ino, V_DIR, b"."); return 1; }
        1 => { fill_dirent(de, 0, V_DIR, b".."); return 1; }
        _ => {}
    }
    let mut want = (index - 2) as usize;
    for node in NODES.iter() {
        if node.used && node.linked && node.parent == id {
            if want == 0 {
                let kind = if node.is_dir { V_DIR } else { V_FILE };
                fill_dirent(de, node.vnode.ino, kind, &node.name[..node.name_len]);
                return 1;
            }
            want -= 1;
        }
    }
    0
}

/// Find a linked entry by name in directory `dir`.
#[allow(static_mut_refs)]
pub unsafe fn tmpfs_lookup(dir: &Vnode, name: &[u8]) -> Result<&'static mut Vnode, i32> {
    let id = dir_id(dir)?;
    for node in NODES.iter_mut() {
        if node.used && node.linked && node.parent == id && &node.name[..node.name_len] == name {
            return Ok(&mut node.vnode);
        }
    }
    Err(ENOENT)
}

/// Create an empty regular file `name` in directory `dir`.
pub unsafe fn tmpfs_create(dir: &Vnode, name: &[u8]) -> Result<&'static mut Vnode, i32> {
    new_node(dir, name, false)
}

/// Create an empty directory `name` in directory `dir`.
pub unsafe fn tmpfs_mkdir(dir: &Vnode, name: &[u8]) -> Result<&'static mut Vnode, i32> {
    new_node(dir, name, true)
}

#[allow(static_mut_refs)]
unsafe fn new_node(dir: &Vnode, name: &[u8], is_dir: bool) -> Result<&'static mut Vnode, i32> {
    let parent = dir_id(dir)?;
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
        return Err(EINVAL);
    }
    if name.len() > TMPFS_NAME_MAX {
        return Err(ENAMETOOLONG);
    }
    if tmpfs_lookup(dir, name).is_ok() {
        return Err(EEXIST);
    }
    let slot = NODES.iter().position(|n| !n.used).ok_or(ENOSPC)?;
    let node = &mut NODES[slot];
    node.used = true;
    node.linked = true;
    node.is_dir = is_dir;
    node.parent = parent;
    node.opens = 0;
    node.name[..name.len()].copy_from_slice(name);
    node.name_len = name.len();
    node.pages = [0; TMPFS_FILE_PAGES];
    let node_ptr = node as *mut TmpNode as *mut ();
    node.vnode = Vnode {
        ops: if is_dir { ptr::addr_of!(TMPFS_DIR_OPS) } else { ptr::addr_of!(TMPFS_FILE_OPS) },
        mode: if is_dir { V_DIR | 0o755 } else { V_FILE | 0o644 },
        ino: TMPFS_INO_BASE + 1 + slot as u64,
        size: 0,
        fs_type: FsType::TmpFS,
        data: node_ptr,
        mount: None,
    };
    Ok(&mut node.vnode)
}

/// Remove the file name `name` from `dir`. The data stays until the last close.
pub unsafe fn tmpfs_unlink(dir: &Vnode, name: &[u8]) -> i32 {
    let vnode = match tmpfs_lookup(dir, name) {
        Ok(vn) => vn,
        Err(e) => return -e,
    };
    let node = node_of(vnode);
    if node.is_dir {
        return -EISDIR;
    }
    node.linked = false;
    release_if_unused(node);
    0
}

/// Remove the empty directory `name` from `dir`.
#[allow(static_mut_refs)]
pub unsafe fn tmpfs_rmdir(dir: &Vnode, name: &[u8]) -> i32 {
    let vnode = match tmpfs_lookup(dir, name) {
        Ok(vn) => vn,
        Err(e) => return -e,
    };
    let node = node_of(vnode);
    if !node.is_dir {
        return -ENOTDIR;
    }
    let slot = (node.vnode.ino - TMPFS_INO_BASE - 1) as usize;
    if NODES.iter().any(|n| n.used && n.linked && n.parent == slot) {
        return -ENOTEMPTY;
    }
    node.linked = false;
    release_if_unused(node);
    0
}

/// Move entry `old_name` of `old_dir` to `new_name` in `new_dir`, replacing
/// a file with a file or an empty directory with a directory. A replaced
/// file that is still open keeps its data until the last close. The VFS
/// layer has checked that a directory does not move into itself.
#[allow(static_mut_refs)]
pub unsafe fn tmpfs_rename(old_dir: &Vnode, old_name: &[u8], new_dir: &Vnode, new_name: &[u8]) -> i32 {
    let parent = match dir_id(new_dir) {
        Ok(p) => p,
        Err(e) => return -e,
    };
    if new_name.is_empty() || new_name == b"." || new_name == b".." || new_name.contains(&b'/') {
        return -EINVAL;
    }
    if new_name.len() > TMPFS_NAME_MAX {
        return -ENAMETOOLONG;
    }
    let source_vn: *mut Vnode = match tmpfs_lookup(old_dir, old_name) {
        Ok(vn) => vn,
        Err(e) => return -e,
    };
    let source_is_dir = node_of(source_vn).is_dir;
    if let Ok(vn) = tmpfs_lookup(new_dir, new_name) {
        let target_vn: *mut Vnode = vn;
        if target_vn == source_vn {
            return 0; // compare before taking a second &mut to one node
        }
        let target = node_of(target_vn);
        if source_is_dir && !target.is_dir {
            return -ENOTDIR;
        }
        if !source_is_dir && target.is_dir {
            return -EISDIR;
        }
        if target.is_dir {
            let slot = (target.vnode.ino - TMPFS_INO_BASE - 1) as usize;
            if NODES.iter().any(|n| n.used && n.linked && n.parent == slot) {
                return -ENOTEMPTY;
            }
        }
        target.linked = false;
        release_if_unused(target);
    }
    let source = node_of(source_vn);
    source.parent = parent;
    source.name[..new_name.len()].copy_from_slice(new_name);
    source.name_len = new_name.len();
    0
}

//==============================================================================
// File operations
//==============================================================================

unsafe fn tmpfs_open(vnode: *mut Vnode, flags: u32, _mode: u32) -> i32 {
    let node = node_of(vnode);
    node.opens += 1;
    if flags & O_TRUNC != 0 && flags & O_ACCMODE != O_RDONLY {
        truncate(node, 0);
    }
    0
}

unsafe fn tmpfs_close(vnode: *mut Vnode) -> i32 {
    let node = node_of(vnode);
    node.opens = node.opens.saturating_sub(1);
    release_if_unused(node);
    0
}

unsafe fn tmpfs_read(vnode: *mut Vnode, buf: *mut u8, len: usize, offset: &mut u64) -> isize {
    let node = node_of(vnode);
    let size = node.vnode.size;
    if *offset >= size {
        return 0;
    }
    let total = len.min((size - *offset) as usize);
    let mut done = 0usize;
    while done < total {
        let pos = *offset as usize + done;
        let (page_idx, in_page) = (pos / PAGE, pos % PAGE);
        let chunk = (PAGE - in_page).min(total - done);
        let page = node.pages[page_idx];
        if page == 0 {
            ptr::write_bytes(buf.add(done), 0, chunk); // hole from a seek past the end
        } else {
            ptr::copy_nonoverlapping((page + in_page) as *const u8, buf.add(done), chunk);
        }
        done += chunk;
    }
    *offset += done as u64;
    done as isize
}

unsafe fn tmpfs_write(vnode: *mut Vnode, buf: *const u8, len: usize, offset: &mut u64) -> isize {
    let node = node_of(vnode);
    let limit = TMPFS_FILE_PAGES * PAGE;
    if *offset as usize >= limit {
        return -(EFBIG as isize);
    }
    let total = len.min(limit - *offset as usize);
    let mut done = 0usize;
    while done < total {
        let pos = *offset as usize + done;
        let (page_idx, in_page) = (pos / PAGE, pos % PAGE);
        if node.pages[page_idx] == 0 {
            match alloc_page() {
                Ok(page) => node.pages[page_idx] = page,
                Err(e) => {
                    if done == 0 {
                        return -(e as isize);
                    }
                    break; // short write; the next call reports the error
                }
            }
        }
        let chunk = (PAGE - in_page).min(total - done);
        ptr::copy_nonoverlapping(buf.add(done), (node.pages[page_idx] + in_page) as *mut u8, chunk);
        done += chunk;
    }
    *offset += done as u64;
    if *offset > node.vnode.size {
        node.vnode.size = *offset;
    }
    done as isize
}

//==============================================================================
// Initialisation
//==============================================================================

/// Initialise the tmpfs root directory and return it for mounting.
#[allow(static_mut_refs)]
pub unsafe fn tmpfs_init() -> &'static mut Vnode {
    ptr::write(&mut TMP_ROOT, Vnode {
        ops: ptr::addr_of!(TMPFS_DIR_OPS),
        mode: V_DIR | 0o777,
        ino: TMPFS_INO_BASE,
        size: 0,
        fs_type: FsType::TmpFS,
        data: ptr::null_mut(),
        mount: None,
    });
    &mut TMP_ROOT
}
