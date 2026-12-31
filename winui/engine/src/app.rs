use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::bmp::BmpDecoder,
};
use rusty_shelf_engine::{
    archive,
    model::{self, Batch, Book, Clip, Item},
    transfer::{self, Progress},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{BufWriter, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    thread::{self, JoinHandle},
};
use url::Url;

#[path = "integration.rs"]
mod integration;

const MAX_CLIP: usize = 64 << 20;
const MAX_ITEMS: usize = 1024;

#[derive(serde::Serialize)]
struct ShelfInfo<'a> {
    id: u64,
    name: &'a str,
    count: usize,
}

struct Transfer {
    worker: JoinHandle<Result<()>>,
    progress: Arc<Progress>,
    folder: PathBuf,
    archive: Option<PathBuf>,
}

#[derive(Default)]
pub struct Engine {
    book: Book,
    transfer: Option<Transfer>,
    profile: Option<PathBuf>,
    destinations: Vec<(PathBuf, u32)>,
    saved: bool,
    auto_clear: bool,
    auto_target: bool,
    fit: Option<PathBuf>,
    last_zip: Option<PathBuf>,
}

fn text<'a>(r: &'a Value, key: &str) -> Result<&'a str> {
    r[key].as_str().with_context(|| format!("Missing {key}"))
}

fn image_source(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<img")? + 4;
    let tag = lower[start..].split_once('>')?.0;
    let index = tag
        .match_indices("src")
        .find(|(i, _)| {
            *i > 0
                && tag.as_bytes()[i - 1].is_ascii_whitespace()
                && tag[i + 3..].trim_start().starts_with('=')
        })?
        .0;
    let value = html[start + index + 3..]
        .trim_start()
        .strip_prefix('=')?
        .trim_start();
    match value.chars().next()? {
        quote @ ('\'' | '"') => Some(value[1..].split_once(quote)?.0),
        _ => value.split(['>', ' ', '\n', '\r', '\t']).next(),
    }
}

enum ClipPayload<'a> {
    Text(&'a str),
    Image(&'a str),
    Review(Url),
}

fn clip_payload<'a>(body: &'a str, html: &'a str, browser: bool) -> Result<ClipPayload<'a>> {
    ensure!(
        html.len() <= MAX_CLIP && body.len() <= MAX_CLIP.div_ceil(3) * 4 + 128,
        "Clip exceeds 64 MiB."
    );
    let trimmed = body.trim();
    // A text selection can contain incidental images in its rich representation.
    let from_markup = if trimmed.is_empty()
        || (trimmed.len() <= 8192
            && Url::parse(trimmed).is_ok_and(|url| matches!(url.scheme(), "http" | "https")))
    {
        image_source(html)
    } else {
        None
    };
    let source = from_markup.unwrap_or(trimmed);
    if source.starts_with("data:image/") {
        let (header, data) = source.split_once(',').context("Incomplete inline image.")?;
        ensure!(header.ends_with(";base64"), "Unsupported image encoding.");
        return Ok(ClipPayload::Image(data));
    }
    if browser
        && source.len() <= 8192
        && !source.contains(['\\', '\n', '\r', '\t'])
        && let Ok(mut url) = Url::parse(&source.replace("&amp;", "&"))
        && url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && (from_markup.is_some()
            || matches!(
                url.path()
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
                    .as_deref(),
                Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
            ))
    {
        url.set_fragment(None);
        return Ok(ClipPayload::Review(url));
    }
    Ok(ClipPayload::Text(if body.is_empty() {
        source
    } else {
        body
    }))
}

fn clip(dir: &Path, body: &str, image: bool, dib: bool) -> Result<Item> {
    ensure!(!body.is_empty(), "There is nothing to collect");
    let (prefix, suffix) = if image {
        ("Image-", ".png")
    } else {
        ("Text-", ".txt")
    };
    let mut file = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(suffix)
        .tempfile_in(dir)?;
    let clip = if image {
        ensure!(
            body.len() <= MAX_CLIP.div_ceil(3) * 4,
            "Image exceeds 64 MiB"
        );
        let bytes = STANDARD.decode(body)?;
        ensure!(bytes.len() <= MAX_CLIP, "Image exceeds 64 MiB");
        let mut limits = Limits::default();
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        limits.max_alloc = Some(192 << 20);
        let decoded = if dib {
            let mut decoder = BmpDecoder::new_without_file_header(Cursor::new(bytes))?;
            decoder.set_limits(limits.clone())?;
            limits.reserve(decoder.total_bytes())?;
            DynamicImage::from_decoder(decoder)?
        } else {
            let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
            reader.limits(limits);
            reader.decode().context("Cannot decode this image")?
        };
        let mut thumbnail = Cursor::new(Vec::new());
        decoded
            .thumbnail(72, 72)
            .write_to(&mut thumbnail, ImageFormat::Png)?;
        let mut writer = BufWriter::new(file.as_file_mut());
        decoded.write_to(&mut writer, ImageFormat::Png)?;
        writer.flush()?;
        Clip::Image {
            dimensions: format!("{} × {} px", decoded.width(), decoded.height()),
            thumbnail: STANDARD.encode(thumbnail.into_inner()),
        }
    } else {
        ensure!(body.len() <= MAX_CLIP, "Text exceeds 64 MiB");
        file.write_all(body.as_bytes())?;
        Clip::Text(
            body.trim()
                .chars()
                .take(140)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect(),
        )
    };
    file.as_file().sync_all()?;
    let (_, path) = file.keep()?;
    Ok(Item::new(path, clip))
}

impl Engine {
    fn load_behavior(&mut self, dir: &Path) -> Result<()> {
        let path = dir.join("behavior.json");
        self.auto_target = true;
        if path.try_exists()? {
            let meta = model::inspect(&path)?;
            ensure!(
                meta.is_file() && meta.len() <= 1024,
                "Invalid Shelf behavior settings."
            );
            let settings: Value = serde_json::from_reader(transfer::open_file(&path)?.take(1024))?;
            self.auto_target = settings["autoTarget"] == true;
            self.auto_clear = settings["autoClear"] == true;
        }
        Ok(())
    }

    fn save_behavior(&mut self, auto_target: bool, auto_clear: bool) -> Result<()> {
        let dir = self.profile.as_ref().context("No preview profile")?;
        model::inspect(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(
            &mut file,
            &json!({"autoTarget":auto_target,"autoClear":auto_clear}),
        )?;
        file.as_file().sync_all()?;
        file.persist(dir.join("behavior.json"))?;
        self.auto_target = auto_target;
        self.auto_clear = auto_clear;
        Ok(())
    }

    fn prepare(&mut self) -> Result<()> {
        if self.profile.is_some() {
            return Ok(());
        }
        let dir = crate::data_dir()?;
        model::inspect(&dir)?;
        self.load_behavior(&dir)?;
        self.fit = integration::locate_fit();
        self.load_destinations(&dir)?;
        self.profile = Some(dir);
        Ok(())
    }

    fn load_destinations(&mut self, dir: &Path) -> Result<()> {
        let file = dir.join("destinations.json");
        if file.try_exists()? {
            let meta = model::inspect(&file)?;
            ensure!(
                meta.is_file() && meta.len() <= 1 << 20,
                "Invalid suggestion file"
            );
            let mut buf = Vec::new();
            transfer::open_file(&file)?
                .take((1 << 20) + 1)
                .read_to_end(&mut buf)?;
            let entries: Vec<(PathBuf, u32)> = serde_json::from_slice(&buf)?;
            ensure!(
                buf.len() <= 1 << 20
                    && entries.len() <= 8
                    && entries
                        .iter()
                        .all(|(p, n)| model::local_drive(p).is_ok() && *n != 0),
                "Invalid suggestion file"
            );
            self.saved = true;
            self.destinations = entries;
        }
        Ok(())
    }

    fn save_destinations(&self, save: bool) -> Result<()> {
        let dir = self.profile.as_deref().context("No preview profile")?;
        model::inspect(dir)?;
        let path = dir.join("destinations.json");
        if save {
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut file, &self.destinations)?;
            file.as_file().sync_all()?;
            file.persist(path)?;
        } else if self.saved && path.try_exists()? {
            model::inspect(&path)?;
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn clips(&self) -> Result<PathBuf> {
        let dir = self
            .profile
            .as_ref()
            .context("No preview profile")?
            .join("Clips");
        fs::create_dir_all(&dir)?;
        ensure!(model::inspect(&dir)?.is_dir(), "Invalid clips folder");
        Ok(dir)
    }

    fn state(&self) -> Value {
        let shelf = self.book.current();
        let shelves: Vec<_> = self
            .book
            .shelves
            .iter()
            .map(|s| ShelfInfo {
                id: s.id,
                name: &s.name,
                count: s.items.len(),
            })
            .collect();
        let items: Vec<_> = shelf
            .items
            .iter()
            .map(|item| {
                let (kind, hint, thumbnail) = match &item.clip {
                    Clip::Original => ("Original", "", None),
                    Clip::Text(preview) => ("Text", preview.as_str(),None),
                    Clip::Image { dimensions, thumbnail } => ("Image", dimensions.as_str(), Some(thumbnail)),
                };
                let meta = model::inspect(&item.path);
                let folder = meta.as_ref().is_ok_and(|m| m.is_dir());
                let bytes = meta.as_ref().map_or(0, |m| m.len());
                json!({"path":item.path,"kind":kind,"hint":hint,"thumbnail":thumbnail,"folder":folder,"bytes":bytes,
                "error":meta.err().map(|e| format!("{e:#}"))})
            })
            .collect();
        json!({"shelves":shelves,"id":shelf.id,"name":shelf.name,"note":shelf.note,"items":items,
            "dirty":self.book.shelves.iter().any(|s|!s.note.is_empty()||!s.items.is_empty()),
            "recent":self.destinations,"saved":self.saved,"autoClear":self.auto_clear,
            "autoTarget":self.auto_target,"fit":self.fit,"lastZip":self.last_zip})
    }

    fn batch(&mut self, r: &Value) -> Result<Batch> {
        ensure!(
            r["id"].as_u64() == Some(self.book.current().id),
            "The shelf changed. Review the items again."
        );
        let batch = self
            .book
            .here()
            .reviewed(serde_json::from_value(r["paths"].clone())?)?;
        batch.check(false)?;
        Ok(batch)
    }

    fn start(&mut self, r: &Value, zip: bool) -> Result<Value> {
        ensure!(self.transfer.is_none(), "Wait for the active transfer.");
        ensure!(
            r["confirmed"] == true,
            "Review the source list and destination first."
        );
        let folder = PathBuf::from(text(r, "folder")?);
        ensure!(
            model::inspect(&folder)?.is_dir(),
            "Choose an existing folder."
        );
        let batch = self.batch(r)?;
        let target = if zip {
            let name = text(r, "name")?;
            model::name_part(name)?;
            ensure!(
                name.to_ascii_lowercase().ends_with(".zip"),
                "Choose a new .zip file name."
            );
            let target = folder.join(name);
            model::local_drive(&target)?;
            match fs::symlink_metadata(&target) {
                Ok(_) => bail!("This name is already in use. Choose a new archive name."),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            target
        } else {
            folder.clone()
        };
        let progress = Arc::new(Progress::default());
        let worker_progress = progress.clone();
        let archive = zip.then(|| target.clone());
        let worker = thread::spawn(move || {
            if zip {
                archive::export(&batch.paths, &target, &worker_progress)
            } else {
                transfer::copy_to(&batch.paths, &target, &worker_progress)
            }
        });
        self.transfer = Some(Transfer {
            worker,
            progress,
            folder,
            archive,
        });
        Ok(json!(true))
    }

    fn poll(&mut self) -> Result<Value> {
        let transfer = self.transfer.as_ref().context("No active transfer")?;
        if !transfer.worker.is_finished() {
            return Ok(
                json!({"done":false,"entries":transfer.progress.entries.load(Relaxed),"bytes":transfer.progress.bytes.load(Relaxed)}),
            );
        }
        let transfer = self.transfer.take().context("No active transfer")?;
        transfer
            .worker
            .join()
            .map_err(|_| anyhow::anyhow!("Transfer worker stopped"))??;
        let count = self
            .destinations
            .iter()
            .position(|(path, _)| {
                path.as_os_str()
                    .eq_ignore_ascii_case(transfer.folder.as_os_str())
            })
            .map_or(1, |i| self.destinations.remove(i).1.saturating_add(1));
        self.destinations.insert(0, (transfer.folder, count));
        self.destinations.truncate(8);
        if let Some(path) = transfer.archive {
            self.last_zip = Some(path);
        }
        let warning = if self.saved {
            self.save_destinations(true)
                .err()
                .map(|e| format!("Transfer complete; could not save suggestions: {e:#}"))
        } else {
            None
        };
        Ok(
            json!({"done":true,"warning":warning,"recent":self.destinations,"lastZip":self.last_zip}),
        )
    }

    pub fn handle(&mut self, r: &Value) -> Result<Value> {
        self.prepare()?;
        let op = text(r, "op")?;
        let id = || r["id"].as_u64().context("Choose a shelf");
        let confirmed = || -> Result<()> {
            ensure!(
                r["confirmed"] == true,
                "Confirm removal of these references."
            );
            Ok(())
        };
        match op {
            "state" => {}
            "switch" => {
                let id = id()?;
                self.book.active = self
                    .book
                    .shelves
                    .iter()
                    .position(|s| s.id == id)
                    .context("Shelf not found")?;
            }
            "create" | "rename" => self.book.name(text(r, "name")?, op == "rename")?,
            "delete" => {
                confirmed()?;
                ensure!(
                    self.book.current().id == id()? && self.book.shelves.len() > 1,
                    "Keep at least one shelf."
                );
                self.book.shelves.remove(self.book.active);
                self.book.active = self.book.active.min(self.book.shelves.len() - 1);
            }
            "note" => {
                let note = text(r, "note")?;
                ensure!(
                    note.chars().count() <= 2000,
                    "Use at most 2,000 characters."
                );
                ensure!(self.book.current().id == id()?, "Shelf changed");
                self.book.here().note = note.to_owned();
            }
            "add" | "checkInputs" => {
                let paths: Vec<PathBuf> = serde_json::from_value(r["paths"].clone())?;
                let limit = if r["reviewed"] == true { 64 } else { MAX_ITEMS };
                ensure!(
                    (1..=limit).contains(&paths.len()),
                    "Choose between 1 and {limit} items."
                );
                ensure!(id()? == self.book.current().id, "Shelf changed");
                for path in &paths {
                    let meta = model::inspect(path)?;
                    ensure!(
                        meta.is_file() || meta.is_dir(),
                        "Only local files and folders can be collected."
                    );
                }
                let count = self
                    .book
                    .current()
                    .items
                    .iter()
                    .map(|item| &item.path)
                    .chain(paths.iter())
                    .collect::<HashSet<_>>()
                    .len();
                ensure!(
                    count <= MAX_ITEMS,
                    "A shelf can hold up to {MAX_ITEMS} distinct items."
                );
                if op == "checkInputs" {
                    return Ok(json!(true));
                }
                self.book.here().add(
                    paths
                        .into_iter()
                        .map(|p| Item::new(p, Clip::Original))
                        .collect(),
                );
            }
            "text" | "image" | "browser" => {
                ensure!(id()? == self.book.current().id, "Shelf changed");
                ensure!(
                    self.book.current().items.len() < MAX_ITEMS,
                    "This shelf is full."
                );
                let body = text(r, "body")?;
                let (payload, image) = if op == "image" {
                    (body, true)
                } else {
                    match clip_payload(body, r["html"].as_str().unwrap_or(""), op == "browser")? {
                        ClipPayload::Review(url) => return Ok(json!({"reviewImage":url.as_str()})),
                        ClipPayload::Text(text) => (text, false),
                        ClipPayload::Image(data) => (data, true),
                    }
                };
                let item = clip(&self.clips()?, payload, image, r["dib"] == true)?;
                self.book.here().add(vec![item]);
            }
            "clipText" => {
                let path = Path::new(text(r, "path")?);
                ensure!(
                    self.book
                        .current()
                        .items
                        .iter()
                        .any(|i| i.path == path && matches!(i.clip, Clip::Text(_))),
                    "Select a text clip."
                );
                model::inspect(path)?;
                let mut data = String::new();
                transfer::open_file(path)?
                    .take((MAX_CLIP + 1) as u64)
                    .read_to_string(&mut data)?;
                ensure!(data.len() <= MAX_CLIP, "Clip is too large.");
                return Ok(json!(data));
            }
            "clips" => return Ok(json!(self.clips()?)),
            "lastZip" => {
                let path = self.last_zip.as_ref().context("Export a ZIP first.")?;
                ensure!(
                    model::inspect(path)?.is_file(),
                    "The archive is no longer available."
                );
                return Ok(json!(path));
            }
            "checkFit" => self.fit = integration::locate_fit(),
            "reviewFit" | "openFit" => {
                let batch = self.batch(r)?;
                let exe = self
                    .fit
                    .as_ref()
                    .context("Fit was not found. Check again in Settings.")?;
                if op == "reviewFit" {
                    integration::fit_command(exe, &batch)?;
                    return Ok(json!({"exe":exe,"paths":batch.paths}));
                }
                ensure!(
                    r["confirmed"] == true && r["exe"] == json!(exe),
                    "Review the Fit handoff first."
                );
                integration::launch_fit(exe, &batch)?;
                return Ok(json!(true));
            }
            "forget" | "dropped" => {
                if op == "forget" {
                    confirmed()?;
                }
                if op == "forget" || (self.auto_clear && r["accepted"] == true) {
                    let paths: HashSet<PathBuf> = serde_json::from_value(r["paths"].clone())?;
                    let id = id()?;
                    let shelf = self
                        .book
                        .shelves
                        .iter_mut()
                        .find(|s| s.id == id)
                        .context("Shelf not found")?;
                    shelf.items.retain(|i| !paths.contains(&i.path));
                }
            }
            "autoClear" => self.save_behavior(self.auto_target, r["enabled"] == true)?,
            "autoTarget" => self.save_behavior(r["enabled"] == true, self.auto_clear)?,
            "saveRecent" => {
                let save = r["enabled"] == true;
                self.save_destinations(save)?;
                self.saved = save;
            }
            "clearRecent" => {
                let previous = std::mem::take(&mut self.destinations);
                if self.saved
                    && let Err(error) = self.save_destinations(true)
                {
                    self.destinations = previous;
                    return Err(error);
                }
            }
            "check" => return Ok(json!(self.batch(r)?.paths)),
            "copy" | "zip" => return self.start(r, op == "zip"),
            "poll" => return self.poll(),
            "cancel" => {
                if let Some(t) = &self.transfer {
                    t.progress.cancel.store(true, Relaxed);
                }
                return Ok(json!(true));
            }
            _ => bail!("Unknown Shelf command"),
        }
        Ok(self.state())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(transfer) = self.transfer.take() {
            transfer.progress.cancel.store(true, Relaxed);
            let _ = transfer.worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated(dir: &Path) -> Engine {
        let mut engine = Engine::default();
        engine.profile = Some(dir.to_owned());
        engine
    }

    #[test]
    fn only_accepted_copy_drops_can_clear_references_on_original_shelf() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = isolated(dir.path());
        let data = engine.handle(&json!({"op":"text","body":"clipboard","id":1}))?;
        let path = data["items"][0]["path"].as_str().unwrap();
        let mut drop = json!({"op":"dropped","paths":[path],"id":1,"accepted":true});
        assert_eq!(engine.handle(&drop)?["items"].as_array().unwrap().len(), 1);
        engine.handle(&json!({"op":"autoClear","enabled":true}))?;
        drop["accepted"] = json!(false);
        assert_eq!(engine.handle(&drop)?["items"].as_array().unwrap().len(), 1);
        engine.handle(&json!({"op":"note","note":"not a file","id":1}))?;
        engine.handle(&json!({"op":"create","name":"Next"}))?;
        drop["accepted"] = json!(true);
        engine.handle(&drop)?;
        let state = engine.handle(&json!({"op":"switch","id":1}))?;
        assert_eq!(state["items"], json!([]));
        assert_eq!(state["note"], "not a file");
        assert_eq!(fs::read(path)?, b"clipboard");
        Ok(())
    }

    #[test]
    fn exact_reviewed_paths_and_new_archive_names_only() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = isolated(dir.path());
        let path = dir.path().join("one.txt");
        fs::write(&path, b"one")?;
        engine.handle(&json!({"op":"add","paths":[path,path],"id":1}))?;
        let mut request =
            json!({"op":"zip","name":"new.zip","paths":[path],"id":1,"folder":dir.path()});
        assert!(engine.handle(&request).is_err());
        request["confirmed"] = json!(true);
        request["name"] = json!(r"..\outside.zip");
        assert!(engine.handle(&request).is_err());
        request["name"] = json!("new.zip");
        engine.handle(&request)?;
        while !engine.transfer.as_ref().unwrap().worker.is_finished() {
            thread::yield_now();
        }
        assert_eq!(engine.poll()?["done"], true);
        assert_eq!(engine.destinations[0].1, 1);
        assert!(dir.path().join("new.zip").is_file());
        assert_eq!(
            engine.handle(&json!({"op":"lastZip"}))?,
            json!(dir.path().join("new.zip"))
        );
        assert_eq!(engine.book.current().items.len(), 1);
        assert_eq!(fs::read(path)?, b"one");
        Ok(())
    }

    #[test]
    fn only_completed_transfers_count_and_destination_persistence_is_opt_in() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let folder = dir.path().join("destination");
        fs::create_dir(&folder)?;
        let source = dir.path().join("item.txt");
        fs::write(&source, b"source")?;
        let list = dir.path().join("destinations.json");
        let mut engine = isolated(dir.path());
        engine.handle(&json!({"op":"add","id":1,"paths":[source]}))?;
        let mut request =
            json!({"op":"copy","id":1,"paths":[source],"folder":folder,"confirmed":true});
        for (op, count) in [("copy", 1), ("zip", 2)] {
            request["op"] = json!(op);
            request["name"] = json!("stack.zip");
            engine.handle(&request)?;
            while !engine.transfer.as_ref().unwrap().worker.is_finished() {
                thread::yield_now();
            }
            assert_eq!(engine.poll()?["recent"], json!([[folder, count]]));
            assert!(!list.exists());
        }
        assert!(engine.handle(&request).is_err());
        assert!(engine.transfer.is_none());
        engine.handle(&json!({"op":"saveRecent","enabled":true}))?;
        let mut reopened = isolated(dir.path());
        reopened.load_destinations(dir.path())?;
        assert_eq!(reopened.state()["recent"], json!([[folder, 2]]));
        assert_eq!(reopened.state()["items"], json!([]));
        reopened.handle(&json!({"op":"clearRecent"}))?;
        assert_eq!(fs::read_to_string(&list)?, "[]");
        reopened.handle(&json!({"op":"saveRecent","enabled":false}))?;
        assert!(!list.exists());
        assert_eq!(fs::read(folder.join("item.txt"))?, b"source");
        assert!(folder.join("stack.zip").is_file());
        Ok(())
    }

    #[test]
    fn invalid_or_stale_handoffs_leave_references_and_instructions_alone() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = isolated(dir.path());
        let file = dir.path().join("first.txt");
        fs::write(&file, b"safe")?;
        let state = engine.handle(&json!({"op":"note","id":1,"note":"Keep this\nline two"}))?;
        for batch in [
            json!([]),
            json!([file, r"\\example\share"]),
            json!([file, dir.path().join("absent")]),
            json!(vec![&file; 65]),
        ] {
            assert!(
                engine
                    .handle(&json!({"op":"add","id":1,"reviewed":true,"paths":batch}))
                    .is_err()
            );
        }
        engine.handle(&json!({"op":"checkInputs","id":1,"reviewed":true,"paths":[file]}))?;
        assert_eq!(engine.state(), state);
        engine.handle(&json!({"op":"create","name":"Spare"}))?;
        assert!(
            engine
                .handle(&json!({"op":"add","id":1,"reviewed":true,"paths":[file]}))
                .is_err()
        );
        let next = engine.handle(&json!({"op":"switch","id":1}))?;
        assert_eq!(next["items"], json!([]));
        assert_eq!(next["note"], state["note"]);
        Ok(())
    }

    #[test]
    fn inline_and_bitmap_clips_remain_local_and_have_thumbnails() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = isolated(dir.path());
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(2, 3).write_to(&mut bytes, ImageFormat::Bmp)?;
        let bytes = bytes.into_inner();
        let html = format!(
            "<img src=\"data:image/bmp;base64,{}\">",
            STANDARD.encode(&bytes)
        );
        let image = engine.handle(&json!({"op":"text","id":1,"body":"","html":html}))?;
        assert_eq!(image["items"][0]["hint"], "2 × 3 px");
        assert!(
            image["items"][0]["thumbnail"]
                .as_str()
                .unwrap()
                .starts_with("iVBOR")
        );
        let dib = engine.handle(
            &json!({"op":"image","id":1,"body":STANDARD.encode(&bytes[14..]),"dib":true}),
        )?;
        assert_eq!(dib["items"][1]["kind"], "Image");
        let text =
            engine.handle(&json!({"op":"text","id":1,"body":" keep this text\n","html":html}))?;
        assert_eq!(
            fs::read_to_string(text["items"][2]["path"].as_str().unwrap())?,
            " keep this text\n"
        );
        let url = "https://example.invalid/image.png";
        let link = engine
            .handle(&json!({"op":"text","id":1,"body":"","html":format!("<img src='{url}'>")}))?;
        assert_eq!(
            fs::read_to_string(link["items"][3]["path"].as_str().unwrap())?,
            url
        );
        Ok(())
    }

    #[test]
    fn browser_offers_only_https_images_without_collecting_or_contacting_the_host() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = isolated(dir.path());
        let state = engine.handle(&json!({"op":"note","id":1,"note":"Not sent"}))?;
        let html = r#"<img src="https://example.invalid/photo?size=8&amp;id=2#anchor">"#;
        let offer = engine.handle(&json!({"op":"browser","id":1,"body":"","html":html}))?;
        assert_eq!(
            offer["reviewImage"],
            "https://example.invalid/photo?size=8&id=2"
        );
        let url = "https://example.invalid/scene.JPEG?version=2";
        let image = engine.handle(&json!({"op":"browser","id":1,"body":url}))?;
        assert_eq!(image["reviewImage"], url);
        assert_eq!(engine.state(), state);
        assert!(!dir.path().join("Clips").exists());
        for (op, text, rich) in [
            ("text", url, ""),
            ("browser", "Selected\ntext", html),
            ("browser", "Meeting: 10:30", html),
            ("browser", "https://example.invalid/page", ""),
            ("browser", "http://example.invalid/picture.png", ""),
            ("browser", "https://invalid@example.invalid/picture.png", ""),
        ] {
            let state = engine.handle(&json!({"op":op,"id":1,"body":text,"html":rich}))?;
            let saved = state["items"].as_array().unwrap().last().unwrap();
            assert_eq!(saved["kind"], "Text");
            assert_eq!(fs::read_to_string(saved["path"].as_str().unwrap())?, text);
        }
        Ok(())
    }

    #[test]
    fn drag_preferences_persist_but_not_the_shelf() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = isolated(dir.path());
        engine.load_behavior(dir.path())?;
        assert!(engine.auto_target && !engine.auto_clear);
        engine.handle(&json!({"op":"autoTarget","enabled":false}))?;
        engine.handle(&json!({"op":"autoClear","enabled":true}))?;
        engine.handle(&json!({"op":"note","id":1,"note":"session only"}))?;
        let mut reopened = isolated(dir.path());
        reopened.load_behavior(dir.path())?;
        assert!(!reopened.auto_target && reopened.auto_clear);
        assert_eq!(reopened.state()["note"], "");
        Ok(())
    }
}
