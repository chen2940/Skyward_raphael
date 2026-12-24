//! Recognize initialized, plain Android userdata with optional ICE in fstab.

use anyhow::{ensure, Context, Result};
use std::{fs, os::unix::fs::MetadataExt, path::Path};

pub(crate) fn initialized_plain(point: &Path, has_policy: impl Fn(&Path) -> Result<bool>) -> Result<bool> {
    use crate::shared_storage::direct_directory;

    if direct_directory(&point.join("unencrypted"))? {
        ensure!(fs::symlink_metadata(point.join("unencrypted/ref")).is_ok_and(|meta| meta.is_file()),
            "incomplete legacy ICE encryption state on userdata");
        return Ok(false);
    }

    for name in ["misc", "system_de", "misc_de", "user_de", "media"] {
        ensure!(direct_directory(&point.join(name))?, "initialized optional ICE userdata is missing {name}");
    }
    for name in ["system_de/0", "misc_de/0", "user_de/0", "media/0"] {
        ensure!(direct_directory(&point.join(name))?, "initialized optional ICE userdata is missing {name}");
    }
    let vold = point.join("misc/vold");
    if direct_directory(&vold)? {
        for state in ["user_keys", "volume_keys"] {
            match fs::symlink_metadata(vold.join(state)) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error).context("inspect optional ICE vold state"),
                Ok(_) => anyhow::bail!("vold encryption state exists without a legacy ICE reference"),
            }
        }
    }

    let device = fs::metadata(point)?.dev();
    let check = |dir: &Path| -> Result<fs::ReadDir> {
        let meta = fs::symlink_metadata(dir).context("inspect optional ICE directory")?;
        ensure!(meta.is_dir() && meta.dev() == device, "optional ICE scan left the userdata filesystem");
        ensure!(!has_policy(dir).context("verify optional ICE file-encryption policy")?,
            "optional ICE userdata has a file-encryption policy without a legacy ICE reference");
        fs::read_dir(dir).context("scan optional ICE directory")
    };
    let mut directories = vec![check(point)?];
    while let Some(entries) = directories.last_mut() {
        match entries.next().transpose()? {
            Some(entry) if entry.file_type()?.is_dir() => directories.push(check(&entry.path())?),
            Some(_) => (),
            None => { directories.pop(); }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialized_optional_ice_requires_plain_directories_and_no_encryption_state() -> Result<()> {
        let point = std::env::temp_dir().join(format!("skyward-optional-ice-{}", std::process::id()));
        fs::create_dir(&point)?;
        let result = (|| -> Result<()> {
            let plain = |_: &Path| Ok(false);
            assert!(initialized_plain(&point, plain).is_err());
            for name in ["misc/vold", "system_de/0", "misc_de/0", "user_de/0", "media/0/DCIM"] {
                fs::create_dir_all(point.join(name))?;
            }
            assert!(initialized_plain(&point, plain)?);
            for protected in [".", "misc", "system_de/0", "media/0", "media/0/DCIM"] {
                let path = point.join(protected);
                assert!(initialized_plain(&point, |dir| Ok(dir == path)).is_err());
            }
            assert!(initialized_plain(&point, |_| anyhow::bail!("policy query unavailable")).is_err());

            let keys = point.join("misc/vold/user_keys");
            fs::create_dir(&keys)?;
            assert!(initialized_plain(&point, plain).is_err());
            fs::remove_dir(keys)?;

            let legacy = point.join("unencrypted");
            fs::create_dir(&legacy)?;
            assert!(initialized_plain(&point, plain).is_err());
            fs::write(legacy.join("ref"), [0u8; 8])?;
            assert!(!initialized_plain(&point, plain)?);
            fs::remove_file(legacy.join("ref"))?;
            fs::remove_dir(legacy)?;

            fs::rename(point.join("media/0"), point.join("old_media"))?;
            std::os::unix::fs::symlink(point.join("old_media"), point.join("media/0"))?;
            assert!(initialized_plain(&point, plain).is_err());
            Ok(())
        })();
        fs::remove_dir_all(point)?;
        result
    }
}
