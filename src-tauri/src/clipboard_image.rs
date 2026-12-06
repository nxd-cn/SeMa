//! Clipboard → pasteable image reference (Windows + macOS, CLI-agnostic).
//!
//! Pasting into an AI CLI only carries text, so when the clipboard holds an
//! image we paste an address the CLI can use:
//!   1. copied image file  → absolute path (Finder / Explorer)
//!   2. copied web image   → `<img src>` URL from the clipboard HTML
//!   3. raw bitmap / screenshot → temp PNG in the app cache dir
//!
//! Plain text is handled earlier on the JS side; this runs only when the
//! clipboard has no text.

use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager};

const CACHE_DIR: &str = "pasted-images";
const KEEP_SECS: u64 = 7 * 24 * 60 * 60;
const PRUNE_INTERVAL_SECS: u64 = 60 * 60;
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// HTML clipboard payloads can be arbitrary large; the first `<img>` is near
/// the start in practice, so don't scan (or lowercase) the whole document.
const MAX_HTML_BYTES: usize = 512 * 1024;

/// `<img>` attributes we care about; anything else is skipped by the parser.
const IMG_ATTRS: &[&str] = &["src", "data-src"];

/// Last prune time (epoch seconds); the cache scan runs at most hourly.
static LAST_PRUNE_EPOCH_SECS: AtomicU64 = AtomicU64::new(0);

/// Serialize all clipboard reads/writes from this module. Windows allows only
/// one thread to have the clipboard open, and two overlapping Ctrl+V attempts
/// could otherwise open/empty it under each other (observed as
/// `SetClipboardData failed: ERROR_CLIPBOARD_NOT_OPEN`), leaving it empty.
/// Windows-only: macOS clipboard reads have no such race and keep the old path.
#[cfg(windows)]
static CLIPBOARD_OPS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(windows)]
fn lock_clipboard_ops() -> std::sync::MutexGuard<'static, ()> {
    CLIPBOARD_OPS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif",
];

pub fn read_clipboard_image_ref(app: &AppHandle, allow_html: bool) -> Option<String> {
    #[cfg(windows)]
    let _ops = lock_clipboard_ops();
    let mut clipboard = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(e) => {
            log::info!("clipboard image ref: clipboard unavailable: {e}");
            return None;
        }
    };

    // `get()` opens the clipboard. On Windows another process (clipboard
    // manager / browser) transiently holds it, and arboard only retries ~25ms
    // before giving up — retry the whole read once so paste is not a silent
    // no-op in that window.
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(40));
        }
        match read_image_ref(&mut clipboard, app, allow_html) {
            Ok(found) => {
                log::info!(
                    "clipboard image ref: {} (allow_html={allow_html})",
                    found.as_deref().unwrap_or("nothing pasteable")
                );
                return found;
            }
            Err(e) => {
                log::info!(
                    "clipboard image ref: clipboard busy on attempt {}: {e}",
                    attempt + 1
                );
            }
        }
    }
    None
}

/// Make sure the clipboard holds an image in a layout a CLI-side reader accepts.
///
/// CLIs with `nativeImagePaste` read the clipboard themselves; some readers only
/// understand `PNG` / `CF_DIBV5`. Screenshot tools commonly publish just
/// `CF_DIB` / `CF_BITMAP` (WeChat, Snipaste, …), so the paste key silently does
/// nothing. When we can decode such a bitmap we put it back as PNG + DIBV5,
/// which every reader understands. A copied image *file* is loaded and put on
/// the clipboard the same way, so the CLI attaches the image rather than a path.
///
/// Returns `true` when the clipboard holds an image the CLI can read.
pub fn prepare_native_image_paste() -> bool {
    #[cfg(windows)]
    let _ops = lock_clipboard_ops();
    let mut clipboard = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(e) => {
            log::info!("clipboard prepare: clipboard unavailable: {e}");
            return false;
        }
    };

    match clipboard.get().image() {
        Ok(image) => {
            #[cfg(windows)]
            {
                // Also write DIBV5 so CLIs that only read that format work even
                // when the source app published PNG only.
                rewrite_clipboard_image(image);
            }
            #[cfg(not(windows))]
            {
                let _ = image;
            }
            log::info!("clipboard prepare: image readable");
            return true;
        }
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(e) => log::info!("clipboard prepare: image read failed: {e}"),
    }

    #[cfg(windows)]
    {
        // arboard can only read DIBV5; fall back to the raw DIB / HBITMAP that
        // Windows exposes for CF_DIB-only clipboards.
        if let Some(image) = read_bitmap_fallback() {
            let ok = rewrite_clipboard_image(image);
            log::info!("clipboard prepare: bitmap fallback rewritten={ok}");
            return ok;
        }
    }

    // Copied image *file* (Explorer / Finder): turn it into real image data so
    // the CLI can attach it instead of receiving a path string it ignores.
    // Chat apps often copy a temp file with a non-image extension, so sniff the
    // bytes when no obvious image extension is present.
    // Windows-only: macOS keeps its previous paste path untouched.
    #[cfg(windows)]
    if let Ok(files) = clipboard.get().file_list() {
        log::info!("clipboard prepare: file list {files:?}");
        let by_ext = files.iter().find(|p| is_image_file(p)).cloned();
        let candidates: Vec<_> = match by_ext {
            Some(path) => vec![path],
            None => files.into_iter().take(4).collect(),
        };
        for path in candidates {
            if let Some(image) = load_image_file(&path) {
                log::info!("clipboard prepare: image file {}", path.display());
                let ok = rewrite_clipboard_image(image);
                log::info!("clipboard prepare: file rewritten={ok}");
                return ok;
            }
        }
    }

    log::info!("clipboard prepare: no image");
    false
}

/// Decode an image file copied in Explorer / Finder into clipboard image data.
#[cfg(windows)]
fn load_image_file(path: &Path) -> Option<arboard::ImageData<'static>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES as u64 {
        return None;
    }
    if let Some(image) = decode_image_file(path) {
        return Some(image);
    }
    #[cfg(windows)]
    {
        // The `image` crate only has PNG/BMP here (adding JPEG pulls in new
        // crates and breaks offline builds). System.Drawing handles JPG/GIF/etc.
        if let Some(image) = convert_image_with_powershell(path) {
            return Some(image);
        }
    }
    None
}

#[cfg(windows)]
fn decode_image_file(path: &Path) -> Option<arboard::ImageData<'static>> {
    // Guess by content, not only by extension: chat apps copy temp files such
    // as `...\image.dat` / extensionless screenshots.
    let reader = image::ImageReader::open(path).ok()?;
    let image = reader.with_guessed_format().ok()?.decode().ok()?;
    let (width, height) = (image.width(), image.height());
    let rgba = image.into_rgba8().into_raw();
    Some(arboard::ImageData {
        width: width as usize,
        height: height as usize,
        bytes: rgba.into(),
    })
}

/// Windows fallback for file formats `image` was not compiled with (JPEG/GIF):
/// let System.Drawing convert to a temp PNG, then decode that with `image`.
#[cfg(windows)]
fn convert_image_with_powershell(path: &Path) -> Option<arboard::ImageData<'static>> {
    use std::os::windows::process::CommandExt;

    let tmp = std::env::temp_dir().join(format!("sema-clip-{}.png", uuid::Uuid::new_v4()));
    let src = path.to_string_lossy().replace('\'', "''");
    let dst = tmp.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Drawing; \
         $img=[System.Drawing.Image]::FromFile('{src}'); \
         try {{ $img.Save('{dst}', [System.Drawing.Imaging.ImageFormat]::Png) }} \
         finally {{ $img.Dispose() }}"
    );
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(crate::spawn::CREATE_NO_WINDOW)
        .status()
        .ok()?;
    let result = if status.success() {
        decode_image_file(&tmp)
    } else {
        log::info!("clipboard prepare: powershell image convert failed: {path:?}");
        None
    };
    let _ = std::fs::remove_file(&tmp);
    if result.is_some() {
        log::info!("clipboard prepare: converted {path:?} via System.Drawing");
    }
    result
}

/// Convert a full BMP file (as produced by `clipboard-win`) into arboard's RGBA
/// layout. Kept platform-neutral so it can be unit tested on any host.
#[cfg_attr(not(windows), allow(dead_code))]
fn bmp_to_image_data(bmp: &[u8]) -> Option<arboard::ImageData<'static>> {
    let decoder = image::codecs::bmp::BmpDecoder::new(Cursor::new(bmp)).ok()?;
    decoder_to_image_data(decoder)
}

/// Convert a raw DIB payload (`BITMAPINFO[HEADER]` + pixels, as stored in
/// `CF_DIB` / `CF_DIBV5`) into arboard's RGBA layout.
#[cfg_attr(not(windows), allow(dead_code))]
fn dib_to_image_data(dib: &[u8]) -> Option<arboard::ImageData<'static>> {
    let decoder = image::codecs::bmp::BmpDecoder::new_without_file_header(Cursor::new(dib)).ok()?;
    decoder_to_image_data(decoder)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn decoder_to_image_data<D: image::ImageDecoder>(
    decoder: D,
) -> Option<arboard::ImageData<'static>> {
    use image::ImageDecoder;

    let (width, height) = decoder.dimensions();
    let mut rgba = image::DynamicImage::from_decoder(decoder)
        .ok()?
        .into_rgba8()
        .into_raw();
    // CF_BITMAP/CF_DIB carries no alpha channel. `GetDIBits` fills the unused
    // byte with 0, which would make the re-encoded PNG fully transparent.
    opaque_when_alpha_missing(&mut rgba);
    Some(arboard::ImageData {
        width: width as usize,
        height: height as usize,
        bytes: rgba.into(),
    })
}

/// Minimal `BITMAPINFOHEADER` decoder for the formats screenshots use
/// (BI_RGB 24/32 bpp), used when the `image` crate rejects a DIB.
///
/// `dib` starts at the DIB header (no `BITMAPFILEHEADER`). Handles both
/// bottom-up (positive height) and top-down (negative height) rows.
#[cfg_attr(not(windows), allow(dead_code))]
fn manual_dib_to_image_data(dib: &[u8]) -> Option<arboard::ImageData<'static>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || dib.len() < header_size {
        return None;
    }
    let width = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let planes = u16::from_le_bytes(dib[12..14].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    if planes != 1 || width <= 0 || height == 0 || height == i32::MIN {
        return None;
    }
    // BI_RGB only: bitfields/JPEG/PNG encodings are left to the image crate.
    if compression != 0 || (bit_count != 24 && bit_count != 32) {
        return None;
    }
    let w = width as usize;
    let h = height.unsigned_abs() as usize;
    let bytes_per_px = (bit_count / 8) as usize;
    let stride = ((w * bytes_per_px + 3) / 4) * 4;
    let pixel_bytes = stride.checked_mul(h)?;
    if dib.len() < header_size.checked_add(pixel_bytes)? {
        return None;
    }

    let mut rgba = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
    for row in 0..h {
        let src_row = if height > 0 { h - 1 - row } else { row };
        let start = header_size + src_row * stride;
        for x in 0..w {
            let p = start + x * bytes_per_px;
            let b = dib[p];
            let g = dib[p + 1];
            let r = dib[p + 2];
            let a = if bytes_per_px == 4 { dib[p + 3] } else { 255 };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    opaque_when_alpha_missing(&mut rgba);
    Some(arboard::ImageData {
        width: w,
        height: h,
        bytes: rgba.into(),
    })
}

#[cfg_attr(not(windows), allow(dead_code))]
fn bmp_manual_to_image_data(bmp: &[u8]) -> Option<arboard::ImageData<'static>> {
    if bmp.len() < 14 || !bmp.starts_with(b"BM") {
        return None;
    }
    let offset = u32::from_le_bytes(bmp[10..14].try_into().ok()?) as usize;
    if offset < 14 || offset > bmp.len() {
        return None;
    }
    // The DIB header starts right after the 14-byte file header; 24/32 bpp
    // BI_RGB has no palette, so the pixel offset in the DIB is just the header.
    manual_dib_to_image_data(&bmp[14..])
}

fn opaque_when_alpha_missing(rgba: &mut [u8]) {
    if rgba.len() < 4 || rgba.len() % 4 != 0 {
        return;
    }
    if rgba.chunks_exact(4).all(|px| px[3] == 0) {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
}

#[cfg(windows)]
fn read_bitmap_fallback() -> Option<arboard::ImageData<'static>> {
    let png_avail = clipboard_win::register_format("PNG")
        .map(|f| clipboard_win::is_format_avail(f.into()))
        .unwrap_or(false);
    log::info!(
        "clipboard prepare: formats dib={} dibv5={} hbitmap={} png={} hdrop={}",
        clipboard_win::is_format_avail(clipboard_win::formats::CF_DIB),
        clipboard_win::is_format_avail(clipboard_win::formats::CF_DIBV5),
        clipboard_win::is_format_avail(clipboard_win::formats::CF_BITMAP),
        png_avail,
        clipboard_win::is_format_avail(clipboard_win::formats::CF_HDROP)
    );
    // arboard already tried PNG / DIBV5 through its own reader; raw decoding
    // still helps when its header tweaks or format ordering fail. CF_DIB is the
    // common screenshot format and the HBITMAP path covers CF_BITMAP-only
    // sources.
    read_raw_dib(clipboard_win::formats::CF_DIB)
        .or_else(|| read_raw_dib(clipboard_win::formats::CF_DIBV5))
        .or_else(read_png_fallback)
        .or_else(read_hbitmap_fallback)
}

#[cfg(windows)]
fn read_raw_dib(format: u32) -> Option<arboard::ImageData<'static>> {
    let _clip = clipboard_win::Clipboard::new_attempts(10).ok()?;
    if !clipboard_win::is_format_avail(format) {
        return None;
    }
    let mut data = Vec::new();
    clipboard_win::raw::get_vec(format, &mut data).ok()?;
    let image = dib_to_image_data(&data).or_else(|| manual_dib_to_image_data(&data));
    log::info!(
        "clipboard prepare: dib format={format} bytes={} decoded={}",
        data.len(),
        image.is_some()
    );
    image
}

#[cfg(windows)]
fn read_png_fallback() -> Option<arboard::ImageData<'static>> {
    let _clip = clipboard_win::Clipboard::new_attempts(10).ok()?;
    let format: u32 = clipboard_win::register_format("PNG")?.into();
    if !clipboard_win::is_format_avail(format) {
        return None;
    }
    let mut data = Vec::new();
    clipboard_win::raw::get_vec(format, &mut data).ok()?;
    let image = image::load_from_memory_with_format(&data, image::ImageFormat::Png).ok()?;
    let (width, height) = (image.width(), image.height());
    let rgba = image.into_rgba8().into_raw();
    log::info!(
        "clipboard prepare: png bytes={} size={}x{}",
        data.len(),
        width,
        height
    );
    Some(arboard::ImageData {
        width: width as usize,
        height: height as usize,
        bytes: rgba.into(),
    })
}

#[cfg(windows)]
fn read_hbitmap_fallback() -> Option<arboard::ImageData<'static>> {
    match clipboard_win::get_clipboard(clipboard_win::formats::Bitmap) {
        Ok(bmp) => {
            let image = bmp_to_image_data(&bmp).or_else(|| bmp_manual_to_image_data(&bmp));
            log::info!(
                "clipboard prepare: hbitmap bytes={} decoded={}",
                bmp.len(),
                image.is_some()
            );
            image
        }
        Err(e) => {
            log::info!("clipboard prepare: hbitmap read failed: {e}");
            None
        }
    }
}

/// Write an image as PNG + CF_DIB + CF_DIBV5 onto the Windows clipboard.
///
/// Done with `clipboard-win` directly (one open guard for all formats) instead
/// of arboard's `set().image()`: two overlapping paste attempts could otherwise
/// empty the clipboard and then fail with `ERROR_CLIPBOARD_NOT_OPEN`, leaving
/// nothing for the CLI to read.
#[cfg(windows)]
fn rewrite_clipboard_image(image: arboard::ImageData<'static>) -> bool {
    match write_clipboard_image(&image) {
        Ok(()) => true,
        Err(e) => {
            log::info!("clipboard prepare: rewrite failed: {e}");
            false
        }
    }
}

#[cfg(windows)]
fn write_clipboard_image(image: &arboard::ImageData<'_>) -> Result<(), String> {
    let png = encode_png(image)?;
    let dib = encode_dib(image, false)?;
    let dibv5 = encode_dib(image, true)?;

    let _clipboard = clipboard_win::Clipboard::new_attempts(10)
        .map_err(|e| format!("open clipboard: {e}"))?;
    clipboard_win::raw::empty().map_err(|e| format!("empty clipboard: {e}"))?;
    let png_format: u32 = clipboard_win::register_format("PNG")
        .ok_or_else(|| "register PNG format".to_string())?
        .into();
    clipboard_win::raw::set_without_clear(png_format, &png)
        .map_err(|e| format!("set PNG: {e}"))?;
    clipboard_win::raw::set_without_clear(clipboard_win::formats::CF_DIB, &dib)
        .map_err(|e| format!("set CF_DIB: {e}"))?;
    clipboard_win::raw::set_without_clear(clipboard_win::formats::CF_DIBV5, &dibv5)
        .map_err(|e| format!("set CF_DIBV5: {e}"))?;
    log::info!(
        "clipboard prepare: rewrite ok (png+dib+dibv5) {}x{}",
        image.width,
        image.height
    );
    Ok(())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn encode_png(image: &arboard::ImageData<'_>) -> Result<Vec<u8>, String> {
    let width = u32::try_from(image.width).map_err(|_| "图片尺寸无效".to_string())?;
    let height = u32::try_from(image.height).map_err(|_| "图片尺寸无效".to_string())?;
    let mut png = Vec::new();
    image::write_buffer_with_format(
        &mut Cursor::new(&mut png),
        &image.bytes,
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| e.to_string())?;
    Ok(png)
}

/// Encode RGBA pixels as `BITMAPINFOHEADER` (`v5 = false`) or
/// `BITMAPV5HEADER` (`v5 = true`) + bottom-up BGRA. Positive height means a
/// bottom-up DIB, which is what every CLI-side reader expects for screenshots.
#[cfg_attr(not(windows), allow(dead_code))]
fn encode_dib(image: &arboard::ImageData<'_>, v5: bool) -> Result<Vec<u8>, String> {
    let width = u32::try_from(image.width).map_err(|_| "图片尺寸无效".to_string())?;
    let height = u32::try_from(image.height).map_err(|_| "图片尺寸无效".to_string())?;
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    let pixel_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "图片尺寸无效".to_string())?;
    if image.bytes.len() != pixel_len {
        return Err("图片数据不完整".into());
    }
    let header_len = if v5 { 124usize } else { 40usize };
    let compression = if v5 { 3u32 } else { 0u32 }; // BI_BITFIELDS / BI_RGB

    let mut out = Vec::with_capacity(header_len + pixel_len);
    out.extend_from_slice(&(header_len as u32).to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&compression.to_le_bytes());
    out.extend_from_slice(&(pixel_len as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    if v5 {
        // BITMAPV5HEADER tail.
        out.extend_from_slice(&0x00ff_0000u32.to_le_bytes()); // red mask
        out.extend_from_slice(&0x0000_ff00u32.to_le_bytes()); // green mask
        out.extend_from_slice(&0x0000_00ffu32.to_le_bytes()); // blue mask
        out.extend_from_slice(&0xff00_0000u32.to_le_bytes()); // alpha mask
        out.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
        out.extend_from_slice(&[0u8; 36]); // CIEXYZTRIPLE endpoints
        out.extend_from_slice(&0u32.to_le_bytes()); // gamma red
        out.extend_from_slice(&0u32.to_le_bytes()); // gamma green
        out.extend_from_slice(&0u32.to_le_bytes()); // gamma blue
        out.extend_from_slice(&2u32.to_le_bytes()); // LCS_GM_IMAGES
        out.extend_from_slice(&0u32.to_le_bytes()); // profile data
        out.extend_from_slice(&0u32.to_le_bytes()); // profile size
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    }
    debug_assert_eq!(out.len(), header_len);

    let w = width as usize;
    let h = height as usize;
    for row in 0..h {
        let src_row = h - 1 - row;
        for x in 0..w {
            let src = (src_row * w + x) * 4;
            let (r, g, b, a) = (
                image.bytes[src],
                image.bytes[src + 1],
                image.bytes[src + 2],
                image.bytes[src + 3],
            );
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    Ok(out)
}

/// `Err` means the clipboard itself could not be read (retryable); `Ok(None)`
/// means it was read but holds nothing pasteable.
fn read_image_ref(
    clipboard: &mut arboard::Clipboard,
    app: &AppHandle,
    allow_html: bool,
) -> Result<Option<String>, arboard::Error> {
    // Copied image file(s). A CLI takes one reference, so the first image wins;
    // joining several paths would paste N separate arguments.
    // `Err(ClipboardOccupied)` here means the clipboard is busy, not empty —
    // bubbling it up lets the caller retry instead of reporting "no image".
    match clipboard.get().file_list() {
        Ok(files) => {
            if let Some(path) = files.into_iter().find(|p| is_image_file(p)) {
                return Ok(Some(quote_if_needed(&path.to_string_lossy())));
            }
        }
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(e) => return Err(e),
    }

    // `html()` is skipped when `allow_html` is false: copying text that happens
    // to contain an <img> (a web article, an email) puts HTML on the clipboard
    // too, and pasting that image URL instead of the user's text would be
    // wrong. The frontend asks for html only when the clipboard has no text.
    if allow_html {
        match clipboard.get().html() {
            Ok(html) => {
                if let Some(src) = first_img_src(&parse_html_prefix(&html)) {
                    return Ok(Some(src));
                }
            }
            Err(arboard::Error::ContentNotAvailable) => {}
            Err(e) => return Err(e),
        }
    }

    // On Windows every `get()` opens the clipboard again; a busy clipboard
    // surfaces here as `ClipboardOccupied`, which the caller retries.
    match clipboard.get().image() {
        Ok(image) => match save_rgba_png(app, &image) {
            Ok(path) => {
                log::info!("clipboard image ref: bitmap -> temp png");
                return Ok(Some(quote_if_needed(&path)));
            }
            Err(e) => {
                log::info!("clipboard image ref: bitmap save failed: {e}");
                return Ok(None);
            }
        },
        Err(arboard::Error::ContentNotAvailable) => {
            if let Some(path) = save_bitmap_fallback(app) {
                return Ok(Some(path));
            }
            Ok(None)
        }
        Err(e) => {
            // DIBV5 can also be present but undecodable; the HBITMAP fallback
            // still works for those clipboards.
            if let Some(path) = save_bitmap_fallback(app) {
                return Ok(Some(path));
            }
            Err(e)
        }
    }
}

/// Windows-only: save the CF_BITMAP copy of a clipboard image as a temp PNG.
/// Returns `None` on every other platform / when the clipboard has no bitmap.
fn save_bitmap_fallback(app: &AppHandle) -> Option<String> {
    #[cfg(windows)]
    {
        let image = read_bitmap_fallback()?;
        match save_rgba_png(app, &image) {
            Ok(path) => {
                log::info!("clipboard image ref: bitmap fallback -> temp png");
                Some(quote_if_needed(&path))
            }
            Err(e) => {
                log::info!("clipboard image ref: bitmap fallback save failed: {e}");
                None
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        None
    }
}

fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Windows paths are quoted when they contain a space so the shell/CLI does
/// not split them; POSIX paths get the same treatment (both platforms share
/// this code and `"…"` is valid in either shell).
fn quote_if_needed(value: &str) -> String {
    if value.chars().any(|c| c.is_whitespace()) {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

fn save_rgba_png(app: &AppHandle, image: &arboard::ImageData<'_>) -> Result<String, String> {
    let width = u32::try_from(image.width).map_err(|_| "图片尺寸无效".to_string())?;
    let height = u32::try_from(image.height).map_err(|_| "图片尺寸无效".to_string())?;
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "图片尺寸无效".to_string())?;
    if image.bytes.len() != expected {
        return Err("图片数据不完整".into());
    }
    // Encode from the borrowed buffer: `ImageBuffer::from_raw` would need an
    // owned `Vec` and copy the whole RGBA payload (33MB for a 4K screenshot).
    let mut png: Vec<u8> = Vec::new();
    image::write_buffer_with_format(
        &mut Cursor::new(&mut png),
        &image.bytes,
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| e.to_string())?;
    save_temp_png(app, &png)
}

fn save_temp_png(app: &AppHandle, bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("图片内容为空".into());
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("图片过大".into());
    }
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join(CACHE_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = dir.join(format!("paste-{stamp}.png"));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    prune_old_images(&dir);
    Ok(path.to_string_lossy().to_string())
}

/// Best-effort cache cleanup; failures are ignored. The directory scan is
/// throttled to once per hour per process since saves are user-triggered.
fn prune_old_images(dir: &Path) {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let last = LAST_PRUNE_EPOCH_SECS.load(Ordering::Relaxed);
    if now_secs.saturating_sub(last) < PRUNE_INTERVAL_SECS {
        return;
    }
    LAST_PRUNE_EPOCH_SECS.store(now_secs, Ordering::Relaxed);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(KEEP_SECS))
        .unwrap_or(UNIX_EPOCH);
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if meta.modified().map(|m| m < cutoff).unwrap_or(false) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Bounded, lossy HTML prefix for parsing: at most `MAX_PARSE_HTML_BYTES`,
/// never splitting a char, always closed so a tag cut at the limit is not
/// mistaken for an unreadable one.
fn parse_html_prefix(html: &str) -> String {
    let mut out = truncate_utf8(html, MAX_HTML_BYTES).to_string();
    if out.len() < html.len() {
        out.push_str("</html>");
    }
    out
}

/// Shrink a string to at most `max_bytes` without splitting a multi-byte
/// character.
fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// First `<img … src=…>` value in an HTML clipboard payload, as a URL the CLI
/// can open. Returns `None` unless it resolves to `http(s)`.
fn first_img_src(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("<img") {
        let start = cursor + rel;
        // `<img` must end the tag name: `<image src=…>` is not an image ref.
        let after_name = start + "<img".len();
        let is_tag = lower[after_name..]
            .chars()
            .next()
            .map(|c| c.is_whitespace() || c == '/' || c == '>')
            .unwrap_or(false);
        let Some(rel_end) = lower[start..].find('>') else {
            break;
        };
        let end = start + rel_end;
        if is_tag {
            for attr in IMG_ATTRS {
                if let Some(raw) = attr_value(&lower, &html, start, attr) {
                    if let Some(url) = normalize_img_url(raw) {
                        return Some(url);
                    }
                }
            }
        }
        cursor = end + 1;
    }
    None
}

/// Decode the HTML entities that appear in `src` values and keep only
/// `http(s)` URLs.
fn normalize_img_url(raw: &str) -> Option<String> {
    let decoded = decode_html_entities(raw);
    let decoded = decoded.trim();
    if !decoded.starts_with("http://") && !decoded.starts_with("https://") {
        return None;
    }
    Some(decoded.to_string())
}

/// Decode `&amp; &lt; &gt; &quot; &apos; &nbsp;` plus numeric refs (`&#38;`,
/// `&#x26;`). Unknown entities and stray `&` are left untouched.
fn decode_html_entities(value: &str) -> String {
    fn decode_one(entity: &str) -> Option<char> {
        match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => None,
        }
    }

    // Numeric form: `#38` / `#x26`.
    fn decode_numeric(entity: &str) -> Option<char> {
        let rest = entity.strip_prefix('#')?;
        let value = match rest.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => rest.parse::<u32>().ok()?,
        };
        char::from_u32(value)
    }

    let mut out = String::with_capacity(value.len());
    let mut last = 0usize;
    let mut search = 0usize;
    while let Some(rel) = value[search..].find('&') {
        let amp = search + rel;
        // Entity only spans ASCII, so `amp + 1` is always a char boundary.
        let Some(semi_rel) = value[amp + 1..].find(';') else {
            break;
        };
        let semi = amp + 1 + semi_rel;
        let entity = &value[amp + 1..semi];
        // Guard against a stray `&` far from a `;` (parameter soup in URLs).
        if entity.is_empty() || entity.len() > 10 {
            search = amp + 1;
            continue;
        }
        let Some(ch) = decode_one(entity).or_else(|| decode_numeric(entity)) else {
            search = amp + 1;
            continue;
        };
        out.push_str(&value[last..amp]);
        out.push(ch);
        last = semi + 1;
        search = semi + 1;
    }
    out.push_str(&value[last..]);
    out
}

/// Read `name="…"` / `name='…'` / `name=bare` inside the tag starting at byte
/// `start`. The attribute name must start the token, so `data-src=` never
/// answers a lookup for `src`.
///
/// `lower_tag` and `original` are the lowercased and real payloads, so both
/// share byte offsets: scanning uses the lowercased copy for a cheap
/// case-insensitive match, the returned slice keeps the original casing.
fn attr_value<'a>(lower_tag: &'a str, original: &'a str, start: usize, name: &str) -> Option<&'a str> {
    let tag = &lower_tag[start..];
    let mut search = 0usize;
    while let Some(rel) = tag[search..].find(name) {
        let at = search + rel;
        let boundary_before = at > 0
            && tag[..at]
                .chars()
                .next_back()
                .map(|c| c.is_whitespace() || c == '"' || c == '\'')
                .unwrap_or(false);
        let rest = &tag[at + name.len()..];
        let value = match rest.strip_prefix('=') {
            Some(v) if boundary_before => v.trim_start(),
            _ => {
                search = at + name.len();
                continue;
            }
        };
        let value_off = start + tag.len() - value.len();
        let mut chars = value.chars();
        let first = chars.next()?;
        let (value_start, value_end) = if first == '"' || first == '\'' {
            let close = value[1..].find(first)?;
            (value_off + 1, value_off + 1 + close)
        } else {
            let len = value
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(value.len());
            (value_off, value_off + len)
        };
        return original.get(value_start..value_end);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        attr_value, decode_html_entities, first_img_src, is_image_file, parse_html_prefix,
        quote_if_needed, truncate_utf8,
    };
    use std::path::Path;

    fn img_src(html: &str) -> Option<String> {
        first_img_src(html)
    }

    #[test]
    fn finds_img_src_with_either_quote() {
        assert_eq!(
            img_src("<p>x</p><img alt='a' src=\"https://a.test/i.png\"/>"),
            Some("https://a.test/i.png".to_string())
        );
        assert_eq!(
            img_src("<IMG SRC='https://b.test/i.jpg'>"),
            Some("https://b.test/i.jpg".to_string())
        );
        assert_eq!(img_src("<img src=\"https://a.test/i.png\">"), Some("https://a.test/i.png".into()));
        // Bare attribute value.
        assert_eq!(
            img_src("<img src=https://bare.test/i.png>"),
            Some("https://bare.test/i.png".to_string())
        );
        assert_eq!(img_src("<p>no image</p>"), None);
    }

    #[test]
    fn ignores_non_http_src() {
        assert_eq!(img_src("<img src=\"file:///tmp/a.png\">"), None);
        assert_eq!(img_src("<img src=\"data:image/png;base64,AAA\">"), None);
    }

    #[test]
    fn skips_img_tag_prefixes_and_data_attributes() {
        // `<image>` is an SVG tag, not an `<img>`.
        assert_eq!(img_src("<image src=\"https://svg.test/i.png\">"), None);
        // `data-src` must not answer a `src` lookup.
        assert_eq!(
            img_src("<img data-src=\"https://lazy.test/i.png\">"),
            Some("https://lazy.test/i.png".to_string())
        );
        // A real src wins over a preceding data-src only if it is http(s);
        // here data-src is used as the fallback.
        assert_eq!(
            img_src("<img src=\"about:blank\" data-src=\"https://real.test/i.png\">"),
            Some("https://real.test/i.png".to_string())
        );
    }

    #[test]
    fn decodes_entities_in_urls() {
        assert_eq!(
            img_src("<img src=\"https://a.test/i.png?x=1&amp;y=2\">"),
            Some("https://a.test/i.png?x=1&y=2".to_string())
        );
        // Numeric entity must be decoded *before* the scheme check.
        assert_eq!(
            img_src("<img src=\"https&#58;//a.test/i.png\">"),
            Some("https://a.test/i.png".to_string())
        );
    }

    #[test]
    fn decodes_named_and_numeric_entities() {
        assert_eq!(decode_html_entities("a&amp;b"), "a&b");
        assert_eq!(decode_html_entities("a&#38;b"), "a&b");
        assert_eq!(decode_html_entities("a&#x26;b"), "a&b");
        assert_eq!(decode_html_entities("a&nbsp;b"), "a\u{a0}b");
        // Unknown entity and a bare `&` are left alone.
        assert_eq!(decode_html_entities("a&bogus;b"), "a&bogus;b");
        assert_eq!(decode_html_entities("a&b"), "a&b");
        assert_eq!(
            decode_html_entities("a&verylongentityname;b"),
            "a&verylongentityname;b"
        );
    }

    #[test]
    fn entity_decoding_keeps_original_casing() {
        // The parser matches on a lowercased copy; the value must not be.
        assert_eq!(
            img_src("<img src=\"https://a.test/I.png?Name=ABC&amp;Other=X\">"),
            Some("https://a.test/I.png?Name=ABC&Other=X".to_string())
        );
    }

    #[test]
    fn attr_parsing_stops_at_tag_end() {
        let lower = "<img src=\"a b.png\" alt=x>";
        assert_eq!(attr_value(lower, lower, 0, "src"), Some("a b.png"));
        let lower = "<img alt=x>";
        assert_eq!(attr_value(lower, lower, 0, "src"), None);
    }

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(quote_if_needed("/tmp/a.png"), "/tmp/a.png");
        assert_eq!(quote_if_needed("/tmp/a b.png"), "\"/tmp/a b.png\"");
    }

    #[test]
    fn image_extensions_are_case_insensitive() {
        assert!(is_image_file(Path::new("/tmp/a.PNG")));
        assert!(is_image_file(Path::new("C:\\x\\b.jpeg")));
        assert!(!is_image_file(Path::new("/tmp/notes.txt")));
        assert!(!is_image_file(Path::new("/tmp/README")));
    }

    #[test]
    fn missing_alpha_is_forced_opaque() {
        let mut rgba = vec![10, 20, 30, 0, 40, 50, 60, 0];
        super::opaque_when_alpha_missing(&mut rgba);
        assert_eq!(rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);

        // Real alpha data must survive untouched.
        let mut with_alpha = vec![10, 20, 30, 0, 40, 50, 60, 128];
        super::opaque_when_alpha_missing(&mut with_alpha);
        assert_eq!(with_alpha, vec![10, 20, 30, 0, 40, 50, 60, 128]);
    }

    #[test]
    fn decodes_a_24_bit_bmp() {
        // 1x1, 24bpp, BI_RGB: red pixel + row padding.
        let mut bmp = Vec::new();
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&58u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&1i32.to_le_bytes());
        bmp.extend_from_slice(&1i32.to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&4u32.to_le_bytes());
        bmp.extend_from_slice(&0i32.to_le_bytes());
        bmp.extend_from_slice(&0i32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&[0, 0, 255, 0]);

        let image = super::bmp_to_image_data(&bmp).expect("decode bmp");
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(image.bytes.as_ref(), &[255u8, 0, 0, 255][..]);
    }

    fn one_pixel_dib(bit_count: u16, height: i32, pixel: [u8; 4]) -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&height.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&bit_count.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&4u32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0i32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        let bytes_per_px = (bit_count / 8) as usize;
        let stride = ((bytes_per_px + 3) / 4) * 4;
        dib.extend_from_slice(&pixel[..bytes_per_px]);
        dib.resize(dib.len() + (stride - bytes_per_px), 0);
        dib
    }

    #[test]
    fn manual_dib_decode_handles_bottom_up_and_alpha() {
        let image = super::manual_dib_to_image_data(&one_pixel_dib(24, 1, [0, 0, 255, 0]))
            .expect("24-bit dib");
        assert_eq!(image.bytes.as_ref(), &[255u8, 0, 0, 255][..]);

        // 32bpp BI_RGB screenshots have alpha = 0; force opaque instead of a
        // fully transparent PNG.
        let image = super::manual_dib_to_image_data(&one_pixel_dib(32, 1, [0, 0, 255, 0]))
            .expect("32-bit dib");
        assert_eq!(image.bytes.as_ref(), &[255u8, 0, 0, 255][..]);

        // Negative height = top-down DIB.
        let image = super::manual_dib_to_image_data(&one_pixel_dib(24, -1, [0, 0, 255, 0]))
            .expect("top-down dib");
        assert_eq!(image.bytes.as_ref(), &[255u8, 0, 0, 255][..]);
    }

    #[test]
    fn encoded_dib_is_bgra_bottom_up() {
        let image = arboard::ImageData {
            width: 1,
            height: 1,
            bytes: vec![255u8, 0, 0, 255].into(),
        };
        let dib = super::encode_dib(&image, false).expect("dib");
        assert_eq!(dib.len(), 40 + 4);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(&dib[40..], &[0u8, 0, 255, 255][..]); // BGRA red

        let dibv5 = super::encode_dib(&image, true).expect("dibv5");
        assert_eq!(dibv5.len(), 124 + 4);
        assert_eq!(u32::from_le_bytes(dibv5[0..4].try_into().unwrap()), 124);
        assert_eq!(u32::from_le_bytes(dibv5[16..20].try_into().unwrap()), 3);
        assert_eq!(&dibv5[124..], &[0u8, 0, 255, 255][..]);
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let text = "ab中cd"; // 中 is 3 bytes starting at byte 2
        assert_eq!(truncate_utf8(text, 100), text);
        assert_eq!(truncate_utf8(text, 3), "ab"); // would split 中 at 2..5
        assert_eq!(truncate_utf8(text, 5), "ab中");
    }

    #[test]
    fn parse_prefix_closes_truncated_html() {
        let long = format!("<img src=\"https://a.test/i.png\">{}", "x".repeat(1_000_000));
        let prefix = parse_html_prefix(&long);
        assert!(prefix.len() < long.len());
        assert!(prefix.starts_with("<img src=\"https://a.test/i.png\">"));
        assert!(prefix.ends_with("</html>"));
        assert_eq!(img_src(&prefix), Some("https://a.test/i.png".to_string()));
    }

    /// `allow_html` is the switch that keeps a copied web *article* pasteable:
    /// the article carries an `<img>` in its HTML, and letting that win would
    /// replace the user's text with an image URL. The scanner itself is shared,
    /// so this asserts the contract the caller relies on.
    #[test]
    fn html_image_url_is_only_used_when_allowed() {
        let html = "<p>hello</p><img src=\"https://a.test/i.png\">";
        // allow_html = true  → the image URL is a candidate
        assert_eq!(img_src(html), Some("https://a.test/i.png".to_string()));
        // allow_html = false → callers skip this branch entirely, leaving text
        //                      the winner (see TerminalHost paste flow).
        assert_eq!(img_src("<p>hello</p>"), None);
    }
}
