//==============================================================================
// ata.rs — ATA PIO driver for the primary IDE channel, master drive
//
// The legacy IDE ports (0x1F0-0x1F7, control 0x3F6) exist on QEMU's default
// `pc` machine (PIIX). The driver uses 28-bit LBA, 512-byte sectors and
// polled PIO with the drive's interrupt disabled (nIEN): every call runs in
// syscall or boot context with interrupts off, and returns only when the
// transfer is complete. `flush` issues FLUSH CACHE; callers flush once per
// operation after their writes, so data is on the medium when it returns.
//
// Every wait is bounded; a drive that stays busy, or reports ERR or a device
// fault, makes the call fail with EIO instead of hanging the kernel.
//==============================================================================

use core::arch::asm;

const DATA: u16 = 0x1F0;
const ERROR: u16 = 0x1F1;
const SECCOUNT: u16 = 0x1F2;
const LBA0: u16 = 0x1F3;
const LBA1: u16 = 0x1F4;
const LBA2: u16 = 0x1F5;
const DRIVE: u16 = 0x1F6;
const STATUS: u16 = 0x1F7; // read
const COMMAND: u16 = 0x1F7; // write
const CONTROL: u16 = 0x3F6; // write: device control; read: alternate status

const ST_ERR: u8 = 0x01;
const ST_DRQ: u8 = 0x08;
const ST_DF: u8 = 0x20;
const ST_BSY: u8 = 0x80;

const CMD_READ: u8 = 0x20;
const CMD_WRITE: u8 = 0x30;
const CMD_FLUSH: u8 = 0xE7;
const CMD_IDENTIFY: u8 = 0xEC;

pub const SECTOR: usize = 512;
/// Upper bound on status polls per wait (each poll is one port read,
/// roughly a microsecond on real hardware, much less under KVM).
const POLL_LIMIT: u32 = 10_000_000;

/// Sectors on the detected drive; 0 when there is none.
static mut SECTORS: u32 = 0;

#[inline]
unsafe fn outb(port: u16, val: u8) {
    asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
}

#[inline]
unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    asm!("in al, dx", in("dx") port, out("al") v, options(nomem, nostack, preserves_flags));
    v
}

/// The 400 ns delay after selecting a drive or issuing a command: four
/// reads of the alternate status register.
unsafe fn delay400() {
    for _ in 0..4 {
        inb(CONTROL);
    }
}

/// Wait until BSY clears. Err on timeout, ERR or DF.
unsafe fn wait_ready() -> Result<u8, ()> {
    for _ in 0..POLL_LIMIT {
        let st = inb(STATUS);
        if st & ST_BSY == 0 {
            if st & (ST_ERR | ST_DF) != 0 {
                return Err(());
            }
            return Ok(st);
        }
    }
    Err(())
}

/// Wait until the drive wants data (BSY clear, DRQ set).
unsafe fn wait_drq() -> Result<(), ()> {
    for _ in 0..POLL_LIMIT {
        let st = inb(STATUS);
        if st & ST_BSY == 0 {
            if st & (ST_ERR | ST_DF) != 0 {
                return Err(());
            }
            if st & ST_DRQ != 0 {
                return Ok(());
            }
        }
    }
    Err(())
}

/// Detect the primary master with IDENTIFY. Returns its sector count
/// (28-bit LBA), or 0 when no ATA disk is attached.
pub unsafe fn init() -> u32 {
    outb(CONTROL, 0x02); // nIEN: no interrupts, the driver polls
    if inb(STATUS) == 0xFF {
        return 0; // floating bus: no controller or no drive
    }
    outb(DRIVE, 0xA0);
    delay400();
    outb(SECCOUNT, 0);
    outb(LBA0, 0);
    outb(LBA1, 0);
    outb(LBA2, 0);
    outb(COMMAND, CMD_IDENTIFY);
    delay400();
    if inb(STATUS) == 0 {
        return 0; // no drive
    }
    for _ in 0..POLL_LIMIT {
        if inb(STATUS) & ST_BSY == 0 {
            break;
        }
    }
    // ATAPI and SATA devices put a signature in LBA1/LBA2 and abort IDENTIFY.
    if inb(LBA1) != 0 || inb(LBA2) != 0 {
        return 0;
    }
    if wait_drq().is_err() {
        return 0;
    }
    let mut id = [0u16; 256];
    asm!("rep insw", in("dx") DATA, inout("rdi") id.as_mut_ptr() => _,
         inout("rcx") 256usize => _, options(nostack, preserves_flags));
    let sectors = id[60] as u32 | (id[61] as u32) << 16;
    SECTORS = sectors;
    sectors
}

/// Program LBA and count for a transfer of `count` (1..=255) sectors.
unsafe fn setup(lba: u32, count: usize, cmd: u8) -> Result<(), ()> {
    wait_ready()?;
    outb(DRIVE, 0xE0 | ((lba >> 24) & 0x0F) as u8);
    delay400();
    outb(SECCOUNT, count as u8);
    outb(LBA0, lba as u8);
    outb(LBA1, (lba >> 8) as u8);
    outb(LBA2, (lba >> 16) as u8);
    outb(COMMAND, cmd);
    delay400();
    Ok(())
}

fn check(lba: u32, count: usize, len: usize) -> Result<(), ()> {
    let total = unsafe { SECTORS } as u64;
    if count == 0 || count > 255 || len < count * SECTOR || lba as u64 + count as u64 > total {
        return Err(());
    }
    Ok(())
}

/// Read `count` sectors starting at `lba` into `buf`.
pub fn read(lba: u32, count: usize, buf: &mut [u8]) -> Result<(), ()> {
    check(lba, count, buf.len())?;
    unsafe {
        setup(lba, count, CMD_READ)?;
        for i in 0..count {
            wait_drq()?;
            let p = buf.as_mut_ptr().add(i * SECTOR);
            asm!("rep insw", in("dx") DATA, inout("rdi") p => _,
                 inout("rcx") SECTOR / 2 => _, options(nostack, preserves_flags));
            delay400();
        }
        let _ = inb(ERROR);
        wait_ready().map(|_| ())
    }
}

/// Write `count` sectors from `buf` starting at `lba` (the drive may still
/// cache them: see `flush`).
pub fn write(lba: u32, count: usize, buf: &[u8]) -> Result<(), ()> {
    check(lba, count, buf.len())?;
    unsafe {
        setup(lba, count, CMD_WRITE)?;
        for i in 0..count {
            wait_drq()?;
            let p = buf.as_ptr().add(i * SECTOR);
            asm!("rep outsw", in("dx") DATA, inout("rsi") p => _,
                 inout("rcx") SECTOR / 2 => _, options(nostack, preserves_flags));
            delay400();
        }
        wait_ready().map(|_| ())
    }
}

/// FLUSH CACHE: returns when every completed write is on the medium.
pub fn flush() -> Result<(), ()> {
    unsafe {
        wait_ready()?;
        outb(COMMAND, CMD_FLUSH);
        delay400();
        wait_ready().map(|_| ())
    }
}
