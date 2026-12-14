//! What the phone's lock settings keep: a value under a name, for each
//! user. Among them is which of the protectors the phone keeps for a user
//! is the one that user's own credential opens.

use anyhow::{Context, Result, ensure};
use std::{fs::{File, OpenOptions, Permissions}, io::{self, Read}, os::unix::fs::{OpenOptionsExt, PermissionsExt}, path::Path};

/// Where the phone keeps them.
pub const DATABASE: &str = "/data/system/locksettings.db";

/// The name the protector of a user's own secret is recorded under. Its
/// value is the number that protector's files are named after.
const CURRENT_PROTECTOR: &str = "sp-handle";

/// The number that names no protector. The files the phone keeps for a
/// user's secret itself, rather than for any one protector, are named
/// after it.
const NO_PROTECTOR: i64 = 0;

/// Which protector `user`'s own credential opens, named as its files are.
/// A phone that recorded none for this user gives nothing.
pub fn current_protector(database: &Path, user: u32) -> Result<Option<String>> {
    let Some(recorded) = value(database, CURRENT_PROTECTOR, user)? else { return Ok(None) };
    let id: i64 = recorded
        .parse()
        .with_context(|| format!("{} records user {user}'s protector as {recorded:?}", database.display()))?;
    Ok((id != NO_PROTECTOR).then(|| crate::user::protector_name(id)))
}

/// Choose the input UI without changing the protector's credential type.
#[cfg(any(target_os = "android", test))]
pub(crate) fn prompt_kind(database: &Path, user: u32, kind: i32) -> i32 {
    use crate::user::Lock;
    const NUMERIC: u32 = 0x20000;
    const NUMERIC_COMPLEX: u32 = 0x30000;
    if kind != Lock::LEGACY_PASSWORD {
        return kind;
    }
    // Before Android 11, the same type represented a PIN or a password.
    // Unknown quality must leave the full keyboard available.
    let quality = value(database, "lockscreen.password_type", user)
        .ok().flatten().and_then(|value| value.trim().parse::<u32>().ok());
    match quality {
        Some(NUMERIC | NUMERIC_COMPLEX) => Lock::PIN,
        _ => kind,
    }
}

/// Read the offline Android database without changing its files. SQLite
/// must see committed WAL frames after a credential change; immutable mode
/// can ignore them. Let it recover only a private copy, rebuilding the SHM.
fn value(database: &Path, name: &str, user: u32) -> Result<Option<String>> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("skyward-locksettings-").permissions(Permissions::from_mode(0o700));
    #[cfg(target_os = "android")]
    let snapshot = builder.tempdir_in("/tmp");
    #[cfg(not(target_os = "android"))]
    let snapshot = builder.tempdir();
    let snapshot = snapshot.context("create private lock settings snapshot")?;
    let at = snapshot.path().join("locksettings.db");
    snapshot_file(database, &at, false)?;
    for suffix in ["-wal", "-journal"] {
        let mut source = database.as_os_str().to_os_string();
        source.push(suffix);
        snapshot_file(Path::new(&source), &snapshot.path().join(format!("locksettings.db{suffix}")), true)?;
    }
    let db = rusqlite::Connection::open_with_flags(&at, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("read a snapshot of {}", database.display()))?;
    let mut query = db
        .prepare("SELECT value FROM locksettings WHERE name = ?1 AND user = ?2")
        .context("ask the lock settings what they keep")?;
    let mut rows = query
        .query((name, user))
        .with_context(|| format!("ask the lock settings what {name} is for user {user}"))?;
    let Some(row) = rows.next().with_context(|| format!("read what {} says about {name}", database.display()))? else {
        return Ok(None);
    };
    row.get(0).with_context(|| format!("read what {name} is for user {user}"))
}

fn snapshot_file(source: &Path, dest: &Path, optional: bool) -> Result<()> {
    const MAX_BYTES: u64 = 32 << 20;
    let file = match File::open(source) {
        Ok(file) => file,
        Err(error) if optional && error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("open {}", source.display())),
    };
    let info = file.metadata()?;
    ensure!(info.is_file() && info.len() <= MAX_BYTES, "invalid lock settings file: {}", source.display());
    let mut copy = OpenOptions::new().write(true).create_new(true).mode(0o600).open(dest)?;
    let bytes = io::copy(&mut file.take(MAX_BYTES + 1), &mut copy)?;
    ensure!(bytes == info.len(), "lock settings file changed while reading {}", source.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lock settings as the phone writes them: the table it keeps, holding
    /// the rows given.
    fn scratch(test: &str, rows: &[(&str, u32, Option<&str>)]) -> std::path::PathBuf {
        let at = std::env::temp_dir().join(format!("skyward-locksettings-{test}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&at);
        let db = rusqlite::Connection::open(&at).unwrap();
        db.execute("CREATE TABLE locksettings (_id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, user INTEGER, value TEXT)", ()).unwrap();
        for (name, user, value) in rows {
            db.execute("INSERT INTO locksettings (name, user, value) VALUES (?1, ?2, ?3)", (name, user, value)).unwrap();
        }
        at
    }

    #[test]
    fn the_protector_recorded_for_a_user_is_the_one_named() {
        let at = scratch("recorded", &[
            ("sp-handle", 0, Some("623346955855960006")),
            ("sp-handle", 10, Some("-1")),
            ("lockscreen.password_type", 0, Some("65536")),
        ]);
        assert_eq!(current_protector(&at, 0).unwrap().as_deref(), Some("08a692c0f39d97c6"));
        assert_eq!(current_protector(&at, 10).unwrap().as_deref(), Some("ffffffffffffffff"));
        assert_eq!(current_protector(&at, 11).unwrap(), None, "a user the phone recorded nothing for");
        std::fs::remove_file(&at).unwrap();
    }

    #[test]
    fn the_number_of_no_protector_and_a_row_holding_nothing_give_none() {
        let at = scratch("none", &[("sp-handle", 0, Some("0")), ("sp-handle", 10, None)]);
        assert_eq!(current_protector(&at, 0).unwrap(), None);
        assert_eq!(current_protector(&at, 10).unwrap(), None, "a row holding nothing");
        std::fs::remove_file(&at).unwrap();
    }

    #[test]
    fn a_value_that_is_no_number_and_a_database_that_is_not_there_are_errors() {
        let at = scratch("odd", &[("sp-handle", 0, Some("behind the sofa"))]);
        assert!(current_protector(&at, 0).is_err());
        assert!(current_protector(Path::new("/nowhere/locksettings.db"), 0).is_err());
        std::fs::remove_file(&at).unwrap();
    }

    #[test]
    fn a_lock_change_in_wal_is_used_without_modifying_android_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let at = dir.path().join("locksettings.db");
        let mut db = rusqlite::Connection::open(&at)?;
        db.execute_batch("CREATE TABLE locksettings (name TEXT, user INTEGER, value TEXT);
            INSERT INTO locksettings VALUES ('sp-handle', 0, '17');
            INSERT INTO locksettings VALUES ('lockscreen.password_type', 0, '65536');
            PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")?;
        let original = std::fs::read(&at)?;
        let tx = db.transaction()?;
        tx.execute("UPDATE locksettings SET value='19' WHERE name='sp-handle'", ())?;
        assert_eq!(current_protector(&at, 0)?, Some(crate::user::protector_name(17)));
        tx.commit()?;
        let wal = dir.path().join("locksettings.db-wal");
        let committed = std::fs::read(&wal)?;
        assert_eq!(current_protector(&at, 0)?, Some(crate::user::protector_name(19)));
        assert_eq!(std::fs::read(&at)?, original);
        assert_eq!(std::fs::read(&wal)?, committed);
        Ok(())
    }

    #[test]
    fn legacy_pin_and_password_use_the_recorded_quality_for_each_user() {
        use crate::user::Lock;
        let at = scratch("quality", &[
            ("lockscreen.password_type", 0, Some("131072")),
            ("lockscreen.password_type", 10, Some("196608")),
            ("lockscreen.password_type", 11, Some("262144")),
            ("lockscreen.password_type", 12, Some("327680")),
            ("lockscreen.password_type", 13, Some("393216")),
            ("lockscreen.password_type", 14, Some("unknown")),
            ("lockscreen.password_type", 15, Some("0")),
        ]);
        for user in [0, 10] {
            assert_eq!(prompt_kind(&at, user, Lock::LEGACY_PASSWORD), Lock::PIN);
        }
        for user in [11, 12, 13, 14, 15, 16] {
            assert_eq!(prompt_kind(&at, user, Lock::LEGACY_PASSWORD), Lock::LEGACY_PASSWORD);
        }
        for kind in [Lock::NONE, Lock::PATTERN, Lock::PIN, Lock::PASSWORD] {
            assert_eq!(prompt_kind(&at, 0, kind), kind);
        }
        std::fs::remove_file(&at).unwrap();
        assert_eq!(prompt_kind(&at, 0, Lock::LEGACY_PASSWORD), Lock::LEGACY_PASSWORD);
    }
}
