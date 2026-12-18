//! Host API 2 plugin activity tracking, storage lease mediation, and reviewable
//! package registration. Matches `aeraui/features/plugin_api/activity.cpp`.

use super::protocol::{
    ACTIVITY_ACTIVE, ACTIVITY_CANCELLABLE, ACTIVITY_COMPLETE, ACTIVITY_FAILED, PROGRESS_UNKNOWN,
    RawPacket,
};
use skyward_ui::app::AeraActivity;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    time::{Duration, Instant},
};

const MAX_ACTIVITIES: usize = 8;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const FINISHED_RETENTION: Duration = Duration::from_secs(8);

#[derive(Clone, Debug)]
pub struct ActivityRecord {
    pub plugin_id: String,
    pub plugin_name: String,
    pub id: u32,
    pub title: String,
    pub detail: String,
    pub storage: String,
    pub progress: u32,
    pub flags: u32,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub updated: Instant,
    pub cancelling: bool,
    pub result_file: Option<String>,
}

impl ActivityRecord {
    pub fn active(&self) -> bool {
        (self.flags & ACTIVITY_ACTIVE) != 0
    }

    pub fn cancellable(&self) -> bool {
        (self.flags & ACTIVITY_CANCELLABLE) != 0
    }

    pub fn uses_storage(&self) -> bool {
        self.active()
            && !self.storage.is_empty()
            && self.storage != "/tmp"
            && !self.storage.starts_with("/tmp/")
    }

    pub fn to_ui(&self) -> AeraActivity {
        AeraActivity {
            plugin_id: self.plugin_id.clone(),
            plugin_name: self.plugin_name.clone(),
            id: self.id,
            title: self.title.clone(),
            detail: self.detail.clone(),
            progress: (self.progress != PROGRESS_UNKNOWN).then_some(self.progress),
            active: self.active(),
            cancellable: self.cancellable(),
            cancelling: self.cancelling,
            failed: (self.flags & ACTIVITY_FAILED) != 0,
            result_file: self.result_file.clone(),
        }
    }
}

#[derive(Default)]
pub struct ActivityRegistry {
    records: BTreeMap<String, ActivityRecord>,
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
impl ActivityRegistry {
    pub fn prune_expired(&mut self) {
        let now = Instant::now();
        self.records.retain(|_, record| {
            record.active()
                || record.result_file.is_some()
                || now.saturating_duration_since(record.updated) <= FINISHED_RETENTION
        });
    }

    pub fn get(&self, plugin_id: &str) -> Option<&ActivityRecord> {
        self.records.get(plugin_id)
    }

    pub fn plugin_active(&self, plugin_id: &str) -> bool {
        self.records.get(plugin_id).is_some_and(ActivityRecord::active)
    }

    pub fn storage_busy(&self) -> bool {
        self.records.values().any(ActivityRecord::uses_storage)
    }

    pub fn remove(&mut self, plugin_id: &str) {
        self.records.remove(plugin_id);
    }

    pub fn mark_cancelling(&mut self, plugin_id: &str) -> Option<u32> {
        let record = self.records.get_mut(plugin_id)?;
        if record.active() && record.cancellable() {
            record.cancelling = true;
            return Some(record.id);
        }
        None
    }

    pub fn set_activity(
        &mut self,
        plugin_id: &str,
        plugin_name: &str,
        storage: &str,
        packet: &RawPacket,
        host_storage_busy: bool,
    ) -> Result<bool, &'static str> {
        const MASK: u32 = ACTIVITY_ACTIVE | ACTIVITY_CANCELLABLE | ACTIVITY_COMPLETE | ACTIVITY_FAILED;
        let state = packet.flags & (ACTIVITY_ACTIVE | ACTIVITY_COMPLETE | ACTIVITY_FAILED);
        let title = packet.title_text().map_err(|_| "Invalid plugin activity")?;
        let detail = packet.body_text().map_err(|_| "Invalid plugin activity")?;
        if packet.request_id == 0
            || title.is_empty()
            || (packet.flags & !MASK) != 0
            || state == 0
            || (state & (state - 1)) != 0
            || ((packet.flags & ACTIVITY_CANCELLABLE) != 0 && state != ACTIVITY_ACTIVE)
            || (packet.value > 10_000 && packet.value != PROGRESS_UNKNOWN)
            || (!storage.is_empty() && (!storage.starts_with('/') || storage.contains('\n')))
        {
            return Err("Invalid plugin activity");
        }

        let existing = self.records.get(plugin_id);
        let was_active = existing.is_some_and(ActivityRecord::active);
        if was_active {
            let prev = existing.unwrap();
            if prev.id != packet.request_id || prev.storage != storage {
                return Err("Finish the current plugin activity first");
            }
        }
        let result_file = existing
            .filter(|prev| prev.id == packet.request_id)
            .and_then(|prev| prev.result_file.clone());
        let cancelling = was_active
            && state == ACTIVITY_ACTIVE
            && existing.is_some_and(|prev| prev.cancelling);

        let next = ActivityRecord {
            plugin_id: plugin_id.to_owned(),
            plugin_name: plugin_name.to_owned(),
            id: packet.request_id,
            title,
            detail,
            storage: storage.to_owned(),
            progress: packet.value,
            flags: packet.flags,
            updated: Instant::now(),
            cancelling,
            result_file,
        };
        if next.uses_storage() && host_storage_busy {
            return Err("A recovery operation is using storage");
        }
        if !self.records.contains_key(plugin_id) && self.records.len() >= MAX_ACTIVITIES {
            return Err("Too many plugin activities");
        }
        self.records.insert(plugin_id.to_owned(), next);
        Ok(!was_active)
    }

    pub fn set_activity_file(
        &mut self,
        plugin_id: &str,
        id: u32,
        path: &str,
    ) -> Result<(), &'static str> {
        if !is_reviewable_package(path) {
            return Err("The downloaded ZIP is unavailable");
        }
        let Some(record) = self.records.get_mut(plugin_id) else {
            return Err("No matching active plugin task");
        };
        if record.id != id || !record.active() {
            return Err("No matching active plugin task");
        }
        if record.storage.is_empty() {
            return Err("The downloaded ZIP is outside the task storage");
        }
        let Ok(root) = fs::canonicalize(&record.storage) else {
            return Err("The downloaded ZIP is outside the task storage");
        };
        let Ok(file) = fs::canonicalize(path) else {
            return Err("The downloaded ZIP is outside the task storage");
        };
        if !file.starts_with(&root) || file == root {
            return Err("The downloaded ZIP is outside the task storage");
        }
        record.result_file = Some(path.to_owned());
        Ok(())
    }
}

pub fn is_reviewable_package(path: &str) -> bool {
    if path.is_empty() || !path.starts_with('/') || path.contains('\n') || path.len() < 5 {
        return false;
    }
    if !path[path.len() - 4..].eq_ignore_ascii_case(".zip") {
        return false;
    }
    match fs::symlink_metadata(Path::new(path)) {
        Ok(meta) => meta.is_file() && meta.len() > 0,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act_packet(id: u32, value: u32, flags: u32, title: &str, detail: &str) -> RawPacket {
        RawPacket {
            kind: super::super::protocol::KIND_SET_ACTIVITY,
            request_id: id,
            value,
            flags,
            title: title.as_bytes().to_vec(),
            text: detail.as_bytes().to_vec(),
        }
    }

    #[test]
    fn enforces_storage_lease_and_activity_file_containment() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inside_zip = dir.path().join("update.zip");
        let outside_zip = outside.path().join("other.zip");
        fs::write(&inside_zip, b"PK\x03\x04").unwrap();
        fs::write(&outside_zip, b"PK\x03\x04").unwrap();

        let mut reg = ActivityRegistry::default();
        let storage = dir.path().to_str().unwrap();

        // Host storage busy blocks non-/tmp claims, but allows /tmp.
        assert!(
            reg.set_activity(
                "p1",
                "P1",
                "/sdcard/Skyward/Download",
                &act_packet(1, 0, ACTIVITY_ACTIVE | ACTIVITY_CANCELLABLE, "Download", "0%"),
                true,
            )
            .is_err()
        );
        assert!(
            reg.set_activity(
                "p1",
                "P1",
                "/tmp/work",
                &act_packet(1, 0, ACTIVITY_ACTIVE, "Temp", ""),
                true,
            )
            .is_ok()
        );
        assert!(!reg.storage_busy());
        reg.remove("p1");

        // Normal storage claim (with a real directory for canonicalize containment test).
        assert_eq!(
            reg.set_activity(
                "p1",
                "P1",
                storage,
                &act_packet(7, 1500, ACTIVITY_ACTIVE | ACTIVITY_CANCELLABLE, "Download", "15%"),
                false,
            ),
            Ok(true)
        );
        // Outside ZIP rejected; inside ZIP accepted.
        assert!(reg.set_activity_file("p1", 7, outside_zip.to_str().unwrap()).is_err());
        assert!(reg.set_activity_file("p1", 7, inside_zip.to_str().unwrap()).is_ok());

        // Completion retains result_file.
        assert_eq!(
            reg.set_activity(
                "p1",
                "P1",
                storage,
                &act_packet(7, 10_000, ACTIVITY_COMPLETE, "Done", "Verified"),
                false,
            ),
            Ok(false)
        );
        assert_eq!(
            reg.get("p1").unwrap().result_file.as_deref(),
            Some(inside_zip.to_str().unwrap())
        );

        // Non-/tmp active task marks storage_busy until completed.
        assert_eq!(
            reg.set_activity(
                "p2",
                "P2",
                "/sdcard/Skyward/Download",
                &act_packet(9, 500, ACTIVITY_ACTIVE, "Busy", ""),
                false,
            ),
            Ok(true)
        );
        assert!(reg.storage_busy());
        assert_eq!(
            reg.set_activity(
                "p2",
                "P2",
                "/sdcard/Skyward/Download",
                &act_packet(9, 10_000, ACTIVITY_COMPLETE, "Done", ""),
                false,
            ),
            Ok(false)
        );
        assert!(!reg.storage_busy());
    }
}
