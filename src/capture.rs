use crate::model::{Clip, Item};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::bmp::BmpDecoder,
};
use pulse_ui::egui::ColorImage;
use std::{
    ffi::c_void,
    fs,
    io::{BufWriter, Cursor, Write},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use url::{Position, Url};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{HSTRING, PCWSTR, w},
};

pub const MAX_BYTES: usize = 64 * 1024 * 1024;

pub enum Payload {
    Files(Vec<PathBuf>),
    Text(String),
    Image { bytes: Vec<u8>, dib: bool },
    Browser { text: String, html: String },
    Download(Url),
}

pub enum Collection {
    Items(Vec<Item>),
    Ask(Url),
}

fn decode(bytes: &[u8], dib: bool) -> Result<DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(192 * 1024 * 1024);
    let cursor = Cursor::new(bytes);
    if dib {
        let mut decoder = BmpDecoder::new_without_file_header(cursor)?;
        decoder.set_limits(limits.clone())?;
        limits.reserve(decoder.total_bytes())?;
        Ok(DynamicImage::from_decoder(decoder)?)
    } else {
        let mut reader = ImageReader::new(cursor).with_guessed_format()?;
        reader.limits(limits);
        Ok(reader.decode()?)
    }
}

fn save_image(dir: &Path, bytes: &[u8], dib: bool) -> Result<Item> {
    ensure!(bytes.len() <= MAX_BYTES, "Image exceeds 64 MiB");
    let image = decode(bytes, dib).context("Could not decode image")?;
    let small = image.thumbnail(72, 72).into_rgba8();
    let thumb = ColorImage::from_rgba_unmultiplied(
        [small.width() as usize, small.height() as usize],
        &small,
    );
    let dimensions = format!("{} × {} px", image.width(), image.height());
    let mut file = tempfile::Builder::new()
        .prefix("Image-")
        .suffix(".png")
        .tempfile_in(dir)?;
    {
        let mut writer = BufWriter::new(file.as_file_mut());
        image.write_to(&mut writer, ImageFormat::Png)?;
        writer.flush()?;
    }
    let (_, path) = file.keep()?;
    Ok(Item::new(path, Clip::Image { dimensions, thumb }))
}

fn save_text(dir: &Path, text: &str) -> Result<Item> {
    ensure!(!text.is_empty(), "There was no text to collect");
    let mut file = tempfile::Builder::new()
        .prefix("Text-")
        .suffix(".txt")
        .tempfile_in(dir)?;
    file.write_all(text.as_bytes())?;
    file.flush()?;
    let (_, path) = file.keep()?;
    let preview = text
        .trim()
        .chars()
        .take(140)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    Ok(Item::new(path, Clip::Text(preview)))
}

fn image_source(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<img")? + 4;
    let tag = &lower[start..].split_once('>')?.0;
    let pos = tag
        .match_indices("src")
        .find(|(pos, _)| {
            *pos > 0
                && tag.as_bytes()[pos - 1].is_ascii_whitespace()
                && tag[pos + 3..].trim_start().starts_with('=')
        })?
        .0;
    let value = html[start + pos + 3..]
        .trim_start()
        .strip_prefix('=')?
        .trim_start();
    match value.chars().next()? {
        q @ ('\'' | '"') => Some(value[1..].split_once(q)?.0),
        _ => value.split([' ', '>', '\n', '\r', '\t']).next(),
    }
}

fn browser(dir: &Path, text: &str, html: &str) -> Result<Collection> {
    // A copied text selection can include inline icons in its rich HTML version.
    if !text.trim().is_empty()
        && !text.trim().starts_with("data:image/")
        && (text.len() > 8192 || Url::parse(text.trim()).is_err())
    {
        return Ok(Collection::Items(vec![save_text(dir, text)?]));
    }
    let src = image_source(html);
    let link = src.unwrap_or(text.trim()).replace("&amp;", "&");
    if link.starts_with("data:image/") {
        let (header, content) = link.split_once(',').context("Incomplete image data")?;
        ensure!(header.ends_with(";base64"), "Unsupported image encoding");
        let bytes = STANDARD.decode(content)?;
        return Ok(Collection::Items(vec![save_image(dir, &bytes, false)?]));
    }
    if link.len() <= 8192
        && let Ok(url) = Url::parse(&link)
        && url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && (src.is_some()
            || ["png", "jpg", "jpeg", "bmp", "webp", "gif"]
                .iter()
                .any(|ext| {
                    url.path()
                        .to_ascii_lowercase()
                        .ends_with(&format!(".{ext}"))
                }))
    {
        return Ok(Collection::Ask(url));
    }
    let fallback = if text.is_empty() { &link } else { text };
    Ok(Collection::Items(vec![save_text(dir, fallback)?]))
}

pub fn collect(dir: &Path, payload: Payload) -> Result<Collection> {
    if let Payload::Files(paths) = payload {
        ensure!(!paths.is_empty(), "There were no files to collect");
        let items = paths
            .into_iter()
            .map(|path| Item::new(path, Clip::Original))
            .collect();
        return Ok(Collection::Items(items));
    }
    fs::create_dir_all(dir)?;
    let clip = match payload {
        Payload::Text(text) => save_text(dir, &text)?,
        Payload::Image { bytes, dib } => save_image(dir, &bytes, dib)?,
        Payload::Browser { text, html } => return browser(dir, &text, &html),
        Payload::Download(url) => save_image(dir, &download(&url)?, false)?,
        Payload::Files(_) => unreachable!(),
    };
    Ok(Collection::Items(vec![clip]))
}

struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void) -> Result<Self> {
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self(handle))
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

// Called only after the user approves the exact HTTPS URL. Never follow a redirect
// to an origin the user didn't see, or use the user's ambient credentials.
fn download(url: &Url) -> Result<Vec<u8>> {
    ensure!(
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
        "Only HTTPS image links without credentials are supported"
    );
    let host = HSTRING::from(url.host_str().context("Missing image host")?);
    let object = HSTRING::from(&url[Position::BeforePath..Position::AfterQuery]);
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("Rusty Shelf"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 5_000, 8_000, 8_000, 15_000)?;
        let server = Internet::new(WinHttpConnect(
            session.0,
            &host,
            url.port().unwrap_or(443),
            0,
        ))?;
        let request = Internet::new(WinHttpOpenRequest(
            server.0,
            w!("GET"),
            &object,
            PCWSTR::null(),
            PCWSTR::null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let disable =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_REDIRECTS;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable.to_ne_bytes()),
        )?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, null_mut())?;
        let mut status = 0_u32;
        let mut size = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            null_mut(),
        )?;
        ensure!(
            status == 200,
            "Image host returned HTTP {status}. Try copying the image instead."
        );
        let mut data = Vec::new();
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            let mut count = 0;
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut count,
            )?;
            if count == 0 {
                break;
            }
            ensure!(
                data.len() + count as usize <= MAX_BYTES,
                "Image exceeds 64 MiB"
            );
            data.extend_from_slice(&buffer[..count as usize]);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    #[test]
    fn text_preserves_unicode_whitespace_and_never_overwrites_another_clip() {
        let dir = test_dir();
        let text = "  Συνάντηση\r\n資料 🐈 ";
        let a = save_text(dir.path(), text).unwrap();
        let b = save_text(dir.path(), text).unwrap();
        assert_ne!(a.path, b.path);
        assert_eq!(fs::read_to_string(a.path).unwrap(), text);
        assert_eq!(fs::read_to_string(b.path).unwrap(), text);
    }

    #[test]
    fn inline_browser_image_and_windows_dib_round_trip_to_valid_png() {
        let dir = test_dir();
        let img =
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(3, 2, image::Rgb([42, 87, 250])));
        let mut bmp = Cursor::new(Vec::new());
        img.write_to(&mut bmp, ImageFormat::Bmp).unwrap();
        let dib = save_image(dir.path(), &bmp.get_ref()[14..], true).unwrap();
        let url = format!("data:image/bmp;base64,{}", STANDARD.encode(bmp.get_ref()));
        let html = format!(r#"<IMG data-src="not-this" src='{url}'>"#);
        let Collection::Items(mut items) = browser(dir.path(), "", &html).unwrap() else {
            panic!()
        };
        for item in [dib, items.pop().unwrap()] {
            let image = image::open(item.path).unwrap();
            assert_eq!(image.to_rgb8(), img.to_rgb8());
        }
        assert!(save_image(dir.path(), b"not an image", false).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn remote_image_returns_consent_request_not_a_network_call() {
        let dir = test_dir();
        let html = r#"<img src="https://example.invalid/photo?size=8&amp;id=2">"#;
        let Collection::Ask(url) = browser(dir.path(), "", html).unwrap() else {
            panic!()
        };
        assert_eq!(url.as_str(), "https://example.invalid/photo?size=8&id=2");
        assert!(dir.path().read_dir().unwrap().next().is_none());
        let selection = "Meeting notes\n• Sign off";
        let Collection::Items(items) = browser(dir.path(), selection, html).unwrap() else {
            panic!()
        };
        assert_eq!(fs::read_to_string(&items[0].path).unwrap(), selection);
        let Collection::Items(items) = browser(dir.path(), "file:///secret.png", "").unwrap()
        else {
            panic!()
        };
        assert_eq!(
            fs::read_to_string(&items[0].path).unwrap(),
            "file:///secret.png"
        );
    }
}
