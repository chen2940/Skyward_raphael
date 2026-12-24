//! Read installed Root manager APK manifests and extract Magisk / KernelSU
//! version metadata without executing Android code.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek};
use std::path::Path;

const APK_LIMIT: u64 = 64 << 20;
const MANIFEST_LIMIT: u64 = 256 << 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    KernelSu,
    Magisk,
}

const MANAGER_PACKAGES: [(&str, &str, Family); 8] = [
    ("me.weishu.kernelsu", "KernelSU", Family::KernelSu),
    ("com.rifsxd.ksunext", "KernelSU Next", Family::KernelSu),
    ("com.sukisu.nova", "SukiSU Nova", Family::KernelSu),
    ("com.sukisu.ultra", "SukiSU Ultra", Family::KernelSu),
    ("com.rsuntk.kernelsu", "KernelSU (rsuntk)", Family::KernelSu),
    ("com.topjohnwu.magisk", "Magisk", Family::Magisk),
    ("io.github.huskydg.magisk", "Kitsune Mask", Family::Magisk),
    ("io.github.vvb2060.magisk", "Magisk Alpha", Family::Magisk),
];

pub(super) struct ManagerSet {
    pub kernelsu: Vec<String>,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub magisk: Vec<String>,
}

fn at(bytes: &[u8], offset: usize, len: usize) -> Option<&[u8]> {
    bytes.get(offset..offset.checked_add(len)?)
}
fn u16_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u16::from_le_bytes(at(bytes, offset, 2)?.try_into().ok()?) as usize)
}
fn u32_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(at(bytes, offset, 4)?.try_into().ok()?) as usize)
}

// Strings in binary Android XML may be encoded as UTF-8 or UTF-16.
fn xml_string(pool: &[u8], index: usize) -> Option<String> {
    if u16_at(pool, 2)? < 28 || index >= u32_at(pool, 8)? { return None; }
    let index = u16_at(pool, 2)?.checked_add(index.checked_mul(4)?)?;
    let start = u32_at(pool, 20)?.checked_add(u32_at(pool, index)?)?;
    let text = pool.get(start..)?;
    if u32_at(pool, 16)? & 0x100 != 0 {
        fn length(bytes: &[u8]) -> Option<(usize, &[u8])> {
            let first = *bytes.first()? as usize;
            if first < 128 { Some((first, bytes.get(1..)?)) }
            else { Some((((first & 127) << 8) | *bytes.get(1)? as usize, bytes.get(2..)?)) }
        }
        let (_, rest) = length(text)?;
        let (count, chars) = length(rest)?;
        if count > 256 || *chars.get(count)? != 0 { return None; }
        Some(std::str::from_utf8(chars.get(..count)?).ok()?.to_owned())
    } else {
        let count = u16_at(text, 0)?;
        if count > 256 || u16_at(text, 2 + count * 2)? != 0 { return None; }
        let chars: Vec<_> = at(text, 2, count * 2)?.chunks_exact(2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]])).collect();
        String::from_utf16(&chars).ok()
    }
}

fn apk_version(reader: impl Read + Seek, expected: &str) -> Option<String> {
    let mut zip = zip::ZipArchive::new(reader).ok()?;
    let mut manifest = Vec::new();
    zip.by_name("AndroidManifest.xml").ok()?.take(MANIFEST_LIMIT + 1).read_to_end(&mut manifest).ok()?;
    if manifest.len() as u64 > MANIFEST_LIMIT { return None; }
    manifest_version(&manifest, expected)
}

fn manifest_version(manifest: &[u8], expected: &str) -> Option<String> {
    let start = u16_at(manifest, 2)?;
    if start < 8 || u16_at(manifest, 0)? != 3 { return None; }
    let mut xml = manifest.get(start..u32_at(manifest, 4)?)?;
    let mut pool = None;
    while !xml.is_empty() {
        let header = u16_at(xml, 2)?;
        let size = u32_at(xml, 4)?;
        if header < 8 || size < header { return None; }
        let chunk = xml.get(..size)?;
        match u16_at(chunk, 0)? {
            1 => pool = Some(chunk),
            0x0102 => return manifest_element(pool?, chunk.get(header..)?, expected),
            _ => (),
        }
        xml = xml.get(size..)?;
    }
    None
}

fn manifest_element(pool: &[u8], element: &[u8], expected: &str) -> Option<String> {
    if xml_string(pool, u32_at(element, 4)?)? != "manifest" { return None; }
    let index = u16_at(element, 8)?;
    let stride = u16_at(element, 10)?;
    if index < 20 || stride < 20 { return None; }
    let (mut package, mut version) = (None, None);
    for i in 0..u16_at(element, 12)? {
        let attr = at(element, index.checked_add(i.checked_mul(stride)?)?, 20)?;
        let Some(name) = xml_string(pool, u32_at(attr, 4)?) else { continue };
        let namespace = u32_at(attr, 0)?;
        let value = || xml_string(pool, u32_at(attr, 16)?);
        if name == "package" && namespace == u32::MAX as usize {
            package = xml_string(pool, u32_at(attr, 8)?).or_else(|| (attr[15] == 3).then(value).flatten());
        } else if name == "versionName" && attr[15] == 3
            && xml_string(pool, namespace).as_deref() == Some("http://schemas.android.com/apk/res/android")
        {
            version = value().filter(|v| version_text(v));
        }
    }
    (package.as_deref() == Some(expected)).then_some(version).flatten()
}

pub(super) fn version_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= 48 && text.bytes().any(|b| b.is_ascii_digit())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+- ".contains(&b))
}

/// Extract `KERNEL_SU_VERSION` from KernelSU's official init banner:
/// `welcome to KernelSU version <NUMBER>` (present in built-in kernels and `kernelsu.ko`).
pub(super) fn extract_ksu_banner_version(bytes: &[u8]) -> Option<String> {
    const PREFIX: &[u8] = b"welcome to KernelSU version ";
    bytes.windows(PREFIX.len()).enumerate().filter(|&(_, window)| window == PREFIX).find_map(|(position, _)| {
        let rest = &bytes[position + PREFIX.len()..];
        let end = rest.iter().take(25).position(|&byte| !byte.is_ascii_alphanumeric() && !b".-".contains(&byte))?;
        if !matches!(rest[end], 0 | b',' | b' ' | b'\n') { return None; }
        let version = std::str::from_utf8(&rest[..end]).ok()?;
        version_text(version).then(|| version.to_owned())
    })
}

pub(super) const LEGACY_VERSION_LOG: &[u8] = b"\x013KernelSU: get_version: copy_to_user failed\n\0";

/// Read the bundled default from the older Raphael ARM64 version handler.
/// Require the log reference, error return and stack store of the first result field.
pub(super) fn legacy_builtin_version(kernel: &[u8]) -> Option<String> {
    if kernel.get(56..60)? != b"ARM\x64" { return None; }
    let log = kernel.windows(LEGACY_VERSION_LOG.len()).position(|window| window == LEGACY_VERSION_LOG)? as i64;
    let instruction = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap());
    let mut version = None;
    for (index, bytes) in kernel.chunks_exact(4).enumerate() {
        let adrp = instruction(bytes);
        if adrp & 0x9f00_001f != 0x9000_0000 { continue; }
        let offset = index * 4;
        let pages = i64::from(((adrp >> 5) & 0x7ffff) << 2 | (adrp >> 29) & 3);
        let page = (offset as i64 & !0xfff) + ((pages << 43) >> 43) * 4096;
        if page != log & !0xfff { continue; }
        let Some(tail) = kernel.get(offset + 4..offset + 28) else { continue };
        let [add, call, status, restore, release, ret] = std::array::from_fn(|i| instruction(&tail[i * 4..i * 4 + 4]));
        if add & 0xffc0_03ff != 0x9100_0000 || page + i64::from((add >> 10) & 0xfff) != log
            || call & 0xfc00_0000 != 0x9400_0000 || status != 0x1280_01a0
            || [restore, release, ret] != [0xf940_0bfe, 0x9100_83ff, 0xd65f_03c0]
        {
            continue;
        }
        let Some(prologue) = kernel[offset.saturating_sub(256)..offset].chunks_exact(4).rev().enumerate()
            .take_while(|&(_, word)| instruction(word) != 0xd65f_03c0)
            .find_map(|(distance, word)| (instruction(word) == 0xd100_83ff).then_some(offset - (distance + 1) * 4))
        else { continue };
        let Some(start) = kernel.get(prologue + 4..prologue + 32).filter(|_| prologue + 32 <= offset) else { continue };
        let mov = instruction(&start[..4]);
        let register = mov & 31;
        let candidate = (mov >> 5) & 0xffff;
        if mov & 0xffe0_0000 != 0x5280_0000 || register == 31 || candidate == 0
            || !start[4..].chunks_exact(4).map(instruction).any(|store| {
                matches!(store ^ register, 0xb900_03e0 | 0xf900_03e0)
            })
        {
            continue;
        }
        if version.is_some_and(|earlier| earlier != candidate) { return None; }
        version = Some(candidate);
    }
    version.map(|candidate| candidate.to_string())
}

/// Extract Magisk's embedded version string (`<VER>:MAGISK`, e.g. `31.1:MAGISK`,
/// `28.1:MAGISK`) from an unpacked `magisk` / `magisk64` / `magisk32` binary.
pub(super) fn extract_magisk_version(bytes: &[u8]) -> Option<String> {
    const MARKER: &[u8] = b":MAGISK";
    let mut offset = 0;
    while let Some(rel) = bytes.get(offset..)?.windows(MARKER.len()).position(|w| w == MARKER) {
        let pos = offset + rel;
        let after = bytes.get(pos + MARKER.len()).copied();
        // Valid binary literal ends at NUL, whitespace, or ':'.
        if matches!(after, None | Some(0) | Some(b':') | Some(b'\n') | Some(b' ')) {
            let start = bytes[..pos]
                .iter()
                .rposition(|&b| !b.is_ascii_alphanumeric() && !b"._-".contains(&b))
                .map_or(0, |idx| idx + 1);
            if let Ok(ver) = std::str::from_utf8(&bytes[start..pos]) {
                let ver = ver.trim_start_matches('v');
                if !ver.is_empty()
                    && ver.len() <= 24
                    && ver.bytes().next().is_some_and(|b| b.is_ascii_digit())
                    && ver.contains('.')
                {
                    return Some(ver.to_owned());
                }
            }
        }
        offset = pos + MARKER.len();
    }
    None
}

/// A loadable `kernelsu.ko` module may declare a version in `.modinfo`
/// (`version=...`) or in its init banner (`welcome to KernelSU version ...`).
/// Neither its kernel ABI (`vermagic`) nor its build hash is treated as a version.
pub(super) fn module_version(elf: &[u8]) -> Option<String> {
    if !elf.starts_with(b"\x7fELF\x02\x01\x01") || u16_at(elf, 16)? != 1 || u16_at(elf, 18)? != 183 { return None; }
    let word = |bytes, offset| -> Option<usize> {
        u64::from_le_bytes(at(bytes, offset, 8)?.try_into().ok()?).try_into().ok()
    };
    let table = word(elf, 40)?;
    let count = u16_at(elf, 60)?;
    let strings = u16_at(elf, 62)?;
    if u16_at(elf, 58)? != 64 || strings >= count || count > 4096 { return None; }
    let section = |i: usize| at(elf, table.checked_add(i * 64)?, 64);
    let data = |header| at(elf, word(header, 24)?, word(header, 32)?);
    let names = data(section(strings)?)?;
    for header in (0..count).filter_map(section) {
        let name = names.get(u32_at(header, 0)?..)?.split(|&b| b == 0).next()?;
        if name != b".modinfo" { continue; }
        if let Some(field) = data(header)?.split(|&b| b == 0).find_map(|line| line.strip_prefix(b"version="))
            && let Some(ver) = std::str::from_utf8(field).ok().filter(|v| version_text(v))
        {
            return Some(ver.to_owned());
        }
    }
    extract_ksu_banner_version(elf)
}

/// Scan `/data/app` once and collect both KernelSU-family and Magisk-family manager APKs.
pub(super) fn scan_managers(apps: &Path) -> ManagerSet {
    let direct = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    let mut ksu = BTreeMap::<&'static str, Option<String>>::new();
    let mut magisk = BTreeMap::<&'static str, Option<String>>::new();
    let mut read = |path: &Path| {
        let Some(folder) = path.file_name().and_then(|name| name.to_str()) else { return; };
        for (package, label, family) in MANAGER_PACKAGES {
            if !folder.strip_prefix(package).is_some_and(|tail| tail.starts_with('-')) { continue; }
            let apk = path.join("base.apk");
            if !fs::symlink_metadata(&apk).is_ok_and(|m| m.is_file() && m.len() <= APK_LIMIT) { continue; }
            if let Some(version) = fs::File::open(apk).ok().and_then(|file| apk_version(file, package)) {
                let target = match family {
                    Family::KernelSu => &mut ksu,
                    Family::Magisk => &mut magisk,
                };
                target.entry(label).and_modify(|earlier| {
                    if earlier.as_ref() != Some(&version) { *earlier = None; }
                }).or_insert(Some(version));
            }
        }
    };
    if direct(apps) {
        for outer in fs::read_dir(apps).into_iter().flatten().flatten().take(4096) {
            let path = outer.path();
            if !direct(&path) { continue; }
            if outer.file_name().as_encoded_bytes().starts_with(b"~~") {
                for inner in fs::read_dir(path).into_iter().flatten().flatten().take(64) {
                    let path = inner.path();
                    if direct(&path) { read(&path); }
                }
            } else {
                read(&path);
            }
        }
    }
    let fmt = |map: BTreeMap<&'static str, Option<String>>| {
        map.into_iter().filter_map(|(label, version)| version.map(|v| format!("{label} {v}"))).collect()
    };
    ManagerSet { kernelsu: fmt(ksu), magisk: fmt(magisk) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_version_does_not_use_the_kernel_abi() {
        // Three ELF64 section headers: null, string table and .modinfo.
        let mut elf = vec![0; 256];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[16] = 1;
        elf[18] = 183;
        elf[40] = 64;
        elf[58] = 64;
        elf[60] = 3;
        elf[62] = 1;
        let names = b"\0.modinfo\0";
        let info = b"vermagic=5.15.0\0srcversion=12345\0version=3.1.0\0";
        elf[152..160].copy_from_slice(&256_u64.to_le_bytes());
        elf[160] = names.len() as u8;
        elf[192] = 1;
        elf[216..224].copy_from_slice(&(256 + names.len() as u64).to_le_bytes());
        elf[224] = info.len() as u8;
        elf.extend_from_slice(names);
        elf.extend_from_slice(info);
        assert_eq!(module_version(&elf).as_deref(), Some("3.1.0"));
        *elf.last_mut().unwrap() = b'x';
        elf[224] = b"vermagic=5.15.0\0srcversion=12345\0".len() as u8;
        assert_eq!(module_version(&elf), None);
    }

    #[test]
    fn extracts_ksu_banner_and_magisk_binary_versions() {
        let kernel = b"\x00\x016KernelSU: welcome to KernelSU version 32767, package name me.weishu.kernelsu\n\x00";
        assert_eq!(extract_ksu_banner_version(kernel).as_deref(), Some("32767"));
        assert_eq!(extract_ksu_banner_version(b"welcome to KernelSU version 32"), None);
        assert_eq!(extract_ksu_banner_version(b"welcome to KernelSU version %d\0welcome to KernelSU version 32767\0").as_deref(), Some("32767"));
        let magisk_bin = b"\x00junk\x0031.1:MAGISK\x00other";
        assert_eq!(extract_magisk_version(magisk_bin).as_deref(), Some("31.1"));
        let magisk_old = b"\x0028.1-alpha:MAGISK:R\x00";
        assert_eq!(extract_magisk_version(magisk_old).as_deref(), Some("28.1-alpha"));
        assert_eq!(extract_magisk_version(b"foo:MAGISK\0"), None);
    }

    #[test]
    fn legacy_version_requires_the_linked_handler_and_agreement() {
        let mut kernel = [0; 512];
        kernel[56..60].copy_from_slice(b"ARM\x64");
        let log = 384;
        kernel[log..log + LEGACY_VERSION_LOG.len()].copy_from_slice(LEGACY_VERSION_LOG);
        let put_handler = |kernel: &mut [u8], offset: usize, version: u32| {
            let words = [
                0xd100_83ff, 0x5280_0008 | version << 5, 0xf900_03e8, 0xd503_201f,
                0xd503_201f, 0xd503_201f, 0xd503_201f, 0xd503_201f,
                0x9000_0000, 0x9100_0000 | (log as u32) << 10, 0x9400_0000, 0x1280_01a0,
                0xf940_0bfe, 0x9100_83ff, 0xd65f_03c0,
            ];
            for (bytes, word) in kernel[offset..].chunks_exact_mut(4).zip(words) {
                bytes.copy_from_slice(&word.to_le_bytes());
            }
        };
        assert_eq!(legacy_builtin_version(&kernel), None);
        put_handler(&mut kernel, 64, 32525);
        put_handler(&mut kernel, 192, 32525);
        assert_eq!(legacy_builtin_version(&kernel).as_deref(), Some("32525"));
        put_handler(&mut kernel, 192, 9999);
        assert_eq!(legacy_builtin_version(&kernel), None);
    }

    #[test]
    #[ignore = "requires a real manager APK in SKYWARD_KSU_APK"]
    fn reads_sukisu_manager_fixture() {
        let path = std::env::var_os("SKYWARD_KSU_APK").unwrap();
        let version = apk_version(fs::File::open(&path).unwrap(), "com.sukisu.ultra").expect("manager version");
        println!("SukiSU Ultra {version}");
        assert_eq!(apk_version(fs::File::open(&path).unwrap(), "me.weishu.kernelsu"), None);
        let apps = tempfile::tempdir().unwrap();
        let app = apps.path().join("~~test/com.sukisu.ultra-test");
        fs::create_dir_all(&app).unwrap();
        fs::copy(&path, app.join("base.apk")).unwrap();
        assert_eq!(scan_managers(apps.path()).kernelsu, [format!("SukiSU Ultra {version}")]);
    }
}
