use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{BufWriter, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[derive(Default)]
pub struct Progress {
    pub entries: AtomicU64,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Relaxed), "ZIP export canceled");
        Ok(())
    }
}

#[derive(Default)]
struct Names {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

impl Names {
    fn unique(&mut self, path: &Path) -> Result<String> {
        let name = path
            .file_name()
            .context("Select a folder, not an entire drive")?
            .to_string_lossy();
        let key = name.to_uppercase();
        let base = key.split('.').next().unwrap_or("").trim();
        ensure!(
            !name.is_empty()
                && !name.ends_with(['.', ' '])
                && !name
                    .chars()
                    .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
                && !matches!(base, "CON" | "PRN" | "AUX" | "NUL")
                && !["COM", "LPT"].iter().any(|prefix| base
                    .strip_prefix(prefix)
                    .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())),
            "Cannot safely put {name} into a ZIP"
        );
        if self.used.insert(key.clone()) {
            return Ok(name.into_owned());
        }
        let (stem, ext) = name
            .rfind('.')
            .filter(|i| *i > 0)
            .map_or((&*name, ""), |i| name.split_at(i));
        let number = self.next.entry(key).or_insert(2);
        loop {
            let candidate = format!("{stem} ({number}){ext}");
            *number += 1;
            if self.used.insert(candidate.to_uppercase()) {
                return Ok(candidate);
            }
        }
    }
}

fn inspect(path: &Path) -> Result<fs::Metadata> {
    let m =
        fs::symlink_metadata(path).with_context(|| format!("Cannot access {}", path.display()))?;
    ensure!(
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "ZIP export does not follow links, junctions or placeholders: {}",
        path.display()
    );
    ensure!(
        m.is_file() || m.is_dir(),
        "Unsupported file: {}",
        path.display()
    );
    Ok(m)
}

pub fn export(paths: &[PathBuf], destination: &Path, progress: &Progress) -> Result<()> {
    ensure!(!paths.is_empty(), "Select at least one item");
    let parent = destination.parent().context("Choose a ZIP destination")?;
    ensure!(
        !destination.try_exists()?,
        "A file already exists here. Choose a new name."
    );
    let folder = parent.canonicalize()?;
    let mut names = Names::default();
    let mut queue = Vec::new();
    for path in paths {
        progress.check()?;
        if inspect(path)?.is_dir() {
            ensure!(
                !folder.starts_with(path.canonicalize()?),
                "Save the ZIP outside the folders being exported"
            );
        }
        queue.push((path.clone(), names.unique(path)?));
    }
    queue.reverse();
    let mut staged = tempfile::Builder::new()
        .prefix(".shelf-")
        .tempfile_in(parent)?;
    let mut zip = ZipWriter::new(BufWriter::new(staged.as_file_mut()));
    let mut buffer = vec![0; 256 * 1024];
    while let Some((path, name)) = queue.pop() {
        progress.check()?;
        let m = inspect(&path)?;
        let options = SimpleFileOptions::default();
        if m.is_dir() {
            zip.add_directory(&name, options)?;
            let mut children = Names::default();
            for entry in
                fs::read_dir(&path).with_context(|| format!("Cannot list {}", path.display()))?
            {
                progress.check()?;
                let child = entry?.path();
                let component = children.unique(&child)?;
                queue.push((child, format!("{name}/{component}")));
            }
        } else {
            let mut file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ.0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(&path)
                .with_context(|| format!("Cannot read {}", path.display()))?;
            let opened = file.metadata()?;
            ensure!(
                opened.is_file() && opened.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
                "File changed during export: {}",
                path.display()
            );
            zip.start_file(
                name,
                options
                    .compression_method(CompressionMethod::Deflated)
                    .large_file(opened.len() >= 4_000_000_000),
            )?;
            let mut written = 0;
            loop {
                progress.check()?;
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                zip.write_all(&buffer[..count])?;
                written += count as u64;
                progress.bytes.fetch_add(count as u64, Relaxed);
            }
            ensure!(
                written == opened.len(),
                "File changed during export: {}",
                path.display()
            );
        }
        progress.entries.fetch_add(1, Relaxed);
    }
    zip.finish()?.flush()?;
    staged.as_file().sync_all()?;
    progress.check()?;
    // Commit in the destination directory. Never replace a file created during export.
    staged.persist_noclobber(destination).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use zip::ZipArchive;

    #[test]
    fn zip_round_trip_keeps_both_collisions_unicode_and_empty_folders() {
        let dir = test_dir();
        let a = dir.path().join("first");
        let b = dir.path().join("second");
        let nested = dir.path().join("旅行");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::create_dir_all(nested.join("empty")).unwrap();
        let first = a.join("Report.txt");
        let second = b.join("report.TXT");
        fs::write(&first, b"east").unwrap();
        fs::write(&second, b"west").unwrap();
        fs::write(nested.join("á.txt"), "Å雪").unwrap();
        let out = dir.path().join("旅.zip");
        let progress = Progress::default();
        export(&[first.clone(), second.clone(), nested], &out, &progress).unwrap();
        let mut zip = ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        assert_eq!(zip.len(), 5);
        for i in 0..zip.len() {
            assert!(zip.by_index(i).unwrap().enclosed_name().is_some());
        }
        assert!(zip.by_name("旅行/empty/").unwrap().is_dir());
        for (name, content) in [
            ("Report.txt", "east"),
            ("report (2).TXT", "west"),
            ("旅行/á.txt", "Å雪"),
        ] {
            let mut value = String::new();
            zip.by_name(name)
                .unwrap()
                .read_to_string(&mut value)
                .unwrap();
            assert_eq!(value, content);
        }
        assert_eq!(fs::read(first).unwrap(), b"east");
        assert_eq!(fs::read(second).unwrap(), b"west");
    }

    #[test]
    fn locked_source_midway_through_zip_removes_only_the_staging_file() {
        let dir = test_dir();
        let first = dir.path().join("first.txt");
        let busy = dir.path().join("busy.txt");
        let out = dir.path().join("result.zip");
        fs::write(&first, b"first").unwrap();
        fs::write(&busy, b"busy").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&busy)
            .unwrap();
        let progress = Progress::default();
        assert!(export(&[first.clone(), busy.clone()], &out, &progress).is_err());
        drop(lock);
        assert!(progress.bytes.load(Relaxed) > 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(fs::read(first).unwrap(), b"first");
        assert_eq!(fs::read(busy).unwrap(), b"busy");
    }

    #[test]
    fn failures_cancellation_and_nested_outputs_publish_nothing() {
        let dir = test_dir();
        let good = dir.path().join("good");
        let out = dir.path().join("out.zip");
        fs::write(&good, b"keep").unwrap();
        let progress = Progress::default();
        assert!(export(&[good.clone(), dir.path().join("missing")], &out, &progress).is_err());
        assert!(export(&[dir.path().to_owned()], &out, &progress).is_err());
        progress.cancel.store(true, Relaxed);
        assert!(export(std::slice::from_ref(&good), &out, &progress).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let before = b"already here";
        fs::write(&out, before).unwrap();
        assert!(export(std::slice::from_ref(&good), &out, &Progress::default()).is_err());
        assert_eq!(fs::read(&out).unwrap(), before);
        assert_eq!(fs::read(&good).unwrap(), b"keep");
    }
}
