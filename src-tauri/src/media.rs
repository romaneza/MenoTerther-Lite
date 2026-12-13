//! Media helpers: file classification, embedded-JPEG extraction from RAW files,
//! EXIF reading and thumbnail generation.

use serde::Serialize;
use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Jpeg,
    Raw,
    Heif,
    Other,
}

pub const RAW_EXTS: &[&str] = &[
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "rw2", "raw", "orf", "raf", "dng", "pef",
];

pub fn classify(path: &Path) -> Kind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" => Kind::Jpeg,
        "heif" | "heic" | "hif" => Kind::Heif,
        e if RAW_EXTS.contains(&e) => Kind::Raw,
        _ => Kind::Other,
    }
}

/// True when a JPEG file ends with the EOI marker (FF D9), ignoring trailing zero padding.
pub fn jpeg_looks_complete(path: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = File::open(path) else { return false };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return false };
    if len < 4 {
        return false;
    }
    let tail = len.min(4096);
    if f.seek(SeekFrom::End(-(tail as i64))).is_err() {
        return false;
    }
    let mut buf = vec![0u8; tail as usize];
    if f.read_exact(&mut buf).is_err() {
        return false;
    }
    let mut end = buf.len();
    while end > 0 && buf[end - 1] == 0 {
        end -= 1;
    }
    end >= 2 && buf[end - 2] == 0xFF && buf[end - 1] == 0xD9
}

/// Parse a JPEG stream starting at `start` (which must point at FF D8).
/// Returns (end_offset_exclusive, width, height) when a complete baseline/progressive frame is found.
fn parse_jpeg_at(data: &[u8], start: usize) -> Option<(usize, u32, u32)> {
    let n = data.len();
    let mut i = start + 2;
    let mut dims: Option<(u32, u32)> = None;
    loop {
        // find marker
        if i >= n || data[i] != 0xFF {
            return None;
        }
        while i < n && data[i] == 0xFF {
            i += 1;
        }
        if i >= n {
            return None;
        }
        let marker = data[i];
        i += 1;
        match marker {
            0xD9 => {
                let (w, h) = dims?;
                return Some((i, w, h));
            }
            0xD0..=0xD7 | 0x01 => continue,
            0xDA => {
                if i + 2 > n {
                    return None;
                }
                let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                i += len;
                // entropy-coded data: scan for a marker that is not stuffing or RST
                loop {
                    if i + 1 >= n {
                        return None;
                    }
                    if data[i] == 0xFF {
                        let m = data[i + 1];
                        if m == 0x00 || (0xD0..=0xD7).contains(&m) || m == 0xFF {
                            i += if m == 0xFF { 1 } else { 2 };
                            continue;
                        }
                        break; // next real marker at i
                    }
                    i += 1;
                }
            }
            _ => {
                if i + 2 > n {
                    return None;
                }
                let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                if len < 2 {
                    return None;
                }
                if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && i + 7 <= n {
                    let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
                    let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                    if dims.is_none() {
                        dims = Some((w, h));
                    }
                }
                i += len;
            }
        }
    }
}

/// Find the largest embedded JPEG inside a RAW (or any) file. Works for CR2, CR3, NEF, ARW,
/// RW2, ORF, RAF, DNG and others, since all of them embed at least one JPEG preview.
pub fn extract_largest_jpeg(data: &[u8]) -> Option<&[u8]> {
    let mut best: Option<(usize, usize, u64)> = None;
    let mut i = 0usize;
    let n = data.len();
    while i + 3 < n {
        // fast search for FF D8 FF
        match memchr_ff(&data[i..]) {
            Some(off) => i += off,
            None => break,
        }
        if i + 3 < n && data[i + 1] == 0xD8 && data[i + 2] == 0xFF {
            if let Some((end, w, h)) = parse_jpeg_at(data, i) {
                let area = w as u64 * h as u64;
                if area > 0 && best.map_or(true, |(_, _, a)| area > a) {
                    best = Some((i, end, area));
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    best.map(|(s, e, _)| &data[s..e])
}

fn memchr_ff(hay: &[u8]) -> Option<usize> {
    hay.iter().position(|&b| b == 0xFF)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ExifInfo {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub exposure: Option<String>,
    pub fnumber: Option<String>,
    pub iso: Option<String>,
    pub focal: Option<String>,
    pub exposure_bias: Option<String>,
    pub datetime: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub orientation: Option<u32>,
}

impl ExifInfo {
    fn merge_missing(&mut self, o: ExifInfo) {
        macro_rules! m {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = o.$f; } )* };
        }
        m!(make, model, lens, exposure, fnumber, iso, focal, exposure_bias, datetime, width, height, orientation);
    }
    pub fn is_empty(&self) -> bool {
        self.make.is_none() && self.model.is_none() && self.exposure.is_none() && self.iso.is_none()
    }
}

fn exif_from(ex: &exif::Exif) -> ExifInfo {
    use exif::{In, Tag, Value};
    let s = |tag: Tag| -> Option<String> {
        let f = ex.get_field(tag, In::PRIMARY)?;
        let v = match &f.value {
            Value::Ascii(_) => f.display_value().to_string().trim_matches('"').trim().to_string(),
            _ => f.display_value().with_unit(ex).to_string(),
        };
        let v = v.trim().to_string();
        if v.is_empty() { None } else { Some(v) }
    };
    let u = |tag: Tag| -> Option<u32> { ex.get_field(tag, In::PRIMARY)?.value.get_uint(0) };
    let exposure = ex.get_field(Tag::ExposureTime, In::PRIMARY).and_then(|f| match &f.value {
        Value::Rational(r) if !r.is_empty() && r[0].denom != 0 => {
            let v = r[0].num as f64 / r[0].denom as f64;
            Some(if v >= 1.0 { format!("{}s", trim_float(v)) } else { format!("1/{}s", (1.0 / v).round()) })
        }
        _ => None,
    });
    let fnumber = ex.get_field(Tag::FNumber, In::PRIMARY).and_then(|f| match &f.value {
        Value::Rational(r) if !r.is_empty() && r[0].denom != 0 => {
            Some(format!("f/{}", trim_float(r[0].num as f64 / r[0].denom as f64)))
        }
        _ => None,
    });
    let focal = ex.get_field(Tag::FocalLength, In::PRIMARY).and_then(|f| match &f.value {
        Value::Rational(r) if !r.is_empty() && r[0].denom != 0 => {
            Some(format!("{} mm", trim_float(r[0].num as f64 / r[0].denom as f64)))
        }
        _ => None,
    });
    let iso = u(Tag::PhotographicSensitivity).map(|v| v.to_string());
    ExifInfo {
        make: s(Tag::Make),
        model: s(Tag::Model),
        lens: s(Tag::LensModel),
        exposure,
        fnumber,
        iso,
        focal,
        exposure_bias: ex.get_field(Tag::ExposureBiasValue, In::PRIMARY).and_then(|f| match &f.value {
            Value::SRational(r) if !r.is_empty() && r[0].denom != 0 => {
                let v = r[0].num as f64 / r[0].denom as f64;
                Some(if v.abs() < 0.05 { "0 EV".to_string() } else { format!("{:+.1} EV", v) })
            }
            _ => None,
        }),
        datetime: s(Tag::DateTimeOriginal).or_else(|| s(Tag::DateTime)),
        width: u(Tag::PixelXDimension).or_else(|| u(Tag::ImageWidth)),
        height: u(Tag::PixelYDimension).or_else(|| u(Tag::ImageLength)),
        orientation: u(Tag::Orientation),
    }
}

fn trim_float(v: f64) -> String {
    let s = format!("{:.1}", v);
    s.trim_end_matches(".0").to_string()
}

pub fn exif_from_bytes(data: &[u8]) -> Option<ExifInfo> {
    let ex = exif::Reader::new().read_from_container(&mut Cursor::new(data)).ok()?;
    Some(exif_from(&ex))
}

/// Canon CR3 stores EXIF as TIFF blobs inside CMT1 (IFD0) and CMT2 (Exif IFD) boxes.
fn exif_from_cr3(data: &[u8]) -> Option<ExifInfo> {
    let head = &data[..data.len().min(256 * 1024)];
    let mut out = ExifInfo::default();
    let mut found = false;
    for tag in [b"CMT1", b"CMT2"] {
        if let Some(pos) = head.windows(4).position(|w| w == tag) {
            if pos < 4 {
                continue;
            }
            let size = u32::from_be_bytes([head[pos - 4], head[pos - 3], head[pos - 2], head[pos - 1]]) as usize;
            let start = pos + 4;
            let end = (pos - 4 + size).min(data.len());
            if end > start {
                if let Ok(ex) = exif::Reader::new().read_raw(data[start..end].to_vec()) {
                    out.merge_missing(exif_from(&ex));
                    found = true;
                }
            }
        }
    }
    found.then_some(out)
}

pub fn read_exif(path: &Path, file_bytes: Option<&[u8]>, preview_jpeg: Option<&[u8]>) -> ExifInfo {
    let mut info = ExifInfo::default();
    if let Some(data) = file_bytes {
        if let Some(e) = exif_from_bytes(data) {
            info.merge_missing(e);
        }
        if info.is_empty() && data.len() > 12 && &data[4..8] == b"ftyp" {
            if let Some(e) = exif_from_cr3(data) {
                info.merge_missing(e);
            }
        }
    } else if let Ok(f) = File::open(path) {
        if let Ok(ex) = exif::Reader::new().read_from_container(&mut BufReader::new(f)) {
            info.merge_missing(exif_from(&ex));
        }
    }
    if let Some(p) = preview_jpeg {
        if let Some(e) = exif_from_bytes(p) {
            info.merge_missing(e);
        }
    }
    info
}

fn apply_orientation(img: image::DynamicImage, orientation: u32) -> image::DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Decode a JPEG, apply orientation and write a small thumbnail.
pub fn make_thumbnail(jpeg: &[u8], orientation: u32, out: &Path, max_edge: u32) -> Result<(), String> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
    let img = img.thumbnail(max_edge, max_edge);
    let img = apply_orientation(img, orientation);
    save_jpeg(&img, out, 82)
}

/// Re-encode a JPEG with the orientation baked in (used for RAW previews, whose embedded
/// JPEG usually carries no orientation tag of its own).
pub fn write_oriented_jpeg(jpeg: &[u8], orientation: u32, out: &Path) -> Result<(), String> {
    if orientation <= 1 || orientation > 8 {
        return std::fs::write(out, jpeg).map_err(|e| e.to_string());
    }
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
    save_jpeg(&apply_orientation(img, orientation), out, 92)
}

fn save_jpeg(img: &image::DynamicImage, out: &Path, quality: u8) -> Result<(), String> {
    let rgb = img.to_rgb8();
    let f = File::create(out).map_err(|e| e.to_string())?;
    let mut w = std::io::BufWriter::new(f);
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, quality);
    rgb.write_with_encoder(enc).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 100, 50]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .encode_image(&img)
            .unwrap();
        out
    }

    #[test]
    fn finds_largest_embedded_jpeg() {
        let small = tiny_jpeg(16, 8);
        let big = tiny_jpeg(64, 48);
        let mut blob = b"II*\0garbage\xFF\xD8\xFF broken".to_vec();
        blob.extend_from_slice(&small);
        blob.extend_from_slice(&[0u8; 100]);
        blob.extend_from_slice(&big);
        blob.extend_from_slice(b"trailer\xFF\xFF");
        let found = extract_largest_jpeg(&blob).expect("found");
        assert_eq!(found, &big[..]);
    }

    #[test]
    fn classify_ext() {
        assert_eq!(classify(Path::new("A.CR3")), Kind::Raw);
        assert_eq!(classify(Path::new("x.JPG")), Kind::Jpeg);
        assert_eq!(classify(Path::new("x.hif")), Kind::Heif);
        assert_eq!(classify(Path::new("x.mov")), Kind::Other);
    }

    #[test]
    fn jpeg_complete_check() {
        let dir = std::env::temp_dir().join("mp_test_complete");
        std::fs::create_dir_all(&dir).unwrap();
        let j = tiny_jpeg(10, 10);
        let p = dir.join("a.jpg");
        std::fs::write(&p, &j).unwrap();
        assert!(jpeg_looks_complete(&p));
        std::fs::write(&p, &j[..j.len() - 10]).unwrap();
        assert!(!jpeg_looks_complete(&p));
    }
}
