//! Host-mediated privileged operations for AERA Host API 2 plugins.
//! Matches `aeraui/features/plugin_api/operations.cpp`, adapted to Skyward's
//! settings storage and Android user 0 SettingsProvider files.

use super::Plugin;
use super::protocol::Operation;
use anyhow::{Context, Result, ensure};
use skyward_ui::{Lang, app::AeraOperationPrompt};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

const MAX_SETTINGS_BYTES: u64 = 64 * 1024;
const MAX_ANDROID_SETTINGS_BYTES: u64 = 2 * 1024 * 1024;
const ANDROID_SYSTEM_UID: u32 = 1000;
const ANDROID_SYSTEM_GID: u32 = 1000;
const ANDROID_SETTINGS_MODE: u32 = 0o600;
const BACKUP_DIR_REL: &str = "Skyward/SettingsBackups";
const RECOVERY_BACKUP_NAME: &str = "recovery-settings.json";
const ANDROID_BACKUP_SUBDIR: &str = "AndroidSettings";
const ANDROID_MANIFEST: &str = "snapshot.v2";
const ANDROID_RESTORE_MARKER: &str = ".aera-settings-restore";
const LINEAGE_SETTINGS_DB: &str = "lineagesettings.db";
const ANDROID_XML_FILES: [&str; 3] = [
    "settings_system.xml",
    "settings_secure.xml",
    "settings_global.xml",
];
const ANDROID_MANIFEST_WITHOUT_LINEAGE: &str = "AERA_ANDROID_SETTINGS_V2\nsettings_system.xml\nsettings_secure.xml\nsettings_global.xml\nlineagesettings.db=0\n";
const ANDROID_MANIFEST_WITH_LINEAGE: &str = "AERA_ANDROID_SETTINGS_V2\nsettings_system.xml\nsettings_secure.xml\nsettings_global.xml\nlineagesettings.db=1\n";

#[derive(Clone, Copy)]
enum Validation {
    None,
    SettingsXml,
    Sqlite,
}

pub fn operation_allowed(plugin: &Plugin, operation: Operation) -> bool {
    plugin.kind == super::Kind::Ui && plugin.has_permission(operation.required_permission())
}

pub fn prompt_for(request_id: u32, operation: Operation, lang: Lang) -> AeraOperationPrompt {
    let (title, prompt) = match operation {
        Operation::BackupSettings => (
            lang.among("备份 Recovery 设置？", "備份 Recovery 設定？", "Back up recovery settings?"),
            lang.among(
                "插件请求由宿主备份当前 Skyward Recovery 偏好设置到内置存储的 Skyward/SettingsBackups。",
                "外掛請求由宿主備份目前 Skyward Recovery 偏好設定至內部儲存的 Skyward/SettingsBackups。",
                "This plugin is asking Skyward to back up recovery preferences into Skyward/SettingsBackups.",
            ),
        ),
        Operation::RestoreSettings => (
            lang.among("恢复 Recovery 设置？", "還原 Recovery 設定？", "Restore recovery settings?"),
            lang.among(
                "插件请求由宿主使用最近备份替换当前 Skyward Recovery 偏好设置。",
                "外掛請求由宿主使用最近備份取代目前 Skyward Recovery 偏好設定。",
                "This plugin is asking Skyward to replace current recovery preferences with the saved backup.",
            ),
        ),
        Operation::BackupAndroidSettings => (
            lang.among("备份 Android 设置？", "備份 Android 設定？", "Back up Android settings?"),
            lang.among(
                "宿主将保存用户 0 的 Android system、secure、global 及可用的 Lineage 设置（不含锁屏凭据、账户、应用数据和 SSAID）。",
                "宿主將儲存使用者 0 的 Android system、secure、global 及可用的 Lineage 設定（不含鎖屏憑證、帳戶、應用資料與 SSAID）。",
                "Skyward will save user 0's Android system, secure, global, and available Lineage settings. Lock credentials, accounts, app data, and SSAIDs are excluded.",
            ),
        ),
        Operation::RestoreAndroidSettings => (
            lang.among("恢复 Android 设置？", "還原 Android 設定？", "Restore Android settings?"),
            lang.among(
                "宿主将事务性替换用户 0 的 Android 与 ROM 设置。请仅在同一 ROM 与 Android 版本上恢复。",
                "宿主將交易式取代使用者 0 的 Android 與 ROM 設定。請僅在同一 ROM 與 Android 版本上還原。",
                "Skyward will transactionally replace user 0's saved Android and ROM settings. Restore only onto the same ROM and Android version.",
            ),
        ),
        Operation::StartMirror => (
            lang.among("启动 USB 投屏？", "啟動 USB 鏡像？", "Start USB Mirror?"),
            lang.among(
                "当前 Skyward 构建尚未内置 AERA 远程投屏服务。",
                "目前 Skyward 建置尚未內建 AERA 遠端鏡像服務。",
                "This Skyward build does not include AERA's remote screen mirror server.",
            ),
        ),
        Operation::StopMirror => (
            lang.among("停止投屏？", "停止鏡像？", "Stop AERA Mirror?"),
            lang.among(
                "停止 AERA 远程投屏服务。",
                "停止 AERA 遠端鏡像服務。",
                "Stop AERA remote screen mirror.",
            ),
        ),
        Operation::StartWifiMirror => (
            lang.among("启动 Wi-Fi 投屏？", "啟動 Wi-Fi 鏡像？", "Start Wi-Fi Mirror?"),
            lang.among(
                "当前 Skyward 构建尚未内置 AERA 远程投屏服务。",
                "目前 Skyward 建置尚未內建 AERA 遠端鏡像服務。",
                "This Skyward build does not include AERA's remote screen mirror server.",
            ),
        ),
    };
    AeraOperationPrompt {
        request_id,
        title: title.into(),
        prompt: prompt.into(),
        destructive: operation.destructive(),
    }
}

/// Executes a host-mediated operation once approved by the user.
/// Returns `(success, human_readable_message)`.
#[cfg(target_os = "android")]
pub fn run_operation(
    plugin: &Plugin,
    operation: Operation,
    raphael: bool,
    current_settings: Option<&skyward_ui::settings::Settings>,
    on_restore_settings: &mut dyn FnMut(skyward_ui::settings::Settings),
) -> (bool, String) {
    if !operation_allowed(plugin, operation) {
        return (false, "Permission denied by the AERA host.".into());
    }
    match operation {
        Operation::StartMirror | Operation::StartWifiMirror => (
            false,
            "Screen mirroring server is not available in this Skyward build.".into(),
        ),
        Operation::StopMirror => (true, "AERA Mirror stopped.".into()),
        Operation::BackupSettings => {
            let Some(settings) = current_settings else {
                return (false, "Recovery settings are unavailable.".into());
            };
            match backup_recovery_settings(Path::new(skyward_crypto::data::SDCARD), &settings.text()) {
                Ok(()) => (true, "Recovery preferences backed up to Skyward/SettingsBackups.".into()),
                Err(error) => (false, format!("Could not create the recovery settings backup: {error:#}")),
            }
        }
        Operation::RestoreSettings => {
            match restore_recovery_settings(Path::new(skyward_crypto::data::SDCARD), raphael) {
                Ok(restored) => {
                    on_restore_settings(restored);
                    (true, "Recovery preferences restored.".into())
                }
                Err(error) => (false, format!("No valid recovery settings backup was found: {error:#}")),
            }
        }
        Operation::BackupAndroidSettings => {
            match backup_android_settings(
                Path::new("/data/system/users/0"),
                &Path::new(skyward_crypto::data::SDCARD).join(BACKUP_DIR_REL),
            ) {
                Ok(()) => (
                    true,
                    "Android and ROM settings backed up to Skyward/SettingsBackups/AndroidSettings.".into(),
                ),
                Err(error) => (false, format!("Could not create a complete Android settings snapshot: {error:#}")),
            }
        }
        Operation::RestoreAndroidSettings => {
            match restore_android_settings(
                Path::new("/data/system/users/0"),
                &Path::new(skyward_crypto::data::SDCARD).join(BACKUP_DIR_REL),
                true,
            ) {
                Ok(()) => (
                    true,
                    "Android and ROM settings restored. They apply on the next Android boot.".into(),
                ),
                Err(error) => (false, format!("No complete, valid Android settings snapshot was found: {error:#}")),
            }
        }
    }
}

fn open_dir_nofollow(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn ensure_child_dir(parent: &File, name: &str) -> Result<File> {
    let cname = CString::new(name)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mut fd = unsafe { libc::openat(parent.as_raw_fd(), cname.as_ptr(), flags) };
    if fd < 0 && io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
        if unsafe { libc::mkdirat(parent.as_raw_fd(), cname.as_ptr(), 0o700) } != 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(err.into());
            }
        }
        fd = unsafe { libc::openat(parent.as_raw_fd(), cname.as_ptr(), flags) };
    }
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let dir = unsafe { File::from_raw_fd(fd) };
    ensure!(dir.metadata()?.is_dir(), "expected directory for {name}");
    Ok(dir)
}

fn open_backup_dir(sdcard: &Path) -> Result<File> {
    let mut dir = open_dir_nofollow(sdcard).context("shared storage is unavailable")?;
    for part in BACKUP_DIR_REL.split('/') {
        dir = ensure_child_dir(&dir, part)?;
    }
    Ok(dir)
}

pub fn backup_recovery_settings(sdcard: &Path, text: &str) -> Result<()> {
    ensure!(
        !text.is_empty() && text.len() as u64 <= MAX_SETTINGS_BYTES,
        "settings size out of bounds"
    );
    let backup = open_backup_dir(sdcard)?;
    write_atomic_in_dir(&backup, RECOVERY_BACKUP_NAME, text.as_bytes(), false)
}

#[cfg(target_os = "android")]
fn restore_recovery_settings(sdcard: &Path, raphael: bool) -> Result<skyward_ui::settings::Settings> {
    let backup = open_backup_dir(sdcard)?;
    let bytes = read_bounded_in_dir(&backup, RECOVERY_BACKUP_NAME, MAX_SETTINGS_BYTES, Validation::None)?;
    let text = std::str::from_utf8(&bytes).context("backup settings are not UTF-8")?;
    let parsed = skyward_ui::settings::Settings::read(text)?;
    crate::settings::write(&parsed, raphael)?;
    Ok(parsed)
}

fn validate_contents(bytes: &[u8], validation: Validation) -> bool {
    match validation {
        Validation::None => true,
        Validation::SettingsXml => {
            if bytes.is_empty() || bytes.len() as u64 > MAX_ANDROID_SETTINGS_BYTES {
                return false;
            }
            let head = &bytes[..bytes.len().min(1024)];
            let tail = &bytes[bytes.len().saturating_sub(1024)..];
            let head = String::from_utf8_lossy(head);
            let tail = String::from_utf8_lossy(tail);
            head.contains("<?xml") && head.contains("<settings") && tail.contains("</settings>")
        }
        Validation::Sqlite => {
            bytes.len() >= 100
                && bytes.len() as u64 <= MAX_ANDROID_SETTINGS_BYTES
                && bytes.starts_with(b"SQLite format 3\0")
        }
    }
}

fn read_bounded_in_dir(
    dir: &File,
    name: &str,
    max_bytes: u64,
    validation: Validation,
) -> Result<Vec<u8>> {
    let cname = CString::new(name)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("open {name}"));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() > 0 && meta.len() <= max_bytes,
        "invalid file size for {name}"
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= max_bytes && validate_contents(&bytes, validation),
        "invalid contents for {name}"
    );
    Ok(bytes)
}

fn write_atomic_in_dir(dir: &File, name: &str, bytes: &[u8], android_metadata: bool) -> Result<()> {
    let temp = format!("{name}.new");
    let ctemp = CString::new(temp.as_str())?;
    let cname = CString::new(name)?;
    unsafe { libc::unlinkat(dir.as_raw_fd(), ctemp.as_ptr(), 0) };
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            ctemp.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            ANDROID_SETTINGS_MODE,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("create {temp}"));
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    let write_res = (|| -> Result<()> {
        if android_metadata {
            if unsafe { libc::fchown(file.as_raw_fd(), ANDROID_SYSTEM_UID, ANDROID_SYSTEM_GID) } != 0 {
                return Err(io::Error::last_os_error()).context("chown Android settings file");
            }
            file.set_permissions(Permissions::from_mode(ANDROID_SETTINGS_MODE))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_res {
        drop(file);
        unsafe { libc::unlinkat(dir.as_raw_fd(), ctemp.as_ptr(), 0) };
        return Err(error);
    }
    drop(file);
    if unsafe { libc::renameat(dir.as_raw_fd(), ctemp.as_ptr(), dir.as_raw_fd(), cname.as_ptr()) } != 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::unlinkat(dir.as_raw_fd(), ctemp.as_ptr(), 0) };
        return Err(err).with_context(|| format!("rename {temp} to {name}"));
    }
    dir.sync_all()?;
    Ok(())
}

fn remove_staged(system_dir: &Path) {
    for name in ANDROID_XML_FILES.into_iter().chain([LINEAGE_SETTINGS_DB]) {
        let _ = fs::remove_file(system_dir.join(format!("{name}.aera-new")));
        let _ = fs::remove_file(system_dir.join(format!("{name}.aera-new.new")));
    }
}

fn repair_interrupted_restore(system_dir: &Path) -> Result<()> {
    remove_staged(system_dir);
    let marker = system_dir.join(ANDROID_RESTORE_MARKER);
    let interrupted = fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file());
    for name in ANDROID_XML_FILES.into_iter().chain([LINEAGE_SETTINGS_DB]) {
        let prev = system_dir.join(format!("{name}.aera-previous"));
        let curr = system_dir.join(name);
        let prev_meta = match fs::symlink_metadata(&prev) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        ensure!(prev_meta.is_file(), "unexpected non-regular rollback file");
        if interrupted {
            if curr.exists() {
                fs::remove_file(&curr)?;
            }
            fs::rename(&prev, &curr)?;
        } else if fs::symlink_metadata(&curr).is_ok() {
            fs::remove_file(&prev)?;
        } else {
            fs::rename(&prev, &curr)?;
        }
    }
    if interrupted {
        let _ = fs::remove_file(&marker);
    }
    open_dir_nofollow(system_dir)?.sync_all()?;
    Ok(())
}

pub fn backup_android_settings(system_dir: &Path, backup_parent: &Path) -> Result<()> {
    let sys = open_dir_nofollow(system_dir).context("Android user 0 settings unavailable")?;
    fs::create_dir_all(backup_parent)?;
    let parent = open_dir_nofollow(backup_parent)?;
    let android_backup = ensure_child_dir(&parent, ANDROID_BACKUP_SUBDIR)?;
    let cmanifest = CString::new(ANDROID_MANIFEST)?;
    unsafe { libc::unlinkat(android_backup.as_raw_fd(), cmanifest.as_ptr(), 0) };

    for name in ANDROID_XML_FILES {
        let bytes = read_bounded_in_dir(&sys, name, MAX_ANDROID_SETTINGS_BYTES, Validation::SettingsXml)?;
        write_atomic_in_dir(&android_backup, name, &bytes, false)?;
    }

    let lineage_path = system_dir.join(LINEAGE_SETTINGS_DB);
    let has_lineage = match fs::symlink_metadata(&lineage_path) {
        Ok(meta) => {
            ensure!(meta.is_file(), "invalid Lineage settings file");
            let bytes = read_bounded_in_dir(
                &sys,
                LINEAGE_SETTINGS_DB,
                MAX_ANDROID_SETTINGS_BYTES,
                Validation::Sqlite,
            )?;
            write_atomic_in_dir(&android_backup, LINEAGE_SETTINGS_DB, &bytes, false)?;
            true
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let cname = CString::new(LINEAGE_SETTINGS_DB)?;
            unsafe { libc::unlinkat(android_backup.as_raw_fd(), cname.as_ptr(), 0) };
            false
        }
        Err(err) => return Err(err.into()),
    };

    let manifest = if has_lineage {
        ANDROID_MANIFEST_WITH_LINEAGE
    } else {
        ANDROID_MANIFEST_WITHOUT_LINEAGE
    };
    write_atomic_in_dir(&android_backup, ANDROID_MANIFEST, manifest.as_bytes(), false)
}

pub fn restore_android_settings(
    system_dir: &Path,
    backup_parent: &Path,
    android_metadata: bool,
) -> Result<()> {
    let sys = open_dir_nofollow(system_dir).context("Android user 0 settings unavailable")?;
    let parent = open_dir_nofollow(backup_parent)?;
    let android_backup = ensure_child_dir(&parent, ANDROID_BACKUP_SUBDIR)?;
    let manifest_bytes = read_bounded_in_dir(&android_backup, ANDROID_MANIFEST, 256, Validation::None)?;
    let manifest = std::str::from_utf8(&manifest_bytes).context("invalid snapshot manifest")?;
    let has_lineage = match manifest {
        ANDROID_MANIFEST_WITH_LINEAGE => true,
        ANDROID_MANIFEST_WITHOUT_LINEAGE => false,
        _ => anyhow::bail!("unknown Android settings snapshot manifest"),
    };

    let mut staged_data: Vec<(&str, Vec<u8>)> = Vec::with_capacity(4);
    for name in ANDROID_XML_FILES {
        let bytes = read_bounded_in_dir(&android_backup, name, MAX_ANDROID_SETTINGS_BYTES, Validation::SettingsXml)?;
        staged_data.push((name, bytes));
    }
    if has_lineage {
        let bytes = read_bounded_in_dir(
            &android_backup,
            LINEAGE_SETTINGS_DB,
            MAX_ANDROID_SETTINGS_BYTES,
            Validation::Sqlite,
        )?;
        staged_data.push((LINEAGE_SETTINGS_DB, bytes));
    }

    repair_interrupted_restore(system_dir)?;
    for (name, bytes) in &staged_data {
        let staged = format!("{name}.aera-new");
        if let Err(err) = write_atomic_in_dir(&sys, &staged, bytes, android_metadata) {
            remove_staged(system_dir);
            return Err(err);
        }
    }

    // Create restore marker before swapping live files so interrupted swaps roll back.
    write_atomic_in_dir(&sys, ANDROID_RESTORE_MARKER, b"1", android_metadata)?;

    let mut saved = Vec::new();
    for (name, _) in &staged_data {
        let curr = system_dir.join(name);
        let prev = system_dir.join(format!("{name}.aera-previous"));
        if let Err(err) = fs::rename(&curr, &prev) {
            for rollback in saved {
                let _ = fs::rename(system_dir.join(format!("{rollback}.aera-previous")), system_dir.join(rollback));
            }
            let _ = fs::remove_file(system_dir.join(ANDROID_RESTORE_MARKER));
            remove_staged(system_dir);
            let _ = sys.sync_all();
            return Err(err.into());
        }
        saved.push(*name);
    }

    let mut installed = Vec::new();
    for (name, _) in &staged_data {
        let staged = system_dir.join(format!("{name}.aera-new"));
        let curr = system_dir.join(name);
        if let Err(err) = fs::rename(&staged, &curr) {
            for done in installed {
                let _ = fs::remove_file(system_dir.join(done));
            }
            for (rollback, _) in &staged_data {
                let _ = fs::rename(system_dir.join(format!("{rollback}.aera-previous")), system_dir.join(rollback));
            }
            let _ = fs::remove_file(system_dir.join(ANDROID_RESTORE_MARKER));
            remove_staged(system_dir);
            let _ = sys.sync_all();
            return Err(err.into());
        }
        installed.push(*name);
    }

    sys.sync_all()?;
    fs::remove_file(system_dir.join(ANDROID_RESTORE_MARKER))?;
    sys.sync_all()?;
    for (name, _) in &staged_data {
        let _ = fs::remove_file(system_dir.join(format!("{name}.aera-previous")));
    }
    if has_lineage {
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(system_dir.join(format!("{LINEAGE_SETTINGS_DB}{suffix}")));
        }
    }
    sys.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_settings_backup_and_transactional_restore_round_trip() -> Result<()> {
        let system = tempfile::tempdir()?;
        let backup = tempfile::tempdir()?;
        let xml = |tag: &str| format!("<?xml version='1.0'?><settings><setting name='{tag}'/></settings>");
        for name in ANDROID_XML_FILES {
            fs::write(system.path().join(name), xml(name))?;
        }
        let mut sqlite = b"SQLite format 3\0".to_vec();
        sqlite.resize(128, 0x42);
        fs::write(system.path().join(LINEAGE_SETTINGS_DB), &sqlite)?;

        backup_android_settings(system.path(), backup.path())?;
        assert!(backup.path().join(ANDROID_BACKUP_SUBDIR).join(ANDROID_MANIFEST).is_file());

        // Overwrite live files and verify restore replaces them transactionally.
        for name in ANDROID_XML_FILES {
            fs::write(system.path().join(name), xml("changed"))?;
        }
        fs::write(system.path().join("lineagesettings.db-wal"), b"stale")?;
        restore_android_settings(system.path(), backup.path(), false)?;
        for name in ANDROID_XML_FILES {
            assert_eq!(fs::read_to_string(system.path().join(name))?, xml(name));
        }
        assert!(!system.path().join("lineagesettings.db-wal").exists());
        assert!(!system.path().join(ANDROID_RESTORE_MARKER).exists());
        Ok(())
    }

    #[test]
    fn recovery_settings_backup_validates_bounds() -> Result<()> {
        let sdcard = tempfile::tempdir()?;
        backup_recovery_settings(sdcard.path(), "{\"dark\":true}")?;
        assert_eq!(
            fs::read_to_string(sdcard.path().join(BACKUP_DIR_REL).join(RECOVERY_BACKUP_NAME))?,
            "{\"dark\":true}"
        );
        assert!(backup_recovery_settings(sdcard.path(), "").is_err());
        Ok(())
    }
}
