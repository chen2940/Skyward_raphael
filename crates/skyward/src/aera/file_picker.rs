#![cfg_attr(not(target_os = "android"), allow(dead_code))]
//! Host API 2 native Files selection helper (`kPickFile` / `kFilePickerResult`).
//! Mirrors the selection-only contract in `AERA-Recovery`: folders stay visible
//! when file filters are active, symlinks are not treated as selectable files,
//! and paths are re-validated before returning to the worker.

use super::protocol::{FilePickerRequest, TEXT_BYTES};
use skyward_ui::app::{AeraFilePicker, AeraFilePickerEntry};
use std::{fs, path::Path};

const MAX_LIST_ENTRIES: usize = 512;

pub fn resolve_start_directory(requested: &str, fallback_storage: &Path) -> String {
    let candidate = if requested.is_empty() {
        None
    } else {
        let path = Path::new(requested);
        if path.is_dir() {
            Some(path.to_path_buf())
        } else if path.is_file() {
            path.parent().filter(|p| p.is_dir()).map(Path::to_path_buf)
        } else {
            None
        }
    };
    if let Some(dir) = candidate.and_then(|p| p.to_str().map(str::to_owned)) {
        return dir;
    }
    if fallback_storage.is_dir()
        && let Some(dir) = fallback_storage.to_str()
    {
        return dir.to_owned();
    }
    "/".into()
}

pub fn matches_extensions(name: &str, extensions: &[String]) -> bool {
    if extensions.is_empty() {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    extensions.iter().any(|ext| lower.ends_with(ext))
}

pub fn list_directory(
    directory: &str,
    folders: bool,
    extensions: &[String],
) -> Result<Vec<AeraFilePickerEntry>, String> {
    let dir_path = Path::new(directory);
    let read = fs::read_dir(dir_path).map_err(|error| format!("Cannot read folder: {error}"))?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in read.take(MAX_LIST_ENTRIES) {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else { continue };
        if name.starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        let full = entry.path();
        let Some(full_str) = full.to_str() else { continue };
        if kind.is_dir() {
            dirs.push(AeraFilePickerEntry {
                name,
                path: full_str.to_owned(),
                is_dir: true,
            });
        } else if !folders && kind.is_file() && matches_extensions(&name, extensions) {
            files.push(AeraFilePickerEntry {
                name,
                path: full_str.to_owned(),
                is_dir: false,
            });
        }
    }
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    dirs.extend(files);
    Ok(dirs)
}

pub fn open_picker(request: &FilePickerRequest, fallback_storage: &Path) -> AeraFilePicker {
    let directory = resolve_start_directory(&request.directory, fallback_storage);
    let entries = list_directory(&directory, request.folders, &request.extensions);
    AeraFilePicker {
        request_id: request.request_id,
        folders: request.folders,
        directory,
        extensions: request.extensions.clone(),
        entries,
    }
}

pub fn validate_selection(
    path: &str,
    folders: bool,
    extensions: &[String],
) -> Result<(), &'static str> {
    if path.is_empty()
        || !path.starts_with('/')
        || path.len() >= TEXT_BYTES
        || path.bytes().any(|b| b < 32 || b == 127)
    {
        return Err("Selected path exceeds protocol limits or contains control characters.");
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "Selected path is no longer available.")?;
    if folders {
        if !meta.is_dir() {
            return Err("Selected path is not a folder.");
        }
    } else {
        if !meta.is_file() {
            return Err("Selected path is not a regular file.");
        }
        let name = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Selected file name is not valid UTF-8.")?;
        if !matches_extensions(name, extensions) {
            return Err("Selected file does not match the requested filter.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_files_keeps_folders_and_validates_selection() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Sub")).unwrap();
        fs::write(dir.path().join("rom.ZIP"), b"1").unwrap();
        fs::write(dir.path().join("notes.txt"), b"2").unwrap();
        let exts = vec![".zip".to_owned()];

        let list = list_directory(dir.path().to_str().unwrap(), false, &exts).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].is_dir && list[0].name == "Sub");
        assert!(!list[1].is_dir && list[1].name == "rom.ZIP");

        assert!(validate_selection(dir.path().join("rom.ZIP").to_str().unwrap(), false, &exts).is_ok());
        assert!(validate_selection(dir.path().join("notes.txt").to_str().unwrap(), false, &exts).is_err());
        assert!(validate_selection(dir.path().to_str().unwrap(), true, &[]).is_ok());
    }
}
