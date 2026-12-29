use crate::{capture::Payload, ole};
use anyhow::{Context, Result, bail, ensure};
use pulse_ui::{
    Palette,
    egui::{Color32, Vec2, vec2},
};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    rc::Rc,
    slice, thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW},
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetKeyState, VK_CONTROL, VK_ESCAPE, VK_INSERT, VK_LBUTTON,
                VK_SHIFT, VK_V,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

const CLASS: PCWSTR = w!("Rusty.Shelf.Transfer.1");
const ARGUMENTS: usize = 0x53484c46;
const DRAG_START: u32 = WM_APP + 1;
const DRAG_END: u32 = WM_APP + 2;
pub const FLOAT_SIZE: Vec2 = vec2(404., 254.);

fn popup_rect(cursor: POINT, bounds: RECT, dpi: u32) -> RECT {
    let scale = |n| n * dpi as i32 / 96;
    let width = scale(300).min(bounds.right - bounds.left);
    let height = scale(100).min(bounds.bottom - bounds.top);
    let gap = scale(24);
    let mut top = cursor.y - height / 2;
    let left = if cursor.x + gap + width <= bounds.right {
        cursor.x + gap
    } else if cursor.x - gap - width >= bounds.left {
        cursor.x - gap - width
    } else {
        top = if cursor.y + gap + height <= bounds.bottom {
            cursor.y + gap
        } else {
            cursor.y - gap - height
        };
        cursor.x - width / 2
    };
    let left = left.clamp(bounds.left, bounds.right - width);
    let top = top.clamp(bounds.top, bounds.bottom - height);
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

pub enum Input {
    Hover(bool),
    Dropped {
        data: Result<Payload>,
        popup: Option<(i32, i32)>,
    },
    Arguments(Vec<PathBuf>),
    Paste,
}

pub fn claim(paths: &[PathBuf]) -> Result<Option<File>> {
    let root = PathBuf::from(
        std::env::var_os("LOCALAPPDATA").context("Local application data unavailable")?,
    )
    .join("Shelf");
    fs::create_dir_all(&root)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("transfer.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::Error(e)) => Err(e.into()),
        Err(TryLockError::WouldBlock) => {
            for _ in 0..40 {
                if let Ok(receiver) = unsafe { FindWindowW(CLASS, PCWSTR::null()) } {
                    forward(receiver, paths)?;
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(75));
            }
            bail!("Shelf is already open, but could not receive the selected files. Try again.");
        }
    }
}

fn forward(receiver: HWND, paths: &[PathBuf]) -> Result<()> {
    let mut data = ole::path_list(paths)?;
    let packet = COPYDATASTRUCT {
        dwData: ARGUMENTS,
        cbData: u32::try_from(size_of_val(data.as_slice()))?,
        lpData: data.as_mut_ptr().cast(),
    };
    let mut answer = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            receiver,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM((&raw const packet) as isize),
            SMTO_ABORTIFHUNG,
            3000,
            Some(&mut answer),
        )
    };
    ensure!(
        sent.0 != 0 && answer == 1,
        "Running Shelf did not accept the files. Try again."
    );
    Ok(())
}

fn parse_paths(units: &[u16]) -> Option<Vec<PathBuf>> {
    if units.last() != Some(&0) {
        return None;
    }
    units
        .split(|c| *c == 0)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let path = PathBuf::from(OsString::from_wide(s));
            path.is_absolute().then_some(path)
        })
        .collect()
}

#[derive(Clone)]
pub struct Settings {
    pub theme: Palette,
    pub name: String,
    pub count: usize,
    pub floating: bool,
    pub enabled: bool,
    pub intercept_paste: bool,
}

struct State {
    root: HWND,
    popup: HWND,
    notify: Box<dyn Fn(Input)>,
    settings: RefCell<Settings>,
    hovered: Cell<bool>,
}

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

fn state() -> Option<Rc<State>> {
    STATE.with_borrow(Clone::clone)
}

pub struct Host {
    state: Rc<State>,
    hook: HWINEVENTHOOK,
    targets: Vec<ole::Registration>,
    _apartment: ole::Apartment,
}

impl Host {
    pub fn install(
        hwnd: isize,
        settings: Settings,
        notify: impl Fn(Input) + 'static,
    ) -> Result<Self> {
        let root = HWND(hwnd as _);
        let apartment = ole::Apartment::init()?;
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(popup_proc),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            ensure!(
                RegisterClassW(&class) != 0,
                "Cannot create drop target class"
            );
            let popup = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                CLASS,
                w!("Rusty Shelf"),
                WS_POPUP,
                0,
                0,
                300,
                104,
                None,
                None,
                Some(instance),
                None,
            )?;
            let shared = Rc::new(State {
                root,
                popup,
                notify: Box::new(notify),
                settings: RefCell::new(settings),
                hovered: Cell::new(false),
            });
            STATE.replace(Some(shared.clone()));
            let mut host = Self {
                state: shared,
                hook: SetWinEventHook(
                    EVENT_SYSTEM_CAPTURESTART,
                    EVENT_SYSTEM_DRAGDROPEND,
                    None,
                    Some(drag_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                ),
                targets: Vec::new(),
                _apartment: apartment,
            };
            host.targets.push(ole::Registration::attach(root, |event| {
                if let Some(state) = state() {
                    state.receive(event, false);
                }
            })?);
            host.targets.push(ole::Registration::attach(popup, |event| {
                if let Some(state) = state() {
                    state.receive(event, true);
                }
            })?);
            ensure!(
                SetWindowSubclass(root, Some(root_proc), 1, 0).as_bool(),
                "Cannot install clipboard shortcuts"
            );
            // Not all drag sources publish accessibility events. Check only the
            // OLE tracker, not arbitrary mouse movement or text selections.
            ensure!(
                SetTimer(Some(popup), 1, 110, None) != 0,
                "Cannot start drop monitor"
            );
            Ok(host)
        }
    }

    pub fn update(&self, settings: Settings) {
        self.state.settings.replace(settings);
    }

    pub fn drag(&self, paths: &[PathBuf]) -> Result<bool> {
        ole::drag(self.state.root, paths)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.state.popup), 1);
            if !self.hook.is_invalid() {
                let _ = UnhookWinEvent(self.hook);
            }
            let _ = RemoveWindowSubclass(self.state.root, Some(root_proc), 1);
            self.targets.clear();
            STATE.replace(None);
            let _ = DestroyWindow(self.state.popup);
            if let Ok(module) = GetModuleHandleW(None) {
                let _ = UnregisterClassW(CLASS, Some(module.into()));
            }
        }
    }
}

unsafe extern "system" fn root_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    // egui-winit consumes Ctrl+V before emitting a key event and emits no Paste
    // event at all for non-text content. Leave text editors entirely to egui.
    unsafe {
        if msg == WM_KEYDOWN
            && ((w.0 == VK_V.0 as usize && GetKeyState(VK_CONTROL.0.into()) < 0)
                || (w.0 == VK_INSERT.0 as usize && GetKeyState(VK_SHIFT.0.into()) < 0))
            && let Some(state) = state()
            && state.settings.borrow().intercept_paste
        {
            if l.0 & (1 << 30) == 0 {
                (state.notify)(Input::Paste);
            }
            return LRESULT(0);
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

fn ole_tracker(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut name = [0_u16; 96];
        let len = GetClassNameW(hwnd, &mut name);
        let class = String::from_utf16_lossy(&name[..len as usize]).to_ascii_lowercase();
        class.contains("oledragdrop") || class.contains("dragdroptracking")
    }
}

unsafe extern "system" fn drag_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let message = match event {
        EVENT_SYSTEM_DRAGDROPSTART => DRAG_START,
        EVENT_SYSTEM_CAPTURESTART if ole_tracker(hwnd) => DRAG_START,
        EVENT_SYSTEM_DRAGDROPEND => DRAG_END,
        _ => return,
    };
    if let Some(state) = state() {
        unsafe {
            let _ = PostMessageW(Some(state.popup), message, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if let Some(state) = state() {
            match msg {
                WM_COPYDATA => {
                    let Some(packet) = (l.0 as *const COPYDATASTRUCT).as_ref() else {
                        return LRESULT(0);
                    };
                    if packet.dwData != ARGUMENTS
                        || packet.cbData > 128 * 1024
                        || !packet.cbData.is_multiple_of(2)
                        || packet.lpData.is_null()
                        || !(packet.lpData as usize).is_multiple_of(align_of::<u16>())
                    {
                        return LRESULT(0);
                    }
                    let words =
                        slice::from_raw_parts(packet.lpData.cast(), packet.cbData as usize / 2);
                    if let Some(paths) = parse_paths(words) {
                        (state.notify)(Input::Arguments(paths));
                        if IsIconic(state.root).as_bool() {
                            let _ = ShowWindow(state.root, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(state.root);
                        return LRESULT(1);
                    }
                    return LRESULT(0);
                }
                WM_TIMER | DRAG_START => state.tick(msg == DRAG_START),
                DRAG_END => state.hide(),
                WM_PAINT => {
                    state.paint();
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

impl State {
    fn receive(&self, event: ole::Action, popup: bool) {
        unsafe {
            match event {
                ole::Action::Hover(on) if popup => {
                    self.hovered.set(on);
                    let _ = InvalidateRect(Some(self.popup), None, false);
                }
                ole::Action::Hover(on) => (self.notify)(Input::Hover(on)),
                ole::Action::Received(data) => {
                    let position = if popup {
                        let mut rect = RECT::default();
                        let _ = GetWindowRect(self.popup, &mut rect);
                        let monitor = MonitorFromWindow(self.popup, MONITOR_DEFAULTTONEAREST);
                        let mut info = MONITORINFO {
                            cbSize: size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        if GetMonitorInfoW(monitor, &mut info).as_bool() {
                            let scale = (rect.right - rect.left) as f32 / 300.;
                            let bounds = info.rcWork;
                            rect.left = rect
                                .left
                                .min(bounds.right - (FLOAT_SIZE.x * scale) as i32)
                                .max(bounds.left);
                            rect.top = rect
                                .top
                                .min(bounds.bottom - (FLOAT_SIZE.y * scale) as i32)
                                .max(bounds.top);
                        }
                        self.hide();
                        if IsIconic(self.root).as_bool() {
                            let _ = ShowWindow(self.root, SW_SHOWNOACTIVATE);
                        }
                        Some((rect.left, rect.top))
                    } else {
                        None
                    };
                    (self.notify)(Input::Dropped {
                        data,
                        popup: position,
                    });
                }
            }
        }
    }

    fn hide(&self) {
        self.hovered.set(false);
        unsafe {
            let _ = ShowWindow(self.popup, SW_HIDE);
        }
    }

    fn tick(&self, signaled: bool) {
        unsafe {
            let visible = IsWindowVisible(self.popup).as_bool();
            let (enabled, floating) = {
                let s = self.settings.borrow();
                (s.enabled, s.floating)
            };
            let released = GetAsyncKeyState(VK_LBUTTON.0.into()) >= 0;
            if !enabled || GetAsyncKeyState(VK_ESCAPE.0.into()) < 0 || released {
                // OLE sends Drop after mouse-up. Leave the window in place for
                // that callback instead of racing it with the timer.
                if released && self.hovered.replace(false) && enabled {
                    return;
                }
                if visible {
                    self.hide();
                }
                return;
            }
            if visible {
                return;
            }
            if !signaled {
                let mut info = GUITHREADINFO {
                    cbSize: size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                if GetGUIThreadInfo(0, &mut info).is_err() || !ole_tracker(info.hwndCapture) {
                    return;
                }
            }
            let mut cursor = POINT::default();
            if GetCursorPos(&mut cursor).is_err() {
                return;
            }
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            if floating
                && !IsIconic(self.root).as_bool()
                && MonitorFromWindow(self.root, MONITOR_DEFAULTTONEAREST) == monitor
            {
                return;
            }
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let (mut dpi, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy);
            let scale = |n| n * dpi as i32 / 96;
            let rect = popup_rect(cursor, info.rcWork, dpi);
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, scale(30), scale(30));
            if SetWindowRgn(self.popup, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
            let _ = SetWindowPos(
                self.popup,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                width,
                height,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(self.popup), None, false);
        }
    }

    fn paint(&self) {
        let settings = self.settings.borrow().clone();
        let t = settings.theme;
        let color = |c: Color32| COLORREF(u32::from_le_bytes([c.r(), c.g(), c.b(), 0]));
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.popup, &mut ps);
            let mut rect = RECT::default();
            let _ = GetClientRect(self.popup, &mut rect);
            let s = |n| n * rect.right / 300;
            let rounded = |left, top, right, bottom, radius, fill, stroke| {
                let brush = CreateSolidBrush(color(fill));
                let pen = CreatePen(PS_SOLID, s(2), color(stroke));
                let old_brush = SelectObject(dc, brush.into());
                let old_pen = SelectObject(dc, pen.into());
                let _ = RoundRect(
                    dc,
                    s(left),
                    s(top),
                    s(right),
                    s(bottom),
                    s(radius),
                    s(radius),
                );
                SelectObject(dc, old_pen);
                SelectObject(dc, old_brush);
                let _ = DeleteObject(pen.into());
                let _ = DeleteObject(brush.into());
            };
            let hovered = self.hovered.get();
            rounded(
                0,
                0,
                300,
                100,
                30,
                if hovered { t.hover } else { t.panel },
                t.accent,
            );
            rounded(18, 22, 74, 78, 26, t.accent, t.accent);
            SetBkMode(dc, TRANSPARENT);
            let text =
                |value: &str, size: i32, weight, tint, left, top, right, bottom, alignment| {
                    let font = CreateFontW(
                        -s(size),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        CLEARTYPE_QUALITY,
                        0,
                        w!("Segoe UI"),
                    );
                    let before = SelectObject(dc, font.into());
                    SetTextColor(dc, color(tint));
                    let mut chars = value.encode_utf16().collect::<Vec<_>>();
                    let mut bounds = RECT {
                        left: s(left),
                        top: s(top),
                        right: s(right),
                        bottom: s(bottom),
                    };
                    DrawTextW(
                        dc,
                        &mut chars,
                        &mut bounds,
                        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | alignment,
                    );
                    SelectObject(dc, before);
                    let _ = DeleteObject(font.into());
                };
            text("+", 36, 500, t.contrast, 18, 18, 74, 78, DT_CENTER);
            text(
                if hovered {
                    "Release to add"
                } else {
                    "Drop on Shelf"
                },
                19,
                600,
                t.ink,
                92,
                18,
                284,
                50,
                DT_LEFT,
            );
            text(
                &format!("{}  ·  {}", settings.count, settings.name),
                14,
                400,
                t.sub,
                92,
                51,
                284,
                78,
                DT_LEFT,
            );
            let _ = EndPaint(self.popup, &ps);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_remains_visible_without_catching_a_drop_under_the_pointer() {
        for (work, dpi) in [
            (
                RECT {
                    left: -1920,
                    top: -280,
                    right: 0,
                    bottom: 800,
                },
                144,
            ),
            (
                RECT {
                    left: 0,
                    top: 0,
                    right: 800,
                    bottom: 1280,
                },
                192,
            ),
        ] {
            for x in [work.left, (work.left + work.right) / 2, work.right - 1] {
                for y in [work.top, (work.top + work.bottom) / 2, work.bottom - 1] {
                    let r = popup_rect(POINT { x, y }, work, dpi);
                    assert!(r.left >= work.left && r.top >= work.top);
                    assert!(r.right <= work.right && r.bottom <= work.bottom);
                    assert!(x < r.left || x >= r.right || y < r.top || y >= r.bottom);
                }
            }
        }
    }

    #[test]
    fn forwarding_keeps_argument_boundaries_and_rejects_relative_or_unterminated_data() {
        let base = std::env::current_dir().unwrap();
        let paths = vec![base.join("契約 & (final).pdf"), base.join("second 🙂.png")];
        assert_eq!(
            parse_paths(&ole::path_list(&paths).unwrap()).unwrap(),
            paths
        );
        assert_eq!(parse_paths(&[0]).unwrap(), Vec::<PathBuf>::new());
        assert!(parse_paths(&[b'x' as u16, 0]).is_none());
        assert!(parse_paths(&[b'x' as u16]).is_none());
    }
}
