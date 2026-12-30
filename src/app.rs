mod view;

use crate::{
    archive,
    capture::{self, Collection, Payload},
    model::{self, Batch, Book, Destinations, Status},
    native::{self, Host, Input},
    ole,
    transfer::{self, Progress},
};
use anyhow::{Result, ensure};
use pulse_ui::{
    Shell, eframe,
    egui::{self, *},
};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed, mpsc},
    thread,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Collect,
    Zip,
    ChooseFolder,
    CopyTo,
    Copy,
    Reveal,
    Refresh,
    Fit,
    FindFit,
    Drag,
}

enum Done {
    Collected(u64, Collection),
    Statuses(HashMap<PathBuf, Status>),
    FitFound(Option<PathBuf>),
    Drag(Batch),
    Saved(PathBuf),
    FolderChosen(Option<PathBuf>),
    CopiedTo(PathBuf, usize),
    Message(String),
    None,
}

enum Event {
    Window(Input),
    Finished(Job, Result<Done>),
}

#[derive(Clone)]
struct Bus {
    ctx: Context,
    sender: mpsc::Sender<Event>,
}

impl Bus {
    fn post(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

enum Prompt {
    Name {
        rename: bool,
        value: String,
        error: String,
        first: bool,
    },
    Note {
        value: String,
        first: bool,
    },
    CopyTo {
        batch: Batch,
        folder: Option<PathBuf>,
    },
    ForgetDestinations,
    Forget(Batch),
    Delete,
    Download(u64, Url),
    Quit,
}

#[derive(Clone, Copy)]
enum Action {
    ToggleFloat,
    Switch(usize),
    New,
    Rename,
    Note,
    Delete,
    Pick(bool),
    Paste,
    Refresh,
    Reveal(usize),
    Clips,
    RevealZip,
    CopyText(usize),
    CheckFit,
    Copy(Option<usize>),
    CopyTo(Option<usize>),
    Fit(Option<usize>),
    Zip(Option<usize>),
    Drag(Option<usize>),
    Forget(Option<usize>),
}

struct Notice {
    text: String,
    error: bool,
    until: Instant,
}

struct Geometry {
    size: Vec2,
    position: Option<Pos2>,
    maximized: bool,
}

pub struct App {
    shell: Shell,
    book: Book,
    page: usize,
    host: Option<Host>,
    host_error: Option<String>,
    bus: Bus,
    events: mpsc::Receiver<Event>,
    jobs: Vec<Job>,
    transfer: Option<Arc<Progress>>,
    saved_zip: Option<PathBuf>,
    destinations: Destinations,
    remember_folders: bool,
    fit: Option<PathBuf>,
    textures: HashMap<PathBuf, TextureHandle>,
    hovered: bool,
    waiting_for_drag: bool,
    floating: bool,
    manager: Option<Geometry>,
    auto_show: bool,
    auto_clear: bool,
    notice: Option<Notice>,
    action: Option<Action>,
    prompt: Option<Prompt>,
    downloads: VecDeque<(u64, Url)>,
    closing: bool,
}

fn locate_fit() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    model::fit_exe(local.as_deref(), exe.as_deref().and_then(|p| p.parent()))
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shell: Shell, paths: Vec<PathBuf>) -> Self {
        let (sender, events) = mpsc::channel();
        let bus = Bus {
            ctx: cc.egui_ctx.clone(),
            sender,
        };
        let prefs = fs::read(shell.dir.join("behavior")).unwrap_or_default();
        let mut app = Self {
            shell,
            book: Book::default(),
            page: 0,
            host: None,
            host_error: None,
            bus: bus.clone(),
            events,
            jobs: vec![],
            transfer: None,
            saved_zip: None,
            destinations: Destinations::default(),
            remember_folders: prefs.get(2) == Some(&1),
            fit: None,
            textures: HashMap::new(),
            hovered: false,
            waiting_for_drag: false,
            floating: false,
            manager: None,
            auto_show: prefs.first() != Some(&0),
            auto_clear: prefs.get(1) == Some(&1),
            notice: None,
            action: None,
            prompt: None,
            downloads: VecDeque::new(),
            closing: false,
        };
        if app.remember_folders {
            match Destinations::load(&app.shell.dir) {
                Ok(destinations) => app.destinations = destinations,
                Err(e) => app.report(format!("Could not load destination suggestions: {e}"), true),
            }
        }
        match Host::install(pulse_ui::native::window(cc), app.settings(), move |msg| {
            bus.post(Event::Window(msg));
        }) {
            Ok(host) => app.host = Some(host),
            Err(error) => {
                let message = format!("Native drops unavailable: {error:#}");
                app.host_error = Some(message.clone());
                app.report(message, true);
            }
        }
        app.find_fit();
        if !paths.is_empty() {
            app.collect(app.book.current().id, Some(Payload::Files(paths)));
        }
        app
    }

    fn settings(&self) -> native::Settings {
        native::Settings {
            theme: self.shell.t,
            name: self.book.current().name.clone(),
            count: self.book.current().items.len(),
            floating: self.floating,
            enabled: self.auto_show && self.prompt.is_none(),
            intercept_paste: self.prompt.is_none(),
        }
    }

    fn save_behavior(&mut self) {
        if let Err(e) = pulse_ui::save(
            self.shell.dir.join("behavior").as_path(),
            [
                self.auto_show as u8,
                self.auto_clear as u8,
                self.remember_folders as u8,
            ],
        ) {
            self.shell.notice(format!("Could not save settings: {e}"));
        }
    }

    fn save_destinations(&mut self) {
        let result = if self.remember_folders {
            self.destinations.save(&self.shell.dir)
        } else {
            Destinations::default().save(&self.shell.dir)
        };
        if let Err(e) = result {
            self.shell
                .notice(format!("Could not update saved destinations: {e}"));
        }
    }

    fn used_folder(&mut self, folder: PathBuf) {
        self.destinations.record_success(folder);
        if self.remember_folders {
            self.save_destinations();
        }
    }

    fn report(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
            until: Instant::now() + Duration::from_secs(6),
        });
    }

    fn run(&mut self, job: Job, work: impl FnOnce() -> Result<Done> + Send + 'static) {
        let bus = self.bus.clone();
        let started = thread::Builder::new()
            .name("Shelf transfer".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Transfer failed unexpectedly")));
                bus.post(Event::Finished(job, result));
            });
        match started {
            Ok(_) => self.jobs.push(job),
            Err(e) => {
                if matches!(job, Job::Zip | Job::CopyTo) {
                    self.transfer = None;
                }
                self.report(format!("Cannot start transfer: {e}"), true);
            }
        }
    }

    fn find_fit(&mut self) {
        self.run(Job::FindFit, || Ok(Done::FitFound(locate_fit())));
    }

    fn choose_folder(&mut self, frame: &eframe::Frame) {
        let dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Choose where to copy · Review before copying");
        self.run(Job::ChooseFolder, move || {
            Ok(Done::FolderChosen(dialog.pick_folder()))
        });
    }

    fn copy_to(&mut self, paths: Vec<PathBuf>, folder: PathBuf) {
        let progress = Arc::new(Progress::default());
        self.transfer = Some(progress.clone());
        self.run(Job::CopyTo, move || {
            transfer::copy_to(&paths, &folder, &progress)?;
            Ok(Done::CopiedTo(folder, paths.len()))
        });
    }

    fn collect(&mut self, shelf: u64, payload: Option<Payload>) {
        let dir = self.shell.dir.join("Clips");
        self.page = 0;
        self.run(Job::Collect, move || {
            let data = if let Some(payload) = payload {
                payload
            } else {
                ole::paste()?
            };
            Ok(Done::Collected(shelf, capture::collect(&dir, data)?))
        });
    }

    fn refresh(&mut self) {
        if self.jobs.contains(&Job::Refresh) {
            return;
        }
        let paths = self
            .book
            .current()
            .items
            .iter()
            .map(|i| i.path.clone())
            .collect::<Vec<_>>();
        if paths.is_empty() {
            return;
        }
        self.run(Job::Refresh, move || {
            Ok(Done::Statuses(
                paths
                    .into_iter()
                    .map(|path| {
                        let status = Status::inspect(&path);
                        (path, status)
                    })
                    .collect(),
            ))
        });
    }

    fn prune_textures(&mut self) {
        self.textures.retain(|path, _| {
            self.book
                .shelves
                .iter()
                .any(|s| s.items.iter().any(|i| i.path == *path))
        });
    }

    fn finish(&mut self, job: Job, result: Result<Done>) {
        if let Some(i) = self.jobs.iter().position(|j| *j == job) {
            self.jobs.remove(i);
        }
        if matches!(job, Job::Zip | Job::CopyTo) {
            self.transfer = None;
        }
        match result {
            Ok(Done::Collected(id, Collection::Ask(url))) => self.downloads.push_back((id, url)),
            Ok(Done::Collected(id, Collection::Items(items))) => {
                let Some(shelf) = self.book.find(id) else {
                    self.report(
                        "That shelf was closed. Any new clips are in the Clips folder.",
                        true,
                    );
                    return;
                };
                let count = items.len();
                let missing = items
                    .iter()
                    .filter(|i| matches!(i.status, Status::Unavailable(_)))
                    .count();
                let added = shelf.add(items);
                let mut message = format!("Added {added} to {}", shelf.name);
                if added != count {
                    message.push_str(&format!("  ·  {} already here", count - added));
                }
                if missing != 0 {
                    message.push_str(&format!("  ·  {missing} unavailable"));
                }
                self.report(message, missing != 0);
            }
            Ok(Done::Statuses(mut results)) => {
                for item in &mut self.book.here().items {
                    if let Some(status) = results.remove(&item.path) {
                        item.status = status;
                    }
                }
            }
            Ok(Done::FitFound(exe)) => self.fit = exe,
            Ok(Done::Drag(batch)) => {
                if !std::mem::take(&mut self.waiting_for_drag) || self.prompt.is_some() {
                    self.report("Drag canceled. All items stayed on the shelf.", false);
                    return;
                }
                let Some(host) = &self.host else {
                    self.report("Native drag unavailable. Copy the files instead.", true);
                    return;
                };
                match host.drag(&batch.paths) {
                    Ok(copied) => {
                        self.book.after_drag(&batch, self.auto_clear, copied);
                        if copied {
                            self.prune_textures();
                            self.report(
                                format!("Drop accepted  ·  {} items", batch.paths.len()),
                                false,
                            );
                        } else {
                            self.report("No handoff. All items stayed on the shelf.", false);
                        }
                    }
                    Err(e) => self.report(format!("Drag failed: {e:#}"), true),
                }
            }
            Ok(Done::Saved(path)) => {
                self.report(format!("Saved {}", path.display()), false);
                if let Some(folder) = path.parent() {
                    self.used_folder(folder.to_path_buf());
                }
                self.saved_zip = Some(path);
            }
            Ok(Done::FolderChosen(picked)) => {
                if let Some(path) = picked
                    && let Some(Prompt::CopyTo { folder, .. }) = &mut self.prompt
                {
                    *folder = Some(path);
                }
            }
            Ok(Done::CopiedTo(folder, count)) => {
                self.report(format!("Copied {count} to {}", folder.display()), false);
                self.used_folder(folder);
            }
            Ok(Done::Message(text)) => self.report(text, false),
            Ok(Done::None) => {}
            Err(e) => {
                self.report(format!("{e:#}"), true);
                if matches!(
                    job,
                    Job::Zip | Job::CopyTo | Job::Fit | Job::Drag | Job::Copy | Job::Reveal
                ) {
                    self.refresh();
                }
                if job == Job::Fit {
                    self.find_fit();
                }
            }
        }
    }

    fn window(&mut self, ctx: &Context, event: Input) {
        match event {
            Input::Hover(on) => self.hovered = on,
            Input::Paste if self.prompt.is_none() => self.collect(self.book.current().id, None),
            Input::Paste => {}
            Input::Arguments(paths) => {
                self.page = 0;
                if !paths.is_empty() {
                    self.collect(self.book.current().id, Some(Payload::Files(paths)));
                }
            }
            Input::Dropped { data, popup } => {
                self.hovered = false;
                if let Some((x, y)) = popup {
                    let scale = ctx.pixels_per_point();
                    self.set_floating(ctx, true, Some(pos2(x as f32 / scale, y as f32 / scale)));
                }
                self.page = 0;
                match data {
                    Ok(payload) => self.collect(self.book.current().id, Some(payload)),
                    Err(e) => self.report(format!("Could not collect drop: {e:#}"), true),
                }
            }
        }
    }

    fn set_floating(&mut self, ctx: &Context, floating: bool, position: Option<Pos2>) {
        use ViewportCommand as V;
        if floating != self.floating {
            self.floating = floating;
            self.page = 0;
            if floating {
                self.manager = Some(ctx.input(|i| {
                    Geometry {
                        size: i
                            .viewport()
                            .inner_rect
                            .map(|r| r.size())
                            .unwrap_or(vec2(1100., 730.)),
                        position: i.viewport().outer_rect.map(|r| r.min),
                        maximized: i.viewport().maximized.unwrap_or(false),
                    }
                }));
                for cmd in [
                    V::Maximized(false),
                    V::MinInnerSize(vec2(366., 244.)),
                    V::Decorations(false),
                    V::InnerSize(native::FLOAT_SIZE),
                    V::WindowLevel(WindowLevel::AlwaysOnTop),
                ] {
                    ctx.send_viewport_cmd(cmd);
                }
            } else if let Some(manager) = self.manager.take() {
                for cmd in [
                    V::WindowLevel(WindowLevel::Normal),
                    V::Decorations(true),
                    V::MinInnerSize(vec2(820., 540.)),
                    V::InnerSize(manager.size),
                ] {
                    ctx.send_viewport_cmd(cmd);
                }
                if let Some(pos) = manager.position {
                    ctx.send_viewport_cmd(V::OuterPosition(pos));
                }
                if manager.maximized {
                    ctx.send_viewport_cmd(V::Maximized(true));
                }
            }
        }
        if let Some(pos) = position {
            ctx.send_viewport_cmd(V::OuterPosition(pos));
        }
        ctx.request_repaint();
    }

    fn dispatch(&mut self, ctx: &Context, frame: &eframe::Frame, action: Action) {
        let current = self.book.current();
        let shelf = current.id;
        match action {
            Action::ToggleFloat => self.set_floating(ctx, !self.floating, None),
            Action::Switch(index) => {
                self.book.active = index;
                self.notice = None;
                self.refresh();
            }
            Action::New | Action::Rename => {
                let rename = matches!(action, Action::Rename);
                self.prompt = Some(Prompt::Name {
                    rename,
                    value: if rename {
                        current.name.clone()
                    } else {
                        String::new()
                    },
                    error: String::new(),
                    first: true,
                });
            }
            Action::Note => {
                self.prompt = Some(Prompt::Note {
                    value: current.note.clone(),
                    first: true,
                });
            }
            Action::Delete => self.prompt = Some(Prompt::Delete),
            Action::Forget(row) => {
                let batch = current.batch(row);
                if !batch.paths.is_empty() {
                    self.prompt = Some(Prompt::Forget(batch));
                }
            }
            Action::Pick(folder) => {
                let dialog = rfd::FileDialog::new().set_parent(frame);
                let dir = self.shell.dir.join("Clips");
                self.run(Job::Collect, move || {
                    let paths = if folder {
                        dialog.pick_folders()
                    } else {
                        dialog.pick_files()
                    };
                    let Some(paths) = paths else {
                        return Ok(Done::None);
                    };
                    Ok(Done::Collected(
                        shelf,
                        capture::collect(&dir, Payload::Files(paths))?,
                    ))
                });
            }
            Action::Paste => self.collect(shelf, None),
            Action::Refresh => self.refresh(),
            Action::CheckFit => self.find_fit(),
            Action::Reveal(_) | Action::Clips | Action::RevealZip => {
                let target = match action {
                    Action::Reveal(i) => current.items[i].path.clone(),
                    Action::Clips => self.shell.dir.join("Clips"),
                    _ => match self.saved_zip.clone() {
                        Some(path) => path,
                        None => return,
                    },
                };
                self.run(Job::Reveal, move || {
                    if matches!(action, Action::Clips) {
                        fs::create_dir_all(&target)?;
                    }
                    pulse_ui::native::reveal(&target)?;
                    Ok(Done::None)
                });
            }
            Action::CopyText(index) => {
                let path = current.items[index].path.clone();
                self.run(Job::Copy, move || {
                    ensure!(
                        path.metadata()?.len() <= capture::MAX_BYTES as u64,
                        "Text is too large to copy"
                    );
                    ole::copy_text(&fs::read_to_string(path)?)?;
                    Ok(Done::Message("Text copied".into()))
                });
            }
            Action::Copy(row) => {
                let batch = current.batch(row);
                self.run(Job::Copy, move || {
                    batch.check(false)?;
                    ole::copy_files(&batch.paths)?;
                    Ok(Done::Message(format!(
                        "Copied {} items to the clipboard",
                        batch.paths.len()
                    )))
                });
            }
            Action::CopyTo(row) => {
                if self.transfer.is_some() || self.jobs.contains(&Job::ChooseFolder) {
                    self.report("Wait for the current transfer to finish.", false);
                    return;
                }
                let batch = current.batch(row);
                if !batch.paths.is_empty() {
                    self.prompt = Some(Prompt::CopyTo {
                        batch,
                        folder: None,
                    });
                }
            }
            Action::Fit(row) => {
                let batch = current.batch(row);
                self.run(Job::Fit, move || {
                    let mut command = model::fit_command(locate_fit().as_deref(), &batch)?;
                    command.spawn()?;
                    Ok(Done::Message("Launched Fit with the selected files".into()))
                });
            }
            Action::Drag(row) => {
                if self.jobs.contains(&Job::Drag) {
                    return;
                }
                let batch = current.batch(row);
                self.waiting_for_drag = true;
                self.run(Job::Drag, move || {
                    batch.check(false)?;
                    Ok(Done::Drag(batch))
                });
            }
            Action::Zip(row) => {
                if self.transfer.is_some() {
                    return;
                }
                let batch = current.batch(row);
                let progress = Arc::new(Progress::default());
                self.transfer = Some(progress.clone());
                let dialog = rfd::FileDialog::new()
                    .set_parent(frame)
                    .set_title("Save a new ZIP · Existing files cannot be replaced")
                    .add_filter("ZIP archive", &["zip"])
                    .set_file_name("Shelf.zip");
                self.run(Job::Zip, move || {
                    batch.check(false)?;
                    let Some(path) = dialog.save_file() else {
                        return Ok(Done::None);
                    };
                    archive::export(&batch.paths, &path, &progress)?;
                    Ok(Done::Saved(path))
                });
            }
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if self.prompt.is_some() || Popup::is_any_open(ctx) {
            return;
        }
        let key = |mods, key| ctx.input_mut(|i| i.consume_key(mods, key));
        let ctrl = Modifiers::CTRL;
        let ctrl_shift = ctrl | Modifiers::SHIFT;
        let plain = Modifiers::NONE;
        let has_items = !self.book.current().items.is_empty();
        if key(ctrl, Key::M) {
            self.action = Some(Action::ToggleFloat);
        } else if key(ctrl, Key::N) {
            self.action = Some(Action::New);
        } else if key(ctrl_shift, Key::O) {
            self.action = Some(Action::Pick(true));
        } else if key(ctrl, Key::O) {
            self.action = Some(Action::Pick(false));
        } else if self.host.is_none()
            && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))))
        {
            self.action = Some(Action::Paste);
        } else if self.page == 0 {
            if key(plain, Key::F2) {
                self.action = Some(Action::Rename);
            } else if key(ctrl, Key::I) {
                self.action = Some(Action::Note);
            } else if has_items && key(ctrl_shift, Key::F) {
                self.action = Some(Action::CopyTo(None));
            } else if key(plain, Key::F5) {
                self.action = Some(Action::Refresh);
            } else if key(ctrl, Key::Tab) {
                self.action = Some(Action::Switch(
                    (self.book.active + 1) % self.book.shelves.len(),
                ));
            } else if key(ctrl, Key::A) {
                self.book.here().select_all(true);
            } else if key(plain, Key::Escape) {
                self.book.here().select_all(false);
            } else if has_items && key(ctrl_shift, Key::S) {
                self.action = Some(Action::Zip(None));
            } else if has_items && key(plain, Key::Delete) && self.book.current().selected() != 0 {
                self.action = Some(Action::Forget(None));
            } else if has_items && ctx.input(|i| i.events.contains(&egui::Event::Copy)) {
                self.action = Some(Action::Copy(None));
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        // A slow path check must not turn a later, unrelated click into a drag.
        if self.waiting_for_drag
            && ctx.input(|i| {
                !i.pointer.primary_down()
                    || i.pointer.primary_released()
                    || i.key_pressed(Key::Escape)
            })
        {
            self.waiting_for_drag = false;
        }
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Window(msg) => self.window(ctx, msg),
                Event::Finished(job, result) => self.finish(job, result),
            }
        }
        if self.host.is_none() {
            let files = pulse_ui::dropped(ctx);
            if !files.is_empty() {
                self.collect(self.book.current().id, Some(Payload::Files(files)));
            }
        }
        if self.prompt.is_none()
            && let Some((id, url)) = self.downloads.pop_front()
        {
            self.prompt = Some(Prompt::Download(id, url));
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            if !self.jobs.is_empty() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.shell
                    .notice("Wait for transfers to finish or cancel the transfer before closing.");
            } else if self.book.has_content() || self.prompt.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                if self.prompt.is_none() {
                    self.prompt = Some(Prompt::Quit);
                }
            }
        }
        if !self.jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        self.shortcuts(ctx);
        if self.floating {
            self.compact(ctx);
        } else {
            self.manager(ctx);
        }
        if let Some(action) = self.action.take()
            && self.prompt.is_none()
        {
            self.dispatch(ctx, frame, action);
        }
        self.dialog(ctx, frame);
        if let Some(host) = &self.host {
            host.update(self.settings());
        }
        self.shell.finish(ctx);
    }
}
