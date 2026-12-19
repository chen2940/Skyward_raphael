use anyhow::{Context, Result};
use skyward_block::fstab::Entry;

pub(crate) fn mount_data(entry: &Entry, raphael: bool, mut mount: impl FnMut(&[String]) -> Result<()>) -> Result<()> {
    let original = match mount(&entry.options) {
        Err(error) if raphael && entry.filesystem == "f2fs"
            && error.downcast_ref::<std::io::Error>().and_then(std::io::Error::raw_os_error) == Some(libc::EINVAL) => error,
        result => return result,
    };
    let mut options = entry.options.clone();
    options.retain(|option| !matches!(option.as_str(), "gc_merge" | "atgc" | "checkpoint_merge"));
    if options.len() == entry.options.len() {
        return Err(original);
    }
    mount(&options).with_context(|| format!("retry Raphael F2FS /data after the original mount failed: {original:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raphael_f2fs_retries_einval_with_only_optional_options_removed() {
        let entries = skyward_block::fstab::entries(concat!(
            "/dev/userdata /data f2fs ",
            "noatime,nosuid,nodev,discard,reserve_root=32768,resgid=1065,fsync_mode=nobarrier,inlinecrypt,",
            "gc_merge,atgc,checkpoint_merge,compress_algorithm=lz4,compress_extension=apk,",
            "compress_extension=apex,compress_extension=so wait\n",
        ));
        let entry = &entries[0];
        let mut attempts = Vec::new();
        mount_data(entry, true, |options| {
            attempts.push(options.join(","));
            if attempts.len() == 1 {
                return Err(std::io::Error::from_raw_os_error(libc::EINVAL)).context("first mount");
            }
            Ok(())
        }).unwrap();
        assert_eq!(attempts, [entry.options.join(","), concat!(
            "noatime,nosuid,nodev,discard,reserve_root=32768,resgid=1065,fsync_mode=nobarrier,inlinecrypt,",
            "compress_algorithm=lz4,compress_extension=apk,compress_extension=apex,compress_extension=so",
        ).to_owned()]);
    }

    #[test]
    fn data_mount_retries_only_the_raphael_f2fs_compatibility_case() {
        for (raphael, filesystem, options, errno, expected_attempts) in [
            (true, "f2fs", "rw,atgc", libc::EINVAL, 2),
            (false, "f2fs", "rw,atgc", libc::EINVAL, 1),
            (true, "ext4", "rw,atgc", libc::EINVAL, 1),
            (true, "f2fs", "rw,inlinecrypt", libc::EINVAL, 1),
            (true, "f2fs", "rw,atgc", libc::EIO, 1),
        ] {
            let entries = skyward_block::fstab::entries(&format!("/dev/userdata /data {filesystem} {options} wait"));
            let mut attempts = 0;
            let error = mount_data(&entries[0], raphael, |_| {
                attempts += 1;
                Err(std::io::Error::from_raw_os_error(errno)).with_context(|| format!("attempt {attempts}"))
            }).unwrap_err();
            assert_eq!(attempts, expected_attempts);
            let message = format!("{error:#}");
            assert!(message.contains("attempt 1"));
            assert_eq!(message.contains("attempt 2"), expected_attempts == 2);
        }
    }
}
