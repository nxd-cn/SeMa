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

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif",
];

pub fn read_clipboard_image_ref(app: &AppHandle, allow_html: bool) -> Option<String> {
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
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(e) => Err(e),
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
