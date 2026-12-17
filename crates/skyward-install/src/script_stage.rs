use anyhow::{Context, Result, ensure};
use std::ffi::{CStr, CString};
use std::fs::DirBuilder;
use std::fs;
use std::io::{self, ErrorKind};
#[cfg(any(target_os = "android", test))]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(target_os = "android")]
use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path};
use std::ptr::null;

#[cfg(any(target_os = "android", test))]
fn installer_fstab(mounts: &[crate::RaphaelInstallMount]) -> Result<String> {
    let mut table = String::new();
    let mut points = std::collections::BTreeSet::new();
    let mut devices = std::collections::BTreeSet::new();
    for mount in mounts {
        let point = mount.point;
        ensure!(matches!(point, "/system_root" | "/vendor" | "/product" | "/system_ext" | "/odm"),
            "unexpected installer fstab target: {point}");
        ensure!(points.insert(point) && devices.insert(&mount.device), "duplicate installer fstab entry for {point}");
        let device = mount.device.to_str().context("non-UTF-8 ZIP installer device path")?;
        ensure!(mount.device.starts_with("/dev/block") && mount.device.components().all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            && !device.bytes().any(|b| b.is_ascii_whitespace() || matches!(b, b'\\' | b'#')), "invalid ZIP installer device path");
        let options = match mount.filesystem.as_str() {
            "ext4" => "ro,noload,nodev,nosuid",
            "erofs" => "ro,nodev,nosuid",
            "f2fs" => "ro,norecovery,nodev,nosuid",
            other => anyhow::bail!("unsupported ZIP installer filesystem for {point}: {other}"),
        };
        table.push_str(&format!("{device} {point} {} {options} 0 0\n", mount.filesystem));
    }
    Ok(table)
}

#[cfg(test)]
#[test]
fn installer_table_supports_partial_layouts_but_rejects_unrelated_targets() -> Result<()> {
    let mount = |point, device: &str, filesystem: &str| crate::RaphaelInstallMount {
        point, device: device.into(), filesystem: filesystem.into(),
    };
    assert_eq!(installer_fstab(&[])?, "");
    assert_eq!(installer_fstab(&[mount("/vendor", "/dev/block/dm-3", "erofs")])?,
        "/dev/block/dm-3 /vendor erofs ro,nodev,nosuid 0 0\n");
    assert!(installer_fstab(&[mount("/data", "/dev/block/dm-3", "f2fs")]).is_err());
    assert!(installer_fstab(&[mount("/product", "/dev/block/dm-3 /data", "erofs")]).is_err());
    assert!(installer_fstab(&[mount("/product", "/dev/block/dm-3", "erofs"), mount("/product", "/dev/block/dm-4", "erofs")]).is_err());
    Ok(())
}

#[cfg(target_os = "android")]
pub(crate) struct InstallerFstab {
    _file: tempfile::NamedTempFile,
    source: CString,
}

#[cfg(target_os = "android")]
impl InstallerFstab {
    const TARGET: &'static CStr = c"/system/etc/fstab";

    pub(crate) fn prepare(mounts: &[crate::RaphaelInstallMount]) -> Result<Self> {
        use std::io::Write;
        let table = installer_fstab(mounts)?;
        let target = Path::new("/system/etc/fstab");
        ensure!(fs::symlink_metadata(target)?.is_file() && fs::canonicalize("/etc/fstab")? == target,
            "unexpected recovery path for the installer fstab");
        let mut file = tempfile::Builder::new().prefix(".installer-fstab-").tempfile_in("/skyward/run")?;
        file.write_all(table.as_bytes())?;
        file.as_file().set_permissions(fs::Permissions::from_mode(0o644))?;
        for mount in mounts {
            if !Path::new(mount.point).exists() {
                let _ = fs::create_dir_all(mount.point);
            }
        }
        let source = CString::new(file.path().as_os_str().as_encoded_bytes())?;
        Ok(Self { _file: file, source })
    }

    /// Called after making the updater's mount namespace private.
    pub(crate) fn enter(&self) -> io::Result<()> {
        if unsafe { libc::mount(self.source.as_ptr(), Self::TARGET.as_ptr(), null(), libc::MS_BIND, null()) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "android")]
pub(crate) struct BlockOtaCache {
    mount: Option<(CString, CString)>,
}

#[cfg(target_os = "android")]
impl BlockOtaCache {
    pub(crate) fn prepare() -> Result<Self> {
        let target = Path::new("/cache");
        let device = Path::new(skyward_block::BY_NAME).join("cache");
        let meta = device.metadata().with_context(|| format!("inspect {}", device.display()))?;
        ensure!(meta.file_type().is_block_device(), "{} is not a block device", device.display());
        ensure!(target.symlink_metadata()?.is_dir(), "/cache must be a directory");
        if let Some(visible) = skyward_block::mount::visible(target)? {
            let id = meta.rdev() as libc::dev_t;
            ensure!(visible.device == (libc::major(id) as u32, libc::minor(id) as u32)
                && visible.root == Path::new("/"), "an unrelated filesystem is mounted at /cache");
            ensure!(!visible.read_only, "/cache is mounted read-only");
            return Ok(Self { mount: None });
        }
        let filesystem = skyward_block::probe::filesystem(&device)?;
        let filesystem = match filesystem.as_deref() {
            Some("ext4") => c"ext4",
            Some("f2fs") => c"f2fs",
            _ => anyhow::bail!("no supported writable filesystem on {} ({filesystem:?})", device.display()),
        };
        Ok(Self { mount: Some((CString::new(device.as_os_str().as_encoded_bytes())?, filesystem.to_owned())) })
    }

    pub(crate) fn action(&self) -> &'static str {
        if self.mount.is_some() { "mount physical Cache" } else { "reuse mounted physical Cache" }
    }

    // Runs after unshare and before exec. Never mount Cache in the Recovery
    // namespace or fall back to RAM: a retried OTA may need its previous stash.
    pub(crate) fn enter(&self) -> io::Result<()> {
        enter_block_ota_cache(c"/cache", self.mount.as_ref().map(|(device, fs)| (device.as_c_str(), fs.as_c_str())))
    }
}

fn enter_block_ota_cache(target: &CStr, mount: Option<(&CStr, &CStr)>) -> io::Result<()> {
    if let Some((device, filesystem)) = mount
        && unsafe { libc::mount(device.as_ptr(), target.as_ptr(), filesystem.as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOATIME, null()) } != 0
    {
        return Err(io::Error::last_os_error());
    }
    recovery_directory(target)
}

fn recovery_directory(cache: &CStr) -> io::Result<()> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let cache_fd = unsafe { libc::open(cache.as_ptr(), flags) };
    if cache_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let cache = unsafe { OwnedFd::from_raw_fd(cache_fd) };
    let recovery = c"recovery";
    if unsafe { libc::mkdirat(cache.as_raw_fd(), recovery.as_ptr(), 0o700) } != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    let fd = unsafe { libc::openat(cache.as_raw_fd(), recovery.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let recovery = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(recovery.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { stat.assume_init() }.f_flag & libc::ST_RDONLY != 0 {
        return Err(io::Error::from_raw_os_error(libc::EROFS));
    }
    Ok(())
}

pub(crate) struct RecoveryShell {
    source: CString,
    targets: Vec<CString>,
}

impl RecoveryShell {
    pub(crate) fn prepare(source: &Path, system_sh: &Path, sbin_sh: &Path) -> Result<Self> {
        // Do not bind over a symlink target shared with unrelated applets.
        let executable = |path: &Path| -> Result<()> {
            let meta = fs::symlink_metadata(path).with_context(|| format!("inspect shell {}", path.display()))?;
            ensure!(meta.is_file() && meta.permissions().mode() & 0o111 != 0, "not a standalone executable shell: {}", path.display());
            Ok(())
        };
        executable(source)?;
        executable(system_sh)?;
        let mut targets = vec![CString::new(system_sh.as_os_str().as_encoded_bytes())?];
        if fs::canonicalize(sbin_sh)? != fs::canonicalize(system_sh)? {
            executable(sbin_sh)?;
            targets.push(CString::new(sbin_sh.as_os_str().as_encoded_bytes())?);
        }
        Ok(Self { source: CString::new(source.as_os_str().as_encoded_bytes())?, targets })
    }

    /// Must be called in the installer's private mount namespace.
    pub(crate) fn enter(&self) -> io::Result<()> {
        for target in &self.targets {
            if unsafe { libc::mount(self.source.as_ptr(), target.as_ptr(), null(), libc::MS_BIND, null()) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

pub(crate) struct ExecutableStage {
    directory: CString,
    flags: libc::c_ulong,
}

#[cfg(target_os = "android")]
pub(crate) struct InstallScratch {
    _directory: tempfile::TempDir,
    mount: ScratchMount,
}

#[cfg(target_os = "android")]
#[derive(Clone)]
pub(crate) struct ScratchMount {
    source: CString,
    flags: libc::c_ulong,
}

#[cfg(target_os = "android")]
impl InstallScratch {
    pub(crate) fn data(required: u64) -> Result<Self> {
        let volume = Path::new("/data");
        let mounted = skyward_block::mount::visible(volume)?.context("open Data before installing this Raphael ROM")?;
        ensure!(!mounted.read_only && mounted.root == Path::new("/") && matches!(mounted.filesystem.as_str(), "ext4" | "f2fs")
            && fs::canonicalize(volume)? == volume, "this Raphael ROM needs writable physical storage at /data");
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(c"/data".as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error()).context("read available space for the Raphael installer");
        }
        let stat = unsafe { stat.assume_init() };
        let free = u128::from(stat.f_bavail) * u128::from(stat.f_frsize);
        ensure!(free >= u128::from(required) + 64 * 1024 * 1024, "not enough free space on /data for the Raphael installer's unpacked files");
        let target = Path::new("/tmp/install");
        match fs::create_dir(target) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).context("create the Raphael installer mountpoint"),
        }
        ensure!(target.symlink_metadata()?.is_dir() && fs::canonicalize(target)? == target
            && !skyward_block::mount::is_mount_point(target)?, "unexpected existing path at /tmp/install");
        let directory = tempfile::Builder::new().prefix(".skyward-rom-").tempdir_in(volume)?;
        let source = CString::new(directory.path().as_os_str().as_encoded_bytes())?;
        let flags = exec_flags(mount_flags(&source)?);
        Ok(Self { _directory: directory, mount: ScratchMount { source, flags } })
    }

    pub(crate) fn mount(&self) -> ScratchMount { self.mount.clone() }
}

#[cfg(target_os = "android")]
impl ScratchMount {
    pub(crate) fn enter(&self) -> io::Result<()> {
        let target = c"/tmp/install";
        if unsafe { libc::mount(self.source.as_ptr(), target.as_ptr(), null(), libc::MS_BIND, null()) } != 0
            || unsafe { libc::mount(null(), target.as_ptr(), null(), self.flags, null()) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let flags = mount_flags(target)?;
        if flags & (libc::ST_RDONLY | libc::ST_NOEXEC) != 0
            || flags & (libc::ST_NOSUID | libc::ST_NODEV) != (libc::ST_NOSUID | libc::ST_NODEV)
        {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        Ok(())
    }

}

enum StageVolume {
    ReadOnly,
    Executable,
    NeedsBind(ExecutableStage),
}

fn is_tmpfs(path: &Path) -> Result<bool> {
    let target = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(target.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("identify filesystem at {}", path.display()));
    }
    Ok(unsafe { stat.assume_init() }.f_type == libc::TMPFS_MAGIC as _)
}

impl ExecutableStage {
    pub(crate) fn magisk(data: Option<&Path>, cache: Option<&Path>) -> Result<Option<Self>> {
        for (volume, name) in [(data, "adb"), (cache, "data_adb")] {
            let Some(volume) = volume else { continue };
            if name == "adb" && is_tmpfs(volume)? {
                continue;
            }
            match Self::prepare(volume, name)
                .with_context(|| format!("prepare the Magisk work directory under {}", volume.display()))?
            {
                StageVolume::ReadOnly => continue,
                StageVolume::Executable => return Ok(None),
                StageVolume::NeedsBind(stage) => return Ok(Some(stage)),
            }
        }
        Ok(None)
    }

    fn prepare(volume: &Path, name: &str) -> Result<StageVolume> {
        let mut components = Path::new(name).components();
        ensure!(matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none(),
            "expected one staging directory name");
        let metadata = volume.symlink_metadata()?;
        ensure!(metadata.is_dir(), "the staging volume is not a directory");
        let flags = mount_flags(&CString::new(volume.as_os_str().as_encoded_bytes())?)?;
        if flags & libc::ST_RDONLY != 0 {
            return Ok(StageVolume::ReadOnly);
        }
        if flags & libc::ST_NOEXEC == 0 {
            return Ok(StageVolume::Executable);
        }
        let path = volume.join(name);
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).with_context(|| format!("create {}", path.display())),
        }
        let stage = path.symlink_metadata()?;
        ensure!(stage.is_dir() && stage.dev() == metadata.dev() && stage.uid() == 0 && stage.mode() & 0o022 == 0,
            "{} is not a protected directory on the staging volume", path.display());
        let directory = CString::new(path.as_os_str().as_encoded_bytes())?;
        let stage_flags = mount_flags(&directory)?;
        ensure!(stage_flags & libc::ST_RDONLY == 0 && stage_flags & libc::ST_NOEXEC != 0,
            "{} has unexpected mount permissions", path.display());
        Ok(StageVolume::NeedsBind(Self { directory, flags: exec_flags(stage_flags) }))
    }

    pub(crate) fn path(&self) -> &CStr {
        &self.directory
    }

    pub(crate) fn enter(&self) -> io::Result<()> {
        let path = self.directory.as_ptr();
        if unsafe { libc::mount(path, path, null(), libc::MS_BIND, null()) } != 0
            || unsafe { libc::mount(null(), path, null(), self.flags, null()) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let flags = mount_flags(self.path())?;
        if flags & (libc::ST_RDONLY | libc::ST_NOEXEC) != 0
            || flags & (libc::ST_NOSUID | libc::ST_NODEV) != (libc::ST_NOSUID | libc::ST_NODEV)
        {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        Ok(())
    }
}

fn mount_flags(path: &CStr) -> io::Result<libc::c_ulong> {
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() }.f_flag)
}

fn exec_flags(original: libc::c_ulong) -> libc::c_ulong {
    let mut flags = libc::MS_REMOUNT | libc::MS_BIND | libc::MS_NOSUID | libc::MS_NODEV;
    for (read, mount) in [(libc::ST_NOATIME, libc::MS_NOATIME), (libc::ST_NODIRATIME, libc::MS_NODIRATIME), (libc::ST_RELATIME, libc::MS_RELATIME)] {
        if original & read != 0 {
            flags |= mount;
        }
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    #[test]
    fn block_ota_cache_keeps_existing_stash_and_rejects_redirects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let target = CString::new(temp.path().as_os_str().as_encoded_bytes())?;
        enter_block_ota_cache(&target, None)?;
        let recovery = temp.path().join("recovery");
        let stash = recovery.join("previous-stash");
        fs::write(&stash, b"resume")?;
        enter_block_ota_cache(&target, None)?;
        assert_eq!(fs::read(stash)?, b"resume");
        let original = temp.path().join("original");
        fs::rename(&recovery, &original)?;
        symlink(original, &recovery)?;
        assert!(enter_block_ota_cache(&target, None).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires Linux CAP_SYS_ADMIN in a private mount namespace"]
    fn block_ota_cache_mount_is_visible_only_to_the_updater() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let target = CString::new(temp.path().as_os_str().as_encoded_bytes())?;
        let mut command = Command::new("/bin/sh");
        command.args(["-ec", "test -d recovery; mkdir recovery/stash; test -d recovery/stash"])
            .current_dir(temp.path());
        unsafe {
            command.pre_exec(move || {
                if libc::unshare(libc::CLONE_NEWNS) != 0
                    || libc::mount(null(), c"/".as_ptr(), null(), libc::MS_REC | libc::MS_PRIVATE, null()) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                enter_block_ota_cache(&target, Some((c"tmpfs", c"tmpfs")))?;
                // current_dir was applied before the private mount.
                if libc::chdir(target.as_ptr()) != 0 { return Err(io::Error::last_os_error()); }
                Ok(())
            });
        }
        assert!(command.status()?.success());
        assert!(!temp.path().join("recovery").exists());
        Ok(())
    }

    #[test]
    fn installer_shell_aliases_do_not_overlay_unrelated_programs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        for name in ["bash", "sh", "toybox"] {
            let path = temp.path().join(name);
            fs::write(&path, b"fixture")?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        let bash = temp.path().join("bash");
        let sh = temp.path().join("sh");
        let alias = temp.path().join("alias");
        symlink(&sh, &alias)?;
        assert_eq!(RecoveryShell::prepare(&bash, &sh, &alias)?.targets.len(), 1);
        fs::remove_file(&alias)?;
        symlink(temp.path().join("toybox"), &alias)?;
        assert!(RecoveryShell::prepare(&bash, &sh, &alias).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires CAP_SYS_ADMIN in a private mount namespace"]
    fn installer_shell_handles_large_partitions_in_nested_scripts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let sh = temp.path().join("sh");
        let entry = temp.path().join("update-binary");
        let helper = temp.path().join("helper");
        let original = b"#!/bin/sh\nexit 91\n";
        fs::write(&sh, original)?;
        fs::write(&entry, format!("#!{} -e\n[ \"$1\" = 3 ]\n[ \"$((6442450944 + 1))\" -eq 6442450945 ]\nsh \"$2\"\n", sh.display()))?;
        fs::write(&helper, b"set -e\n[ 6442450944 -ge 5368709120 ]\nif [ 4294967296 -ge 5368709120 ]; then exit 1; fi\nshopt -oq posix\n")?;
        for path in [&sh, &entry] { fs::set_permissions(path, fs::Permissions::from_mode(0o755))?; }
        let shell = RecoveryShell::prepare(Path::new("/bin/bash"), &sh, &sh)?;
        let mut command = Command::new(entry);
        command.arg("3").arg(helper).env("PATH", temp.path());
        unsafe {
            command.pre_exec(move || {
                if libc::unshare(libc::CLONE_NEWNS) == -1
                    || libc::mount(null(), c"/".as_ptr(), null(), libc::MS_REC | libc::MS_PRIVATE, null()) == -1 {
                    return Err(io::Error::last_os_error());
                }
                shell.enter()
            });
        }
        assert!(command.status()?.success());
        assert_eq!(fs::read(sh)?, original);
        Ok(())
    }

    #[test]
    fn executable_bind_keeps_other_restrictions() {
        let flags = exec_flags(libc::ST_NOEXEC | libc::ST_NOATIME);
        assert_eq!(flags, libc::MS_REMOUNT | libc::MS_BIND | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOATIME);
    }

    #[test]
    #[ignore = "requires Linux CAP_SYS_ADMIN in a private mount namespace"]
    fn magisk_uses_cache_for_read_only_or_temporary_data() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let data = parent.path().join("data");
        let cache = parent.path().join("cache");
        fs::create_dir(&data)?;
        fs::create_dir(&cache)?;
        let data_target = CString::new(data.as_os_str().as_encoded_bytes())?;
        let cache_target = CString::new(cache.as_os_str().as_encoded_bytes())?;
        let noexec = libc::MS_NOEXEC | libc::MS_NOSUID | libc::MS_NODEV;
        assert_eq!(unsafe { libc::unshare(libc::CLONE_NEWNS) }, 0, "{}", io::Error::last_os_error());
        assert_eq!(unsafe { libc::mount(null(), c"/".as_ptr(), null(), libc::MS_REC | libc::MS_PRIVATE, null()) }, 0);
        assert_eq!(unsafe { libc::mount(c"tmpfs".as_ptr(), cache_target.as_ptr(), c"tmpfs".as_ptr(), noexec, null()) }, 0);
        assert_eq!(unsafe { libc::mount(c"ramfs".as_ptr(), data_target.as_ptr(), c"ramfs".as_ptr(), noexec, null()) }, 0);

        let assert_stage = |data_mount, expected: &Path| -> Result<()> {
            let stage = ExecutableStage::magisk(data_mount, Some(&cache))?.expect("an executable view is needed");
            assert_eq!(stage.path().to_bytes(), expected.as_os_str().as_encoded_bytes());
            Ok(())
        };
        assert_stage(Some(&data), &data.join("adb"))?;
        assert!(!cache.join("data_adb").exists());
        assert_eq!(unsafe { libc::mount(null(), data_target.as_ptr(), null(), libc::MS_REMOUNT | libc::MS_RDONLY | noexec, null()) }, 0);
        assert_stage(Some(&data), &cache.join("data_adb"))?;
        assert_stage(None, &cache.join("data_adb"))?;

        assert_eq!(unsafe { libc::mount(c"tmpfs".as_ptr(), data_target.as_ptr(), c"tmpfs".as_ptr(), noexec, null()) }, 0);
        assert_stage(Some(&data), &cache.join("data_adb"))?;
        assert!(!data.join("adb").exists());
        assert!(ExecutableStage::magisk(Some(&data), None)?.is_none());
        assert_eq!(unsafe { libc::umount(data_target.as_ptr()) }, 0);
        assert_eq!(unsafe { libc::umount(data_target.as_ptr()) }, 0);
        assert_eq!(unsafe { libc::umount(cache_target.as_ptr()) }, 0);
        Ok(())
    }

    #[test]
    #[ignore = "requires Linux CAP_SYS_ADMIN in a private mount namespace"]
    fn only_the_installer_can_execute_from_the_staging_subdirectory() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let volume = parent.path().join("data");
        fs::create_dir(&volume)?;
        let target = CString::new(volume.as_os_str().as_encoded_bytes())?;
        let script = c"mode=0755";
        assert_eq!(unsafe { libc::unshare(libc::CLONE_NEWNS) }, 0, "{}", io::Error::last_os_error());
        assert_eq!(unsafe { libc::mount(null(), c"/".as_ptr(), null(), libc::MS_REC | libc::MS_PRIVATE, null()) }, 0);
        assert_eq!(unsafe { libc::mount(c"tmpfs".as_ptr(), target.as_ptr(), c"tmpfs".as_ptr(),
            libc::MS_NOEXEC | libc::MS_NOSUID | libc::MS_NODEV, script.as_ptr().cast()) }, 0);
        let StageVolume::NeedsBind(stage) = ExecutableStage::prepare(&volume, "adb")? else {
            panic!("the test volume needs a separate view");
        };
        assert!(ExecutableStage::prepare(&volume, "../outside").is_err());
        std::os::unix::fs::symlink("adb", volume.join("alias"))?;
        assert!(ExecutableStage::prepare(&volume, "alias").is_err());
        let nested = volume.join("adb/magisk");
        fs::create_dir(&nested)?;
        let staged = nested.join("probe");
        fs::copy("/bin/true", &staged)?;
        let other = volume.join("probe");
        fs::copy("/bin/true", &other)?;
        let mut child = Command::new("/bin/sh");
        child.args(["-c", "\"$1\" && ! \"$2\" 2>/dev/null", "probe"]).arg(&staged).arg(&other);
        unsafe {
            child.pre_exec(move || {
                if libc::unshare(libc::CLONE_NEWNS) != 0
                    || libc::mount(null(), c"/".as_ptr(), null(), libc::MS_REC | libc::MS_PRIVATE, null()) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                stage.enter()
            });
        }
        assert!(child.status()?.success());
        for path in [staged, other] {
            assert_eq!(Command::new(path).status().unwrap_err().raw_os_error(), Some(libc::EACCES));
        }
        assert_eq!(unsafe { libc::umount(target.as_ptr()) }, 0);
        Ok(())
    }
}
