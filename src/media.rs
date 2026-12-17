//! Media discovery: classification, natural sorting, filtering and the
//! background folder scanner.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::SystemTime;

use crossbeam_channel::{unbounded, Receiver};

use crate::i18n::Language;

/// Image file extensions (lower-case, without dot).
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jfif", "jpe", "png", "apng", "gif", "webp", "bmp", "ico", "tif", "tiff",
    "tga", "qoi", "ppm", "pgm", "pbm", "avif", "heic", "heif", "jxl",
];

/// Video file extensions (lower-case, without dot).
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "avi", "wmv", "flv", "m4v", "mpg", "mpeg", "ts", "m2ts",
    "mts", "3gp", "ogv",
];

/// Image formats that the pure-Rust `image` crate cannot decode in this build
/// and are therefore routed directly to the local `ffmpeg` fallback.
pub const FFMPEG_ONLY_IMAGE_EXTENSIONS: &[&str] = &["avif", "heic", "heif", "jxl"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Image,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaItem {
    pub path: PathBuf,
    pub name: String,
    /// Lower-case extension without the dot.
    pub ext: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl MediaItem {
    /// Builds an item from a path, reading its metadata. Returns `None` if the
    /// path is not a supported media file.
    pub fn from_path(path: &Path) -> Option<Self> {
        let kind = classify(path)?;
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some(Self {
            path: path.to_path_buf(),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ext: extension_lower(path).unwrap_or_default(),
            kind,
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    pub fn is_video(&self) -> bool {
        self.kind == MediaKind::Video
    }

    pub fn is_image(&self) -> bool {
        self.kind == MediaKind::Image
    }
}

fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

/// Classifies a path by its extension.
pub fn classify(path: &Path) -> Option<MediaKind> {
    let ext = extension_lower(path)?;
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Image)
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else {
        None
    }
}

/// Natural ("human") alphanumeric comparison without per-call heap allocations:
/// digit runs are compared by numeric value, everything else case-insensitively. `img2 < img10`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ba = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);

    while i < ba.len() && j < bb.len() {
        if ba[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let si = i;
            while i < ba.len() && ba[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let ra = &ba[si..i];
            let rb = &bb[sj..j];
            let ta = &ra[ra.iter().position(|&c| c != b'0').unwrap_or(ra.len())..];
            let tb = &rb[rb.iter().position(|&c| c != b'0').unwrap_or(rb.len())..];
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if ord != Ordering::Equal {
                return ord;
            }
            let ord = ra.len().cmp(&rb.len());
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ca = a[i..].chars().next().expect("valid utf8");
            let cb = b[j..].chars().next().expect("valid utf8");
            i += ca.len_utf8();
            j += cb.len_utf8();
            let ord = ca.to_lowercase().cmp(cb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
    }

    (i < ba.len())
        .cmp(&(j < bb.len()))
        // Deterministic tie-breaker for strings differing only by case.
        .then_with(|| a.cmp(b))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Size,
    Type,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Modified, SortKey::Size, SortKey::Type];

    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (SortKey::Name, Language::En) => "Name",
            (SortKey::Name, Language::Es) => "Nombre",
            (SortKey::Modified, Language::En) => "Date",
            (SortKey::Modified, Language::Es) => "Fecha",
            (SortKey::Size, Language::En) => "Size",
            (SortKey::Size, Language::Es) => "Tamaño",
            (SortKey::Type, Language::En) => "Type",
            (SortKey::Type, Language::Es) => "Tipo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Images,
    Videos,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Images, Filter::Videos];

    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (Filter::All, Language::En) => "All",
            (Filter::All, Language::Es) => "Todos",
            (Filter::Images, Language::En) => "Images",
            (Filter::Images, Language::Es) => "Imágenes",
            (Filter::Videos, Language::En) => "Videos",
            (Filter::Videos, Language::Es) => "Vídeos",
        }
    }

    pub fn accepts(self, kind: MediaKind) -> bool {
        match self {
            Filter::All => true,
            Filter::Images => kind == MediaKind::Image,
            Filter::Videos => kind == MediaKind::Video,
        }
    }
}

/// Sorts items in place.
pub fn sort_items(items: &mut [MediaItem], key: SortKey, ascending: bool) {
    items.sort_by(|a, b| {
        let ord = match key {
            SortKey::Name => natural_cmp(&a.name, &b.name),
            SortKey::Modified => a
                .modified
                .cmp(&b.modified)
                .then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Size => a.size.cmp(&b.size).then_with(|| natural_cmp(&a.name, &b.name)),
            SortKey::Type => a
                .ext
                .cmp(&b.ext)
                .then_with(|| natural_cmp(&a.name, &b.name)),
        };
        if ascending {
            ord
        } else {
            ord.reverse()
        }
    });
}

/// Returns the indices of the items that pass the kind filter and the
/// case-insensitive file-name search.
pub fn filter_indices(items: &[MediaItem], filter: Filter, query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| filter.accepts(it.kind))
        .filter(|(_, it)| q.is_empty() || it.name.to_lowercase().contains(&q))
        .map(|(i, _)| i)
        .collect()
}

fn item_from_parts(
    path: PathBuf,
    is_file: bool,
    size: u64,
    modified: Option<SystemTime>,
) -> Option<MediaItem> {
    if !is_file {
        return None;
    }
    let kind = classify(&path)?;
    Some(MediaItem {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ext: extension_lower(&path).unwrap_or_default(),
        path,
        kind,
        size,
        modified,
    })
}

/// Synchronously scans a folder for supported media files (unsorted).
pub fn scan_folder(dir: &Path, recursive: bool) -> Vec<MediaItem> {
    let mut out = Vec::new();
    if recursive {
        for entry in walkdir::WalkDir::new(dir).follow_links(false).into_iter().flatten() {
            if entry.file_type().is_file() && classify(entry.path()).is_some() {
                if let Ok(meta) = entry.metadata() {
                    if let Some(item) = item_from_parts(
                        entry.into_path(),
                        meta.is_file(),
                        meta.len(),
                        meta.modified().ok(),
                    ) {
                        out.push(item);
                    }
                }
            }
        }
    } else if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if classify(&p).is_none() {
                continue;
            }
            if let Ok(ft) = entry.file_type() {
                if !ft.is_file() {
                    continue;
                }
            }
            if let Ok(meta) = entry.metadata() {
                if let Some(item) =
                    item_from_parts(p, meta.is_file(), meta.len(), meta.modified().ok())
                {
                    out.push(item);
                }
            }
        }
    }
    out
}

/// Result of a background scan.
#[derive(Debug)]
pub struct ScanResult {
    pub generation: u64,
    pub dir: PathBuf,
    pub items: Vec<MediaItem>,
}

/// Spawns a background scan thread; the UI polls the returned receiver.
/// The result is already sorted with the requested sort key.
pub fn spawn_scan(
    dir: PathBuf,
    recursive: bool,
    generation: u64,
    key: SortKey,
    ascending: bool,
) -> Receiver<ScanResult> {
    let (tx, rx) = unbounded();
    thread::Builder::new()
        .name("fuw-scan".into())
        .spawn(move || {
            let mut items = scan_folder(&dir, recursive);
            sort_items(&mut items, key, ascending);
            let _ = tx.send(ScanResult {
                generation,
                dir,
                items,
            });
        })
        .expect("failed to spawn scanner thread");
    rx
}

/// Human readable byte size.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Formats seconds as `h:mm:ss` / `m:ss`.
pub fn format_time(secs: f64) -> String {
    let s = if secs.is_finite() && secs > 0.0 { secs as u64 } else { 0 };
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Formats seconds with millisecond precision (`h:mm:ss.mmm` / `m:ss.mmm`).
pub fn format_time_ms(secs: f64) -> String {
    let total_ms = if secs.is_finite() && secs > 0.0 {
        (secs * 1000.0).round() as u64
    } else {
        0
    };
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let (h, m, s) = (total_s / 3600, (total_s / 60) % 60, total_s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{ms:03}")
    } else {
        format!("{m}:{s:02}.{ms:03}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["img10", "IMG_003", "img2", "img1"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["img1", "img2", "img10", "IMG_003"]);
    }

    #[test]
    fn natural_leading_zeros() {
        assert_eq!(natural_cmp("IMG_003", "IMG_10"), Ordering::Less);
        assert_eq!(natural_cmp("a01", "a1"), Ordering::Greater);
        assert_eq!(natural_cmp("abc", "ABC"), "abc".cmp("ABC"));
        assert_eq!(natural_cmp("a", "a1"), Ordering::Less);
    }

    #[test]
    fn classification() {
        assert_eq!(classify(Path::new("a.JPG")), Some(MediaKind::Image));
        assert_eq!(classify(Path::new("a.jfif")), Some(MediaKind::Image));
        assert_eq!(classify(Path::new("a.heic")), Some(MediaKind::Image));
        assert_eq!(classify(Path::new("a.mkv")), Some(MediaKind::Video));
        assert_eq!(classify(Path::new("a.m2ts")), Some(MediaKind::Video));
        assert_eq!(classify(Path::new("a.txt")), None);
        assert_eq!(classify(Path::new("noext")), None);
    }

    #[test]
    fn formatting() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_time(65.0), "1:05");
        assert_eq!(format_time(3725.0), "1:02:05");
        assert_eq!(format_time_ms(0.0), "0:00.000");
        assert_eq!(format_time_ms(14.32), "0:14.320");
        assert_eq!(format_time_ms(3912.04), "1:05:12.040");
    }
}
