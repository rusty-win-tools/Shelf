use crate::capture::{MAX_BYTES, Payload};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::Cell,
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr,
    rc::Rc,
    slice,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::*,
            DataExchange::RegisterClipboardFormatW,
            Memory::*,
            Ole::*,
            SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, VK_LBUTTON},
            Shell::{
                CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT, DROPFILES,
                DragQueryFileW, FILEGROUPDESCRIPTORW, HDROP, SHCreateDataObject,
            },
            WindowsAndMessaging::{PostMessageW, WM_LBUTTONUP},
        },
    },
    core::{BOOL, HRESULT, PCWSTR, Ref, Result as WinResult, implement, w},
};

thread_local! {
    static OUTGOING: Cell<bool> = const { Cell::new(false) };
}

pub struct Apartment;
impl Apartment {
    pub fn init() -> Result<Self> {
        unsafe { OleInitialize(None)? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() }
    }
}

fn registered(name: PCWSTR) -> u16 {
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as _,
        ..Default::default()
    }
}

struct Medium(STGMEDIUM);
impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) }
    }
}

impl Medium {
    fn get(object: &IDataObject, id: u16) -> Option<Self> {
        unsafe { object.GetData(&format(id)) }.ok().map(Self)
    }

    fn global(&self) -> Result<HGLOBAL> {
        ensure!(
            self.0.tymed == TYMED_HGLOBAL.0 as u32,
            "Expected clipboard memory"
        );
        let h = unsafe { self.0.u.hGlobal };
        ensure!(!h.is_invalid(), "Empty clipboard memory");
        Ok(h)
    }

    fn bytes(&self) -> Result<Vec<u8>> {
        unsafe {
            if self.0.tymed == TYMED_ISTREAM.0 as u32 {
                let stream = self.0.u.pstm.as_ref().context("Empty image stream")?;
                let mut data = Vec::new();
                let mut buffer = vec![0_u8; 64 * 1024];
                loop {
                    let mut count = 0;
                    stream
                        .Read(
                            buffer.as_mut_ptr().cast(),
                            buffer.len() as u32,
                            Some(&mut count),
                        )
                        .ok()?;
                    if count == 0 {
                        break;
                    }
                    ensure!(
                        count as usize <= buffer.len() && data.len() + count as usize <= MAX_BYTES,
                        "Image exceeds 64 MiB"
                    );
                    data.extend_from_slice(&buffer[..count as usize]);
                }
                return Ok(data);
            }
            let memory = self.global()?;
            let size = GlobalSize(memory);
            ensure!(size <= MAX_BYTES, "Clipboard item exceeds 64 MiB");
            let ptr = GlobalLock(memory);
            ensure!(!ptr.is_null(), "Could not read clipboard data");
            let bytes = slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
            let _ = GlobalUnlock(memory);
            Ok(bytes)
        }
    }

    fn paths(&self) -> Result<Vec<PathBuf>> {
        let handle = HDROP(self.global()?.0);
        unsafe {
            let count = DragQueryFileW(handle, u32::MAX, None);
            ensure!(
                (1..=65_536).contains(&count),
                "Invalid or oversized file list"
            );
            let mut paths = Vec::with_capacity(count as usize);
            for index in 0..count {
                let len = DragQueryFileW(handle, index, None);
                ensure!((1..=32_767).contains(&len), "Invalid filename");
                let mut wide = vec![0_u16; len as usize + 1];
                ensure!(
                    DragQueryFileW(handle, index, Some(&mut wide)) == len,
                    "Incomplete filename"
                );
                let path = PathBuf::from(OsString::from_wide(&wide[..len as usize]));
                ensure!(path.is_absolute(), "Expected an absolute file path");
                paths.push(path);
            }
            Ok(paths)
        }
    }
}

fn virtual_image(object: &IDataObject) -> Option<Medium> {
    let descriptor = Medium::get(object, registered(CFSTR_FILEDESCRIPTORW))?
        .bytes()
        .ok()?;
    if descriptor.len() < size_of::<FILEGROUPDESCRIPTORW>() {
        return None;
    }
    let group = unsafe {
        descriptor
            .as_ptr()
            .cast::<FILEGROUPDESCRIPTORW>()
            .read_unaligned()
    };
    if group.cItems != 1 {
        return None;
    }
    let wide = group.fgd[0].cFileName;
    let name =
        String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())]);
    if !matches!(
        name.rsplit('.').next()?.to_ascii_lowercase().as_str(),
        "png" | "gif" | "bmp" | "jpg" | "jpeg" | "jfif" | "webp"
    ) {
        return None;
    }
    let request = FORMATETC {
        lindex: 0,
        tymed: (TYMED_HGLOBAL.0 | TYMED_ISTREAM.0) as u32,
        ..format(registered(CFSTR_FILECONTENTS))
    };
    unsafe { object.GetData(&request) }.ok().map(Medium)
}

fn image_formats() -> [u16; 4] {
    [
        registered(w!("PNG")),
        registered(w!("image/png")),
        registered(w!("JFIF")),
        registered(w!("image/jpeg")),
    ]
}

fn accepts(object: &IDataObject) -> bool {
    [
        CF_HDROP.0,
        CF_UNICODETEXT.0,
        CF_DIBV5.0,
        CF_DIB.0,
        registered(CFSTR_FILEDESCRIPTORW),
        registered(w!("HTML Format")),
        registered(w!("UniformResourceLocatorW")),
    ]
    .into_iter()
    .chain(image_formats())
    .any(|id| id != 0 && unsafe { object.QueryGetData(&format(id)) } == S_OK)
}

fn read(object: &IDataObject) -> Result<Payload> {
    if let Some(files) = Medium::get(object, CF_HDROP.0) {
        return Ok(Payload::Files(files.paths()?));
    }
    for id in image_formats() {
        if let Some(data) = Medium::get(object, id) {
            return Ok(Payload::Image {
                bytes: data.bytes()?,
                dib: false,
            });
        }
    }
    if let Some(data) = virtual_image(object) {
        return Ok(Payload::Image {
            bytes: data.bytes()?,
            dib: false,
        });
    }
    for id in [CF_DIBV5.0, CF_DIB.0] {
        if let Some(data) = Medium::get(object, id) {
            return Ok(Payload::Image {
                bytes: data.bytes()?,
                dib: true,
            });
        }
    }
    let text = if let Some(data) = Medium::get(object, CF_UNICODETEXT.0)
        .or_else(|| Medium::get(object, registered(w!("UniformResourceLocatorW"))))
    {
        let bytes = data.bytes()?;
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .take_while(|u| *u != 0)
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&units)
    } else {
        String::new()
    };
    let html = if let Some(data) = Medium::get(object, registered(w!("HTML Format"))) {
        String::from_utf8_lossy(&data.bytes()?).into_owned()
    } else {
        String::new()
    };
    ensure!(
        !text.is_empty() || !html.is_empty(),
        "No supported files, image or text available"
    );
    Ok(Payload::Browser { text, html })
}

pub fn paste() -> Result<Payload> {
    let _apartment = Apartment::init()?;
    let object = unsafe { OleGetClipboard() }.context("Cannot read clipboard")?;
    read(&object)
}

fn set_bytes(object: &IDataObject, request: &FORMATETC, bytes: &[u8]) -> Result<()> {
    ensure!(request.cfFormat != 0, "Cannot register clipboard format");
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let medium = Medium(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: memory },
            ..Default::default()
        });
        let data = GlobalLock(memory);
        ensure!(!data.is_null(), "Cannot allocate drag data");
        ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast(), bytes.len());
        let _ = GlobalUnlock(memory);
        object.SetData(request, &medium.0, true)?;
        // With fRelease=TRUE, SetData takes ownership only on success.
        std::mem::forget(medium);
    }
    Ok(())
}

pub fn path_list(paths: &[PathBuf]) -> Result<Vec<u16>> {
    let mut units = Vec::new();
    for path in paths {
        ensure!(
            path.is_absolute() && !path.as_os_str().encode_wide().any(|c| c == 0),
            "Invalid path: {}",
            path.display()
        );
        units.extend(path.as_os_str().encode_wide().chain([0]));
    }
    units.push(0);
    Ok(units)
}

fn as_bytes(units: &[u16]) -> &[u8] {
    unsafe { slice::from_raw_parts(units.as_ptr().cast(), size_of_val(units)) }
}

fn file_object(paths: &[PathBuf]) -> Result<IDataObject> {
    ensure!(!paths.is_empty(), "No items to send");
    let object: IDataObject = unsafe { SHCreateDataObject(None, None, None) }?;
    let mut bytes = vec![0; size_of::<DROPFILES>()];
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    unsafe {
        bytes
            .as_mut_ptr()
            .cast::<DROPFILES>()
            .write_unaligned(header)
    };
    bytes.extend_from_slice(as_bytes(&path_list(paths)?));
    set_bytes(&object, &format(CF_HDROP.0), &bytes)?;
    set_bytes(
        &object,
        &format(registered(CFSTR_PREFERREDDROPEFFECT)),
        &DROPEFFECT_COPY.0.to_le_bytes(),
    )?;
    Ok(object)
}

fn copy(object: IDataObject) -> Result<()> {
    unsafe {
        OleSetClipboard(&object)?;
        OleFlushClipboard()?;
    }
    Ok(())
}

pub fn copy_files(paths: &[PathBuf]) -> Result<()> {
    let _apartment = Apartment::init()?;
    copy(file_object(paths)?)
}

pub fn copy_text(text: &str) -> Result<()> {
    let _apartment = Apartment::init()?;
    let object: IDataObject = unsafe { SHCreateDataObject(None, None, None) }?;
    let units = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    set_bytes(&object, &format(CF_UNICODETEXT.0), as_bytes(&units))?;
    copy(object)
}

#[implement(IDropSource)]
struct Source;

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() || keys.contains(MK_RBUTTON) {
            DRAGDROP_S_CANCEL
        } else if keys.contains(MK_LBUTTON) {
            S_OK
        } else {
            DRAGDROP_S_DROP
        }
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn confirmed(hr: HRESULT, effect: DROPEFFECT) -> Result<bool> {
    hr.ok()?;
    // Both cancellation and a drop are success HRESULTs. An unaccepted drop can
    // also return DRAGDROP_S_DROP with no effect.
    Ok(hr == DRAGDROP_S_DROP && effect == DROPEFFECT_COPY)
}

pub fn drag(hwnd: HWND, paths: &[PathBuf]) -> Result<bool> {
    let data = file_object(paths)?;
    let source: IDropSource = Source.into();
    unsafe {
        if GetAsyncKeyState(VK_LBUTTON.0.into()) >= 0 {
            return Ok(false);
        }
        OUTGOING.set(true);
        let _ = ReleaseCapture();
        let mut effect = DROPEFFECT_NONE;
        let result = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        OUTGOING.set(false);
        // OLE consumed the button-up; release winit/egui's pointer state as well.
        let _ = PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        confirmed(result, effect)
    }
}

pub enum Action {
    Hover(bool),
    Received(Result<Payload>),
}

#[implement(IDropTarget)]
struct Target {
    notify: Rc<dyn Fn(Action)>,
    ready: Cell<bool>,
}

impl Target_Impl {
    fn effect(&self, ptr: *mut DROPEFFECT) -> WinResult<bool> {
        let effect = unsafe { ptr.as_mut() }.ok_or(E_POINTER)?;
        *effect = if self.ready.get() && !OUTGOING.get() {
            *effect & DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
        Ok(*effect != DROPEFFECT_NONE)
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        self.ready
            .set(!OUTGOING.get() && data.as_ref().is_some_and(accepts));
        (self.notify)(Action::Hover(self.effect(effect)?));
        Ok(())
    }
    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        self.effect(effect)?;
        Ok(())
    }
    fn DragLeave(&self) -> WinResult<()> {
        self.ready.set(false);
        (self.notify)(Action::Hover(false));
        Ok(())
    }
    fn Drop(
        &self,
        data: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let accepted = self.effect(effect)?;
        self.DragLeave()?;
        if accepted {
            let result = read(data.ok()?);
            if result.is_err() {
                unsafe { *effect = DROPEFFECT_NONE };
            }
            (self.notify)(Action::Received(result));
        }
        Ok(())
    }
}

pub struct Registration(HWND);

impl Registration {
    pub fn attach(hwnd: HWND, notify: impl Fn(Action) + 'static) -> Result<Self> {
        if hwnd.is_invalid() {
            bail!("Invalid window");
        }
        let target: IDropTarget = Target {
            notify: Rc::new(notify),
            ready: Cell::new(false),
        }
        .into();
        unsafe {
            // winit registers its own files-only handler; replace it on the same STA.
            match RegisterDragDrop(hwnd, &target) {
                Err(e) if e.code() == DRAGDROP_E_ALREADYREGISTERED => {
                    RevokeDragDrop(hwnd)?;
                    RegisterDragDrop(hwnd, &target)?;
                }
                result => result?,
            }
        }
        Ok(Self(hwnd))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            let _ = RevokeDragDrop(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use std::fs;

    #[test]
    fn native_object_round_trips_multiple_folders_and_advertises_copy() {
        let _ole = Apartment::init().unwrap();
        let dir = test_dir();
        let paths = [
            dir.path().join("first").join("résumé 📎.txt"),
            dir.path().join("別").join("résumé 📎.txt"),
        ];
        for path in &paths {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(path, b"keep").unwrap();
        }
        let object = file_object(&paths).unwrap();
        assert!(accepts(&object));
        let Payload::Files(readback) = read(&object).unwrap() else {
            panic!()
        };
        assert_eq!(readback, paths);
        let bytes = Medium::get(&object, registered(CFSTR_PREFERREDDROPEFFECT))
            .unwrap()
            .bytes()
            .unwrap();
        assert_eq!(&bytes[..4], &DROPEFFECT_COPY.0.to_le_bytes());
        assert_eq!(fs::read(&paths[0]).unwrap(), b"keep");
    }

    #[test]
    fn virtual_browser_file_stream_becomes_an_image_clip_not_a_link() {
        use std::{io::Cursor, mem::ManuallyDrop};
        use windows::Win32::UI::Shell::SHCreateMemStream;

        let _ole = Apartment::init().unwrap();
        let dir = test_dir();
        let object: IDataObject = unsafe { SHCreateDataObject(None, None, None) }.unwrap();
        let name = "image-📚.png";
        let mut filename = [0_u16; 260];
        for (slot, c) in filename.iter_mut().zip(name.encode_utf16()) {
            *slot = c;
        }
        let mut group = FILEGROUPDESCRIPTORW {
            cItems: 1,
            ..Default::default()
        };
        group.fgd[0].cFileName = filename;
        let descriptor =
            unsafe { slice::from_raw_parts((&raw const group).cast(), size_of_val(&group)) };
        set_bytes(
            &object,
            &format(registered(CFSTR_FILEDESCRIPTORW)),
            descriptor,
        )
        .unwrap();
        let units: Vec<_> = "https://example.invalid/image.png"
            .encode_utf16()
            .chain([0])
            .collect();
        set_bytes(&object, &format(CF_UNICODETEXT.0), as_bytes(&units)).unwrap();
        let mut bytes = Cursor::new(Vec::new());
        let image = image::DynamicImage::new_rgba8(4, 3);
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let request = FORMATETC {
            lindex: 0,
            tymed: TYMED_ISTREAM.0 as u32,
            ..format(registered(CFSTR_FILECONTENTS))
        };
        let data = Medium(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: ManuallyDrop::new(unsafe { SHCreateMemStream(Some(bytes.get_ref())) }),
            },
            ..Default::default()
        });
        unsafe {
            object.SetData(&request, &data.0, true).unwrap();
        }
        std::mem::forget(data);
        let crate::capture::Collection::Items(clips) =
            crate::capture::collect(dir.path(), read(&object).unwrap()).unwrap()
        else {
            panic!("Received link instead of image")
        };
        assert_eq!(image::open(&clips[0].path).unwrap(), image);
    }

    #[test]
    fn browser_url_only_requests_consent_before_retrieval() {
        let _ole = Apartment::init().unwrap();
        let dir = test_dir();
        let object: IDataObject = unsafe { SHCreateDataObject(None, None, None) }.unwrap();
        let link = "https://example.invalid/2026/photo.webp";
        let units = link.encode_utf16().chain([0]).collect::<Vec<_>>();
        set_bytes(
            &object,
            &format(registered(w!("UniformResourceLocatorW"))),
            as_bytes(&units),
        )
        .unwrap();
        assert!(accepts(&object));
        let crate::capture::Collection::Ask(url) =
            crate::capture::collect(dir.path(), read(&object).unwrap()).unwrap()
        else {
            panic!("Expected a prompt, not a network request")
        };
        assert_eq!(url.as_str(), link);
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn native_target_negotiates_copy_rejects_self_and_receives_unicode() {
        let _ole = Apartment::init().unwrap();
        let object: IDataObject = unsafe { SHCreateDataObject(None, None, None) }.unwrap();
        let text = "📚\r\nтест";
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        set_bytes(&object, &format(CF_UNICODETEXT.0), as_bytes(&units)).unwrap();
        let count = Rc::new(Cell::new(0));
        let received = count.clone();
        let target: IDropTarget = Target {
            ready: Cell::new(false),
            notify: Rc::new(move |event| {
                if let Action::Received(Ok(Payload::Browser { text: value, .. })) = event
                    && value == text
                {
                    received.set(received.get() + 1);
                }
            }),
        }
        .into();
        let pt = POINTL::default();
        unsafe {
            let mut effect = DROPEFFECT_MOVE;
            target
                .DragEnter(&object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            target.DragLeave().unwrap();
            OUTGOING.set(true);
            effect = DROPEFFECT_COPY;
            target
                .DragEnter(&object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            target.DragLeave().unwrap();
            OUTGOING.set(false);
            effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
            target
                .DragEnter(&object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
            target
                .Drop(&object, MODIFIERKEYS_FLAGS(0), pt, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
        }
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn escape_rejection_move_and_ambiguous_results_do_not_confirm_handoff() {
        let source: IDropSource = Source.into();
        unsafe {
            assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_DROP
            );
            assert_eq!(
                source.QueryContinueDrag(true, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
        }
        assert!(!confirmed(DRAGDROP_S_CANCEL, DROPEFFECT_COPY).unwrap());
        assert!(!confirmed(S_OK, DROPEFFECT_COPY).unwrap());
        assert!(!confirmed(DRAGDROP_S_DROP, DROPEFFECT_NONE).unwrap());
        assert!(!confirmed(DRAGDROP_S_DROP, DROPEFFECT_MOVE).unwrap());
        assert!(confirmed(E_FAIL, DROPEFFECT_COPY).is_err());
        assert!(confirmed(DRAGDROP_S_DROP, DROPEFFECT_COPY).unwrap());
    }
}
