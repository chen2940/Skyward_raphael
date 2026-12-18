use abootimg_oxide::Header;
use anyhow::{Context, Result, ensure};
use std::io::{Read, Seek, SeekFrom};

const MAX_KERNEL: u64 = 128 << 20;
const BANNER: &[u8] = b"Linux version ";
const MAX_RELEASE: usize = 64;

pub fn kernel_reader(
    image: &mut (impl Read + Seek),
    offset: u64,
    length: u64,
) -> Result<Box<dyn Read + '_>> {
    const RAW_WRAPPER: &[u8; 16] = b"UNCOMPRESSED_IMG";
    image.seek(SeekFrom::Start(offset))?;
    let mut prefix = [0; 16];
    let prefix_len = length.min(prefix.len() as u64) as usize;
    image.read_exact(&mut prefix[..prefix_len])?;
    if prefix_len == prefix.len() && &prefix == RAW_WRAPPER && length >= 20 {
        let mut size = [0; 4];
        let mut payload = image.take(length - prefix.len() as u64);
        payload.read_exact(&mut size)?;
        let size = u64::from(u32::from_le_bytes(size));
        ensure!((64..=payload.limit()).contains(&size), "invalid wrapped ARM64 kernel size");
        return Ok(Box::new(payload.take(size)));
    }

    image.seek(SeekFrom::Start(offset))?;
    let payload = image.take(length);
    match &prefix[..prefix_len] {
        [0x1f, 0x8b, ..] => Ok(Box::new(flate2::read::GzDecoder::new(payload))),
        [0x04, 0x22, 0x4d, 0x18, ..] | [0x02, 0x21, 0x4c, 0x18, ..] =>
            Ok(Box::new(lz4_flex::frame::FrameDecoder::new(payload))),
        _ => Ok(Box::new(payload)),
    }
}

pub fn kernel_release(mut image: impl Read + Seek) -> Result<Option<String>> {
    let header = Header::parse(&mut image).context("read Android boot header")?;
    let offset = header.kernel_position();
    let length = u64::from(header.kernel_size());
    ensure!((2048..=65536).contains(&offset) && offset.is_power_of_two(), "invalid boot page size");
    ensure!((1..=MAX_KERNEL).contains(&length), "invalid boot kernel size");
    let end = offset as u64 + length;
    ensure!(image.seek(SeekFrom::End(0))? >= end, "truncated boot kernel");
    let reader = kernel_reader(&mut image, offset as u64, length)?;
    scan_release(reader.take(MAX_KERNEL))
}

fn scan_release(mut kernel: impl Read) -> Result<Option<String>> {
    let overlap = BANNER.len() + MAX_RELEASE + 1;
    let mut buffer = vec![0; 64 * 1024 + overlap];
    let mut tail = 0;
    loop {
        let read = kernel.read(&mut buffer[tail..])?;
        if read == 0 {
            return Ok(None);
        }
        let end = tail + read;
        for (start, marker) in buffer[..end].windows(BANNER.len()).enumerate() {
            if marker != BANNER {
                continue;
            }
            let rest = &buffer[start + BANNER.len()..end];
            let Some(space) = rest.iter().take(MAX_RELEASE + 1).position(|&byte| byte == b' ') else { continue };
            if rest.get(space + 1) != Some(&b'(') {
                continue;
            }
            let release = &rest[..space];
            if release.first().is_some_and(u8::is_ascii_digit) && release.contains(&b'.')
                && release.iter().all(|&byte| byte.is_ascii_graphic())
            {
                return Ok(Some(std::str::from_utf8(release)?.into()));
            }
        }
        tail = overlap.min(end);
        buffer.copy_within(end - tail..end, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::{Cursor, Write};

    #[test]
    fn reads_installed_release_across_buffers_and_ignores_ramdisk() -> Result<()> {
        let mut kernel = vec![0; 64 * 1024 - 5];
        kernel.extend_from_slice(b"Linux version 5.4.302-Raphael (builder@host) #1 SMP\n\0");
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&kernel)?;
        let mut lz4 = lz4_flex::frame::FrameEncoder::new(Vec::new());
        lz4.write_all(&kernel)?;
        let mut wrapped = b"UNCOMPRESSED_IMG".to_vec();
        wrapped.extend_from_slice(&(kernel.len() as u32).to_le_bytes());
        wrapped.extend_from_slice(&kernel);
        for payload in [kernel, gzip.finish()?, lz4.finish()?, wrapped] {
            let mut boot = image(1, 4096, &payload);
            assert_eq!(kernel_release(Cursor::new(&boot))?.as_deref(), Some("5.4.302-Raphael"));
            boot.pop();
            assert!(kernel_release(Cursor::new(&boot)).is_err());
        }
        let mut boot = image(4, 4096, &[0; 64]);
        boot.extend_from_slice(b"Linux version 6.12.1 (ramdisk@example)");
        assert_eq!(kernel_release(Cursor::new(boot))?, None);
        let boot = image(0, 2048, b"Linux version 4.14.190 (builder@host)");
        assert_eq!(kernel_release(Cursor::new(boot))?.as_deref(), Some("4.14.190"));
        Ok(())
    }

    fn image(version: u32, page: usize, kernel: &[u8]) -> Vec<u8> {
        let mut boot = vec![0; page];
        boot[..8].copy_from_slice(b"ANDROID!");
        boot[8..12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
        boot[40..44].copy_from_slice(&version.to_le_bytes());
        if version < 3 {
            boot[36..40].copy_from_slice(&(page as u32).to_le_bytes());
            boot[1644..1648].copy_from_slice(&1648u32.to_le_bytes());
        } else {
            boot[20..24].copy_from_slice(&1584u32.to_le_bytes());
        }
        boot.extend_from_slice(kernel);
        boot
    }
}
