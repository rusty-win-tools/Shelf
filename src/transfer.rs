use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use windows::{
    Win32::Storage::FileSystem::{
        CopyFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        MoveFileW,
    },
    core::HSTRING,
};

#[derive(Default)]
pub struct Progress {
    pub entries: AtomicU64,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Relaxed), "Transfer canceled");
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
            "Cannot safely transfer {name}"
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
        "Cannot transfer links, junctions or placeholders: {}",
        path.display()
    );
    ensure!(
        m.is_file() || m.is_dir(),
        "Unsupported file: {}",
        path.display()
    );
    Ok(m)
}

pub fn open_file(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .with_context(|| format!("Cannot read {}", path.display()))?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && opened.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "File changed during transfer: {}",
        path.display()
    );
    Ok(file)
}

pub fn roots(
    paths: &[PathBuf],
    folder: &Path,
    progress: &Progress,
) -> Result<Vec<(PathBuf, PathBuf)>> {
    ensure!(!paths.is_empty(), "Select at least one item");
    let destination = folder.canonicalize()?;
    let mut names = Names::default();
    let mut roots = Vec::new();
    for path in paths {
        progress.check()?;
        if inspect(path)?.is_dir() {
            let source = path.canonicalize()?;
            ensure!(
                !destination
                    .ancestors()
                    .any(|parent| { parent.as_os_str().eq_ignore_ascii_case(source.as_os_str()) }),
                "Choose a destination outside the source folders"
            );
        }
        roots.push((path.clone(), names.unique(path)?.into()));
    }
    Ok(roots)
}

pub fn walk(
    roots: &[(PathBuf, PathBuf)],
    progress: &Progress,
    mut visit: impl FnMut(&Path, &Path, &fs::Metadata) -> Result<()>,
) -> Result<()> {
    let mut queue = roots.iter().rev().cloned().collect::<Vec<_>>();
    while let Some((path, name)) = queue.pop() {
        progress.check()?;
        let m = inspect(&path)?;
        visit(&path, &name, &m)?;
        if m.is_dir() {
            let mut children = Names::default();
            for entry in
                fs::read_dir(&path).with_context(|| format!("Cannot list {}", path.display()))?
            {
                progress.check()?;
                let child = entry?.path();
                let component = children.unique(&child)?;
                queue.push((child, name.join(component)));
            }
        }
        progress.entries.fetch_add(1, Relaxed);
    }
    Ok(())
}

fn publish(
    staged: &Path,
    original: &Path,
    destination: &Path,
    names: &mut Names,
    progress: &Progress,
) -> Result<()> {
    loop {
        progress.check()?;
        let path = destination.join(names.unique(original)?);
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // Move only our staged copy. MoveFileW cannot replace a name claimed after the check.
        return unsafe {
            MoveFileW(
                &HSTRING::from(staged.as_os_str()),
                &HSTRING::from(path.as_os_str()),
            )
        }
        .with_context(|| format!("Could not create {}", path.display()));
    }
}

pub fn copy_to(paths: &[PathBuf], destination: &Path, progress: &Progress) -> Result<()> {
    ensure!(
        destination.is_absolute() && inspect(destination)?.is_dir(),
        "Choose an existing destination folder"
    );
    let destination = destination.canonicalize()?;
    let roots = roots(paths, &destination, progress)?;
    let stage = tempfile::Builder::new()
        .prefix(".shelf-copy-")
        .tempdir_in(&destination)?;
    walk(&roots, progress, |source, name, meta| {
        let target = stage.path().join(name);
        if meta.is_dir() {
            fs::create_dir(&target)?;
        } else {
            // Deny changes while the native copy preserves file attributes and alternate streams.
            let input = open_file(source)?;
            unsafe {
                CopyFileW(
                    &HSTRING::from(source.as_os_str()),
                    &HSTRING::from(target.as_os_str()),
                    true,
                )
            }
            .with_context(|| format!("Could not copy {}", source.display()))?;
            progress.bytes.fetch_add(input.metadata()?.len(), Relaxed);
        }
        Ok(())
    })?;
    let mut names = Names::default();
    for (index, (original, name)) in roots.iter().enumerate() {
        publish(
            &stage.path().join(name),
            original,
            &destination,
            &mut names,
            progress,
        )
        .with_context(|| format!("Copied {index} of {} items before stopping", roots.len()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Book, Clip, Item},
        test_dir,
    };

    #[test]
    fn copying_a_reviewed_selection_never_includes_later_additions_or_clears_items() {
        let dir = test_dir();
        let out = dir.path().join("delivery");
        fs::create_dir(&out).unwrap();
        let item = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, name).unwrap();
            Item::new(path, Clip::Original)
        };
        let mut book = Book::default();
        book.here().note = "Send only the final version".into();
        book.here().add(vec![item("draft"), item("final")]);
        book.here().select(1, false, false);
        let reviewed = book.current().batch(None);
        book.here().add(vec![item("late")]);
        copy_to(&reviewed.paths, &out, &Progress::default()).unwrap();
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        assert_eq!(fs::read(out.join("final")).unwrap(), b"final");
        assert_eq!(book.current().items.len(), 3);
        assert_eq!(book.current().note, "Send only the final version");
        assert!(book.current().batch(None).check(true).is_ok());
    }

    #[test]
    fn copies_nested_unicode_paths_without_merging_or_replacing_anything() {
        let dir = test_dir();
        let folder = dir.path().join("旅");
        let output = dir.path().join("ready");
        fs::create_dir_all(folder.join("empty")).unwrap();
        fs::create_dir_all(output.join("旅")).unwrap();
        let first = folder.join("report.txt");
        let second = dir.path().join("Report.txt");
        fs::write(&first, "東京").unwrap();
        fs::write(&second, "two").unwrap();
        fs::write(output.join("report.txt"), "existing").unwrap();
        fs::write(output.join("旅").join("keep"), "safe").unwrap();
        let progress = Progress::default();
        copy_to(&[first.clone(), second.clone(), folder], &output, &progress).unwrap();
        assert_eq!(fs::read(output.join("report.txt")).unwrap(), b"existing");
        assert_eq!(
            fs::read_to_string(output.join("report (2).txt")).unwrap(),
            "東京"
        );
        assert_eq!(fs::read(output.join("Report (3).txt")).unwrap(), b"two");
        assert_eq!(fs::read(output.join("旅").join("keep")).unwrap(), b"safe");
        assert!(!output.join("旅").join("report.txt").exists());
        assert!(output.join("旅 (2)").join("empty").is_dir());
        assert_eq!(
            fs::read(output.join("旅 (2)").join("report.txt")).unwrap(),
            fs::read(first).unwrap()
        );
        assert_eq!(fs::read(second).unwrap(), b"two");
        assert_eq!(fs::read_dir(output).unwrap().count(), 5);
    }

    #[test]
    fn cancellation_missing_and_locked_sources_leave_the_destination_untouched() {
        let dir = test_dir();
        let output = dir.path().join("out");
        fs::create_dir(&output).unwrap();
        let first = dir.path().join("first.txt");
        let locked = dir.path().join("locked.txt");
        fs::write(&first, "one").unwrap();
        fs::write(&locked, "two").unwrap();
        let progress = Progress::default();
        assert!(copy_to(&[dir.path().to_owned()], &output, &progress).is_err());
        assert!(
            copy_to(
                &[first.clone(), dir.path().join("missing")],
                &output,
                &progress
            )
            .is_err()
        );
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap();
        assert!(copy_to(&[first.clone(), locked.clone()], &output, &progress).is_err());
        drop(lock);
        assert!(progress.bytes.load(Relaxed) > 0);
        progress.cancel.store(true, Relaxed);
        assert!(copy_to(std::slice::from_ref(&first), &output, &progress).is_err());
        assert_eq!(fs::read_dir(output).unwrap().count(), 0);
        assert_eq!(fs::read(first).unwrap(), b"one");
        assert_eq!(fs::read(locked).unwrap(), b"two");
    }
}
