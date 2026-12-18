use anyhow::{Context, Result, ensure};
use skyward_files::{Cancelled, Ownership, Progress};
use skyward_ui::app::ArchiveAction;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub(crate) fn run(path: &Path, action: ArchiveAction, ownership: Ownership, stop: &AtomicBool, tell: &mut impl FnMut(Progress)) -> Result<()> {
    let parent = path.parent().context("archive source has no parent folder")?;
    let mut work = Work { stop, tell, ownership, progress: Progress::default(), buffer: vec![0; 128 * 1024] };
    match action {
        ArchiveAction::Extract => {
            let stem = path.file_stem().context("ZIP has no name")?;
            let target = parent.join(stem);
            let staging = tempfile::Builder::new().prefix(".skyward-unzip-").tempdir_in(parent)?;
            let extracted = staging.path().join("output");
            fs::create_dir(&extracted)?;
            skyward_files::give_staged_entry(&extracted, parent, ownership)?;
            work.extract(open_file(path)?, &extracted)?;
            work.check()?;
            rename_new(&extracted, &target).with_context(|| format!("create {}", target.display()))?;
        }
        ArchiveAction::Compress => {
            ensure!(path.symlink_metadata()?.is_dir(), "compression requires a folder");
            let mut name = path.file_name().context("folder has no name")?.to_os_string();
            name.push(".zip");
            let target = parent.join(name);
            let source = path.canonicalize()?;
            let mut staging = tempfile::Builder::new().prefix(".skyward-zip-").tempfile_in(parent)?;
            let mut zip = ZipWriter::new(staging.as_file_mut());
            work.compress(&source, &source, &mut zip, 0)?;
            zip.finish()?;
            work.check()?;
            skyward_files::give_staged_entry(staging.path(), parent, ownership)?;
            staging.as_file().sync_all()?;
            rename_new(staging.path(), &target).with_context(|| format!("create {}", target.display()))?;
        }
    }
    Ok(())
}

fn open_file(path: &Path) -> Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    ensure!(file.metadata()?.is_file(), "{} is not a regular file", path.display());
    Ok(file)
}

fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    let result = unsafe {
        libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

struct Work<'a, F> {
    stop: &'a AtomicBool,
    tell: &'a mut F,
    ownership: Ownership,
    progress: Progress,
    buffer: Vec<u8>,
}

impl<F: FnMut(Progress)> Work<'_, F> {
    fn check(&self) -> Result<()> {
        ensure!(!self.stop.load(Ordering::Relaxed), Cancelled);
        Ok(())
    }

    fn transfer(&mut self, input: &mut impl Read, output: &mut impl Write) -> Result<()> {
        loop {
            self.check()?;
            let count = input.read(&mut self.buffer)?;
            if count == 0 { break; }
            output.write_all(&self.buffer[..count])?;
            self.progress.bytes += count as u64;
            (self.tell)(self.progress);
        }
        self.progress.entries += 1;
        (self.tell)(self.progress);
        Ok(())
    }

    fn extract(&mut self, file: File, destination: &Path) -> Result<()> {
        let mut zip = ZipArchive::new(file)?;
        self.progress.total_entries = zip.len() as u64;
        self.progress.total_bytes = zip.decompressed_size().and_then(|size| u64::try_from(size).ok()).unwrap_or_default();
        for index in 0..zip.len() {
            self.check()?;
            let mut entry = zip.by_index(index)?;
            let path = entry.enclosed_name().context("unsafe path in ZIP")?;
            ensure!(!path.as_os_str().is_empty() && path.components().all(|part| matches!(part, Component::Normal(_)))
                && path.components().count() <= 128 && !entry.name()?.contains('\\'), "unsafe path in ZIP");
            let kind = entry.unix_mode().map_or(0, |mode| mode & 0o170000);
            let output = destination.join(path);
            if entry.is_dir() {
                ensure!(matches!(kind, 0 | 0o040000), "unsupported ZIP directory type");
                skyward_files::make_folders(&output, self.ownership)?;
                self.progress.entries += 1;
                (self.tell)(self.progress);
            } else {
                ensure!(matches!(kind, 0 | 0o100000), "ZIP contains a link or special file");
                skyward_files::make_folders(output.parent().context("ZIP path has no parent")?, self.ownership)?;
                let mut file = skyward_files::make_file(&output, self.ownership)?;
                self.transfer(&mut entry, &mut file)?;
            }
        }
        Ok(())
    }

    fn compress(&mut self, root: &Path, directory: &Path, zip: &mut ZipWriter<&mut File>, depth: usize) -> Result<()> {
        ensure!(depth < 128, "folder nesting exceeds ZIP limit");
        for entry in fs::read_dir(directory)? {
            self.check()?;
            let entry = entry?;
            let path = entry.path();
            ensure!(path.canonicalize()?.starts_with(root), "entry leaves the source folder");
            let name = path.strip_prefix(root)?.to_str().context("ZIP entry name is not UTF-8")?;
            ensure!(!name.contains('\\'), "ZIP entry name contains a backslash");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                zip.add_directory(name, SimpleFileOptions::default())?;
                self.compress(root, &path, zip, depth + 1)?;
            } else {
                ensure!(kind.is_file(), "{} is a link or special file", path.display());
                let mut file = open_file(&path)?;
                let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
                    .large_file(file.metadata()?.len() >= u32::MAX.into());
                zip.start_file(name, options)?;
                self.transfer(&mut file, zip)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn round_trip_does_not_replace_existing_results() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let shared = temporary.path().join("shared");
        fs::create_dir(&shared)?;
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o775))?;
        let folder = shared.join("素材");
        fs::create_dir_all(folder.join("empty"))?;
        fs::write(folder.join("large.txt"), vec![42; 300_000])?;
        let stop = AtomicBool::new(false);
        run(&folder, ArchiveAction::Compress, Ownership::Shared, &stop, &mut |_| {})?;
        assert!(run(&folder, ArchiveAction::Compress, Ownership::Shared, &stop, &mut |_| {}).is_err());
        let archive = shared.join("素材.zip");
        assert_eq!(archive.metadata()?.permissions().mode() & 0o777, 0o664);
        assert!(run(&archive, ArchiveAction::Extract, Ownership::Shared, &stop, &mut |_| {}).is_err());
        fs::rename(&folder, temporary.path().join("original"))?;
        run(&archive, ArchiveAction::Extract, Ownership::Shared, &stop, &mut |_| {})?;
        assert_eq!(fs::read(folder.join("large.txt"))?, vec![42; 300_000]);
        assert_eq!(folder.join("large.txt").metadata()?.permissions().mode() & 0o777, 0o664);
        assert!(folder.join("empty").is_dir());
        Ok(())
    }

    #[test]
    fn invalid_or_cancelled_extraction_publishes_nothing() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let archive = temporary.path().join("invalid.zip");
        let mut writer = ZipWriter::new(File::create(&archive)?);
        writer.start_file("first.txt", SimpleFileOptions::default())?;
        writer.write_all(b"partial output")?;
        writer.start_file("first.txt/second.txt", SimpleFileOptions::default())?;
        writer.finish()?;
        let stop = AtomicBool::new(false);
        assert!(run(&archive, ArchiveAction::Extract, Ownership::Kept, &stop, &mut |_| {}).is_err());
        assert!(run(&archive, ArchiveAction::Extract, Ownership::Kept, &stop, &mut |_| stop.store(true, Ordering::Relaxed))
            .unwrap_err().is::<Cancelled>());
        assert_eq!(fs::read_dir(temporary.path())?.count(), 1);
        Ok(())
    }
}
