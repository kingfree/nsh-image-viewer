// SPDX-License-Identifier: GPL-3.0-only
//! EXIF / XMP metadata extraction into flattened display rows.
//!
//! adapted from upstream src/app/metadata_extract.rs, src/ui/dialogs/exif.rs and
//! src/ui/dialogs/xmp.rs (nsh-image-viewer: egui-free service with friendly
//! labels, GPS composition and file dimensions; no UI code).

use std::fmt;
use std::io::BufReader;
use std::path::Path;

use exif::{In, Tag, Value};

/// Which metadata family a `TagRow` belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagGroup {
    /// Rows derived from the file itself (dimensions).
    File,
    /// EXIF / TIFF tags.
    Exif,
    /// EXIF GPS IFD tags (lat/long/altitude composites and remaining GPS tags).
    Gps,
    /// Interoperability IFD tags.
    Interop,
    /// XMP properties.
    Xmp,
}

impl TagGroup {
    /// Short display heading for the group.
    pub fn label(self) -> &'static str {
        match self {
            TagGroup::File => "File",
            TagGroup::Exif => "EXIF",
            TagGroup::Gps => "GPS",
            TagGroup::Interop => "Interoperability",
            TagGroup::Xmp => "XMP",
        }
    }
}

/// One flattened display row of a metadata table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRow {
    /// Metadata family the row belongs to.
    pub group: TagGroup,
    /// Stable raw key: EXIF tag name (e.g. `Make`, `ExposureTime`), GPS key
    /// (e.g. `GPS latitude`) or the cleaned XMP dotted path.
    pub key: String,
    /// Friendly display label (e.g. `Camera make`, `Date taken`, `Creator`).
    /// Falls back to the raw key for tags without a known label.
    pub label: String,
    /// Formatted value, ready to display or copy.
    pub value: String,
}

impl TagRow {
    fn new(
        group: TagGroup,
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            group,
            key: key.into(),
            label: label.into(),
            value: value.into(),
        }
    }
}

/// Error from `read_exif_rows` / `read_xmp` / `read_xmp_rows`.
#[derive(Debug)]
pub enum MetadataError {
    /// The file could not be opened or read.
    Io(std::io::Error),
    /// The container has no (readable) EXIF block.
    NoExifData,
    /// The file has no XMP packet, or it could not be parsed.
    NoXmpData,
    /// An XMP packet was found but could not be decoded.
    Parse(String),
}

impl fmt::Display for MetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetadataError::Io(e) => write!(f, "failed to read metadata: {e}"),
            MetadataError::NoExifData => write!(f, "no EXIF metadata"),
            MetadataError::NoXmpData => write!(f, "no XMP metadata"),
            MetadataError::Parse(e) => write!(f, "invalid XMP metadata: {e}"),
        }
    }
}

impl std::error::Error for MetadataError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MetadataError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for MetadataError {
    fn from(e: std::io::Error) -> Self {
        MetadataError::Io(e)
    }
}

/// Ordered EXIF label table. Order doubles as the display priority: the most
/// useful rows (identity, camera, lens, exposure, dates, dimensions, color)
/// come first; unknown tags follow in the order kamadak-exif reported them.
const EXIF_LABELS: &[(Tag, &str)] = &[
    (Tag::ImageDescription, "Description"),
    (Tag::Artist, "Artist"),
    (Tag::Copyright, "Copyright"),
    (Tag::Software, "Software"),
    (Tag::DateTimeOriginal, "Date taken"),
    (Tag::DateTimeDigitized, "Date digitized"),
    (Tag::DateTime, "File date/time"),
    (Tag::OffsetTimeOriginal, "Time zone offset (taken)"),
    (Tag::OffsetTimeDigitized, "Time zone offset (digitized)"),
    (Tag::OffsetTime, "Time zone offset"),
    (Tag::SubSecTimeOriginal, "Sub-second time"),
    (Tag::Make, "Camera make"),
    (Tag::Model, "Camera model"),
    (Tag::BodySerialNumber, "Camera serial number"),
    (Tag::LensMake, "Lens make"),
    (Tag::LensModel, "Lens model"),
    (Tag::LensSerialNumber, "Lens serial number"),
    (Tag::ExposureTime, "Exposure time"),
    (Tag::FNumber, "Aperture (f-number)"),
    (Tag::PhotographicSensitivity, "ISO speed"),
    (Tag::ExposureProgram, "Exposure program"),
    (Tag::ExposureMode, "Exposure mode"),
    (Tag::ExposureBiasValue, "Exposure bias"),
    (Tag::MeteringMode, "Metering mode"),
    (Tag::Flash, "Flash"),
    (Tag::WhiteBalance, "White balance"),
    (Tag::SceneCaptureType, "Scene capture type"),
    (Tag::FocalLength, "Focal length"),
    (Tag::FocalLengthIn35mmFilm, "Focal length (35 mm)"),
    (Tag::PixelXDimension, "Image width"),
    (Tag::PixelYDimension, "Image height"),
    (Tag::Orientation, "Orientation"),
    (Tag::ColorSpace, "Color space"),
    (Tag::XResolution, "X resolution"),
    (Tag::YResolution, "Y resolution"),
    (Tag::ResolutionUnit, "Resolution unit"),
    (Tag::ExifVersion, "EXIF version"),
];

const GPS_LABELS: &[(Tag, &str)] = &[
    (Tag::GPSLatitude, "GPS latitude"),
    (Tag::GPSLongitude, "GPS longitude"),
    (Tag::GPSAltitude, "GPS altitude"),
    (Tag::GPSDateStamp, "GPS date"),
    (Tag::GPSTimeStamp, "GPS time"),
    (Tag::GPSMapDatum, "GPS map datum"),
    (Tag::GPSVersionID, "GPS version"),
];

fn exif_label(tag: Tag) -> String {
    EXIF_LABELS
        .iter()
        .chain(GPS_LABELS.iter())
        .find(|(t, _)| *t == tag)
        .map(|(_, label)| (*label).to_string())
        .unwrap_or_else(|| tag.to_string())
}

fn exif_rank(tag: Tag) -> usize {
    EXIF_LABELS
        .iter()
        .position(|(t, _)| *t == tag)
        .unwrap_or(EXIF_LABELS.len() + 1000)
}

fn is_gps_tag(tag: Tag) -> bool {
    tag.to_string().starts_with("GPS")
}

fn is_gps_composite_member(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::GPSLatitude
            | Tag::GPSLatitudeRef
            | Tag::GPSLongitude
            | Tag::GPSLongitudeRef
            | Tag::GPSAltitude
            | Tag::GPSAltitudeRef
    )
}

fn rational_degrees(value: &Value) -> Option<f64> {
    match value {
        Value::Rational(v) => match v.len() {
            3 => Some(v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0),
            2 => Some(v[0].to_f64() + v[1].to_f64() / 60.0),
            1 => Some(v[0].to_f64()),
            _ => None,
        },
        _ => None,
    }
}

fn ascii_ref<'a>(exif: &'a exif::Exif, tag: Tag) -> Option<&'a str> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    match &field.value {
        Value::Ascii(v) => v
            .first()
            .and_then(|s| std::str::from_utf8(s).ok())
            .map(str::trim),
        _ => None,
    }
}

/// Format a GPS latitude/longitude as decimal degrees with hemisphere, e.g.
/// `31.230278° N`.
fn gps_coordinate(exif: &exif::Exif, value_tag: Tag, ref_tag: Tag) -> Option<String> {
    let deg = rational_degrees(&exif.get_field(value_tag, In::PRIMARY)?.value)?;
    let hemi = ascii_ref(exif, ref_tag).unwrap_or("");
    let signed = match hemi {
        "S" | "W" => -deg,
        "N" | "E" => deg,
        _ => deg,
    };
    if hemi.is_empty() {
        Some(format!("{signed:.6}°"))
    } else {
        Some(format!("{signed:.6}° {hemi}"))
    }
}

fn gps_altitude(exif: &exif::Exif) -> Option<String> {
    let field = exif.get_field(Tag::GPSAltitude, In::PRIMARY)?;
    let meters = match &field.value {
        Value::Rational(v) if !v.is_empty() => v[0].to_f64(),
        _ => return None,
    };
    let below = exif
        .get_field(Tag::GPSAltitudeRef, In::PRIMARY)
        .is_some_and(|f| f.value.get_uint(0) == Some(1));
    let signed = if below { -meters } else { meters };
    Some(format!("{signed:.1} m"))
}

/// Format one EXIF field for display. ASCII values are shown unquoted (upstream
/// `display_value` wraps them in double quotes, which is noise in a metadata
/// table); everything else uses kamadak-exif's display formatting with unit.
fn format_exif_value(field: &exif::Field, exif: &exif::Exif) -> String {
    if let Value::Ascii(parts) = &field.value {
        let joined = parts
            .iter()
            .filter_map(|p| std::str::from_utf8(p).ok())
            .map(|s| s.trim_end_matches('\0').trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.is_empty() {
            return joined;
        }
    }
    format!("{}", field.display_value().with_unit(exif))
}

/// Cheap header-only dimensions probe (JPEG / PNG / GIF / WebP / BMP / TIFF).
fn read_dimensions(path: &Path) -> Option<(u32, u32)> {
    let reader = image::ImageReader::open(path).ok()?;
    let reader = reader.with_guessed_format().ok()?;
    reader.into_dimensions().ok()
}

/// Read EXIF metadata from `path` and return flattened, friendly-labelled rows.
///
/// Row layout: `File` rows first (`Dimensions` when the image header is
/// readable), then `Exif` rows in priority order (artist, copyright, software,
/// dates, camera make/model, lens, exposure, ISO, aperture, focal length, …),
/// then composed `Gps` rows (latitude / longitude / altitude), then remaining
/// GPS and unknown tags.
///
/// Returns `MetadataError::NoExifData` when the container carries no EXIF
/// block (the UI shows its "no data" notice in that case).
pub fn read_exif_rows(path: &Path) -> Result<Vec<TagRow>, MetadataError> {
    let file = std::fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let exif_data = exif::Reader::new()
        .read_from_container(&mut reader)
        .map_err(|_| MetadataError::NoExifData)?;

    let mut rows: Vec<TagRow> = Vec::new();

    if let Some((w, h)) = read_dimensions(path) {
        rows.push(TagRow::new(
            TagGroup::File,
            "Dimensions",
            "Dimensions",
            format!("{w} × {h}"),
        ));
    }

    // Composed GPS rows first so they land in the GPS block in a fixed order.
    let mut gps_rows: Vec<TagRow> = Vec::new();
    if let Some(v) = gps_coordinate(&exif_data, Tag::GPSLatitude, Tag::GPSLatitudeRef) {
        gps_rows.push(TagRow::new(TagGroup::Gps, "GPS latitude", "GPS latitude", v));
    }
    if let Some(v) = gps_coordinate(&exif_data, Tag::GPSLongitude, Tag::GPSLongitudeRef) {
        gps_rows.push(TagRow::new(TagGroup::Gps, "GPS longitude", "GPS longitude", v));
    }
    if let Some(v) = gps_altitude(&exif_data) {
        gps_rows.push(TagRow::new(TagGroup::Gps, "GPS altitude", "GPS altitude", v));
    }

    let mut exif_rows: Vec<(usize, usize, TagRow)> = Vec::new();
    let mut seen_gps: Vec<Tag> = Vec::new();

    for field in exif_data.fields() {
        if field.ifd_num == In::THUMBNAIL {
            // Thumbnail strip offsets are parser plumbing, not user metadata.
            continue;
        }
        let tag = field.tag;
        if is_gps_composite_member(tag) {
            continue;
        }
        let group = if is_gps_tag(tag) {
            TagGroup::Gps
        } else {
            TagGroup::Exif
        };
        let label = exif_label(tag);
        let key = tag.to_string();

        let value = if tag == Tag::Orientation {
            // Numeric value first: kamadak-exif's prose for 1 vs 5 both mention
            // row/column edges and is easy to misread. (upstream extract_exif)
            match field.value.get_uint(0) {
                Some(n) if (1..=8).contains(&n) => {
                    format!("{} — {}", n, field.display_value().with_unit(&exif_data))
                }
                _ => format_exif_value(&field, &exif_data),
            }
        } else {
            format_exif_value(&field, &exif_data)
        };

        if group == TagGroup::Gps {
            if seen_gps.contains(&tag) {
                continue;
            }
            seen_gps.push(tag);
        }

        let rank = if group == TagGroup::Gps {
            GPS_LABELS
                .iter()
                .position(|(t, _)| *t == tag)
                .unwrap_or(usize::MAX)
        } else {
            exif_rank(tag)
        };
        exif_rows.push((rank, exif_rows.len(), TagRow::new(group, key, label, value)));
    }

    exif_rows.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    rows.extend(exif_rows.into_iter().map(|(_, _, row)| row));

    // Insert GPS rows before the first non-EXIF GPS tag (or append at the end).
    let gps_insert = rows
        .iter()
        .position(|r| r.group == TagGroup::Gps)
        .unwrap_or(rows.len());
    rows.splice(gps_insert..gps_insert, gps_rows);

    for row in &mut rows {
        if row.group == TagGroup::Exif && row.key == "InteroperabilityIndex" {
            row.group = TagGroup::Interop;
        }
    }

    Ok(rows)
}

/// XMP metadata for a file: flattened rows plus the serialized XML packet
/// (for the dialog's "Copy XML" button).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmpMetadata {
    pub rows: Vec<TagRow>,
    pub xml: String,
}

/// Read XMP metadata from `path` (flattened rows + raw XML).
///
/// adapted from upstream src/app/metadata_extract.rs `extract_xmp`:
/// `xmpkit` reads and normalizes the packet; when xmpkit cannot open the
/// container a raw embedded `x:xmpmeta` / `rdf:RDF` packet is scanned out of
/// the file bytes instead.
pub fn read_xmp(path: &Path) -> Result<XmpMetadata, MetadataError> {
    if !path.exists() {
        return Err(MetadataError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "file not found",
        )));
    }
    let xml = load_xmp_xml(path).ok_or(MetadataError::NoXmpData)?;
    let pairs = parse_xmp_xml(&xml);
    let rows = xmp_pairs_to_rows(pairs);
    if rows.is_empty() {
        return Err(MetadataError::NoXmpData);
    }
    Ok(XmpMetadata { rows, xml })
}

/// Convenience wrapper around `read_xmp` returning only the display rows.
pub fn read_xmp_rows(path: &Path) -> Result<Vec<TagRow>, MetadataError> {
    read_xmp(path).map(|x| x.rows)
}

fn load_xmp_xml(path: &Path) -> Option<String> {
    // 1. Preferred: xmpkit container reader (JPEG / PNG / TIFF / WebP / PSD / GIF).
    let mut file = xmpkit::XmpFile::new();
    if file.open(path).is_ok()
        && let Some(meta) = file.get_xmp()
        && let Ok(xml) = meta.serialize()
        && !xml.trim().is_empty()
    {
        return Some(xml);
    }
    // 2. Fallback: scan the file bytes for an embedded XMP packet.
    extract_embedded_xmp_packet(path)
}

const MAX_XMP_SCAN_BYTES: u64 = 32 * 1024 * 1024;

fn extract_embedded_xmp_packet(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.by_ref()
        .take(MAX_XMP_SCAN_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    if let Some(start) = text.find("<x:xmpmeta") {
        let end_tag = "</x:xmpmeta>";
        if let Some(rel_end) = text[start..].find(end_tag) {
            return Some(text[start..start + rel_end + end_tag.len()].to_string());
        }
    }
    if let Some(start) = text.find("<rdf:RDF") {
        let end_tag = "</rdf:RDF>";
        if let Some(rel_end) = text[start..].find(end_tag) {
            return Some(text[start..start + rel_end + end_tag.len()].to_string());
        }
    }
    None
}

/// Parse an XMP packet into cleaned dotted key/value pairs.
///
/// adapted from upstream src/app/metadata_extract.rs `extract_xmp` (same
/// quick-xml event walk, structural RDF tags skipped, `x:xmptk` renamed).
/// Repeated `rdf:li` entries collapse into one row with `" | "`-joined values.
fn parse_xmp_xml(xml: &str) -> Vec<(String, String)> {
    use quick_xml::events::Event;
    use quick_xml::reader::Reader;
    use std::collections::BTreeMap;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut result_map: BTreeMap<String, String> = BTreeMap::new();
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_string();
                let is_structural = name.starts_with("rdf:") || name == "x:xmpmeta";
                if !is_structural {
                    stack.push(name);
                }
                for attr in e.attributes().flatten() {
                    let key = attr.key.as_ref().to_string();
                    if key.starts_with("xmlns:") || key == "rdf:about" || key == "xml:lang" {
                        continue;
                    }
                    let val = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .unwrap_or_default()
                        .to_string();
                    if !val.is_empty() {
                        let path = if stack.is_empty() {
                            key
                        } else {
                            format!("{}.{}", stack.join("."), key)
                        };
                        result_map.insert(path, val);
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name().as_ref().to_string();
                let is_structural = name.starts_with("rdf:") || name == "x:xmpmeta";
                for attr in e.attributes().flatten() {
                    let key = attr.key.as_ref().to_string();
                    if key.starts_with("xmlns:") || key == "rdf:about" || key == "xml:lang" {
                        continue;
                    }
                    let val = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .unwrap_or_default()
                        .to_string();
                    if !val.is_empty() {
                        let path = if is_structural {
                            key
                        } else {
                            format!("{}.{}.{}", stack.join("."), name, key)
                        };
                        result_map.insert(path, val);
                    }
                }
            }
            Ok(Event::Text(e)) => {
                let val = e.as_ref().to_string();
                if !val.is_empty() && !stack.is_empty() {
                    let joined = stack.join(".");
                    let mut final_path = joined.replace("rdf:li.", "").replace(".rdf:li", "");
                    if final_path.ends_with("rdf:li") {
                        final_path = final_path
                            .trim_end_matches("rdf:li")
                            .trim_end_matches('.')
                            .to_string();
                    }
                    if !final_path.is_empty() {
                        result_map
                            .entry(final_path)
                            .and_modify(|existing| {
                                if !existing.split(" | ").any(|p| p == val) {
                                    existing.push_str(" | ");
                                    existing.push_str(&val);
                                }
                            })
                            .or_insert(val);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name().as_ref().to_string();
                if !name.starts_with("rdf:") && name != "x:xmpmeta" {
                    stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => (),
        }
        buf.clear();
    }

    let mut final_data = Vec::new();
    for (k, v) in result_map {
        let mut clean_k = k.replace("rdf:", "");
        if clean_k.starts_with("x:xmptk") || clean_k == "x:xmptk" {
            clean_k = "XMP Toolkit".to_string();
        }
        let v = v.trim().to_string();
        if v.is_empty() || clean_k.is_empty() {
            continue;
        }
        final_data.push((clean_k, v));
    }
    final_data
}

fn xmp_pairs_to_rows(pairs: Vec<(String, String)>) -> Vec<TagRow> {
    let mut rows: Vec<(usize, usize, TagRow)> = pairs
        .into_iter()
        .enumerate()
        .map(|(idx, (key, value))| {
            let label = xmp_label(&key);
            let rank = xmp_rank(&label);
            (rank, idx, TagRow::new(TagGroup::Xmp, key, label, value))
        })
        .collect();
    rows.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    rows.into_iter().map(|(_, _, row)| row).collect()
}

const XMP_KNOWN_LABELS: &[&str] = &[
    "Title",
    "Description",
    "Creator",
    "Rights",
    "Subject",
    "Creator tool",
    "Create date",
    "Modify date",
    "Metadata date",
    "Camera make",
    "Camera model",
    "Lens",
    "Lens model",
    "Camera serial number",
    "Lens serial number",
    "Exposure time",
    "Aperture (f-number)",
    "ISO speed",
    "Focal length",
    "Date taken",
    "GPS latitude",
    "GPS longitude",
    "GPS altitude",
    "Orientation",
    "Image width",
    "Image height",
    "Color mode",
    "ICC profile",
    "Rating",
    "Label",
    "Rights marked",
    "Usage terms",
    "Web statement",
    "Document ID",
    "Instance ID",
    "Date created",
    "Format",
    "XMP toolkit",
];

fn xmp_rank(label: &str) -> usize {
    XMP_KNOWN_LABELS
        .iter()
        .position(|l| *l == label)
        .unwrap_or(XMP_KNOWN_LABELS.len() + 1000)
}

/// Map a cleaned XMP key (e.g. `dc:creator`, `xmp:CreatorTool`,
/// `exif:ExposureTime`, `tiff:Make`) to a friendly display label.
pub fn xmp_label(key: &str) -> String {
    let lower = key.to_ascii_lowercase();
    let last = lower.rsplit('.').next().unwrap_or(&lower);
    let leaf = last.rsplit(':').next().unwrap_or(last);
    let label = match leaf {
        "creator" => Some("Creator"),
        "title" => Some("Title"),
        "description" => Some("Description"),
        "rights" => Some("Rights"),
        "subject" => Some("Subject"),
        "creatortool" => Some("Creator tool"),
        "createdate" => Some("Create date"),
        "modifydate" => Some("Modify date"),
        "metadatadate" => Some("Metadata date"),
        "make" => Some("Camera make"),
        "model" => Some("Camera model"),
        "lens" | "lensmodel" => Some("Lens"),
        "serialnumber" => Some("Camera serial number"),
        "lensserialnumber" => Some("Lens serial number"),
        "exposuretime" => Some("Exposure time"),
        "fnumber" => Some("Aperture (f-number)"),
        "isospeedratings" | "photographicsensitivity" | "iso" => Some("ISO speed"),
        "focallength" => Some("Focal length"),
        "datetimeoriginal" | "datecreated" => Some("Date taken"),
        "gpslatitude" => Some("GPS latitude"),
        "gpslongitude" => Some("GPS longitude"),
        "gpsaltitude" => Some("GPS altitude"),
        "orientation" => Some("Orientation"),
        "imagewidth" | "pixelxdimension" => Some("Image width"),
        "imageheight" | "imagelength" | "pixelydimension" => Some("Image height"),
        "colormode" => Some("Color mode"),
        "iccprofile" => Some("ICC profile"),
        "rating" => Some("Rating"),
        "label" => Some("Label"),
        "marked" => Some("Rights marked"),
        "usageterms" => Some("Usage terms"),
        "webstatement" => Some("Web statement"),
        "documentid" => Some("Document ID"),
        "instanceid" => Some("Instance ID"),
        "format" => Some("Format"),
        _ => None,
    };
    if let Some(l) = label {
        return l.to_string();
    }
    if lower == "xmp toolkit" || lower.starts_with("x:xmptk") {
        return "XMP toolkit".to_string();
    }
    // Unknown property: show the last path element with its namespace prefix
    // (e.g. `photoshop:City`).
    let raw_last = key.rsplit('.').next().unwrap_or(key);
    raw_last.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Test file builders: valid 16×12 JPEG/PNG with hand-built metadata ───

    fn tiny_jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let rgb = vec![0x80u8; (w * h * 3) as usize];
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
        enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn tiny_png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let rgb = vec![0x80u8; (w * h * 3) as usize];
        {
            let enc = image::codecs::png::PngEncoder::new(&mut out);
            use image::ImageEncoder;
            enc.write_image(&rgb, w, h, image::ExtendedColorType::Rgb8)
                .unwrap();
        }
        out
    }

    fn insert_after_soi(jpeg: &[u8], payload_with_header: &[u8]) -> Vec<u8> {
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let mut out = Vec::with_capacity(jpeg.len() + payload_with_header.len() + 4);
        out.extend_from_slice(&jpeg[..2]);
        out.extend_from_slice(&[0xFF, 0xE1]);
        let len = (payload_with_header.len() + 2) as u16;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload_with_header);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn png_insert_chunk(png: &[u8], chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
        // Insert right before IEND (last 12 bytes: len(0) + "IEND" + crc).
        let split = png.len() - 12;
        let mut out = Vec::with_capacity(png.len() + data.len() + 12);
        out.extend_from_slice(&png[..split]);
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(chunk_type);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        out.extend_from_slice(&png[split..]);
        out
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
        crc ^ 0xFFFF_FFFF
    }

    /// Build a complete little-endian TIFF block with EXIF + GPS IFDs.
    fn build_test_tiff() -> Vec<u8> {
        let ifd0_count = 9usize;
        let exif_count = 8usize;
        let gps_count = 6usize;
        let ifd0_off = 8u32;
        let exif_off = ifd0_off + (2 + ifd0_count as u32 * 12 + 4);
        let gps_off = exif_off + (2 + exif_count as u32 * 12 + 4);
        let data_base = gps_off + (2 + gps_count as u32 * 12 + 4);

        let mut data: Vec<u8> = Vec::new();
        let mut add_data = |bytes: &[u8]| -> u32 {
            if data.len() % 2 != 0 {
                data.push(0);
            }
            let off = data_base + data.len() as u32;
            data.extend_from_slice(bytes);
            off
        };

        fn ascii_entry(tag: u16, count: usize, value: u32, inline: Option<&[u8]>) -> [u8; 12] {
            let mut e = [0u8; 12];
            e[0..2].copy_from_slice(&tag.to_le_bytes());
            e[2..4].copy_from_slice(&2u16.to_le_bytes());
            e[4..8].copy_from_slice(&(count as u32).to_le_bytes());
            if let Some(bytes) = inline {
                e[8..8 + bytes.len()].copy_from_slice(bytes);
            } else {
                e[8..12].copy_from_slice(&value.to_le_bytes());
            }
            e
        }
        fn short_entry(tag: u16, v: u16) -> [u8; 12] {
            let mut e = [0u8; 12];
            e[0..2].copy_from_slice(&tag.to_le_bytes());
            e[2..4].copy_from_slice(&3u16.to_le_bytes());
            e[4..8].copy_from_slice(&1u32.to_le_bytes());
            e[8..10].copy_from_slice(&v.to_le_bytes());
            e
        }
        fn long_entry(tag: u16, v: u32) -> [u8; 12] {
            let mut e = [0u8; 12];
            e[0..2].copy_from_slice(&tag.to_le_bytes());
            e[2..4].copy_from_slice(&4u16.to_le_bytes());
            e[4..8].copy_from_slice(&1u32.to_le_bytes());
            e[8..12].copy_from_slice(&v.to_le_bytes());
            e
        }
        fn rational_entry(tag: u16, count: usize, offset: u32) -> [u8; 12] {
            let mut e = [0u8; 12];
            e[0..2].copy_from_slice(&tag.to_le_bytes());
            e[2..4].copy_from_slice(&5u16.to_le_bytes());
            e[4..8].copy_from_slice(&(count as u32).to_le_bytes());
            e[8..12].copy_from_slice(&offset.to_le_bytes());
            e
        }
        fn rational_bytes(values: &[(u32, u32)]) -> Vec<u8> {
            let mut b = Vec::new();
            for (n, d) in values {
                b.extend_from_slice(&n.to_le_bytes());
                b.extend_from_slice(&d.to_le_bytes());
            }
            b
        }

        let make = b"TestCam\0";
        let model = b"Model X1\0";
        let software = b"SIV Test 1.0\0";
        let datetime = b"2026:12:25 10:00:00\0";
        let artist = b"Ada Lovelace\0";
        let copyright = b"(c) Test\0";
        let make_off = add_data(make);
        let model_off = add_data(model);
        let software_off = add_data(software);
        let datetime_off = add_data(datetime);
        let artist_off = add_data(artist);
        let copyright_off = add_data(copyright);

        let dto = b"2026:12:24 09:30:00\0";
        let lens = b"TestLens 50mm\0";
        let dto_off = add_data(dto);
        let lens_off = add_data(lens);
        let exposure_off = add_data(&rational_bytes(&[(1, 125)]));
        let fnumber_off = add_data(&rational_bytes(&[(28, 10)]));
        let focal_off = add_data(&rational_bytes(&[(50, 1)]));

        let lat_off = add_data(&rational_bytes(&[(31, 1), (13, 1), (49, 1)]));
        let lon_off = add_data(&rational_bytes(&[(121, 1), (28, 1), (26, 1)]));
        let alt_off = add_data(&rational_bytes(&[(1234, 10)]));

        let mut ifd0 = Vec::new();
        ifd0.push(ascii_entry(0x010F, make.len(), make_off, None));
        ifd0.push(ascii_entry(0x0110, model.len(), model_off, None));
        ifd0.push(short_entry(0x0112, 6));
        ifd0.push(ascii_entry(0x0131, software.len(), software_off, None));
        ifd0.push(ascii_entry(0x0132, datetime.len(), datetime_off, None));
        ifd0.push(ascii_entry(0x013B, artist.len(), artist_off, None));
        ifd0.push(ascii_entry(0x8298, copyright.len(), copyright_off, None));
        ifd0.push(long_entry(0x8769, exif_off));
        ifd0.push(long_entry(0x8825, gps_off));

        let mut exif = Vec::new();
        exif.push(rational_entry(0x829A, 1, exposure_off));
        exif.push(rational_entry(0x829D, 1, fnumber_off));
        exif.push(short_entry(0x8827, 400));
        exif.push(ascii_entry(0x9003, dto.len(), dto_off, None));
        exif.push(rational_entry(0x920A, 1, focal_off));
        exif.push(long_entry(0xA002, 16));
        exif.push(long_entry(0xA003, 12));
        exif.push(ascii_entry(0xA434, lens.len(), lens_off, None));

        let mut gps = Vec::new();
        let n = b"N\0";
        let e = b"E\0";
        gps.push(ascii_entry(0x0001, n.len(), 0, Some(n)));
        gps.push(rational_entry(0x0002, 3, lat_off));
        gps.push(ascii_entry(0x0003, e.len(), 0, Some(e)));
        gps.push(rational_entry(0x0004, 3, lon_off));
        gps.push(short_entry(0x0005, 0));
        gps.push(rational_entry(0x0006, 1, alt_off));

        let mut out = Vec::new();
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&ifd0_off.to_le_bytes());
        let write_ifd = |out: &mut Vec<u8>, entries: &[[u8; 12]]| {
            out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
            for e in entries {
                out.extend_from_slice(e);
            }
            out.extend_from_slice(&0u32.to_le_bytes());
        };
        write_ifd(&mut out, &ifd0);
        write_ifd(&mut out, &exif);
        write_ifd(&mut out, &gps);
        out.extend_from_slice(&data);
        out
    }

    fn test_exif_jpeg() -> Vec<u8> {
        let jpeg = tiny_jpeg(16, 12);
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(&build_test_tiff());
        insert_after_soi(&jpeg, &payload)
    }

    fn test_xmp_xml() -> String {
        let mut s = String::new();
        s.push_str("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n");
        s.push_str("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"SIV Test\">\n");
        s.push_str(" <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n");
        s.push_str("  <rdf:Description rdf:about=\"\"\n");
        s.push_str("    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n");
        s.push_str("    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n");
        s.push_str("    xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\"\n");
        s.push_str("    xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"\n");
        s.push_str("    xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\"\n");
        s.push_str("    xmp:CreatorTool=\"UnitTest 1.0\"\n");
        s.push_str("    xmp:CreateDate=\"2026-12-24T09:30:00\"\n");
        s.push_str("    tiff:Make=\"TestCam\"\n");
        s.push_str("    tiff:Model=\"Model X1\"\n");
        s.push_str("    exif:ExposureTime=\"1/125\"\n");
        s.push_str("    photoshop:City=\"Shanghai\">\n");
        s.push_str("   <dc:creator><rdf:Seq><rdf:li>Ada Lovelace</rdf:li></rdf:Seq></dc:creator>\n");
        s.push_str("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">A test title</rdf:li></rdf:Alt></dc:title>\n");
        s.push_str("   <dc:subject><rdf:Bag><rdf:li>alpha</rdf:li><rdf:li>beta</rdf:li></rdf:Bag></dc:subject>\n");
        s.push_str("   <dc:rights><rdf:Alt><rdf:li xml:lang=\"x-default\">Public Domain</rdf:li></rdf:Alt></dc:rights>\n");
        s.push_str("  </rdf:Description>\n");
        s.push_str(" </rdf:RDF>\n");
        s.push_str("</x:xmpmeta>\n");
        s.push_str("<?xpacket end=\"w\"?>");
        s
    }

    fn test_xmp_jpeg() -> Vec<u8> {
        let jpeg = tiny_jpeg(16, 12);
        let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        payload.extend_from_slice(test_xmp_xml().as_bytes());
        insert_after_soi(&jpeg, &payload)
    }

    struct TempFile {
        path: std::path::PathBuf,
    }
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
    fn write_temp(name: &str, bytes: &[u8]) -> TempFile {
        let dir = std::env::temp_dir().join("siv-extras-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let uniq = format!(
            "{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            name
        );
        let path = dir.join(uniq);
        std::fs::write(&path, bytes).unwrap();
        TempFile { path }
    }

    fn find<'a>(rows: &'a [TagRow], label: &str) -> &'a TagRow {
        rows.iter()
            .find(|r| r.label == label)
            .unwrap_or_else(|| panic!("missing row {label:?}; rows: {rows:?}"))
    }

    #[test]
    fn exif_rows_are_friendly_and_ordered() {
        let f = write_temp("exif.jpg", &test_exif_jpeg());
        let rows = read_exif_rows(&f.path).unwrap();

        assert_eq!(find(&rows, "Dimensions").value, "16 × 12");
        assert_eq!(find(&rows, "Dimensions").group, TagGroup::File);

        assert_eq!(find(&rows, "Artist").value, "Ada Lovelace");
        assert_eq!(find(&rows, "Copyright").value, "(c) Test");
        assert_eq!(find(&rows, "Software").value, "SIV Test 1.0");
        assert_eq!(find(&rows, "Date taken").value, "2026:12:24 09:30:00");
        assert_eq!(find(&rows, "Camera make").value, "TestCam");
        assert_eq!(find(&rows, "Camera model").value, "Model X1");
        assert_eq!(find(&rows, "Lens model").value, "TestLens 50mm");
        assert!(find(&rows, "Exposure time").value.contains("1/125"));
        assert_eq!(find(&rows, "ISO speed").value, "400");
        assert!(find(&rows, "Aperture (f-number)").value.contains("2.8"));
        assert!(find(&rows, "Focal length").value.contains("50"));
        assert_eq!(find(&rows, "Image width").value, "16 pixels");
        assert_eq!(find(&rows, "Image height").value, "12 pixels");

        let orientation = find(&rows, "Orientation");
        assert!(orientation.value.starts_with("6"), "{:?}", orientation.value);

        let lat = find(&rows, "GPS latitude");
        assert_eq!(lat.group, TagGroup::Gps);
        assert_eq!(lat.value, "31.230278° N");
        let lon = find(&rows, "GPS longitude");
        assert_eq!(lon.value, "121.473889° E");
        let alt = find(&rows, "GPS altitude");
        assert_eq!(alt.value, "123.4 m");

        let pos = |label: &str| rows.iter().position(|r| r.label == label).unwrap();
        assert!(pos("Dimensions") < pos("Artist"));
        assert!(pos("Artist") < pos("Camera make"));
        assert!(pos("Camera model") < pos("Lens model"));
        assert!(pos("Lens model") < pos("Exposure time"));
        assert!(pos("Exposure time") < pos("GPS latitude"));
    }

    #[test]
    fn exif_read_from_png_exif_chunk() {
        let png = tiny_png(16, 12);
        let with_exif = png_insert_chunk(&png, b"eXIf", &build_test_tiff());
        let f = write_temp("exif.png", &with_exif);
        let rows = read_exif_rows(&f.path).unwrap();
        assert_eq!(find(&rows, "Dimensions").value, "16 × 12");
        assert_eq!(find(&rows, "Artist").value, "Ada Lovelace");
        assert_eq!(find(&rows, "GPS latitude").value, "31.230278° N");
    }

    #[test]
    fn missing_exif_is_reported() {
        let f = write_temp("plain.jpg", &tiny_jpeg(8, 8));
        let err = read_exif_rows(&f.path).unwrap_err();
        assert!(matches!(err, MetadataError::NoExifData), "{err:?}");
    }

    #[test]
    fn missing_file_is_io_error() {
        let path = std::env::temp_dir().join("siv-extras-tests/does-not-exist-xyz.jpg");
        let err = read_exif_rows(&path).unwrap_err();
        assert!(matches!(err, MetadataError::Io(_)), "{err:?}");
        let err = read_xmp(&path).unwrap_err();
        assert!(matches!(err, MetadataError::Io(_)), "{err:?}");
    }

    #[test]
    fn xmp_rows_from_jpeg_packet() {
        let f = write_temp("xmp.jpg", &test_xmp_jpeg());
        let xmp = read_xmp(&f.path).unwrap();
        let rows = &xmp.rows;
        assert!(!xmp.xml.is_empty());

        assert_eq!(find(rows, "Creator tool").value, "UnitTest 1.0");
        assert_eq!(find(rows, "Camera make").value, "TestCam");
        assert_eq!(find(rows, "Camera model").value, "Model X1");
        assert_eq!(find(rows, "Exposure time").value, "1/125");
        assert_eq!(find(rows, "Creator").value, "Ada Lovelace");
        assert!(find(rows, "Title").value.contains("A test title"));
        assert!(find(rows, "Rights").value.contains("Public Domain"));
        let subject = &find(rows, "Subject").value;
        assert!(
            subject.contains("alpha") && subject.contains("beta"),
            "{subject}"
        );
        assert!(
            rows.iter()
                .any(|r| r.label == "photoshop:City" && r.value == "Shanghai"),
            "{rows:?}"
        );
        assert!(rows.iter().all(|r| r.group == TagGroup::Xmp));
        let pos = |label: &str| rows.iter().position(|r| r.label == label).unwrap();
        assert!(pos("Creator tool") < pos("photoshop:City"));
    }

    #[test]
    fn xmp_rows_from_png_itxt_packet() {
        let png = tiny_png(16, 12);
        // PNG iTXt chunk: keyword \0 flag(0) method(0) language \0 translated \0 text
        let mut itxt = b"XML:com.adobe.xmp\0".to_vec();
        itxt.extend_from_slice(&[0, 0, 0, 0]);
        itxt.extend_from_slice(test_xmp_xml().as_bytes());
        let with_xmp = png_insert_chunk(&png, b"iTXt", &itxt);
        let f = write_temp("xmp.png", &with_xmp);
        let rows = read_xmp_rows(&f.path).unwrap();
        assert_eq!(find(&rows, "Creator").value, "Ada Lovelace");
        assert_eq!(find(&rows, "Camera make").value, "TestCam");
    }

    #[test]
    fn xmp_rows_wrapper_matches_read_xmp() {
        let f = write_temp("xmp2.jpg", &test_xmp_jpeg());
        assert_eq!(
            read_xmp_rows(&f.path).unwrap(),
            read_xmp(&f.path).unwrap().rows
        );
    }

    #[test]
    fn xmp_fallback_scans_raw_packet() {
        let mut bytes = b"junk-prefix".to_vec();
        bytes.extend_from_slice(test_xmp_xml().as_bytes());
        let f = write_temp("raw.bin", &bytes);
        let rows = read_xmp_rows(&f.path).unwrap();
        assert_eq!(find(&rows, "Creator tool").value, "UnitTest 1.0");
        assert_eq!(find(&rows, "Creator").value, "Ada Lovelace");
    }

    #[test]
    fn plain_jpeg_has_no_xmp() {
        let f = write_temp("noxmp.jpg", &tiny_jpeg(8, 8));
        assert!(matches!(
            read_xmp(&f.path).unwrap_err(),
            MetadataError::NoXmpData
        ));
    }

    #[test]
    fn xmp_label_mapping() {
        assert_eq!(xmp_label("dc:creator"), "Creator");
        assert_eq!(xmp_label("xmp:CreatorTool"), "Creator tool");
        assert_eq!(xmp_label("exif:ExposureTime"), "Exposure time");
        assert_eq!(xmp_label("tiff:Make"), "Camera make");
        assert_eq!(xmp_label("dc:subject"), "Subject");
        assert_eq!(xmp_label("custom:Thing"), "custom:Thing");
    }
}