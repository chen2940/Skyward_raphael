//! Validate a Raphael Recovery release image before writing it to recovery.

use crate::image;
use anyhow::{ensure, Context, Result};
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

const PARTITION: &str = "recovery";
const RAPHAEL_RECOVERY_SIZE: u64 = 64 << 20;

pub fn unzip_raphael(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).with_context(|| format!("read {} as a zip", path.display()))?;
    ensure!(zip.len() == 1, "{} holds {} entries, and a release's zip holds its image alone", path.display(), zip.len());
    let entry = zip.by_index(0).context("open the image in the zip")?;
    let name = entry.name().context("decode the recovery image name")?;
    let expected = RAPHAEL_RECOVERY_SIZE;
    ensure!(entry.is_file() && !entry.is_symlink() && name == "recovery.img" && entry.size() == expected,
        "expected a full Raphael recovery.img in the ZIP");
    let mut image = Vec::with_capacity(expected as usize);
    entry.take(expected + 1).read_to_end(&mut image).context("unzip the image")?;
    ensure!(image.len() as u64 == expected, "release image did not match its declared size");
    Ok(image)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    Unsupported,
    Raphael,
}

impl Profile {
    pub fn for_device(config: &skyward_config::DeviceConfig) -> Self {
        if config.device.codename == "raphael" && config.raphael_dual_layout { Self::Raphael } else { Self::Unsupported }
    }

    pub fn is_raphael(self) -> bool { self == Self::Raphael }
}

pub fn check_raphael(image: &[u8]) -> Result<std::num::NonZeroU64> {
    ensure!(image.len() as u64 == RAPHAEL_RECOVERY_SIZE, "Raphael requires a full 64 MiB recovery image");
    let config = image::device_config(&mut Cursor::new(image)).context("look into the image")?.context("the image is not Skyward")?;
    let config = skyward_config::DeviceConfig::parse(std::str::from_utf8(&config)?).context("read the image's device configuration")?;
    ensure!(config.device.codename == "raphael" && config.raphael_dual_layout,
        "the image is not a unified, single-slot Skyward build for Raphael");
    config.raphael_ota_build.context("the Raphael recovery image is missing its OTA build number")
}

pub fn write_raphael(dir: &Path, image: &[u8], progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
    use skyward_block::{devnum, mount, size_bytes};
    ensure!(image.len() as u64 == RAPHAEL_RECOVERY_SIZE, "Raphael requires a full 64 MiB recovery image");
    ensure!(skyward_block::slot_suffix()?.is_none(), "Raphael requires an unslotted device");
    for name in ["recovery_a", "recovery_b", "boot_a", "boot_b", "super"] {
        ensure!(!dir.join(name).try_exists()?, "{name} indicates a different layout");
    }
    let device = dir.join(PARTITION);
    let number = devnum(&device)?;
    ensure!(size_bytes(&device)? == RAPHAEL_RECOVERY_SIZE, "Raphael requires a 64 MiB recovery partition");
    ensure!(mount::points_of(number)?.is_empty() && !mount::holders()?.contains_key(&number),
        "recovery is in use");
    image::flash(&mut Cursor::new(image), image.len() as u64, &[device], progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::samples::skyward_with_config;
    use std::io::Write;

    /// A zip of `entries`, each a name and what it holds.
    fn zipped(entries: &[(&str, &[u8])]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut zip = zip::ZipWriter::new(file.reopen().unwrap());
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        file
    }

    #[test]
    fn the_image_in_a_releases_zip_is_taken_whole() {
        let image = vec![0; RAPHAEL_RECOVERY_SIZE as usize];
        let zip = zipped(&[("recovery.img", &image)]);
        assert_eq!(unzip_raphael(zip.path()).unwrap(), image);
        let two = zipped(&[("recovery.img", b""), ("b.img", b"")]);
        assert!(unzip_raphael(two.path()).is_err(), "a zip with more than the image");
        let other = zipped(&[("notes.txt", b"not an image")]);
        assert!(unzip_raphael(other.path()).is_err());
        let short = zipped(&[("recovery.img", b"short")]);
        assert!(unzip_raphael(short.path()).is_err());
        let unzipped = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(unzipped.path(), b"ANDROID!").unwrap();
        assert!(unzip_raphael(unzipped.path()).is_err(), "an image that is not zipped");
    }

    #[test]
    fn a_raphael_update_requires_the_matching_single_slot_profile() {
        let retrofit = include_str!("../../../devices/local/raphael-dynamic.toml");
        let stock = include_str!("../../../devices/local/raphael.toml");
        let dual = format!("raphael_dual_layout = true\n{retrofit}");
        let full = |profile: &str| {
            let mut image = skyward_with_config(profile);
            image.resize(RAPHAEL_RECOVERY_SIZE as usize, 0);
            image
        };
        assert!(check_raphael(&full(retrofit)).is_err());
        assert!(check_raphael(&full(&dual)).is_err());
        assert_eq!(check_raphael(&full(&format!("raphael_ota_build = 195\n{dual}"))).unwrap().get(), 195);
        assert!(check_raphael(&full(&format!("raphael_ota_build = 0\n{dual}"))).is_err());
        assert!(check_raphael(&full(stock)).is_err());
        assert!(check_raphael(&skyward_with_config(&dual)).is_err());
        let other = dual.replace("codename = \"raphael\"", "codename = \"other\"");
        assert!(check_raphael(&full(&format!("raphael_ota_build = 195\n{other}"))).is_err());

        let mut config = skyward_config::DeviceConfig::parse(&dual).unwrap();
        assert_eq!(Profile::for_device(&config), Profile::Raphael);
        config.raphael_retrofit = false;
        config.standalone_vendor = true;
        assert_eq!(Profile::for_device(&config), Profile::Raphael);
    }

}
