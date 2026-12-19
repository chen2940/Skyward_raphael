use anyhow::{Result, ensure};
use skyward_block::mount::Visible;
use std::path::{Path, PathBuf};

const FIRMWARE_CHILD: &str = "/vendor/firmware_mnt";
const FIRMWARE_ALIAS: &str = "/firmware";

fn check_mount_tree(points: &[&Path], mounts: &[(i32, PathBuf)]) -> Result<()> {
    for &point in points {
        ensure!(mounts.iter().filter(|(_, path)| path == point).count() <= 1,
            "stacked mount at {}", point.display());
        for (_, child) in mounts.iter().filter(|(_, path)| path != point && path.starts_with(point)) {
            ensure!(point == Path::new("/vendor") && child == Path::new(FIRMWARE_CHILD),
                "unexpected child mount at {}", child.display());
        }
    }
    Ok(())
}

fn check_auxiliary_mount(
    name: &str, device: (u32, u32), point: &Path, visible: &Visible, mounts: &[(i32, PathBuf)],
) -> Result<()> {
    let known: &[&str] = match name {
        "persist" => &["/persist", "/mnt/vendor/persist"],
        "odm" => &["/odm"],
        "product" => &["/product"],
        "system_ext" => &["/system_ext"],
        "cust" => &["/cust"],
        "cache" => &["/cache"],
        "metadata" => &["/metadata"],
        _ => &[],
    };
    ensure!(known.iter().any(|path| point == Path::new(path)) && visible.device == device
        && visible.root == Path::new("/") && (visible.read_only || matches!(name, "cache" | "metadata")),
        "{name} has an unexpected or writable mount at {}", point.display());
    ensure!(mounts.iter().filter(|(_, path)| path == point).count() == 1,
        "expected exactly one mount at {}", point.display());
    check_mount_tree(&[point], mounts)
}

#[cfg(target_os = "android")]
pub(crate) fn physical_mounts(name: &str, device: (u32, u32), source: Option<&Path>) -> Result<Vec<PathBuf>> {
    use anyhow::Context;
    use skyward_block::mount;

    let points = mount::points_of(device)?;
    if !points.is_empty() {
        if let Some(source) = source {
            use std::os::unix::fs::MetadataExt;
            let source_dev = std::fs::metadata(source)?.dev() as libc::dev_t;
            ensure!(device != (libc::major(source_dev) as u32, libc::minor(source_dev) as u32),
                "{name} contains the operation's source: {}", source.display());
        }
        let mounts = mount::mount_ids()?;
        for point in &points {
            let visible = mount::visible(point)?.with_context(|| format!("mount changed at {}", point.display()))?;
            check_auxiliary_mount(name, device, point, &visible, &mounts)?;
        }
    }
    Ok(points)
}

#[cfg(target_os = "android")]
pub(crate) fn release_physical(name: &str, device: (u32, u32), source: Option<&Path>) -> Result<()> {
    let points = physical_mounts(name, device, source)?;
    prepare_physical_services(name)?;
    for point in points { unmount(&point)?; }
    Ok(())
}

#[cfg(target_os = "android")]
pub(crate) fn check_physical_write(name: &str, device: (u32, u32), source: Option<&Path>) -> Result<()> {
    // The installer owns the actual unmount/remount around a raw image write.
    physical_mounts(name, device, source)?;
    prepare_physical_services(name)
}

#[cfg(target_os = "android")]
fn prepare_physical_services(name: &str) -> Result<()> {
    if name == "metadata" {
        use skyward_block::{devnum, dm, mount};
        use skyward_crypto::data;
        ensure!(!mount::is_mount_point(Path::new(data::MOUNT))?
            && !mount::is_mount_point(Path::new(data::SDCARD))?
            && mount::points_of(devnum(crate::standalone::device("userdata")?)?)?.is_empty()
            && dm::status(data::MAPPED)?.is_none() && dm::status(data::OLD_USERDATA)?.is_none(),
            "close Data before writing metadata");
        prepare_data()?;
    }
    Ok(())
}

fn firmware_unmount_order(
    device: (u32, u32), child: &Visible, alias: Option<&Visible>, mounts: &[(i32, PathBuf)],
) -> Result<Vec<&'static Path>> {
    let check = |path: &'static str, visible: &Visible| -> Result<&'static Path> {
        let path = Path::new(path);
        ensure!(visible.device == device && visible.root == Path::new("/") && visible.filesystem == "vfat" && visible.read_only,
            "unexpected mount at {}", path.display());
        ensure!(mounts.iter().filter(|(_, mounted)| mounted == path).count() == 1,
            "expected exactly one mount at {}", path.display());
        Ok(path)
    };
    let child = check(FIRMWARE_CHILD, child)?;
    let mut order = Vec::new();
    if let Some(alias) = alias {
        order.push(check(FIRMWARE_ALIAS, alias)?);
    }
    order.push(child);
    Ok(order)
}

#[cfg(target_os = "android")]
pub(crate) fn prepare_data() -> Result<()> {
    use anyhow::Context;
    crate::raphael_keys::Services::stop().context("release private Raphael decryption mounts")
}

fn data_alias(data: Option<&Visible>, alias: &Visible) -> Result<&'static str> {
    ensure!(data.is_some_and(|data| data.device == alias.device && data.root == Path::new("/")),
        "unexpected mount at /sdcard: not backed by the Data root mount");
    match alias.root.to_str() {
        Some("/media/0") => Ok("/data/media/0"),
        Some("/.skyward-staging/0") => Ok("/data/.skyward-staging/0"),
        _ => anyhow::bail!("unexpected mount root at /sdcard: {}", alias.root.display()),
    }
}

fn empty_install_staging(root: &Path) -> Result<bool> {
    use std::fs;
    use std::io::ErrorKind;

    let parent = root.join(".skyward-staging");
    let owner = parent.join("0");
    let direct = |path: &Path| match fs::symlink_metadata(path) {
        Ok(info) => Ok(info.is_dir()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    if !direct(&parent)? || !direct(&owner)? { return Ok(false); }
    let mut children = fs::read_dir(&parent)?;
    Ok(children.next().transpose()?.is_some_and(|child| child.file_name() == "0")
        && children.next().transpose()?.is_none()
        && fs::read_dir(&owner)?.next().transpose()?.is_none())
}

fn remove_empty_install_staging(root: &Path) -> Result<bool> {
    if !empty_install_staging(root)? { return Ok(false); }
    let parent = root.join(".skyward-staging");
    // Never recurse. If a file appeared after the check, rmdir preserves it.
    std::fs::remove_dir(parent.join("0"))?;
    std::fs::remove_dir(parent)?;
    Ok(true)
}

#[cfg(target_os = "android")]
pub(crate) fn release_empty_install_staging() -> Result<()> {
    use anyhow::Context;
    use skyward_block::{devnum, mount};
    use skyward_crypto::data;

    let point = Path::new(data::MOUNT);
    let sdcard = Path::new(data::SDCARD);
    let Some(visible) = mount::visible(point)? else { return Ok(()); };
    if visible.device != devnum(crate::standalone::device("userdata")?)?
        || visible.root != Path::new("/") || visible.read_only || !matches!(visible.filesystem.as_str(), "ext4" | "f2fs") {
        return Ok(());
    }
    let alias = mount::visible(sdcard)?;
    if alias.as_ref().is_some_and(|alias| alias.device != visible.device || alias.root != Path::new(data::RAPHAEL_STAGING_ROOT))
        || mount::points_of(visible.device)?.iter().any(|path| path != point && path != sdcard) {
        return Ok(());
    }
    check_mount_tree(&[point, sdcard], &mount::mount_ids()?)?;
    if !empty_install_staging(point)? { return Ok(()); }
    if alias.is_some() { unmount(sdcard)?; }
    let result = remove_empty_install_staging(point);
    if !matches!(result, Ok(true)) && alias.is_some() {
        let owner = point.join(".skyward-staging/0");
        if owner.symlink_metadata().is_ok_and(|info| info.is_dir()) {
            mount::bind(&owner, sdcard).context("restore Recovery staging mount")?;
        }
    }
    if result? {
        // The external installer may need to update filesystem features.
        // Drop the parent namespace's mount before launching it.
        release_data().context("unmount Data for the external installer")?;
        skyward_sys::kmsg("Raphael install: removed empty Recovery staging and unmounted Data")?;
    }
    Ok(())
}

fn detach_data_mounts(
    mounted: bool, alias: Option<&str>, mut detach: impl FnMut(&Path) -> Result<()>,
    restore: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<()> {
    use anyhow::Context;
    let sdcard = Path::new("/sdcard");
    if alias.is_some() { detach(sdcard)?; }
    if mounted && let Err(error) = detach(Path::new("/data")) {
        if let Some(from) = alias {
            restore(Path::new(from), sdcard)
                .with_context(|| format!("{error:#}; also failed to restore /sdcard"))?;
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(target_os = "android")]
pub(crate) fn release_data() -> Result<()> {
    use anyhow::Context;
    use skyward_block::{devnum, dm, mount};
    use skyward_crypto::data;

    let point = Path::new(data::MOUNT);
    let sdcard = Path::new(data::SDCARD);
    let physical = devnum(crate::standalone::device("userdata")?)?;
    let mapped = dm::status(data::MAPPED)?;
    ensure!(dm::status(data::OLD_USERDATA)?.is_none(), "close relocated original userdata first");
    check_mount_tree(&[point, sdcard], &mount::mount_ids()?)?;
    let visible = mount::visible(point)?;
    if let Some(visible) = &visible {
        ensure!((visible.device == physical || Some(visible.device) == mapped) && visible.root == Path::new("/"),
            "unexpected mount at {}", point.display());
    }
    let alias = mount::visible(sdcard)?;
    let alias = alias.as_ref().map(|alias| data_alias(visible.as_ref(), alias)).transpose()?;
    for device in std::iter::once(physical).chain(mapped) {
        for at in mount::points_of(device)? {
            ensure!(at == point || at == sdcard, "Data is also mounted at {}", at.display());
        }
    }
    prepare_data()?;
    detach_data_mounts(visible.is_some(), alias, unmount, mount::bind)?;
    if mapped.is_some() { dm::remove(data::MAPPED).context("release the Data decryption mapping")?; }
    Ok(())
}

#[cfg(target_os = "android")]
pub(crate) fn prepare_rom(points: &[&Path]) -> Result<Option<PathBuf>> {
    use skyward_block::{devnum, mount};

    let mounts = mount::mount_ids()?;
    check_mount_tree(points, &mounts)?;
    let mut modem = None;
    let mut order = Vec::new();
    if points.contains(&Path::new("/vendor")) && let Some(child) = mount::visible(Path::new(FIRMWARE_CHILD))? {
        let device = crate::standalone::device("modem")?;
        let alias = mount::visible(Path::new(FIRMWARE_ALIAS))?;
        order = firmware_unmount_order(devnum(&device)?, &child, alias.as_ref(), &mounts)?;
        modem = Some(device);
    }

    let started = std::time::Instant::now();
    // Signal Android init to stop vendor-holding HALs before tearing down the
    // private Keymaster namespace so both shutdowns run concurrently.
    let pending_hals = crate::raphael_keys::begin_release_vendor_holders()?;
    prepare_data()?;
    crate::raphael_keys::wait_release_vendor_holders(&pending_hals)?;
    for point in order {
        unmount(point)?;
    }
    let _ = skyward_sys::kmsg(&format!("Raphael unmount: released ROM holders in {} ms", started.elapsed().as_millis()));
    Ok(modem)
}

#[cfg(target_os = "android")]
pub(crate) fn unmount(point: &Path) -> Result<()> {
    use anyhow::Context;
    use skyward_block::mount;

    mount::umount(point).with_context(|| {
        let holders = mount::visible(point).ok().flatten()
            .and_then(|visible| mount::holding(visible.device).ok()).unwrap_or_default();
        let names = holders.iter().map(|(pid, name)| format!("{name} ({pid})")).collect::<Vec<_>>().join(", ");
        if names.is_empty() {
            format!("release Raphael mount {}", point.display())
        } else {
            format!("release Raphael mount {} (held by {names})", point.display())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_install_removes_only_empty_recovery_staging() -> Result<()> {
        use std::fs;
        let root = tempfile::tempdir()?;
        let point = root.path();
        let parent = point.join(".skyward-staging");
        let owner = parent.join("0");
        fs::create_dir_all(&owner)?;
        fs::create_dir(point.join("lost+found"))?;
        fs::create_dir(point.join("media"))?;
        let package = owner.join("package.zip");
        fs::write(&package, b"package")?;
        assert!(!remove_empty_install_staging(point)?);
        assert_eq!(fs::read(&package)?, b"package");
        fs::remove_file(package)?;
        fs::create_dir(owner.join("DCIM"))?;
        assert!(!remove_empty_install_staging(point)?);
        fs::remove_dir(owner.join("DCIM"))?;
        assert!(remove_empty_install_staging(point)?);
        assert!(!parent.exists());
        assert!(point.join("lost+found").is_dir());
        assert!(point.join("media").is_dir());
        Ok(())
    }

    fn mounts(paths: &[&str]) -> Vec<(i32, PathBuf)> {
        paths.iter().enumerate().map(|(index, path)| (index as i32, PathBuf::from(path))).collect()
    }

    fn modem() -> Visible {
        Visible { device: (259, 53), filesystem: "vfat".into(), read_only: true, root: "/".into() }
    }

    #[test]
    fn data_alias_must_be_the_owner_directory_on_the_data_device() {
        let data = Visible { filesystem: "f2fs".into(), read_only: false, ..modem() };
        let mut alias = Visible { root: "/media/0".into(), ..data.clone() };
        assert_eq!(data_alias(Some(&data), &alias).unwrap(), "/data/media/0");
        alias.root = "/.skyward-staging/0".into();
        assert_eq!(data_alias(Some(&data), &alias).unwrap(), "/data/.skyward-staging/0");
        assert!(data_alias(None, &alias).is_err());
        alias.root = "/media/10".into();
        assert!(data_alias(Some(&data), &alias).is_err());
        alias.root = "/media/0".into();
        alias.device.1 += 1;
        assert!(data_alias(Some(&data), &alias).is_err());
        for paths in [&["/data", "/data/misc/other"][..], &["/sdcard", "/sdcard"][..]] {
            assert!(check_mount_tree(&[Path::new("/data"), Path::new("/sdcard")], &mounts(paths)).is_err());
        }
    }

    #[test]
    fn busy_data_restores_the_alias_without_continuing() {
        let mut detached = Vec::new();
        let result = detach_data_mounts(true, Some("/data/media/0"), |path| {
            detached.push(path.to_path_buf());
            ensure!(path != Path::new("/data"), "Data is busy");
            Ok(())
        }, |from, to| {
            assert_eq!(from, Path::new("/data/media/0"));
            assert_eq!(to, Path::new("/sdcard"));
            Ok(())
        });
        assert_eq!(result.unwrap_err().to_string(), "Data is busy");
        assert_eq!(detached, [Path::new("/sdcard"), Path::new("/data")]);
    }

    #[test]
    fn auxiliary_restore_releases_only_known_read_only_mounts() {
        let mut visible = Visible { device: (259, 40), filesystem: "ext4".into(), read_only: true, root: "/".into() };
        for (name, path) in [("persist", "/persist"), ("persist", "/mnt/vendor/persist"), ("cust", "/cust"), ("odm", "/odm")] {
            assert!(check_auxiliary_mount(name, visible.device, Path::new(path), &visible, &mounts(&[path])).is_ok());
        }
        let verify = |visible: &Visible, table: &[&str]| {
            check_auxiliary_mount("persist", (259, 40), Path::new("/persist"), visible, &mounts(table))
        };
        assert!(verify(&visible, &["/persist", "/persist"]).is_err());
        assert!(verify(&visible, &["/persist", "/persist/submount"]).is_err());
        assert!(check_auxiliary_mount("persist", visible.device, Path::new("/elsewhere"), &visible, &mounts(&["/elsewhere"])).is_err());
        visible.read_only = false;
        assert!(verify(&visible, &["/persist"]).is_err());
        visible.read_only = true;
        visible.root = "/subdir".into();
        assert!(verify(&visible, &["/persist"]).is_err());
        visible.root = "/".into();
        visible.device = (259, 41);
        assert!(verify(&visible, &["/persist"]).is_err());
    }

    #[test]
    fn only_dedicated_cache_and_metadata_mounts_may_be_writable() {
        let visible = Visible { device: (259, 40), filesystem: "ext4".into(), read_only: false, root: "/".into() };
        for name in ["cache", "metadata"] {
            let point = format!("/{name}");
            assert!(check_auxiliary_mount(name, visible.device, Path::new(&point), &visible, &mounts(&[&point])).is_ok());
        }
        for (name, point) in [("metadata", "/data"), ("cache", "/other"), ("persist", "/persist"), ("userdata", "/data")] {
            assert!(check_auxiliary_mount(name, visible.device, Path::new(point), &visible, &mounts(&[point])).is_err());
        }
        assert!(check_auxiliary_mount("cache", visible.device, Path::new("/cache"), &visible,
            &mounts(&["/cache", "/cache/submount"])).is_err());
    }

    #[test]
    fn admits_only_the_known_vendor_child() {
        let rom = [Path::new("/system_root"), Path::new("/vendor")];
        assert!(check_mount_tree(&rom, &mounts(&["/vendor", FIRMWARE_CHILD, FIRMWARE_ALIAS])).is_ok());
        for extra in ["/vendor/odm", "/system_root/vendor", "/vendor/firmware_mnt/extra", "/vendor"] {
            assert!(check_mount_tree(&rom, &mounts(&["/vendor", FIRMWARE_CHILD, extra])).is_err(), "{extra}");
        }
    }

    #[test]
    fn releases_only_validated_modem_mounts_in_alias_first_order() {
        let child = modem();
        let both = mounts(&[FIRMWARE_CHILD, FIRMWARE_ALIAS]);
        assert_eq!(firmware_unmount_order(child.device, &child, Some(&child), &both).unwrap(),
            [Path::new(FIRMWARE_ALIAS), Path::new(FIRMWARE_CHILD)]);
        assert_eq!(firmware_unmount_order(child.device, &child, None, &mounts(&[FIRMWARE_CHILD])).unwrap(),
            [Path::new(FIRMWARE_CHILD)]);
        let foreign = Visible { device: (1, 2), ..modem() };
        let partial = Visible { root: "/subdir".into(), ..modem() };
        assert!(firmware_unmount_order(child.device, &foreign, None, &both).is_err());
        assert!(firmware_unmount_order(child.device, &child, Some(&foreign), &both).is_err());
        assert!(firmware_unmount_order(child.device, &child, Some(&partial), &both).is_err());
        assert!(firmware_unmount_order(child.device, &child, Some(&child),
            &mounts(&[FIRMWARE_CHILD, FIRMWARE_ALIAS, FIRMWARE_ALIAS])).is_err());
    }
}
