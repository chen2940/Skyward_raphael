//! Making a block device out of part of a file, which is how the bundles a
//! phone keeps its shared libraries in are opened.

#[cfg(target_os = "android")]
pub use android::*;

pub const RAPHAEL_OLD_VENDOR: &str = "/dev/block/bootdevice/by-name/vendor";
pub const RAPHAEL_OLD_SYSTEM_OFFSET: u64 = 1536 << 20;
pub const RAPHAEL_OLD_SYSTEM_LENGTH: u64 = 3584 << 20;

pub fn matches_read_only_slice(device: (u32, u32), backing: &Path, offset: u64, length: u64) -> anyhow::Result<bool> {
    let (major, minor) = device;
    if major != 7 {
        return Ok(false);
    }
    let sys = std::path::PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
    Ok(std::fs::canonicalize(backing)? == Path::new(std::fs::read_to_string(sys.join("loop/backing_file"))?.trim())
        && std::fs::read_to_string(sys.join("loop/offset"))?.trim().parse::<u64>()? == offset
        && std::fs::read_to_string(sys.join("loop/sizelimit"))?.trim().parse::<u64>()? == length
        && std::fs::read_to_string(sys.join("ro"))?.trim() == "1")
}

use std::path::Path;

#[cfg(target_os = "android")]
mod android {
    use anyhow::{Context, Result};
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::path::{Path, PathBuf};

    const CONTROL: &str = "/dev/loop-control";

    const GET_FREE: u32 = 0x4C82;
    const CONFIGURE: u32 = 0x4C0A;
    const CLR_FD: u32 = 0x4C01;

    /// The device only ever reads. It stays pointed at the file until the
    /// recovery ends, which is as long as anything mounted from it lasts.
    const READ_ONLY: u32 = 1;

    /// Every field is a plain number or a run of bytes, so the request is
    /// made by zeroing it and filling in what matters.
    #[repr(C)]
    struct Info {
        device: u64,
        inode: u64,
        rdevice: u64,
        offset: u64,
        size_limit: u64,
        number: u32,
        encrypt_type: u32,
        encrypt_key_size: u32,
        flags: u32,
        file_name: [u8; 64],
        crypt_name: [u8; 64],
        encrypt_key: [u8; 32],
        init: [u64; 2],
    }

    #[repr(C)]
    struct Config {
        fd: u32,
        block_size: u32,
        info: Info,
        reserved: [u64; 8],
    }

    /// Open `file` from `offset` for `length` bytes as a read-only loop device.
    pub fn attach(file: &Path, offset: u64, length: u64) -> Result<PathBuf> {
        attach_mode(file, offset, length, true)
    }

    /// Open `file` from `offset` for `length` bytes as a writable loop device.
    pub fn attach_rw(file: &Path, offset: u64, length: u64) -> Result<PathBuf> {
        attach_mode(file, offset, length, false)
    }

    /// Detach a loop device previously returned by [`attach`] or [`attach_rw`].
    /// Tolerates `ENXIO` ("No such device or address") which occurs when a
    /// child script (e.g. LineageOS/crDroid `backuptool.sh`'s `umount`) already
    /// detached the loop device via `LOOP_CLR_FD` before we close it.
    pub fn detach(device_path: &Path) -> Result<()> {
        let device = File::options()
            .read(true)
            .write(true)
            .open(device_path)
            .with_context(|| format!("open {}", device_path.display()))?;
        if unsafe { libc::ioctl(device.as_raw_fd(), CLR_FD as libc::Ioctl) } < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENXIO) {
                return Ok(());
            }
            return Err(err).with_context(|| format!("detach {}", device_path.display()));
        }
        Ok(())
    }

    fn attach_mode(file: &Path, offset: u64, length: u64, readonly: bool) -> Result<PathBuf> {
        let backing = File::options()
            .read(true)
            .write(!readonly)
            .open(file)
            .with_context(|| format!("open {}", file.display()))?;
        let control = File::open(CONTROL).with_context(|| format!("open {CONTROL}"))?;
        let number = unsafe { libc::ioctl(control.as_raw_fd(), GET_FREE as libc::Ioctl) };
        if number < 0 {
            return Err(std::io::Error::last_os_error()).context("ask for a free loop device");
        }
        let path = free_device(number as u32)?;
        let device = File::options()
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        let mut config: Config = unsafe { std::mem::zeroed() };
        config.fd = backing.as_raw_fd() as u32;
        config.info.offset = offset;
        config.info.size_limit = length;
        config.info.flags = if readonly { READ_ONLY } else { 0 };
        if unsafe { libc::ioctl(device.as_raw_fd(), CONFIGURE as libc::Ioctl, &mut config) } < 0 {
            return Err(std::io::Error::last_os_error()).with_context(|| format!("point {} at {}", path.display(), file.display()));
        }
        Ok(path)
    }

    /// Where the kernel put the loop device it just handed out: Android
    /// keeps its block devices in their own directory.
    fn free_device(number: u32) -> Result<PathBuf> {
        for dir in ["/dev/block", "/dev"] {
            let path = Path::new(dir).join(format!("loop{number}"));
            if path.exists() {
                return Ok(path);
            }
        }
        anyhow::bail!("the kernel handed out loop device {number}, which is in neither /dev/block nor /dev")
    }
}
