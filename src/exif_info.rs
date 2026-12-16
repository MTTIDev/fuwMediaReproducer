//! Lightweight, offline-only EXIF metadata extraction for still images.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use exif::{In, Reader, Tag};

use crate::i18n::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExifField {
    Make,
    Model,
    LensModel,
    DateTimeOriginal,
    ExposureTime,
    FNumber,
    Iso,
    FocalLength,
    FocalLength35mm,
    Orientation,
}

impl ExifField {
    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (ExifField::Make, Language::En) => "Manufacturer",
            (ExifField::Make, Language::Es) => "Fabricante",
            (ExifField::Model, Language::En) => "Camera",
            (ExifField::Model, Language::Es) => "Cámara",
            (ExifField::LensModel, Language::En) => "Lens",
            (ExifField::LensModel, Language::Es) => "Objetivo",
            (ExifField::DateTimeOriginal, Language::En) => "Date taken",
            (ExifField::DateTimeOriginal, Language::Es) => "Fecha original",
            (ExifField::ExposureTime, Language::En) => "Exposure",
            (ExifField::ExposureTime, Language::Es) => "Exposición",
            (ExifField::FNumber, Language::En) => "Aperture",
            (ExifField::FNumber, Language::Es) => "Apertura",
            (ExifField::Iso, _) => "ISO",
            (ExifField::FocalLength, Language::En) => "Focal length",
            (ExifField::FocalLength, Language::Es) => "Distancia focal",
            (ExifField::FocalLength35mm, Language::En) => "35 mm eq. focal",
            (ExifField::FocalLength35mm, Language::Es) => "Focal eq. 35 mm",
            (ExifField::Orientation, Language::En) => "Orientation",
            (ExifField::Orientation, Language::Es) => "Orientación",
        }
    }
}

/// Extracts human-readable EXIF fields for the Info drawer.
/// Returns an empty list gracefully when the file has no EXIF metadata.
pub fn read_exif(path: &Path) -> Vec<(ExifField, String)> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    let Ok(exif_data) = Reader::new().read_from_container(&mut reader) else {
        return Vec::new();
    };

    let tags: &[(Tag, ExifField)] = &[
        (Tag::Make, ExifField::Make),
        (Tag::Model, ExifField::Model),
        (Tag::LensModel, ExifField::LensModel),
        (Tag::DateTimeOriginal, ExifField::DateTimeOriginal),
        (Tag::ExposureTime, ExifField::ExposureTime),
        (Tag::FNumber, ExifField::FNumber),
        (Tag::PhotographicSensitivity, ExifField::Iso),
        (Tag::FocalLength, ExifField::FocalLength),
        (Tag::FocalLengthIn35mmFilm, ExifField::FocalLength35mm),
        (Tag::Orientation, ExifField::Orientation),
    ];

    let mut out = Vec::new();
    for (tag, field_kind) in tags {
        if let Some(field) = exif_data.get_field(*tag, In::PRIMARY) {
            let val = field.display_value().with_unit(&exif_data).to_string();
            let trimmed = val.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                out.push((*field_kind, trimmed.to_string()));
            }
        }
    }
    out
}
