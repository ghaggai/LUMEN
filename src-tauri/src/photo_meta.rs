//! Camera and location details read from a photo's EXIF block.
use std::{fs::File, io::BufReader, path::Path};

#[derive(Default, Debug, Clone, PartialEq)]
pub struct PhotoMeta {
    pub captured: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub iso: Option<i64>,
    pub aperture: Option<f64>,
    pub shutter: Option<String>,
    pub focal_length: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

fn ascii(exif: &exif::Exif, tag: exif::Tag) -> Option<String> {
    match &exif.get_field(tag, exif::In::PRIMARY)?.value {
        exif::Value::Ascii(parts) => {
            let text = parts.iter().map(|p| String::from_utf8_lossy(p).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string())
                .filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    }
}

fn rational(exif: &exif::Exif, tag: exif::Tag) -> Option<f64> {
    match &exif.get_field(tag, exif::In::PRIMARY)?.value {
        exif::Value::Rational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.num as f64 / r.denom as f64),
        _ => None,
    }
}

/// Degrees/minutes/seconds plus a hemisphere letter, as decimal degrees.
fn coordinate(exif: &exif::Exif, value: exif::Tag, reference: exif::Tag, negative: char) -> Option<f64> {
    let parts = match &exif.get_field(value, exif::In::PRIMARY)?.value {
        exif::Value::Rational(v) if v.len() >= 3 && v.iter().take(3).all(|r| r.denom != 0) => v.iter().take(3).map(|r| r.num as f64 / r.denom as f64).collect::<Vec<_>>(),
        _ => return None,
    };
    let degrees = parts[0] + parts[1] / 60.0 + parts[2] / 3600.0;
    let south_or_west = ascii(exif, reference).map(|r| r.to_ascii_uppercase().starts_with(negative)).unwrap_or(false);
    Some(if south_or_west { -degrees } else { degrees })
}

fn shutter(seconds: f64) -> String {
    if seconds <= 0.0 { return String::new(); }
    if seconds < 0.5 { format!("1/{} s", (1.0 / seconds).round() as i64) }
    else if (seconds - seconds.round()).abs() < 0.05 { format!("{} s", seconds.round() as i64) }
    else { format!("{seconds:.1} s") }
}

pub fn read(path: &Path) -> PhotoMeta {
    let mut meta = PhotoMeta::default();
    let Ok(file) = File::open(path) else { return meta };
    // Some cameras and editors write slightly broken EXIF; keep whatever could be read.
    let exif = match exif::Reader::new().continue_on_error(true).read_from_container(&mut BufReader::new(file)) {
        Ok(e) => e,
        Err(exif::Error::PartialResult(partial)) => partial.into_inner().0,
        Err(_) => return meta,
    };
    if let Some(field) = exif.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY) {
        let value = field.display_value().to_string();
        if !value.is_empty() { meta.captured = Some(value); }
    }
    meta.make = ascii(&exif, exif::Tag::Make);
    meta.model = ascii(&exif, exif::Tag::Model);
    meta.lens = ascii(&exif, exif::Tag::LensModel);
    meta.iso = exif.get_field(exif::Tag::PhotographicSensitivity, exif::In::PRIMARY).and_then(|f| f.value.get_uint(0)).map(i64::from);
    meta.aperture = rational(&exif, exif::Tag::FNumber);
    meta.shutter = rational(&exif, exif::Tag::ExposureTime).map(shutter).filter(|s| !s.is_empty());
    meta.focal_length = rational(&exif, exif::Tag::FocalLength);
    let (lat, lon) = (coordinate(&exif, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef, 'S'),
                      coordinate(&exif, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef, 'W'));
    // (0, 0) is what cameras write when they had no fix.
    if let (Some(la), Some(lo)) = (lat, lon) {
        if la.abs() <= 90.0 && lo.abs() <= 180.0 && !(la == 0.0 && lo == 0.0) { meta.latitude = Some(la); meta.longitude = Some(lo); }
    }
    meta
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use exif::{Field, In, Rational, Tag, Value};

    /// A real JPEG carrying the given EXIF fields.
    pub fn write_jpeg(path: &Path, fields: Vec<Field>) {
        let mut writer = exif::experimental::Writer::new();
        for f in &fields { writer.push_field(f); }
        let mut tiff = std::io::Cursor::new(Vec::new());
        writer.write(&mut tiff, false).unwrap();
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend(tiff.into_inner());
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::ImageBuffer::from_pixel(8, 6, image::Rgb([90u8, 90, 90]))).write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
        out.extend(&jpeg[2..]);
        std::fs::write(path, out).unwrap();
    }
    fn ascii(tag: Tag, s: &str) -> Field { Field { tag, ifd_num: In::PRIMARY, value: Value::Ascii(vec![s.as_bytes().to_vec()]) } }
    fn rat(tag: Tag, v: Vec<(u32, u32)>) -> Field { Field { tag, ifd_num: In::PRIMARY, value: Value::Rational(v.into_iter().map(|(num, denom)| Rational { num, denom }).collect()) } }

    pub fn nairobi_fields() -> Vec<Field> {
        vec![ascii(Tag::Make, "Apple"), ascii(Tag::Model, "iPhone 14 Pro"), ascii(Tag::LensModel, "iPhone 14 Pro back camera 6.86mm f/1.78"),
             ascii(Tag::DateTimeOriginal, "2022:12:22 10:15:30"),
             Field { tag: Tag::PhotographicSensitivity, ifd_num: In::PRIMARY, value: Value::Short(vec![200]) },
             rat(Tag::FNumber, vec![(178, 100)]), rat(Tag::ExposureTime, vec![(1, 250)]), rat(Tag::FocalLength, vec![(686, 100)]),
             ascii(Tag::GPSLatitudeRef, "S"), rat(Tag::GPSLatitude, vec![(1, 1), (17, 1), (30, 1)]),
             ascii(Tag::GPSLongitudeRef, "E"), rat(Tag::GPSLongitude, vec![(36, 1), (49, 1), (0, 1)])]
    }

    #[test]
    fn reads_camera_exposure_and_gps() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        write_jpeg(&p, nairobi_fields());
        let m = read(&p);
        assert_eq!((m.make.as_deref(), m.model.as_deref()), (Some("Apple"), Some("iPhone 14 Pro")));
        assert_eq!(m.lens.as_deref(), Some("iPhone 14 Pro back camera 6.86mm f/1.78"));
        assert_eq!((m.iso, m.shutter.as_deref()), (Some(200), Some("1/250 s")));
        assert!((m.aperture.unwrap() - 1.78).abs() < 1e-9 && (m.focal_length.unwrap() - 6.86).abs() < 1e-9);
        assert!((m.latitude.unwrap() + 1.291667).abs() < 1e-4, "{:?}", m.latitude); // southern hemisphere is negative
        assert!((m.longitude.unwrap() - 36.816667).abs() < 1e-4, "{:?}", m.longitude);
        assert_eq!(m.captured.as_deref(), Some("2022-12-22 10:15:30"));
    }

    #[test]
    fn photos_without_exif_or_with_a_null_island_fix_have_no_location() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.png");
        image::ImageBuffer::from_pixel(2, 2, image::Rgb([1u8, 2, 3])).save(&plain).unwrap();
        assert_eq!(read(&plain), PhotoMeta::default());
        let zero = dir.path().join("zero.jpg");
        write_jpeg(&zero, vec![ascii(Tag::GPSLatitudeRef, "N"), rat(Tag::GPSLatitude, vec![(0, 1), (0, 1), (0, 1)]),
                               ascii(Tag::GPSLongitudeRef, "E"), rat(Tag::GPSLongitude, vec![(0, 1), (0, 1), (0, 1)])]);
        assert!(read(&zero).latitude.is_none());
        assert_eq!(shutter(2.0), "2 s");
        assert_eq!(shutter(0.3), "1/3 s");
    }
}
