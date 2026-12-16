//! Lightweight, offline-only EXIF metadata extraction for still images.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use exif::{In, Reader, Tag};

/// Extracts human-readable EXIF fields in Spanish for the Info drawer.
/// Returns an empty list gracefully when the file has no EXIF metadata.
pub fn read_exif(path: &Path) -> Vec<(String, String)> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    let Ok(exif_data) = Reader::new().read_from_container(&mut reader) else {
        return Vec::new();
    };

    let tags: &[(Tag, &str)] = &[
        (Tag::Make, "Fabricante"),
        (Tag::Model, "Cámara"),
        (Tag::LensModel, "Objetivo"),
        (Tag::DateTimeOriginal, "Fecha original"),
        (Tag::ExposureTime, "Exposición"),
        (Tag::FNumber, "Apertura"),
        (Tag::PhotographicSensitivity, "ISO"),
        (Tag::FocalLength, "Distancia focal"),
        (Tag::FocalLengthIn35mmFilm, "Focal eq. 35 mm"),
        (Tag::Orientation, "Orientación"),
    ];

    let mut out = Vec::new();
    for (tag, label) in tags {
        if let Some(field) = exif_data.get_field(*tag, In::PRIMARY) {
            let val = field.display_value().with_unit(&exif_data).to_string();
            let trimmed = val.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                out.push(((*label).to_string(), trimmed.to_string()));
            }
        }
    }
    out
}
