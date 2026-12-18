use anyhow::{Context, Result, bail, ensure};
use ring::{digest, signature};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

mod catalog;
#[cfg(target_os = "android")]
pub use catalog::{Catalog, DIRECTORY, reopen_font};

#[cfg(any(target_os = "android", test))]
pub mod protocol;

#[cfg(any(target_os = "android", test))]
pub mod clipboard;

#[cfg(any(target_os = "android", test))]
pub mod activity;

#[cfg(any(target_os = "android", test))]
pub mod operations;

#[cfg(any(target_os = "android", test))]
pub mod file_picker;

#[cfg(any(target_os = "android", test))]
mod session;
#[cfg(target_os = "android")]
pub use session::{Session, SessionPool};

#[cfg(any(target_os = "android", test))]
pub mod browser;

const LIMIT: u64 = 512 << 20;
const RUNTIME_EXPANDED_LIMIT: u64 = 512 << 20;
const MANIFEST_LIMIT: u64 = 64 << 10;
const FONT_LIMIT: u64 = 32 << 20;
const MAX_COMMANDS: usize = 8;
const KEY: &str = "16ee367dd2d7ae19a0d162fb7166e0f7692de0ed28794d445eedad086e4873e9";
const EXEC: &str = "usr/bin/aera-plugin";
const BROWSER_EXEC: &str = "usr/bin/aera-browser-worker";
const RETROARCH_EXEC: &str = "usr/bin/retroarch";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ui,
    Browser,
    RetroArch,
    Gallery,
    Telegram,
    Font,
    Unsupported,
}

impl Kind {
    fn executable(self) -> Option<&'static str> {
        match self {
            Self::Ui => Some(EXEC),
            Self::Browser => Some(BROWSER_EXEC),
            Self::RetroArch => Some(RETROARCH_EXEC),
            Self::Gallery | Self::Telegram | Self::Font | Self::Unsupported => None,
        }
    }

    pub fn launchable(self) -> bool {
        !matches!(self, Self::Telegram | Self::Unsupported)
    }

    fn isolated(self) -> bool {
        matches!(self, Self::Browser | Self::RetroArch)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleCommand {
    pub name: String,
    pub executable: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub kind: Kind,
    pub official: bool,
    pub permissions: Vec<String>,
    pub commands: Vec<ConsoleCommand>,
    pub font_family: Option<String>,
    executable: Option<String>,
    payload: &'static str,
    download_storage: bool,
    audio_output: bool,
    read_only_storage: bool,
    manifest_hash: [u8; 32],
    payload_hash: [u8; 32],
    expanded_hash: [u8; 32],
    packed: u64,
    expanded: u64,
    members: u64,
}

impl Plugin {
    pub fn has_permission(&self, name: &str) -> bool {
        self.permissions.iter().any(|item| item == name)
    }

    pub fn executable_path(&self) -> Option<&str> {
        self.executable.as_deref().or_else(|| self.kind.executable())
    }
}

fn hex<const SIZE: usize>(text: &str) -> Result<[u8; SIZE]> {
    ensure!(
        text.len() == SIZE * 2 && text.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid hex field"
    );
    let mut out = [0; SIZE];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)?;
    }
    Ok(out)
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    digest::digest(&digest::SHA256, bytes).as_ref().try_into().unwrap()
}

fn verify(manifest: &[u8], signed: &[u8], key: &[u8]) -> Result<bool> {
    let signed = hex::<64>(std::str::from_utf8(signed)?.trim())?;
    Ok(signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(manifest, &signed)
        .is_ok())
}

fn valid_console_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn valid_console_executable(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && !path.starts_with('/')
        && !path.ends_with('/')
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
}

fn sanitize_description(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    if cleaned.len() <= 512 {
        return cleaned;
    }
    let mut end = 512;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_owned()
}

fn localized_metadata(value: &Value, locale: &str, name: &mut String, description: &mut String) {
    let Some(localizations) = value.get("localizations").and_then(Value::as_object) else {
        return;
    };
    let hyphen = locale.replace('_', "-");
    let under = locale.replace('-', "_");
    let short = locale.split(['_', '-']).next().unwrap_or(locale);
    for candidate in [locale, hyphen.as_str(), under.as_str(), short] {
        if let Some(entry) = localizations.get(candidate).and_then(Value::as_object) {
            if let Some(localized_name) = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 192 && !s.chars().any(char::is_control))
            {
                *name = localized_name.to_owned();
            }
            if let Some(localized_desc) = entry.get("description").and_then(Value::as_str) {
                *description = sanitize_description(localized_desc);
            }
            return;
        }
    }
}

fn parse(manifest: &[u8], locale: Option<&str>) -> Result<Plugin> {
    let value: Value = serde_json::from_slice(manifest)?;
    let text = |key| {
        value[key]
            .as_str()
            .filter(|value| !value.is_empty())
            .with_context(|| format!("missing {key}"))
    };
    let number = |key| value[key].as_u64().with_context(|| format!("missing {key}"));
    let mut permissions = Vec::new();
    if let Some(raw_perms) = value.get("permissions").filter(|v| !v.is_null()) {
        let permissions_arr = raw_perms.as_array().context("invalid AERA permissions")?;
        ensure!(permissions_arr.len() <= 16, "too many AERA permissions");
        for item in permissions_arr {
            let perm = item.as_str().context("invalid AERA permission")?;
            ensure!(
                !perm.is_empty()
                    && perm.len() <= 40
                    && perm
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "invalid AERA permission name"
            );
            permissions.push(perm.to_owned());
        }
    }
    let permits = |permission: &str| permissions.iter().any(|item| item == permission);

    let (id, raw_name, version) = (text("id")?, text("name")?, text("version")?);
    let mut name = raw_name.to_owned();
    let mut description = sanitize_description(
        value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if let Some(locale) = locale {
        localized_metadata(&value, locale, &mut name, &mut description);
    }

    let mut commands = Vec::new();
    if let Some(raw_commands) = value.get("commands") {
        let array = raw_commands.as_array().context("invalid AERA commands")?;
        ensure!(array.len() <= MAX_COMMANDS, "too many AERA console commands");
        let mut seen = HashSet::new();
        for item in array {
            let cmd_name = item["name"].as_str().context("missing console command name")?;
            let cmd_exec = item["executable"]
                .as_str()
                .context("missing console command executable")?;
            ensure!(
                valid_console_name(cmd_name)
                    && valid_console_executable(cmd_exec)
                    && seen.insert(cmd_name.to_owned()),
                "invalid AERA console command"
            );
            commands.push(ConsoleCommand {
                name: cmd_name.to_owned(),
                executable: cmd_exec.to_owned(),
            });
        }
    }

    ensure!(number("schema")? == 1, "unsupported AERA package schema");
    let payload = match text("payload")? {
        "runtime.xz" => "runtime.xz",
        "font.ttf" => "font.ttf",
        "font.otf" => "font.otf",
        _ => bail!("unknown AERA package payload"),
    };

    let protocol_version = value
        .get("protocol_version")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let raw_exec = value
        .get("executable")
        .and_then(Value::as_str)
        .unwrap_or("");
    let ui_exec = if raw_exec.is_empty() {
        Some(EXEC)
    } else if valid_console_executable(raw_exec) {
        Some(raw_exec)
    } else {
        None
    };

    let (kind, executable) = match (text("type")?, text("entry")?, number("min_host_api")?, payload) {
        ("ui-runtime", "main", 1..=2, "runtime.xz")
            if protocol_version == 2
                && ui_exec.is_some()
                && permits("display")
                && permits("touch-input") =>
        {
            (Kind::Ui, ui_exec.map(str::to_owned))
        }
        ("browser-runtime", "browser", 1..=2, "runtime.xz")
            if permits("network") && permits("display") =>
        {
            (Kind::Browser, None)
        }
        ("app-runtime", "retroarch", 1..=2, "runtime.xz")
            if permits("display") && permits("touch-input") =>
        {
            (Kind::RetroArch, None)
        }
        ("app-runtime", "gallery", 1..=2, "runtime.xz")
            if permits("display") && permits("touch-input") =>
        {
            (Kind::Gallery, None)
        }
        ("app-runtime", "telegram", 1..=2, "runtime.xz")
            if permits("network") && permits("encrypted-private-storage") =>
        {
            (Kind::Telegram, None)
        }
        ("theme-extension", "font", 1..=2, "font.ttf" | "font.otf")
            if permissions.is_empty()
                && protocol_version == 1
                && raw_exec.is_empty() =>
        {
            (Kind::Font, None)
        }
        _ => (Kind::Unsupported, None),
    };

    let font_family = value
        .get("font_family")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
        .map(str::to_owned);

    ensure!(
        (2..=64).contains(&id.len())
            && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && id.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')),
        "invalid plugin ID"
    );
    ensure!(
        name.len() <= 192
            && version.len() <= 64
            && [name.as_str(), version]
                .into_iter()
                .all(|label| !label.chars().any(char::is_control)),
        "invalid plugin label"
    );
    let packed = number("payload_size")?;
    let limit = if payload == "runtime.xz" { LIMIT } else { FONT_LIMIT };
    ensure!((1..=limit).contains(&packed), "AERA payload exceeds host limits");
    let (expanded, members, expanded_hash) = if payload == "runtime.xz" {
        let (expanded, members) = (number("expanded_size")?, number("member_count")?);
        let expanded_limit = RUNTIME_EXPANDED_LIMIT;
        ensure!(
            (12..=expanded_limit).contains(&expanded) && (1..=4096).contains(&members),
            "AERA runtime exceeds host limits"
        );
        (expanded, members, hex(text("expanded_sha256")?)?)
    } else {
        (0, 0, [0; 32])
    };

    let download_storage = kind == Kind::Browser && permits("download-storage");
    let audio_output = kind.isolated() && permits("audio-output");
    let read_only_storage = kind == Kind::RetroArch && permits("read-only-storage");

    Ok(Plugin {
        id: id.into(),
        name,
        version: version.into(),
        description,
        kind,
        official: false,
        permissions,
        commands,
        font_family,
        executable,
        payload,
        download_storage,
        audio_output,
        read_only_storage,
        manifest_hash: hash(manifest),
        payload_hash: hex(text("payload_sha256")?)?,
        expanded_hash,
        packed,
        expanded,
        members,
    })
}

fn read_member(zip: &mut zip::ZipArchive<File>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let member = zip.by_name(name)?;
    ensure!(
        member.is_file() && !member.is_symlink() && member.size() <= limit,
        "invalid package member {name}"
    );
    let mut bytes = Vec::new();
    member.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "oversized package member {name}");
    Ok(bytes)
}

pub struct Package {
    zip: zip::ZipArchive<File>,
    pub plugin: Plugin,
}

impl Package {
    pub fn open(path: &Path, allow_unofficial: bool) -> Result<Self> {
        Self::open_localized(path, allow_unofficial, None)
    }

    pub fn open_localized(path: &Path, allow_unofficial: bool, locale: Option<&str>) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file() && meta.len() <= LIMIT + (1 << 20), "invalid AERA package file");
        let mut zip = zip::ZipArchive::new(file)?;
        ensure!(zip.len() <= 16, "unexpected AERA package members");
        let mut names = HashSet::new();
        for name in zip.file_names() {
            let name = name?;
            if name.ends_with('/') {
                continue;
            }
            ensure!(names.insert(name.into_owned()), "duplicate AERA package member");
        }
        let has_signature = names.contains("plugin.json.sig");
        ensure!(
            names.len() == 2 + usize::from(has_signature),
            "unexpected AERA package members"
        );
        let manifest = read_member(&mut zip, "plugin.json", MANIFEST_LIMIT)?;
        let official = if has_signature {
            read_member(&mut zip, "plugin.json.sig", 4096)
                .ok()
                .and_then(|signed| verify(&manifest, &signed, &hex::<32>(KEY).ok()?).ok())
                .unwrap_or(false)
        } else {
            false
        };
        ensure!(official || allow_unofficial, "AERA manifest signature is not trusted");
        let mut plugin = parse(&manifest, locale)?;
        plugin.official = official;
        if !official && plugin.kind == Kind::Telegram {
            plugin.kind = Kind::Unsupported;
        }
        {
            let payload = zip.by_name(plugin.payload)?;
            ensure!(
                payload.is_file() && !payload.is_symlink() && payload.size() == plugin.packed,
                "invalid AERA payload member"
            );
        }
        Ok(Self { zip, plugin })
    }

    fn verified_payload(&mut self) -> Result<Vec<u8>> {
        let packed = read_member(&mut self.zip, self.plugin.payload, self.plugin.packed)?;
        ensure!(
            packed.len() as u64 == self.plugin.packed && hash(&packed) == self.plugin.payload_hash,
            "AERA payload does not match manifest payload hash"
        );
        Ok(packed)
    }

    pub fn verify_capability_payload(&mut self) -> Result<()> {
        let _ = self.verified_payload()?;
        Ok(())
    }

    pub fn font_bytes(&mut self) -> Result<Vec<u8>> {
        ensure!(self.plugin.kind == Kind::Font, "not an AERA font extension");
        let bytes = self.verified_payload()?;
        let valid_sfnt = bytes.starts_with(b"\0\x01\0\0")
            || bytes.starts_with(b"OTTO")
            || bytes.starts_with(b"true")
            || bytes.starts_with(b"ttcf");
        ensure!(valid_sfnt, "AERA font payload does not match a valid SFNT format");
        Ok(bytes)
    }

    pub fn stage(&mut self, root: &Path) -> Result<PathBuf> {
        let exec = self
            .plugin
            .executable_path()
            .context("AERA package requires an unsupported host interface")?
            .to_owned();
        let packed = self.verified_payload()?;
        let stream = liblzma::stream::Stream::new_stream_decoder(LIMIT, 0)?;
        let decoder = liblzma::bufread::XzDecoder::new_stream(packed.as_slice(), stream);
        let mut reader = DigestReader {
            inner: decoder.take(self.plugin.expanded),
            digest: digest::Context::new(&digest::SHA256),
            bytes: 0,
        };
        let entry = unpack(root, &mut reader, self.plugin.members, self.plugin.kind, &exec)?;
        let mut extra = [0];
        ensure!(
            reader.bytes == self.plugin.expanded
                && reader.inner.into_inner().read(&mut extra)? == 0
                && reader.digest.finish().as_ref() == self.plugin.expanded_hash,
            "expanded AERA runtime does not match manifest"
        );
        Ok(entry)
    }
}

struct DigestReader<T> {
    inner: T,
    digest: digest::Context,
    bytes: u64,
}

impl<T: Read> Read for DigestReader<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.digest.update(&buffer[..read]);
        self.bytes += read as u64;
        Ok(read)
    }
}

fn field<const N: usize>(reader: &mut impl Read) -> Result<[u8; N]> {
    let mut buffer = [0; N];
    reader.read_exact(&mut buffer).context("truncated AERA runtime")?;
    Ok(buffer)
}

fn path_safe(name: &str) -> bool {
    !name
        .split('/')
        .any(|part| matches!(part, "" | "." | "..") || part.contains('\\') || part.chars().any(char::is_control))
}

fn unpack(root: &Path, reader: &mut impl Read, members: u64, kind: Kind, exec: &str) -> Result<PathBuf> {
    ensure!(&field::<8>(reader)? == b"AERAWEB1", "unknown AERA runtime format");
    let count = u32::from_le_bytes(field(reader)?);
    ensure!(u64::from(count) == members, "AERA member count mismatch");
    let mut offset = 12_u64;
    let mut names = HashSet::new();
    let mut files = HashSet::new();
    let mut aliases = Vec::new();
    let mut directories = HashSet::new();
    let mut prepare_parent = |path: &Path| -> Result<()> {
        let parent = path.parent().context("no member parent")?;
        fs::create_dir_all(parent)?;
        if kind.isolated() {
            for directory in parent.ancestors().take_while(|path| *path != root) {
                if directories.insert(directory.to_owned()) {
                    fs::set_permissions(directory, Permissions::from_mode(0o755))?;
                }
            }
        }
        Ok(())
    };
    for _ in 0..count {
        let length = u16::from_le_bytes(field(reader)?);
        let mode = u16::from_le_bytes(field(reader)?);
        let size = u64::from_le_bytes(field(reader)?);
        ensure!(
            (1..240).contains(&length)
                && matches!(mode, 0 | 0o644 | 0o755)
                && size <= RUNTIME_EXPANDED_LIMIT,
            "invalid AERA file record"
        );
        let mut name = vec![0; usize::from(length)];
        reader.read_exact(&mut name)?;
        let name = String::from_utf8(name)?;
        ensure!(path_safe(&name) && names.insert(name.clone()), "unsafe or duplicate AERA member path");
        offset += 12 + u64::from(length);
        let padding = (4 - offset % 4) % 4;
        let mut pad = [0; 3];
        reader.read_exact(&mut pad[..padding as usize])?;
        ensure!(pad == [0; 3], "invalid AERA record padding");
        offset += padding + size;
        if mode == 0 {
            ensure!((1..240).contains(&size) && name != exec, "invalid AERA file alias");
            let mut target = vec![0; size as usize];
            reader.read_exact(&mut target)?;
            aliases.push((name, String::from_utf8(target)?));
            continue;
        }
        let path = root.join(&name);
        prepare_parent(&path)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(u32::from(mode))
            .open(path)?;
        let mut body = reader.take(size);
        if name == exec {
            let head = field::<20>(&mut body)?;
            ensure!(
                mode == 0o755 && head.starts_with(b"\x7fELF\x02\x01\x01") && head[18..20] == [183, 0],
                "expected an ARM64 ELF executable"
            );
            io::copy(&mut head.as_slice(), &mut file)?;
        }
        io::copy(&mut body, &mut file)?;
        ensure!(body.limit() == 0, "truncated AERA file body");
        if kind.isolated() {
            file.set_permissions(Permissions::from_mode(u32::from(mode)))?;
        }
        files.insert(name);
    }
    ensure!(files.contains(exec), "AERA runtime lacks its exact executable");
    for (name, target) in aliases {
        ensure!(files.contains(&target), "AERA alias must target an extracted regular file");
        let path = root.join(name);
        prepare_parent(&path)?;
        fs::hard_link(root.join(target), path)?;
    }
    Ok(root.join(exec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_checks_exact_bytes() -> Result<()> {
        use ring::{
            rand::SystemRandom,
            signature::{Ed25519KeyPair, KeyPair},
        };
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let signer = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
        let text = b"{\"schema\":1}";
        let signed = ::hex::encode(signer.sign(text));
        assert!(verify(text, signed.as_bytes(), signer.public_key().as_ref())?);
        assert!(!verify(b"{}", signed.as_bytes(), signer.public_key().as_ref())?);
        assert!(!verify(text, signed.as_bytes(), &hex::<32>(KEY)?)?);
        assert!(verify(text, b"not a signature", &hex::<32>(KEY)?).is_err());
        Ok(())
    }

    #[test]
    fn manifest_parses_permissions_localization_and_commands() -> Result<()> {
        let manifest = serde_json::json!({
            "schema": 1,
            "type": "ui-runtime",
            "entry": "main",
            "min_host_api": 2,
            "protocol_version": 2,
            "executable": EXEC,
            "id": "settings-backup",
            "name": "Settings Backup",
            "description": "English",
            "version": "0.2.1",
            "permissions": ["display", "touch-input", "settings-backup", "settings-restore"],
            "commands": [{"name": "aera-settings", "executable": "usr/bin/aera-settings"}],
            "localizations": {
                "zh_CN": {"name": "设置备份", "description": "备份或恢复设置"}
            },
            "payload": "runtime.xz",
            "payload_size": 3,
            "expanded_size": 12,
            "member_count": 1,
            "payload_sha256": "0".repeat(64),
            "expanded_sha256": "0".repeat(64)
        });
        let plugin = parse(&manifest.to_string().into_bytes(), Some("zh-CN"))?;
        assert_eq!(plugin.kind, Kind::Ui);
        assert_eq!(plugin.name, "设置备份");
        assert_eq!(plugin.description, "备份或恢复设置");
        assert!(plugin.has_permission("settings-backup"));
        assert!(!plugin.has_permission("screen-mirror"));
        assert_eq!(plugin.commands.len(), 1);
        assert_eq!(plugin.commands[0].name, "aera-settings");

        // Unofficial / custom UI plugin with extra permissions or omitted permissions still parses cleanly.
        let mut custom = manifest.clone();
        custom["permissions"] = serde_json::json!(["display", "touch-input", "network"]);
        custom["description"] = serde_json::Value::String("x".repeat(400));
        let custom_plugin = parse(&custom.to_string().into_bytes(), None)?;
        assert_eq!(custom_plugin.kind, Kind::Ui);
        assert_eq!(custom_plugin.description.len(), 400);

        // Gallery capability package is launchable via host Files/media browser.
        let gallery = serde_json::json!({
            "schema": 1, "type": "app-runtime", "entry": "gallery", "min_host_api": 1,
            "id": "gallery", "name": "AERA Gallery", "version": "1.1.1",
            "permissions": ["display", "touch-input", "read-only-storage"],
            "payload": "runtime.xz", "payload_size": 144, "expanded_size": 99, "member_count": 1,
            "payload_sha256": "0".repeat(64), "expanded_sha256": "0".repeat(64)
        });
        let gallery_plugin = parse(&gallery.to_string().into_bytes(), None)?;
        assert_eq!(gallery_plugin.kind, Kind::Gallery);
        assert!(gallery_plugin.kind.launchable());
        Ok(())
    }

    #[test]
    fn extraction_rejects_traversal_and_accepts_a_bounded_arm64_runtime() -> Result<()> {
        let root = tempfile::tempdir()?;
        let make = |name: &str| {
            let mut payload = b"AERAWEB1\x01\0\0\0".to_vec();
            let mut elf = [0; 64];
            elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            elf[18] = 183;
            payload.extend((name.len() as u16).to_le_bytes());
            payload.extend(0o755_u16.to_le_bytes());
            payload.extend((elf.len() as u64).to_le_bytes());
            payload.extend(name.as_bytes());
            payload.resize(payload.len().next_multiple_of(4), 0);
            payload.extend(elf);
            payload
        };
        assert!(unpack(root.path(), &mut make("../bad").as_slice(), 1, Kind::Ui, EXEC).is_err());
        assert_eq!(
            unpack(root.path(), &mut make(EXEC).as_slice(), 1, Kind::Ui, EXEC)?,
            root.path().join(EXEC)
        );
        assert!(unpack(root.path(), &mut make(EXEC).as_slice(), 1, Kind::Ui, EXEC).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "set SKYWARD_AERA_FIXTURE to a signed official .aerap package"]
    fn official_package_fixture() -> Result<()> {
        let path = std::env::var_os("SKYWARD_AERA_FIXTURE")
            .context("missing official package fixture")?;
        let mut package = Package::open(Path::new(&path), false)?;
        let root = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        if matches!(package.plugin.kind, Kind::Telegram | Kind::Gallery) {
            assert!(!package.verified_payload()?.is_empty());
            if package.plugin.kind == Kind::Telegram {
                assert!(!package.plugin.kind.launchable());
                assert!(package.stage(root.path()).is_err());
            } else {
                assert!(package.plugin.kind.launchable());
                package.verify_capability_payload()?;
            }
            return Ok(());
        }
        let entry = package.stage(root.path())?;
        assert!(entry.is_file());
        if package.plugin.kind.isolated() {
            assert_eq!(root.path().metadata()?.permissions().mode() & 0o777, 0o700);
            assert_eq!(entry.metadata()?.permissions().mode() & 0o755, 0o755);
            for directory in entry
                .parent()
                .unwrap()
                .ancestors()
                .take_while(|path| *path != root.path())
            {
                assert_eq!(directory.metadata()?.permissions().mode() & 0o777, 0o755);
            }
        }
        Ok(())
    }
}
