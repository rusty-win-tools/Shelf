use anyhow::{Context, Result, bail, ensure};
use pulse_ui::egui::ColorImage;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub enum Clip {
    Original,
    Text(String),
    Image {
        dimensions: String,
        thumb: ColorImage,
    },
}

#[derive(Debug)]
pub enum Status {
    File(u64),
    Folder,
    Unavailable(String),
}

impl Status {
    pub fn inspect(path: &Path) -> Self {
        match path.metadata() {
            Ok(m) if m.is_file() => Self::File(m.len()),
            Ok(m) if m.is_dir() => Self::Folder,
            Ok(_) => Self::Unavailable("Not a regular file or folder".into()),
            Err(e) => Self::Unavailable(e.to_string()),
        }
    }
}

pub struct Item {
    pub path: PathBuf,
    pub status: Status,
    pub clip: Clip,
    pub selected: bool,
}

impl Item {
    pub fn new(path: PathBuf, clip: Clip) -> Self {
        Self {
            status: Status::inspect(&path),
            path,
            clip,
            selected: false,
        }
    }
}

#[derive(Clone)]
pub struct Batch {
    pub shelf: u64,
    pub paths: Vec<PathBuf>,
}

impl Batch {
    pub fn check(&self, files_only: bool) -> Result<()> {
        ensure!(!self.paths.is_empty(), "No items to send");
        for path in &self.paths {
            let stat =
                fs::metadata(path).with_context(|| format!("Cannot access {}", path.display()))?;
            ensure!(
                stat.is_file() || (!files_only && stat.is_dir()),
                "Select individual files, not {}",
                path.display()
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
    pub fn add(&mut self, items: Vec<Item>) -> usize {
        let count = self.items.len();
        let mut existing: HashMap<_, _> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| (item.path.clone(), index))
            .collect();
        for item in items {
            if let Some(index) = existing.get(&item.path) {
                self.items[*index].status = item.status;
            } else {
                existing.insert(item.path.clone(), self.items.len());
                self.items.push(item);
            }
        }
        if self.items.len() != count {
            self.select_all(false);
        }
        self.items.len() - count
    }

    pub fn select_all(&mut self, selected: bool) {
        for item in &mut self.items {
            item.selected = selected;
        }
        self.anchor = None;
    }

    pub fn select(&mut self, index: usize, additive: bool, range: bool) {
        let start = if range {
            self.anchor.unwrap_or(index)
        } else {
            index
        };
        let selected = range || !self.items[index].selected || (!additive && self.selected() > 1);
        if !additive {
            self.select_all(false);
        }
        for item in &mut self.items[start.min(index)..=start.max(index)] {
            item.selected = selected;
        }
        self.anchor = Some(start);
    }

    pub fn selected(&self) -> usize {
        self.items.iter().filter(|item| item.selected).count()
    }

    pub fn batch(&self, row: Option<usize>) -> Batch {
        let all = self.selected() == 0;
        let paths = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let include = match row {
                    Some(i) if !self.items[i].selected => index == i,
                    _ => all || item.selected,
                };
                include.then(|| item.path.clone())
            })
            .collect();
        Batch {
            shelf: self.id,
            paths,
        }
    }

    pub fn forget(&mut self, paths: &[PathBuf]) {
        let paths: HashSet<_> = paths.iter().collect();
        self.items.retain(|item| !paths.contains(&item.path));
        self.anchor = None;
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

    pub fn find(&mut self, id: u64) -> Option<&mut Shelf> {
        self.shelves.iter_mut().find(|s| s.id == id)
    }

    pub fn has_content(&self) -> bool {
        self.shelves
            .iter()
            .any(|s| !s.items.is_empty() || !s.note.is_empty())
    }

    pub fn name(&mut self, value: &str, rename: bool) -> Result<()> {
        let name = value.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 40,
            "Enter a name of 1–40 characters"
        );
        ensure!(!name.chars().any(char::is_control), "Use a single line");
        ensure!(
            !self.shelves.iter().enumerate().any(|(i, s)| {
                (!rename || self.active != i) && s.name.to_lowercase() == name.to_lowercase()
            }),
            "That shelf already exists"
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

    pub fn remove_current(&mut self) {
        if self.shelves.len() > 1 {
            self.shelves.remove(self.active);
            self.active = self.active.min(self.shelves.len() - 1);
        }
    }

    pub fn after_drag(&mut self, batch: &Batch, auto_clear: bool, copied: bool) {
        if auto_clear
            && copied
            && let Some(shelf) = self.find(batch.shelf)
        {
            shelf.forget(&batch.paths);
        }
    }
}

#[derive(Default)]
pub struct Destinations(Vec<(PathBuf, u32)>);

impl Destinations {
    const LIMIT: usize = 8;

    pub fn recent(&self) -> &[(PathBuf, u32)] {
        &self.0
    }

    pub fn record_success(&mut self, folder: PathBuf) {
        if !folder.is_absolute() {
            return;
        }
        let count = self
            .0
            .iter()
            .position(|(path, _)| path.as_os_str().eq_ignore_ascii_case(folder.as_os_str()))
            .map_or(1, |index| self.0.remove(index).1.saturating_add(1));
        self.0.insert(0, (folder, count));
        self.0.truncate(Self::LIMIT);
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        pulse_ui::save(&dir.join("destinations.json"), serde_json::to_vec(&self.0)?)?;
        Ok(())
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("destinations.json");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= 1 << 20,
            "Invalid destination list"
        );
        let entries: Vec<(PathBuf, u32)> = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            entries.len() <= Self::LIMIT
                && entries.iter().all(|(path, count)| {
                    path.is_absolute()
                        && *count > 0
                        && !path.to_string_lossy().contains(char::is_control)
                }),
            "Invalid destination list"
        );
        Ok(Self(entries))
    }
}

pub fn fit_exe(local: Option<&Path>, sibling_dir: Option<&Path>) -> Option<PathBuf> {
    [
        local.map(|dir| dir.join(r"Rusty\apps\Fit\Fit.exe")),
        sibling_dir.map(|dir| dir.join("Fit.exe")),
    ]
    .into_iter()
    .flatten()
    .find(|exe| exe.is_absolute() && exe.is_file())
}

pub fn fit_command(exe: Option<&Path>, batch: &Batch) -> Result<Command> {
    let Some(exe) = exe else {
        bail!("Rusty Fit is not installed")
    };
    batch.check(true)?;
    let mut command = Command::new(exe);
    command.args(&batch.paths);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    #[test]
    fn instructions_belong_to_the_shelf_not_the_files_being_sent() {
        let dir = test_dir();
        let mut book = Book::default();
        book.here().note = "Keep the red version\nAsk Zoë".into();
        assert!(book.has_content());
        let file = dir.path().join("choice.txt");
        fs::write(&file, "yes").unwrap();
        book.here()
            .add(vec![Item::new(file.clone(), Clip::Original)]);
        let batch = book.current().batch(None);
        assert_eq!(batch.paths, [file]);
        book.name("Send", true).unwrap();
        book.name("Later", false).unwrap();
        assert!(book.current().note.is_empty());
        book.here().note = "Different instructions".into();
        book.after_drag(&batch, true, true);
        assert_eq!(book.current().note, "Different instructions");
        book.remove_current();
        assert!(book.current().items.is_empty());
        assert_eq!(book.current().note, "Keep the red version\nAsk Zoë");
        book.here().note.clear();
        assert!(!book.has_content());
    }

    #[test]
    fn recent_destinations_count_completed_batches_and_round_trip_without_accessing_targets() {
        let dir = test_dir();
        let mut folders = Destinations::default();
        folders.record_success(dir.path().join("東京"));
        folders.record_success(dir.path().join("Inbox"));
        folders.record_success(dir.path().join("東京"));
        folders.record_success(dir.path().join("INBOX"));
        assert_eq!(
            folders.recent(),
            &[(dir.path().join("INBOX"), 2), (dir.path().join("東京"), 2)]
        );
        folders.save(dir.path()).unwrap();
        let mut restored = Destinations::load(dir.path()).unwrap();
        assert_eq!(restored.recent(), folders.recent());
        assert!(!dir.path().join("東京").exists());
        for i in 0..10 {
            restored.record_success(dir.path().join(i.to_string()));
        }
        assert_eq!(restored.recent().len(), 8);
        assert_eq!(restored.recent().last().unwrap().0, dir.path().join("2"));
        fs::write(dir.path().join("destinations.json"), r#"[["relative",1]]"#).unwrap();
        assert!(Destinations::load(dir.path()).is_err());
    }

    #[test]
    fn readding_a_restored_file_refreshes_the_reference_and_new_items_join_the_stack() {
        let dir = test_dir();
        let path = dir.path().join("notes.txt");
        let mut shelf = Shelf::default();
        shelf.add(vec![Item::new(path.clone(), Clip::Original)]);
        assert!(matches!(shelf.items[0].status, Status::Unavailable(_)));
        assert!(shelf.batch(None).check(false).is_err());
        fs::write(&path, b"ready").unwrap();
        assert_eq!(shelf.add(vec![Item::new(path.clone(), Clip::Original)]), 0);
        assert!(matches!(shelf.items[0].status, Status::File(5)));
        shelf.select(0, false, false);
        let other = dir.path().join("other.txt");
        fs::write(&other, [8]).unwrap();
        shelf.add(vec![Item::new(other, Clip::Original)]);
        let batch = shelf.batch(None);
        assert_eq!(batch.paths.len(), 2);
        batch.check(false).unwrap();
        shelf.forget(&batch.paths);
        assert_eq!(fs::read(&path).unwrap(), b"ready");
    }

    #[test]
    fn shelves_are_independent_and_only_completed_drags_can_clear_their_snapshot() {
        let dir = test_dir();
        let make = |n: &str| Item::new(dir.path().join(n), Clip::Original);
        let mut book = Book::default();
        assert_eq!(
            book.here()
                .add(vec![make("a"), make("a"), make("b"), make("c")]),
            3
        );
        book.here().select(1, false, false);
        book.here().select(2, false, true);
        let batch = book.current().batch(None);
        assert_eq!(batch.paths, [dir.path().join("b"), dir.path().join("c")]);
        assert_eq!(book.current().batch(Some(0)).paths, [dir.path().join("a")]);
        book.name(" 出張 ", false).unwrap();
        book.here().add(vec![make("b")]);
        assert!(book.name("QUICK SHELF", true).is_err());
        book.after_drag(&batch, true, false);
        book.after_drag(&batch, false, true);
        assert_eq!(book.shelves[0].items.len(), 3);
        book.after_drag(&batch, true, true);
        assert_eq!(book.shelves[0].items[0].path, dir.path().join("a"));
        assert_eq!(book.shelves[0].items.len(), 1);
        assert_eq!(book.current().items.len(), 1);
        assert_eq!(book.current().name, "出張");
        book.remove_current();
        book.remove_current();
        assert_eq!(book.current().name, "Quick shelf");
    }

    #[test]
    fn fit_uses_exact_file_arguments_and_checks_every_path() {
        let dir = test_dir();
        let base = dir.path();
        assert!(fit_exe(Some(base), Some(base)).is_none());
        let sibling = base.join("Fit.exe");
        fs::write(&sibling, []).unwrap();
        assert_eq!(fit_exe(Some(base), Some(base)), Some(sibling));
        let installed = base.join(r"Rusty\apps\Fit\Fit.exe");
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        fs::write(&installed, []).unwrap();
        assert_eq!(fit_exe(Some(base), Some(base)).as_ref(), Some(&installed));
        let a = base.join("A & B.jpg");
        let b = base.join("冬 !.png");
        let batch = Batch {
            shelf: 1,
            paths: vec![a.clone(), b.clone()],
        };
        fs::write(&a, [1]).unwrap();
        assert!(fit_command(Some(&installed), &batch).is_err());
        fs::write(&b, [2]).unwrap();
        let cmd = fit_command(Some(&installed), &batch).unwrap();
        assert_eq!(cmd.get_program(), installed);
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [a.as_os_str(), b.as_os_str()]
        );
        assert_eq!(fs::read(&a).unwrap(), [1]);
    }
}
