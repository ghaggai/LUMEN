//! Things you do with photos: export copies, move to the Trash, and non-destructive edits.
//! Originals are only ever touched by "Move to Trash", and only when you confirm it.
use crate::catalogue::Db;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Edit {
    /// Clockwise quarter turns in degrees: 0, 90, 180 or 270.
    pub rotation: i32,
    /// Multipliers where 1.0 means unchanged (same meaning as CSS filters, so the viewer matches the saved copy).
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
}

impl Default for Edit { fn default() -> Self { Edit { rotation: 0, brightness: 1.0, contrast: 1.0, saturation: 1.0 } } }

impl Edit {
    fn clamped(&self) -> Edit {
        Edit { rotation: self.rotation.rem_euclid(360) / 90 * 90, brightness: self.brightness.clamp(0.2, 2.0), contrast: self.contrast.clamp(0.2, 2.0), saturation: self.saturation.clamp(0.0, 2.5) }
    }
}

pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS asset_edits (asset_id TEXT PRIMARY KEY, rotation INTEGER NOT NULL DEFAULT 0, brightness REAL NOT NULL DEFAULT 1, contrast REAL NOT NULL DEFAULT 1, saturation REAL NOT NULL DEFAULT 1);")
}

/// Applies an edit the way the browser's CSS filters would: brightness, then contrast, then saturation.
pub fn apply_edit(image: image::DynamicImage, edit: &Edit) -> image::RgbImage {
    let e = edit.clamped();
    let image = match e.rotation { 90 => image.rotate90(), 180 => image.rotate180(), 270 => image.rotate270(), _ => image };
    let mut rgb = image.to_rgb8();
    if e.brightness != 1.0 || e.contrast != 1.0 || e.saturation != 1.0 {
        for p in rgb.pixels_mut() {
            let mut v = [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0];
            for c in v.iter_mut() { *c = (*c * e.brightness).clamp(0.0, 1.0); }
            for c in v.iter_mut() { *c = ((*c - 0.5) * e.contrast + 0.5).clamp(0.0, 1.0); }
            let luma = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
            for c in v.iter_mut() { *c = (luma + (*c - luma) * e.saturation).clamp(0.0, 1.0); }
            *p = image::Rgb([(v[0] * 255.0).round() as u8, (v[1] * 255.0).round() as u8, (v[2] * 255.0).round() as u8]);
        }
    }
    rgb
}

/// A name that does not exist yet in `dir`: "photo.jpg", then "photo 2.jpg", "photo 3.jpg"...
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() { return candidate; }
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| dir.join(format!("{stem} {n}{ext}"))).find(|c| !c.exists()).unwrap_or(candidate)
}

#[derive(Serialize)]
pub struct BatchResult { pub done: usize, pub failed: Vec<String> }

impl Db {
    /// Copies the original files into `dest` (never overwriting anything there).
    pub fn export_assets(&self, ids: &[String], dest: &Path) -> anyhow::Result<BatchResult> {
        if !dest.is_dir() { anyhow::bail!("Choose a folder that exists"); }
        let (mut done, mut failed) = (0, Vec::new());
        for id in ids {
            match self.asset_file(id) {
                Ok(f) => {
                    let name = Path::new(&f.path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
                    match std::fs::copy(&f.path, free_name(dest, &name)) { Ok(_) => done += 1, Err(e) => failed.push(format!("{name}: {e}")) }
                }
                Err(e) => failed.push(format!("{id}: {e}")),
            }
        }
        Ok(BatchResult { done, failed })
    }

    /// Moves the original files to the system Trash and takes them out of the library.
    pub fn trash_assets(&self, ids: &[String]) -> anyhow::Result<BatchResult> {
        let (mut done, mut failed) = (0, Vec::new());
        for id in ids {
            let file = match self.asset_file(id) { Ok(f) => f, Err(e) => { failed.push(format!("{id}: {e}")); continue; } };
            match trash::delete(&file.path) {
                Ok(()) => { self.mark_missing(id)?; done += 1; }
                Err(e) => failed.push(format!("{}: {e}", Path::new(&file.path).file_name().unwrap_or_default().to_string_lossy())),
            }
        }
        Ok(BatchResult { done, failed })
    }

    pub fn mark_missing(&self, id: &str) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute("UPDATE assets SET availability='missing' WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn get_edit(&self, id: &str) -> anyhow::Result<Edit> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        Ok(conn.query_row("SELECT rotation, brightness, contrast, saturation FROM asset_edits WHERE asset_id=?1", [id],
            |r| Ok(Edit { rotation: r.get(0)?, brightness: r.get::<_, f64>(1)? as f32, contrast: r.get::<_, f64>(2)? as f32, saturation: r.get::<_, f64>(3)? as f32 })).optional()?.unwrap_or_default())
    }

    pub fn set_edit(&self, id: &str, edit: &Edit) -> anyhow::Result<()> {
        let e = edit.clamped();
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        if e == Edit::default() { conn.execute("DELETE FROM asset_edits WHERE asset_id=?1", [id])?; }
        else { conn.execute("INSERT INTO asset_edits(asset_id,rotation,brightness,contrast,saturation) VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(asset_id) DO UPDATE SET rotation=excluded.rotation, brightness=excluded.brightness, contrast=excluded.contrast, saturation=excluded.saturation",
            params![id, e.rotation, e.brightness as f64, e.contrast as f64, e.saturation as f64])?; }
        Ok(())
    }

    /// Writes the edited picture as a new JPEG in `dest`, leaving the original alone. Returns its path.
    pub fn save_edited_copy(&self, id: &str, dest: &Path) -> anyhow::Result<String> {
        if !dest.is_dir() { anyhow::bail!("Choose a folder that exists"); }
        let file = self.asset_file(id)?;
        if file.media_type != "photo" { anyhow::bail!("Only photos can be edited"); }
        let edit = self.get_edit(id)?;
        let path = Path::new(&file.path);
        let source = if crate::catalogue::needs_system_decoder(path) {
            let tmp = self.cache_dir.join(format!("{id}.edit.jpg"));
            let out = crate::catalogue::run_tool(std::process::Command::new("/usr/bin/sips").args(["-s", "format", "jpeg"]).arg(path).arg("--out").arg(&tmp), 60)?;
            if !out.status.success() { anyhow::bail!("Could not read this photo"); }
            let img = crate::catalogue::decode_oriented(&tmp); let _ = std::fs::remove_file(&tmp); img?
        } else { crate::catalogue::decode_oriented(path)? };
        let rendered = apply_edit(source, &edit);
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
        let out = free_name(dest, &format!("{stem} edited.jpg"));
        let mut writer = std::io::BufWriter::new(std::fs::File::create(&out)?);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 93).encode_image(&rendered)?;
        Ok(out.to_string_lossy().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: u32, h: u32, c: [u8; 3]) -> image::DynamicImage { image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(w, h, image::Rgb(c))) }

    #[test]
    fn rotation_swaps_the_sides_and_filters_change_pixels() {
        let r = apply_edit(flat(40, 20, [100, 100, 100]), &Edit { rotation: 90, ..Edit::default() });
        assert_eq!((r.width(), r.height()), (20, 40));
        let bright = apply_edit(flat(4, 4, [100, 100, 100]), &Edit { brightness: 1.5, ..Edit::default() });
        assert_eq!(bright.get_pixel(0, 0)[0], 150);
        let grey = apply_edit(flat(4, 4, [200, 50, 50]), &Edit { saturation: 0.0, ..Edit::default() });
        let p = grey.get_pixel(0, 0); assert!(p[0] == p[1] && p[1] == p[2]);
        let same = apply_edit(flat(4, 4, [12, 34, 56]), &Edit::default());
        assert_eq!(same.get_pixel(0, 0).0, [12, 34, 56]);
    }

    #[test]
    fn names_never_collide() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.jpg"), b"x").unwrap();
        std::fs::write(dir.path().join("a 2.jpg"), b"x").unwrap();
        assert_eq!(free_name(dir.path(), "a.jpg"), dir.path().join("a 3.jpg"));
        assert_eq!(free_name(dir.path(), "b.jpg"), dir.path().join("b.jpg"));
    }

    #[test]
    fn export_edit_and_trash_flow_leaves_originals_alone_until_trashed() {
        let dir = tempfile::tempdir().unwrap();
        let (root, out) = (dir.path().join("photos"), dir.path().join("out"));
        std::fs::create_dir_all(&root).unwrap(); std::fs::create_dir_all(&out).unwrap();
        image::RgbImage::from_pixel(60, 30, image::Rgb([120, 120, 120])).save(root.join("a.jpg")).unwrap();
        let db = Db::open(dir.path().join("t.sqlite"), dir.path().join("cache")).unwrap();
        let source = db.add_source(&root).unwrap();
        db.scan_source(&source).unwrap();
        let id = db.list_assets("", "all", 0, 10).unwrap().items[0].id.clone();

        let r = db.export_assets(&[id.clone(), id.clone()], &out).unwrap();
        assert_eq!((r.done, r.failed.len()), (2, 0));
        assert!(out.join("a.jpg").is_file() && out.join("a 2.jpg").is_file());

        assert_eq!(db.get_edit(&id).unwrap(), Edit::default());
        db.set_edit(&id, &Edit { rotation: 90, brightness: 1.2, ..Edit::default() }).unwrap();
        assert_eq!(db.get_edit(&id).unwrap().rotation, 90);
        let copy = db.save_edited_copy(&id, &out).unwrap();
        let saved = image::open(&copy).unwrap();
        assert_eq!((saved.width(), saved.height()), (30, 60));
        assert_eq!(image::open(root.join("a.jpg")).unwrap().width(), 60, "the original is untouched");
        db.set_edit(&id, &Edit::default()).unwrap();
        assert_eq!(db.get_edit(&id).unwrap(), Edit::default());

        db.mark_missing(&id).unwrap();
        assert_eq!(db.list_assets("", "all", 0, 10).unwrap().total, 0);
    }
}
