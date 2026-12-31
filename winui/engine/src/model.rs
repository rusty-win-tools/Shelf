use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    fs::{self, Metadata},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{
    Win32::{
        Storage::FileSystem::*,
        System::WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    },
    core::PCWSTR,
};

pub fn name_part(name: &str) -> Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let port = ["LPT", "COM"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.chars().count() == 1 && "0123456789¹²³".contains(suffix))
    });
    ensure!(
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !name
                .chars()
                .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
            && !matches!(
                stem.as_str(),
                "NUL" | "PRN" | "CON" | "AUX" | "CONIN$" | "CONOUT$"
            )
            && !port,
        "Choose a valid Windows name"
    );
    Ok(())
}

pub fn local_drive(path: &Path) -> Result<u8> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        anyhow::bail!("Choose a local path")
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        anyhow::bail!("Choose a local drive, not a share or device")
    };
    let text = path.to_str().context("Choose a Unicode path")?;
    ensure!(
        path.is_absolute()
            && text.encode_utf16().count() <= 4096
            && !text.contains('/')
            && !text.split('\\').any(|c| matches!(c, "." | "..")),
        "Choose an absolute local path"
    );
    for component in path.components() {
        if let Component::Normal(value) = component {
            name_part(value.to_str().context("Unsupported path")?)?;
        }
    }
    Ok(letter)
}

pub fn inspect(path: &Path) -> Result<Metadata> {
    let letter = local_drive(path)?;
    let root = [letter as u16, 58, 92, 0];
    ensure!(
        matches!(
            unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) },
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK | DRIVE_CDROM
        ),
        "Choose an available local drive"
    );
    let mut parts: Vec<_> = path.ancestors().collect();
    parts.reverse();
    let mut item = None;
    for ancestor in parts {
        let meta = fs::symlink_metadata(ancestor)
            .with_context(|| format!("Unavailable: {}", ancestor.display()))?;
        let blocked = FILE_ATTRIBUTE_REPARSE_POINT
            | FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        ensure!(
            meta.file_attributes() & blocked.0 == 0,
            "Links, junctions and offline items cannot be sent."
        );
        item = Some(meta);
    }
    item.context("Missing item")
}

pub enum Clip {
    Original,
    Text(String),
    Image {
        dimensions: String,
        thumbnail: String,
    },
}

pub struct Item {
    pub path: PathBuf,
    pub clip: Clip,
    selected: bool,
}

impl Item {
    pub fn new(path: PathBuf, clip: Clip) -> Self {
        Self {
            path,
            clip,
            selected: false,
        }
    }
}

pub struct Batch {
    pub paths: Vec<PathBuf>,
}

impl Batch {
    pub fn check(&self, files_only: bool) -> Result<()> {
        ensure!(!self.paths.is_empty(), "Choose one or more items.");
        for path in &self.paths {
            let meta = inspect(path)?;
            ensure!(
                meta.is_file() || (!files_only && meta.is_dir()),
                "Select individual files."
            );
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Shelf {
    pub id: u64,
    pub name: String,
    pub note: String,
    pub items: Vec<Item>,
    anchor: Option<usize>,
}

impl Shelf {
    pub fn add(&mut self, additions: Vec<Item>) {
        let mut known: HashSet<_> = self.items.iter().map(|i| i.path.clone()).collect();
        self.items.extend(
            additions
                .into_iter()
                .filter(|i| known.insert(i.path.clone())),
        );
        self.clear_selection();
    }

    fn clear_selection(&mut self) {
        self.anchor = None;
        for item in &mut self.items {
            item.selected = false;
        }
    }

    pub fn select(&mut self, index: usize, additive: bool, range: bool) {
        let start = if range {
            self.anchor.unwrap_or(index)
        } else {
            index
        };
        let selected = range || !additive || !self.items[index].selected;
        if !additive {
            self.clear_selection();
        }
        for item in &mut self.items[start.min(index)..=start.max(index)] {
            item.selected = selected;
        }
        self.anchor = Some(start);
    }

    pub fn batch(&self, row: Option<usize>) -> Batch {
        let single = row.filter(|&i| !self.items[i].selected);
        let all = !self.items.iter().any(|item| item.selected);
        let paths = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, item)| single.map_or(all || item.selected, |n| n == *i))
            .map(|(_, item)| item.path.clone())
            .collect();
        Batch { paths }
    }

    pub fn reviewed(&mut self, paths: Vec<PathBuf>) -> Result<Batch> {
        let count = paths.len();
        let requested: HashSet<_> = paths.into_iter().collect();
        ensure!(
            count > 0 && count == requested.len(),
            "Select distinct items."
        );
        self.clear_selection();
        for index in 0..self.items.len() {
            if requested.contains(&self.items[index].path) {
                self.select(index, true, false);
            }
        }
        ensure!(
            self.items.iter().filter(|item| item.selected).count() == count,
            "Shelf changed. Review the selection again."
        );
        Ok(self.batch(None))
    }
}

pub struct Book {
    pub shelves: Vec<Shelf>,
    pub active: usize,
    next_id: u64,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            shelves: vec![Shelf {
                id: 1,
                name: "Quick shelf".into(),
                ..Default::default()
            }],
            active: 0,
            next_id: 2,
        }
    }
}

impl Book {
    pub fn current(&self) -> &Shelf {
        &self.shelves[self.active]
    }
    pub fn here(&mut self) -> &mut Shelf {
        &mut self.shelves[self.active]
    }

    pub fn name(&mut self, name: &str, rename: bool) -> Result<()> {
        let name = name.trim();
        ensure!(
            (1..=40).contains(&name.chars().count()) && !name.chars().any(char::is_control),
            "Use a name of 1–40 characters on one line."
        );
        ensure!(
            !self
                .shelves
                .iter()
                .enumerate()
                .any(|(i, s)| (!rename || i != self.active)
                    && s.name.to_lowercase() == name.to_lowercase()),
            "That shelf already exists."
        );
        if rename {
            self.here().name = name.to_owned();
        } else {
            self.active = self.shelves.len();
            self.shelves.push(Shelf {
                id: self.next_id,
                name: name.to_owned(),
                ..Default::default()
            });
            self.next_id += 1;
        }
        Ok(())
    }
}
