use super::*;
use crate::model::{Clip, Item};
use pulse_ui::{self as ui, Palette, bold, small, symbol};

const ADD: &str = "\u{e710}";
const PASTE: &str = "\u{e77f}";
const FOLDER: &str = "\u{e8b7}";
const DOCUMENT: &str = "\u{e8a5}";
const PICTURE: &str = "\u{eb9f}";
const FLOAT: &str = "\u{e8a7}";

fn items(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

fn label_line(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
    ui::text(ui, rect, text, font, color, Align::Min);
}

fn thumbnail(
    ctx: &Context,
    textures: &mut HashMap<PathBuf, TextureHandle>,
    item: &Item,
) -> Option<(TextureId, Vec2)> {
    let Clip::Image { thumb, .. } = &item.clip else {
        return None;
    };
    let texture = textures.entry(item.path.clone()).or_insert_with(|| {
        ctx.load_texture("Shelf thumbnail", thumb.clone(), TextureOptions::LINEAR)
    });
    Some((texture.id(), texture.size_vec2()))
}

fn icon(item: &Item, t: Palette) -> (&'static str, Color32) {
    match &item.status {
        Status::Folder => return (FOLDER, t.series[3]),
        Status::Unavailable(_) => return ("\u{e7ba}", t.danger),
        Status::File(_) => {}
    }
    match &item.clip {
        Clip::Text(_) => return ("\u{e8bd}", t.series[1]),
        Clip::Image { .. } => return (PICTURE, t.series[4]),
        _ => {}
    }
    let ext = item
        .path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "bmp" | "webp" | "gif" | "heic" => (PICTURE, t.series[4]),
        "mp4" | "mov" | "avi" | "mkv" => ("\u{e714}", t.series[1]),
        "wav" | "mp3" | "flac" => ("\u{e8d6}", t.series[5]),
        "zip" | "rar" | "7z" | "tar" | "gz" => (FOLDER, t.series[3]),
        "pdf" => (DOCUMENT, t.series[4]),
        _ => (DOCUMENT, t.series[2]),
    }
}

fn paint_thumb(p: &Painter, (id, size): (TextureId, Vec2), rect: Rect) {
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    p.image(
        id,
        Rect::from_center_size(rect.center(), size * scale),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

fn stack(
    p: &Painter,
    t: Palette,
    at: Pos2,
    size: f32,
    count: usize,
    thumb: Option<(TextureId, Vec2)>,
) {
    let side = Vec2::splat(size);
    let face = Rect::from_center_size(at + vec2(0., 4.), side);
    let radius = (size * 0.23) as u8;
    for (shift, color) in [(-0.22, t.series[1]), (0.22, t.series[2])] {
        let plate = Rect::from_center_size(at + vec2(shift * size, -4.), side * 0.94);
        p.rect_filled(plate, radius, t.panel.lerp_to_gamma(color, 0.48));
        p.rect_stroke(plate, radius, Stroke::new(1_f32, color), StrokeKind::Inside);
    }
    p.rect_filled(face, radius, t.accent);
    if let Some(id) = thumb {
        paint_thumb(p, id, face.shrink(6.));
    } else if count == 0 {
        p.text(
            face.center(),
            Align2::CENTER_CENTER,
            ADD,
            symbol(size * 0.5),
            t.contrast,
        );
    } else {
        let text = if count > 999 {
            "999+".into()
        } else {
            count.to_string()
        };
        p.text(
            face.center(),
            Align2::CENTER_CENTER,
            text,
            bold(size * if count > 99 { 0.34 } else { 0.48 }),
            t.contrast,
        );
    }
}

fn menu_action(ui: &mut Ui, action: &mut Option<Action>, label: &str, choice: Action) {
    if ui.button(label).clicked() {
        *action = Some(choice);
        ui.close();
    }
}

fn transfer_menu(ui: &mut Ui, action: &mut Option<Action>, row: Option<usize>, fit: bool) {
    menu_action(ui, action, "Copy files", Action::Copy(row));
    menu_action(ui, action, "Copy to folder…", Action::CopyTo(row));
    menu_action(ui, action, "Export ZIP…", Action::Zip(row));
    if fit {
        menu_action(ui, action, "Open with Fit", Action::Fit(row));
    }
    ui.separator();
    menu_action(ui, action, "Remove from shelf…", Action::Forget(row));
}

impl App {
    pub(super) fn manager(&mut self, ctx: &Context) {
        self.shell.nav(
            ctx,
            &mut self.page,
            &[("\u{e8b7}", "Shelves"), ("\u{e713}", "Settings")],
            "Ctrl+M   Float shelf",
        );
        let t = self.shell.t;
        TopBottomPanel::bottom("status")
            .frame(
                Frame::NONE
                    .fill(t.panel)
                    .inner_margin(Margin::symmetric(20, 8)),
            )
            .show(ctx, |ui| self.feedback(ui, t));
        ui::body(t).show(ctx, |ui| {
            if self.page == 1 {
                self.settings_page(ui, t);
                return;
            }
            ui::header(ui, "Shelves", |ui| {
                if ui::primary(ui, t, "Float shelf")
                    .on_hover_text("Compact & always on top   Ctrl+M")
                    .clicked()
                {
                    self.action = Some(Action::ToggleFloat);
                }
                if ui
                    .button("Paste")
                    .on_hover_text("Files, an image or text   Ctrl+V")
                    .clicked()
                {
                    self.action = Some(Action::Paste);
                }
                if ui.button("Add files").on_hover_text("Ctrl+O").clicked() {
                    self.action = Some(Action::Pick(false));
                }
                if ui::glyph_button(ui, FOLDER, "Add folders   Ctrl+Shift+O").clicked() {
                    self.action = Some(Action::Pick(true));
                }
            });
            ui.horizontal(|ui| {
                if ui::glyph_button(ui, ADD, "New shelf   Ctrl+N").clicked() {
                    self.action = Some(Action::New);
                }
                ui.menu_button("Edit", |ui| {
                    menu_action(ui, &mut self.action, "Rename shelf…    F2", Action::Rename);
                    if self.book.shelves.len() > 1 {
                        menu_action(ui, &mut self.action, "Delete shelf…", Action::Delete);
                    }
                });
                ui.separator();
                ScrollArea::horizontal()
                    .id_salt("shelf-tabs")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (index, shelf) in self.book.shelves.iter().enumerate() {
                                let selected = index == self.book.active;
                                let label = format!("{}   ·   {}", shelf.name, shelf.items.len());
                                let button = Button::new(
                                    RichText::new(label)
                                        .font(bold(ui::BODY))
                                        .color(if selected { t.accent } else { t.ink }),
                                )
                                .fill(if selected { t.hover } else { t.panel })
                                .stroke(Stroke::new(
                                    1_f32,
                                    if selected { t.accent } else { t.line },
                                ));
                                let response = ui.add(button);
                                if selected
                                    && ui.ctx().data_mut(|data| {
                                        let last = data.get_temp::<u64>(Id::new("last-tab"));
                                        data.insert_temp(Id::new("last-tab"), shelf.id);
                                        last != Some(shelf.id)
                                    })
                                {
                                    response.scroll_to_me(Some(Align::Center));
                                }
                                if response.clicked() {
                                    self.action = Some(Action::Switch(index));
                                }
                                if selected {
                                    response.context_menu(|ui| {
                                        menu_action(
                                            ui,
                                            &mut self.action,
                                            "Rename…",
                                            Action::Rename,
                                        );
                                        if self.book.shelves.len() > 1 {
                                            menu_action(
                                                ui,
                                                &mut self.action,
                                                "Delete shelf…",
                                                Action::Delete,
                                            );
                                        }
                                    });
                                }
                            }
                        });
                    });
            });
            ui.add_space(2.);
            self.shelf_tools(ui, t);
            self.hero(ui, t);
            if self.book.current().items.is_empty() {
                self.empty_actions(ui, t);
            } else {
                self.toolbar(ui, t);
                self.list(ui, t);
            }
        });
    }

    fn shelf_tools(&mut self, ui: &mut Ui, t: Palette) {
        let shelf = self.book.current();
        let note = &shelf.note;
        ui.horizontal(|ui| {
            if ui
                .button(if note.is_empty() {
                    "Add note…"
                } else {
                    "Edit note…"
                })
                .on_hover_text("Temporary instructions for this shelf   Ctrl+I")
                .clicked()
            {
                self.action = Some(Action::Note);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !shelf.items.is_empty() && self.transfer.is_none(),
                        Button::new("Copy to folder…"),
                    )
                    .on_hover_text("Choose a recent folder or browse   Ctrl+Shift+F")
                    .clicked()
                {
                    self.action = Some(Action::CopyTo(None));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let label = if note.is_empty() {
                        small(t, "Instructions for this shelf only")
                    } else {
                        RichText::new(note.lines().next().unwrap_or_default()).color(t.ink)
                    };
                    let response = ui.add(Label::new(label).truncate().sense(Sense::click()));
                    if response.clicked() {
                        self.action = Some(Action::Note);
                    }
                    if !note.is_empty() {
                        response.on_hover_text(note);
                    }
                });
            });
        });
    }

    pub(super) fn compact(&mut self, ctx: &Context) {
        let t = self.shell.t;
        CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(t.base)
                    .stroke(Stroke::new(
                        1_f32,
                        if self.hovered { t.accent } else { t.line },
                    ))
                    .inner_margin(Margin::same(12)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(6., 8.);
                ui.spacing_mut().button_padding = vec2(9., 6.);
                ui.horizontal(|ui| {
                    let (r, handle) = ui.allocate_exact_size(vec2(34., 36.), Sense::drag());
                    let handle = handle
                        .on_hover_cursor(CursorIcon::Move)
                        .on_hover_text("Move floating shelf");
                    for y in [-5., 0., 5.] {
                        for x in [-3., 3.] {
                            ui.painter().circle_filled(
                                r.center() + vec2(x, y),
                                1.55,
                                if handle.hovered() { t.accent } else { t.sub },
                            );
                        }
                    }
                    if handle.drag_started_by(PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                    ComboBox::from_id_salt("floating-shelf")
                        .width((ui.available_width() - 126.).max(96.))
                        .truncate()
                        .selected_text(
                            RichText::new(&self.book.current().name).font(bold(ui::BODY)),
                        )
                        .show_ui(ui, |ui| {
                            for (i, shelf) in self.book.shelves.iter().enumerate() {
                                if ui
                                    .selectable_label(
                                        self.book.active == i,
                                        format!("{}   ·   {}", shelf.name, shelf.items.len()),
                                    )
                                    .clicked()
                                {
                                    self.action = Some(Action::Switch(i));
                                }
                            }
                            ui.separator();
                            menu_action(ui, &mut self.action, "New shelf…", Action::New);
                            menu_action(ui, &mut self.action, "Rename…", Action::Rename);
                        });
                    if ui::glyph_button(ui, ADD, "New shelf").clicked() {
                        self.action = Some(Action::New);
                    }
                    if ui::glyph_button(ui, FLOAT, "Manage shelves   Ctrl+M").clicked() {
                        self.action = Some(Action::ToggleFloat);
                    }
                    if ui::glyph_button(ui, "\u{e921}", "Minimize").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    }
                });
                self.hero(ui, t);
                ui.horizontal(|ui| {
                    let empty = self.book.current().items.is_empty();
                    if ui
                        .button("Files")
                        .on_hover_text("Add files   Ctrl+O")
                        .clicked()
                    {
                        self.action = Some(Action::Pick(false));
                    }
                    if ui.button("Paste").on_hover_text("Ctrl+V").clicked() {
                        self.action = Some(Action::Paste);
                    }
                    if ui.add_enabled(!empty, Button::new("Copy")).clicked() {
                        self.action = Some(Action::Copy(None));
                    }
                    if ui
                        .add_enabled(!empty && self.transfer.is_none(), Button::new("ZIP"))
                        .clicked()
                    {
                        self.action = Some(Action::Zip(None));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.menu_button("•••", |ui| {
                            menu_action(ui, &mut self.action, "Shelf note…", Action::Note);
                            menu_action(ui, &mut self.action, "Add folders…", Action::Pick(true));
                            if !empty {
                                menu_action(
                                    ui,
                                    &mut self.action,
                                    "Copy to folder…",
                                    Action::CopyTo(None),
                                );
                            }
                            if self.fit.is_some() && !empty {
                                menu_action(
                                    ui,
                                    &mut self.action,
                                    "Open with Fit",
                                    Action::Fit(None),
                                );
                            }
                            if !empty {
                                menu_action(
                                    ui,
                                    &mut self.action,
                                    "Remove items…",
                                    Action::Forget(None),
                                );
                            }
                            menu_action(
                                ui,
                                &mut self.action,
                                "Manage shelves",
                                Action::ToggleFloat,
                            );
                        });
                    });
                });
                self.feedback(ui, t);
            });
    }

    fn hero(&mut self, ui: &mut Ui, t: Palette) {
        let shelf = self.book.current();
        let total = shelf.items.len();
        let selected = shelf.selected();
        let count = if selected == 0 { total } else { selected };
        let compact = self.floating;
        let empty = total == 0;
        let tall = empty && !compact;
        let height = if compact {
            (ui.available_height() - 76.).clamp(86., 130.)
        } else if tall {
            (ui.available_height() - 114.).max(180.)
        } else {
            110.
        };
        let (rect, r) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        let hover = self.hovered || r.hovered() || r.has_focus();
        let amount = ui
            .ctx()
            .animate_bool_with_time(r.id.with("lit"), hover, 0.12);
        let p = ui.painter_at(rect);
        p.rect_filled(
            rect,
            ui::CARD,
            t.hover.lerp_to_gamma(t.accent, 0.07 * amount),
        );
        p.rect_stroke(
            rect,
            ui::CARD,
            Stroke::new(1. + amount, t.accent.gamma_multiply(0.52 + 0.48 * amount)),
            StrokeKind::Inside,
        );
        let chosen = shelf
            .items
            .iter()
            .rev()
            .find(|item| selected == 0 || item.selected);
        let thumb = chosen.and_then(|item| thumbnail(ui.ctx(), &mut self.textures, item));
        let title = if self.hovered {
            "Release to collect".into()
        } else if tall {
            "Drop files, images or text".into()
        } else if empty {
            "Drop here".into()
        } else if selected > 0 {
            format!("Drag {selected} selected")
        } else {
            format!("Drag {}", items(count))
        };
        if tall {
            let center = rect.center();
            stack(&p, t, center - vec2(0., 42. + 4. * amount), 56., 0, None);
            p.text(
                center + vec2(0., 23.),
                Align2::CENTER_CENTER,
                &title,
                bold(24.),
                t.ink,
            );
            p.text(
                center + vec2(0., 55.),
                Align2::CENTER_CENTER,
                "Click to browse, paste with Ctrl+V, or drop from another window.",
                FontId::proportional(ui::BODY),
                t.sub,
            );
        } else {
            let center = rect.center();
            let size = if compact { 44. } else { 56. };
            stack(
                &p,
                t,
                pos2(rect.left() + size + 8., center.y - 3. * amount),
                size,
                count,
                thumb,
            );
            let left = rect.left() + size * 2. + 10.;
            let detail = if self.hovered {
                format!("Add to {}", shelf.name)
            } else if compact && !shelf.note.is_empty() {
                format!("Note: {}", shelf.note.lines().next().unwrap_or_default())
            } else if empty {
                "Files, images or text".to_string()
            } else if compact {
                let name = chosen
                    .and_then(|i| i.path.file_name())
                    .unwrap_or_default()
                    .to_string_lossy();
                if selected > 0 {
                    format!("Of {total}  ·  {name}")
                } else {
                    name.into_owned()
                }
            } else {
                "Drag this stack into a folder, an email or another app.".to_owned()
            };
            let line = |top: f32, bottom: f32| {
                Rect::from_min_max(
                    pos2(left, center.y + top),
                    pos2(rect.right() - 24., center.y + bottom),
                )
            };
            label_line(
                ui,
                line(-30., 2.),
                &title,
                bold(if compact { 19. } else { 22. }),
                t.ink,
            );
            label_line(
                ui,
                line(4., 28.),
                &detail,
                FontId::proportional(if compact { 13. } else { 15. }),
                t.sub,
            );
            if !compact {
                let mut bytes = 0;
                let mut folders = 0;
                let mut missing = 0;
                for item in shelf.items.iter().filter(|i| selected == 0 || i.selected) {
                    match item.status {
                        Status::File(len) => bytes += len,
                        Status::Folder => folders += 1,
                        Status::Unavailable(_) => missing += 1,
                    }
                }
                let (summary, tint) = if missing > 0 {
                    (format!("{missing} unavailable"), t.danger)
                } else if folders > 0 {
                    (format!("{folders} folders"), t.accent)
                } else {
                    (ui::bytes(bytes), t.accent)
                };
                p.text(
                    pos2(rect.right() - 23., center.y - 14.),
                    Align2::RIGHT_CENTER,
                    summary,
                    bold(ui::BODY),
                    tint,
                );
            }
        }
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &title));
        if r.clicked() && empty {
            self.action = Some(Action::Pick(false));
        }
        if r.drag_started_by(PointerButton::Primary) && !empty {
            self.action = Some(Action::Drag(None));
        }
        if !empty {
            r.context_menu(|ui| transfer_menu(ui, &mut self.action, None, self.fit.is_some()));
        }
        r.on_hover_cursor(if empty {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Grab
        });
    }

    fn empty_actions(&mut self, ui: &mut Ui, t: Palette) {
        ui.columns(2, |columns| {
            for (ui, (symbol_code, title, detail, action)) in columns.iter_mut().zip([
                (
                    PASTE,
                    "Paste from clipboard",
                    "Files, screenshots or text",
                    Action::Paste,
                ),
                (
                    ADD,
                    "Start another shelf",
                    "Keep separate sets ready",
                    Action::New,
                ),
            ]) {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 90.), Sense::click());
                let p = ui.painter();
                p.rect_filled(
                    rect,
                    ui::CARD,
                    if response.hovered() {
                        t.surface
                    } else {
                        t.panel
                    },
                );
                p.rect_stroke(
                    rect,
                    ui::CARD,
                    Stroke::new(1_f32, t.line),
                    StrokeKind::Inside,
                );
                p.text(
                    rect.left_center() + vec2(34., 0.),
                    Align2::CENTER_CENTER,
                    symbol_code,
                    symbol(23.),
                    t.accent,
                );
                let line =
                    |y| Rect::from_min_size(rect.min + vec2(62., y), vec2(rect.width() - 75., 22.));
                label_line(ui, line(20.), title, bold(ui::BODY), t.ink);
                label_line(
                    ui,
                    line(47.),
                    detail,
                    FontId::proportional(ui::CAPTION),
                    t.sub,
                );
                response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
                if response.clicked() {
                    self.action = Some(action);
                }
                response.on_hover_cursor(CursorIcon::PointingHand);
            }
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, t: Palette) {
        ui.horizontal(|ui| {
            let total = self.book.current().items.len();
            let selected = self.book.current().selected();
            ui.label(ui::section(items(total)));
            if ui
                .button(if selected > 0 {
                    "Deselect"
                } else {
                    "Select all"
                })
                .clicked()
            {
                self.book.here().select_all(selected == 0);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui::glyph_button(
                    ui,
                    "\u{e74d}",
                    if selected > 0 {
                        "Remove selected"
                    } else {
                        "Clear shelf"
                    },
                )
                .clicked()
                {
                    self.action = Some(Action::Forget(None));
                }
                if ui::glyph_button(ui, "\u{e72c}", "Refresh file status   F5").clicked() {
                    self.action = Some(Action::Refresh);
                }
                if ui
                    .add_enabled(self.transfer.is_none(), Button::new("Export ZIP"))
                    .on_hover_text("Ctrl+Shift+S")
                    .clicked()
                {
                    self.action = Some(Action::Zip(None));
                }
                if self.fit.is_some()
                    && ui
                        .button("Fit")
                        .on_hover_text("Open files in Rusty Fit")
                        .clicked()
                {
                    self.action = Some(Action::Fit(None));
                }
                if ui
                    .button("Copy")
                    .on_hover_text("Copy files   Ctrl+C")
                    .clicked()
                {
                    self.action = Some(Action::Copy(None));
                }
                if selected > 0 && ui.available_width() >= 110. {
                    ui.label(small(t, format!("{selected} selected")));
                }
            });
        });
    }

    fn list(&mut self, ui: &mut Ui, t: Palette) {
        ui.spacing_mut().item_spacing.y = 5.;
        let shelf = self.book.here();
        ScrollArea::vertical()
            .id_salt(("items", shelf.id))
            .auto_shrink([false, false])
            .show_rows(ui, 60., shelf.items.len(), |ui, range| {
                for index in range {
                    let item = &shelf.items[index];
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 60.),
                        Sense::click_and_drag(),
                    );
                    let p = ui.painter();
                    let selected = item.selected;
                    let hot = response.hovered()
                        || response.has_focus()
                        || response.context_menu_opened();
                    p.rect_filled(
                        rect,
                        10,
                        if selected {
                            t.hover
                        } else if hot {
                            t.surface
                        } else {
                            t.panel
                        },
                    );
                    if selected || response.has_focus() {
                        p.rect_stroke(rect, 10, Stroke::new(1_f32, t.accent), StrokeKind::Inside);
                    }
                    let tile = Rect::from_center_size(
                        rect.left_center() + vec2(31., 0.),
                        Vec2::splat(38.),
                    );
                    let (glyph, tint) = icon(item, t);
                    p.rect_filled(tile, 9, t.panel.lerp_to_gamma(tint, 0.13));
                    if let Some(id) = thumbnail(ui.ctx(), &mut self.textures, item) {
                        paint_thumb(p, id, tile.shrink(2.));
                    } else {
                        p.text(
                            tile.center(),
                            Align2::CENTER_CENTER,
                            glyph,
                            symbol(19.),
                            tint,
                        );
                    }
                    let name = item
                        .path
                        .file_name()
                        .unwrap_or(item.path.as_os_str())
                        .to_string_lossy();
                    let (detail, size, color) = match &item.status {
                        Status::File(len) => {
                            let detail = match &item.clip {
                                Clip::Original => item
                                    .path
                                    .parent()
                                    .unwrap_or(&item.path)
                                    .display()
                                    .to_string(),
                                Clip::Text(text) => text.clone(),
                                Clip::Image { dimensions, .. } => {
                                    format!("Image clip  ·  {dimensions}")
                                }
                            };
                            (detail, ui::bytes(*len), t.sub)
                        }
                        Status::Folder => (item.path.display().to_string(), "Folder".into(), t.sub),
                        Status::Unavailable(reason) => {
                            (reason.clone(), "Unavailable".into(), t.danger)
                        }
                    };
                    let line = |y| {
                        Rect::from_min_size(rect.min + vec2(63., y), vec2(rect.width() - 204., 21.))
                    };
                    label_line(
                        ui,
                        line(8.),
                        &name,
                        bold(ui::BODY),
                        if selected { t.accent } else { t.ink },
                    );
                    label_line(
                        ui,
                        line(31.),
                        &detail,
                        FontId::proportional(ui::CAPTION),
                        color,
                    );
                    p.text(
                        rect.right_center() - vec2(48., 0.),
                        Align2::RIGHT_CENTER,
                        size,
                        bold(ui::CAPTION),
                        color,
                    );
                    p.text(
                        rect.right_center() - vec2(23., 0.),
                        Align2::CENTER_CENTER,
                        if selected { "\u{e73a}" } else { "\u{e739}" },
                        symbol(17.),
                        if selected { t.accent } else { t.sub },
                    );
                    response.widget_info(|| {
                        WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &*name)
                    });
                    response.context_menu(|ui| {
                        menu_action(
                            ui,
                            &mut self.action,
                            "Show in Explorer",
                            Action::Reveal(index),
                        );
                        if matches!(item.clip, Clip::Text(_)) {
                            menu_action(ui, &mut self.action, "Copy text", Action::CopyText(index));
                        }
                        ui.separator();
                        transfer_menu(ui, &mut self.action, Some(index), self.fit.is_some());
                    });
                    let response =
                        response
                            .on_hover_cursor(CursorIcon::Grab)
                            .on_hover_text(format!(
                                "{}\nDrag to send  ·  Double-click to reveal",
                                item.path.display()
                            ));
                    if response.drag_started_by(PointerButton::Primary) {
                        self.action = Some(Action::Drag(Some(index)));
                    }
                    if response.double_clicked() {
                        self.action = Some(Action::Reveal(index));
                    } else if response.clicked() {
                        let mods = ui.input(|i| i.modifiers);
                        let check = response
                            .interact_pointer_pos()
                            .is_some_and(|p| p.x >= rect.right() - 42.);
                        shelf.select(index, mods.ctrl || check, mods.shift);
                    }
                }
            });
    }

    fn feedback(&mut self, ui: &mut Ui, t: Palette) {
        ui.spacing_mut().interact_size.y = 22.;
        ui.spacing_mut().button_padding = vec2(6., 2.);
        ui.horizontal(|ui| {
            if let Some(progress) = &self.transfer {
                ui.spinner();
                if ui
                    .small_button("Cancel")
                    .on_hover_text("Folder copies stop between files")
                    .clicked()
                {
                    progress.cancel.store(true, Relaxed);
                }
                let operation = if self.jobs.contains(&Job::Zip) {
                    "ZIP"
                } else {
                    "Folder copy"
                };
                ui.add(
                    Label::new(small(
                        t,
                        format!(
                            "{operation}  ·  {} entries  ·  {}",
                            progress.entries.load(Relaxed),
                            ui::bytes(progress.bytes.load(Relaxed))
                        ),
                    ))
                    .truncate(),
                );
            } else if let Some(job) = self.jobs.last() {
                ui.spinner();
                ui.label(small(
                    t,
                    match job {
                        Job::Collect => "Collecting…",
                        Job::ChooseFolder => "Choosing folder…",
                        Job::CopyTo => "Copying to folder…",
                        Job::Copy => "Copying…",
                        Job::Refresh => "Checking files…",
                        Job::Fit => "Opening Fit…",
                        Job::FindFit => "Checking for Fit…",
                        Job::Reveal => "Opening Explorer…",
                        Job::Drag => "Checking files for drag…",
                        Job::Zip => "Writing ZIP…",
                    },
                ));
            } else {
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|n| !n.error && n.until <= Instant::now())
                {
                    self.notice = None;
                }
                if let Some(notice) = &self.notice {
                    if !notice.error {
                        ui.ctx().request_repaint_after(
                            notice.until.saturating_duration_since(Instant::now()),
                        );
                    }
                    let dismiss = ui.small_button("×").on_hover_text("Dismiss").clicked();
                    if self.saved_zip.is_some()
                        && !notice.error
                        && ui.small_button("Show ZIP").clicked()
                    {
                        self.action = Some(Action::RevealZip);
                    }
                    let text = RichText::new(&notice.text)
                        .size(ui::CAPTION)
                        .color(if notice.error { t.danger } else { t.accent });
                    ui.add(Label::new(text).truncate())
                        .on_hover_text(&notice.text);
                    if dismiss {
                        self.notice = None;
                    }
                } else {
                    let text = if self.host.is_none() {
                        "Native drops unavailable  ·  Use Add files or Paste"
                    } else if self.floating {
                        "Always on top   ·   Ctrl+M to manage"
                    } else if self.auto_show {
                        "Ready for external drags   ·   Originals stay in place"
                    } else {
                        "Drop here or use Ctrl+V   ·   Originals stay in place"
                    };
                    ui.colored_label(if self.auto_show { t.accent } else { t.sub }, "●");
                    ui.add(Label::new(small(t, text)).truncate());
                    if self.saved_zip.is_some()
                        && !self.floating
                        && ui.small_button("Show ZIP").clicked()
                    {
                        self.action = Some(Action::RevealZip);
                    }
                }
            }
        });
    }

    fn settings_page(&mut self, ui: &mut Ui, t: Palette) {
        ui::header(ui, "Settings", |ui| {
            if ui.button("Float shelf").clicked() {
                self.action = Some(Action::ToggleFloat);
            }
        });
        let before = (self.auto_show, self.auto_clear, self.remember_folders);
        ScrollArea::vertical().show(ui, |ui| {
            if let Some(message) = &self.host_error { ui.colored_label(t.danger, message); }
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Drag and drop"));
                ui.checkbox(&mut self.auto_show, "Show a drop target during external drags");
                ui.label(small(t, "A small target appears near your pointer. Dropping on it opens the floating shelf."));
                ui.separator();
                ui.checkbox(&mut self.auto_clear, "Remove sent items after an accepted drag");
                ui.label(small(t, "Only when the destination reports a copy. Canceling, copying, exporting a ZIP or launching Fit never clears items."));
            });
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Temporary shelves"));
                ui.label("Closing Shelf forgets the lists, names and notes. Notes are not sent with files.");
                ui.label(small(t, "Text and image clips are saved locally as TXT and PNG files. They remain available to receiving apps after you close Shelf. Remove old clips manually in Explorer."));
                ui.horizontal(|ui| {
                    if ui.button("Open clips folder").clicked() { self.action = Some(Action::Clips); }
                    ui.add(Label::new(small(t, self.shell.dir.join("Clips").display().to_string())).truncate());
                });
            });
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Destination suggestions"));
                ui.label(small(t, "Copy to folder offers the last eight folders used for successful copies and ZIP exports, with usage counts."));
                ui.checkbox(&mut self.remember_folders, "Keep folder suggestions between sessions on this PC");
                let count = self.destinations.recent().len();
                if ui.add_enabled(count > 0, Button::new(format!("Clear suggestions ({count})…"))).clicked() {
                    self.prompt = Some(Prompt::ForgetDestinations);
                }
            });
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Rusty Fit"));
                ui.horizontal(|ui| {
                    if ui.button("Check again").clicked() { self.action = Some(Action::CheckFit); }
                    let label = self.fit.as_ref().map_or_else(|| "Not found. Install Fit or put Fit.exe beside Shelf.exe.".to_owned(),
                        |p| p.display().to_string());
                    ui.add(Label::new(small(t, label)).truncate());
                });
            });
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Shortcuts"));
                for (name, keys) in [
                    ("Float / manage", "Ctrl+M"), ("New / rename / next", "Ctrl+N   ·   F2   ·   Ctrl+Tab"),
                    ("Add files / folders", "Ctrl+O   ·   Ctrl+Shift+O"), ("Paste / copy files", "Ctrl+V   ·   Ctrl+C"),
                    ("Shelf note / copy to folder", "Ctrl+I   ·   Ctrl+Shift+F"),
                    ("Select / deselect all", "Ctrl+A   ·   Esc"), ("Remove selection", "Delete"),
                    ("Export ZIP / refresh", "Ctrl+Shift+S   ·   F5"),
                ] { ui::property(ui, t, name, keys); }
            });
        });
        if before != (self.auto_show, self.auto_clear, self.remember_folders) {
            self.save_behavior();
            if before.2 != self.remember_folders {
                self.save_destinations();
            }
        }
    }

    fn note_dialog(&mut self, ui: &mut Ui, value: &mut String, first: &mut bool) -> bool {
        let t = self.shell.t;
        ui.label(ui::section("Shelf note"));
        ui.label(small(t, "This session only · Not sent with files"));
        let height = (ui.ctx().content_rect().height() - 175.).clamp(58., 225.);
        ScrollArea::vertical().max_height(height).show(ui, |ui| {
            let edit = ui.add(
                TextEdit::multiline(value)
                    .id_salt(("note", self.book.current().id))
                    .desired_width(f32::INFINITY)
                    .desired_rows(5)
                    .hint_text("Add instructions or a reminder…")
                    .char_limit(2_000),
            );
            if *first {
                edit.request_focus();
                *first = false;
            }
        });
        ui.horizontal(|ui| {
            if ui::primary(ui, t, "Save note").clicked() {
                self.book.here().note = value.trim().to_owned();
                return true;
            }
            let cancel = ui.button("Cancel").clicked();
            ui.label(small(t, format!("{} / 2,000", value.chars().count())));
            cancel
        })
        .inner
    }

    fn folder_dialog(
        &mut self,
        ui: &mut Ui,
        frame: &eframe::Frame,
        batch: &mut Batch,
        folder: &mut Option<PathBuf>,
    ) -> bool {
        let t = self.shell.t;
        ui.set_width((ui.ctx().content_rect().width() - 70.).clamp(280., 540.));
        ui.label(ui::section(format!(
            "Copy {} to folder",
            items(batch.paths.len())
        )));
        if self.jobs.contains(&Job::ChooseFolder) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Waiting for folder selection…");
            });
            return false;
        }
        ui.horizontal(|ui| {
            if ui.button("Browse…").clicked() {
                self.choose_folder(frame);
            }
            if let Some(path) = folder.as_ref() {
                let text = path.display().to_string();
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                ui.add(Label::new(RichText::new(name).color(t.accent)).truncate())
                    .on_hover_text(text);
            } else {
                ui.label(small(t, "Choose a destination"));
            }
        });
        let height = (ui.ctx().content_rect().height() - 175.).clamp(48., 360.);
        ScrollArea::vertical().max_height(height).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(path) = folder.as_ref() {
                ui.add(Label::new(path.display().to_string()).wrap());
            }
            ui.label(small(
                t,
                "Names in use get a number. Originals and shelf items stay in place.",
            ));
            let recent = self.destinations.recent();
            if recent.is_empty() {
                ui.label(small(
                    t,
                    "Folders appear here after a successful copy or ZIP export.",
                ));
            } else {
                ui.label(small(t, "Recent folders · Successful copies and ZIPs"));
                for (path, count) in recent {
                    let text = format!("{count}×   ·   {}", path.display());
                    if ui
                        .add(
                            Button::new(&text)
                                .selected(folder.as_ref() == Some(path))
                                .min_size(vec2(ui.available_width(), 30.))
                                .truncate(),
                        )
                        .on_hover_text(text)
                        .clicked()
                    {
                        *folder = Some(path.clone());
                    }
                }
            }
            ui.collapsing("Review source items", |ui| {
                ScrollArea::vertical().max_height(120.).show_rows(
                    ui,
                    22.,
                    batch.paths.len(),
                    |ui, range| {
                        for path in &batch.paths[range] {
                            let text = path.display().to_string();
                            ui.add(Label::new(small(t, &text)).truncate())
                                .on_hover_text(text);
                        }
                    },
                );
            });
        });
        ui.horizontal(|ui| {
            let ready = folder.is_some()
                && self.transfer.is_none()
                && !self.jobs.contains(&Job::ChooseFolder);
            if ui
                .add_enabled_ui(ready, |ui| ui::primary(ui, t, "Copy here"))
                .inner
                .clicked()
                && let Some(path) = folder.take()
            {
                self.copy_to(std::mem::take(&mut batch.paths), path);
                return true;
            }
            ui.button("Cancel").clicked()
        })
        .inner
    }

    pub(super) fn dialog(&mut self, ctx: &Context, frame: &eframe::Frame) {
        let Some(mut prompt) = self.prompt.take() else {
            return;
        };
        let t = self.shell.t;
        let mut close = false;
        let modal = Modal::new("confirm".into()).frame(ui::card(t)).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 70.).clamp(280., 420.));
            ui.spacing_mut().button_padding.x = 9.;
            match &mut prompt {
                Prompt::Note { value, first } => close = self.note_dialog(ui, value, first),
                Prompt::CopyTo { batch, folder } => close = self.folder_dialog(ui, frame, batch, folder),
                Prompt::Name { rename, value, error, first } => {
                    ui.label(ui::section(if *rename { "Rename shelf" } else { "New shelf" }));
                    let input = ui.add(TextEdit::singleline(value).char_limit(40).hint_text("Shelf name").desired_width(f32::INFINITY));
                    if *first { input.request_focus(); *first = false; }
                    if !error.is_empty() { ui.colored_label(t.danger, &*error); }
                    ui.horizontal(|ui| {
                        if ui::primary(ui, t, if *rename { "Rename" } else { "Create" }).clicked()
                            || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                            match self.book.name(value, *rename) {
                                Ok(()) => { self.page = 0; self.notice = None; close = true; }
                                Err(e) => { *error = e.to_string(); input.request_focus(); }
                            }
                        }
                        if ui.button("Cancel").clicked() { close = true; }
                    });
                }
                Prompt::Download(id, url) => {
                    ui.label(ui::section("Download image?"));
                    ui.label(small(t, "Only a link was supplied. Download contacts this host:"));
                    ui.add(Label::new(RichText::new(url.host_str().unwrap_or("")).font(bold(ui::BODY))).truncate())
                        .on_hover_text(url.as_str());
                    ui.horizontal_wrapped(|ui| {
                        if ui::primary(ui, t, "Download").clicked() {
                            self.collect(*id, Some(Payload::Download(url.clone())));
                            close = true;
                        }
                        if ui.button("Keep link").clicked() {
                            self.collect(*id, Some(Payload::Text(url.to_string())));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() { close = true; }
                    });
                }
                prompt => {
                    let (title, confirm) = match prompt {
                        Prompt::Forget(batch) => (format!("Remove {}?", items(batch.paths.len())), "Remove"),
                        Prompt::ForgetDestinations => ("Clear destination suggestions?".into(), "Clear suggestions"),
                        Prompt::Delete => (format!("Delete “{}”?", self.book.current().name), "Delete shelf"),
                        _ => ("Close and forget all shelves?".into(), "Close Shelf"),
                    };
                    ui.label(ui::section(title));
                    ui.label(match prompt {
                        Prompt::ForgetDestinations => "This forgets the folder paths and counts, not the folders or files.",
                        Prompt::Forget(_) => "Only shelf references will be removed. Notes, originals and saved clips will stay.",
                        _ => "Temporary notes and shelf lists will be forgotten. Originals and saved clips stay on disk.",
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { close = true; }
                        if ui.add_enabled(self.jobs.is_empty(), Button::new(RichText::new(confirm).color(t.danger))).clicked() {
                            match prompt {
                                Prompt::Forget(batch) => {
                                    if let Some(s) = self.book.find(batch.shelf) { s.forget(&batch.paths); }
                                }
                                Prompt::ForgetDestinations => {
                                    self.destinations = Destinations::default();
                                    if self.remember_folders { self.save_destinations(); }
                                }
                                Prompt::Delete => self.book.remove_current(),
                                Prompt::Quit => {
                                    self.closing = true;
                                    ctx.send_viewport_cmd(ViewportCommand::Close);
                                }
                                _ => {}
                            }
                            self.prune_textures();
                            self.notice = None;
                            close = true;
                        }
                    });
                }
            }
        });
        if !close && (!modal.should_close() || self.jobs.contains(&Job::ChooseFolder)) {
            self.prompt = Some(prompt);
        }
    }
}
