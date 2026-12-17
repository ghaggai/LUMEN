use image::ImageDecoder;
use rusqlite::{functions::FunctionFlags, params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, BufReader},
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Mutex,
    time::UNIX_EPOCH,
};
use uuid::Uuid;

pub struct Db { conn: Mutex<Connection>, scan_lock: Mutex<()>, cache_dir: PathBuf }

#[derive(Serialize)]
pub struct Source {
    pub id: String, pub name: String, pub source_type: String,
    pub root_path: String, pub status: String
}
#[derive(Serialize)]
pub struct ScanResult { pub discovered: u64, pub indexed: u64, pub skipped: u64, pub errors: u64 }
#[derive(Serialize)]
pub struct Asset {
    pub id: String, pub filename: String, pub captured_at: Option<String>,
    pub width: Option<u32>, pub height: Option<u32>,
    pub thumbnail_path: Option<String>, pub media_type: String
}

#[derive(Serialize)]
pub struct AssetPage { pub items: Vec<Asset>, pub total: i64 }

/// Available assets, one row per file on disk. When sources overlap (a folder and
/// one of its subfolders) the same file has a row in each; the outermost source wins.
const VISIBLE_ASSETS: &str = "WITH visible AS (
    SELECT a.*, ROW_NUMBER() OVER (
        PARTITION BY rtrim(s.root_path,'/') || '/' || a.relative_path
        ORDER BY length(s.root_path), a.id) AS copy_rank
    FROM assets a JOIN sources s ON s.id=a.source_id
    WHERE a.availability='available')";

type WalkEntry = Result<PathBuf, (Option<PathBuf>, String)>;

/// Formats the image crate cannot read, converted with the `sips` tool built into macOS.
fn needs_system_decoder(path: &Path) -> bool {
    cfg!(target_os = "macos") && path.extension()
        .map(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "heic" | "heif"))
        .unwrap_or(false)
}

fn decode_oriented(path: &Path) -> anyhow::Result<image::DynamicImage> {
    let mut decoder = image::ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

impl Db {
    pub fn open(path: PathBuf, cache_dir: PathBuf) -> anyhow::Result<Self> {
        fs::create_dir_all(&cache_dir)?;
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        // SQLite's own lower() is ASCII-only.
        conn.create_scalar_function("lumen_fold", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(ctx.get::<String>(0)?.to_lowercase()))?;
        conn.execute_batch(include_str!("../migrations/0001_initial.sql"))?;
        Ok(Self { conn: Mutex::new(conn), scan_lock: Mutex::new(()), cache_dir })
    }

    pub fn add_source(&self, path: &Path) -> anyhow::Result<String> {
        let canonical = path.canonicalize()?;
        let path_str = canonical.to_string_lossy().to_string();
        let id = Uuid::new_v4().to_string();
        let name = canonical.file_name().unwrap_or_default().to_string_lossy().to_string();
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute(
            "INSERT INTO sources(id,name,source_type,root_path,status,created_at)
             VALUES(?1,?2,'folder',?3,'online',datetime('now'))
             ON CONFLICT(root_path) DO UPDATE SET status='online'",
            params![id,name,path_str]
        )?;
        let actual: String = conn.query_row("SELECT id FROM sources WHERE root_path=?1", [&path_str], |r| r.get(0))?;
        Ok(actual)
    }

    pub fn list_sources(&self) -> anyhow::Result<Vec<Source>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare("SELECT id,name,source_type,root_path,status FROM sources ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], |r| Ok(Source {
            id:r.get(0)?, name:r.get(1)?, source_type:r.get(2)?, root_path:r.get(3)?, status:r.get(4)?
        }))?;
        let mut sources = rows.collect::<Result<Vec<_>,_>>()?;
        drop(stmt);
        drop(conn);
        // Availability is a property of the filesystem right now (drives get unplugged).
        for source in &mut sources {
            source.status = if Path::new(&source.root_path).is_dir() { "online" } else { "offline" }.into();
        }
        Ok(sources)
    }

    pub fn stats(&self) -> anyhow::Result<(i64,i64)> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let assets = conn.query_row(&format!("{VISIBLE_ASSETS} SELECT COUNT(*) FROM visible WHERE copy_rank=1"), [], |r| r.get(0))?;
        let sources = conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))?;
        Ok((assets,sources))
    }

    pub fn remove_source(&self, source_id: &str) -> anyhow::Result<()> {
        let _scan = self.scan_lock.try_lock()
            .map_err(|_| anyhow::anyhow!("A scan is running. Remove the source once it has finished."))?;
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        let thumbs: Vec<String> = tx.prepare(
            "SELECT DISTINCT t.thumbnail_path FROM thumbnails t JOIN assets a ON a.id=t.asset_id
             WHERE a.source_id=?1 AND t.thumbnail_path IS NOT NULL")?
            .query_map([source_id], |r| r.get(0))?.collect::<Result<_,_>>()?;
        if tx.execute("DELETE FROM sources WHERE id=?1", [source_id])? == 0 {
            anyhow::bail!("Source not found");
        }
        let mut orphaned = Vec::new();
        for thumb in thumbs {
            // Thumbnails are keyed by content, so another source may share one.
            let used: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM thumbnails WHERE thumbnail_path=?1)", [&thumb], |r| r.get(0))?;
            if !used { orphaned.push(PathBuf::from(thumb)); }
        }
        tx.commit()?;
        // Only ever delete files that sit directly in Lumen's own cache directory.
        for thumb in orphaned.iter().filter(|p| p.parent() == Some(self.cache_dir.as_path())) {
            let _ = fs::remove_file(thumb);
        }
        Ok(())
    }

    pub fn scan_source(&self, source_id: &str) -> anyhow::Result<ScanResult> {
        // Overlapping scans can reconcile against each other's stale file lists.
        let _scan = self.scan_lock.lock().map_err(|_| anyhow::anyhow!("Scan lock poisoned"))?;
        let root: String = {
            let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
            conn.query_row("SELECT root_path FROM sources WHERE id=?1", [source_id], |r| r.get(0))?
        };
        let root_path = PathBuf::from(&root);
        if !root_path.is_dir() { anyhow::bail!("Source is not currently available: {}", root); }
        let entries = crate::scanner::discover_media(&root_path)
            .map(|e| e.map_err(|err| (err.path().map(Path::to_path_buf), err.to_string())));
        self.scan_entries(source_id, &root_path, entries)
    }

    fn record_error(&self, source_id: &str, path: &str, message: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO scan_errors(source_id,path,message,created_at) VALUES(?1,?2,?3,datetime('now'))",
                params![source_id, path, message]
            );
        }
    }

    fn scan_entries(&self, source_id: &str, root_path: &Path, entries: impl Iterator<Item = WalkEntry>) -> anyhow::Result<ScanResult> {
        {
            let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
            conn.execute("DELETE FROM scan_errors WHERE source_id=?1", [source_id])?;
        }

        let mut result = ScanResult { discovered: 0, indexed: 0, skipped: 0, errors: 0 };
        let mut seen = HashSet::<String>::new();
        // Places the walk could not look inside. Nothing under them may be called missing.
        let mut unreadable = Vec::<PathBuf>::new();
        let mut can_reconcile = true;
        for entry in entries {
            let path = match entry {
                Ok(path) => path,
                Err((path, message)) => {
                    result.errors += 1;
                    match path.as_deref().and_then(|p| p.strip_prefix(root_path).ok()) {
                        Some(rel) if !rel.as_os_str().is_empty() => unreadable.push(rel.to_path_buf()),
                        // The root itself failed, or we don't know what failed.
                        _ => can_reconcile = false,
                    }
                    self.record_error(source_id, &path.map(|p| p.to_string_lossy().to_string()).unwrap_or_default(), &message);
                    continue;
                }
            };
            result.discovered += 1;
            if let Ok(relative) = path.strip_prefix(root_path) {
                seen.insert(relative.to_string_lossy().to_string());
            }
            // A file that fails to index was still seen, so it doesn't block reconciliation.
            match self.index_one(source_id, root_path, &path) {
                Ok(true) => result.indexed += 1,
                Ok(false) => result.skipped += 1,
                Err(err) => {
                    result.errors += 1;
                    self.record_error(source_id, &path.to_string_lossy(), &err.to_string());
                }
            }
        }

        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        if can_reconcile {
            // Missing rows are retained so albums, favourites and history are not destroyed.
            let tx = conn.transaction()?;
            let known: Vec<String> = tx.prepare("SELECT relative_path FROM assets WHERE source_id=?1")?
                .query_map([source_id], |r| r.get(0))?.collect::<Result<_,_>>()?;
            {
                let mut stmt = tx.prepare("UPDATE assets SET availability=?3 WHERE source_id=?1 AND relative_path=?2")?;
                for rel in &known {
                    if seen.contains(rel) {
                        stmt.execute(params![source_id, rel, "available"])?;
                    } else if !unreadable.iter().any(|u| Path::new(rel).starts_with(u)) {
                        stmt.execute(params![source_id, rel, "missing"])?;
                    }
                }
            }
            tx.commit()?;
        }
        conn.execute("UPDATE sources SET last_scan_at=datetime('now'),status='online' WHERE id=?1", [source_id])?;
        Ok(result)
    }

    fn index_one(&self, source_id: &str, root: &Path, path: &Path) -> anyhow::Result<bool> {
        let rel = path.strip_prefix(root)?.to_string_lossy().to_string();
        let meta = fs::metadata(path)?;
        let size = meta.len() as i64;
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().to_string());
        let filename = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let is_video = crate::scanner::VIDEO_EXTENSIONS.contains(&ext.as_str());
        let media_type = if is_video { "video" } else { "photo" };

        // Avoid re-reading unchanged files on subsequent scans.
        {
            let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
            let cached: Option<Option<String>> = conn.query_row(
                "SELECT t.thumbnail_path FROM assets a LEFT JOIN thumbnails t ON t.asset_id=a.id
                 WHERE a.source_id=?1 AND a.relative_path=?2 AND a.file_size=?3 AND a.modified_at=?4",
                params![source_id, rel, size, modified], |r| r.get(0)
            ).optional()?;
            // The thumbnail lives in the OS cache directory, which can be purged.
            if let Some(thumb) = cached {
                // No thumbnail is final, except for HEIC indexed before it was supported.
                if thumb.map_or(!needs_system_decoder(path), |p| Path::new(&p).is_file()) { return Ok(false); }
            }
        }

        let mut width: Option<u32> = None;
        let mut height: Option<u32> = None;
        let mut captured_at: Option<String> = None;
        if !is_video {
            if let Ok(reader) = image::ImageReader::open(path) {
                if let Ok(reader) = reader.with_guessed_format() {
                    if let Ok((w,h)) = reader.into_dimensions() { width = Some(w); height = Some(h); }
                }
            }
            if let Ok(file) = File::open(path) {
                if let Ok(exif) = exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
                    if let Some(field) = exif.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY) {
                        let value = field.display_value().to_string();
                        if !value.is_empty() { captured_at = Some(value); }
                    }
                }
            }
        }

        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 { break; }
            hasher.update(&buffer[..n]);
        }
        let sha = format!("{:x}", hasher.finalize());
        let stable_key = format!("{}:{}", source_id, rel);
        let stable_digest = Sha256::digest(stable_key.as_bytes());
        let asset_id = format!("{:x}", stable_digest);
        let thumb_path = if !is_video { self.make_thumbnail(path, &sha).ok() } else { None };
        let mime = mime_guess::from_path(path).first_raw().unwrap_or("application/octet-stream").to_string();
        let modified_iso = modified.clone();

        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute(
            "INSERT INTO assets(id,source_id,relative_path,filename,extension,media_type,file_size,modified_at,captured_at,width,height,mime_type,sha256,availability,indexed_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'available',datetime('now'))
             ON CONFLICT(source_id,relative_path) DO UPDATE SET
             id=excluded.id,filename=excluded.filename,extension=excluded.extension,media_type=excluded.media_type,
             file_size=excluded.file_size,modified_at=excluded.modified_at,captured_at=excluded.captured_at,
             width=excluded.width,height=excluded.height,mime_type=excluded.mime_type,sha256=excluded.sha256,
             availability='available',indexed_at=datetime('now')",
            params![asset_id,source_id,rel,filename,ext,media_type,size,modified_iso,captured_at,width,height,mime,sha]
        )?;
        let id: String = conn.query_row(
            "SELECT id FROM assets WHERE source_id=?1 AND relative_path=?2",
            params![source_id, rel], |r| r.get(0)
        )?;
        conn.execute(
            "INSERT INTO thumbnails(asset_id,thumbnail_path,generated_at,generation_status) VALUES(?1,?2,datetime('now'),?3)
             ON CONFLICT(asset_id) DO UPDATE SET thumbnail_path=excluded.thumbnail_path,generated_at=excluded.generated_at,generation_status=excluded.generation_status",
            params![id, thumb_path.as_ref().map(|p| p.to_string_lossy().to_string()), if thumb_path.is_some() {"complete"} else {"unavailable"}]
        )?;
        Ok(true)
    }

    fn make_thumbnail(&self, path: &Path, sha: &str) -> anyhow::Result<PathBuf> {
        let output = self.cache_dir.join(format!("{}.jpg", sha));
        if output.exists() { return Ok(output); }
        let image = if needs_system_decoder(path) {
            let converted = self.cache_dir.join(format!("{}.sips.jpg", sha));
            let status = std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", "jpeg", "-Z", "960"]).arg(path).arg("--out").arg(&converted)
                .output();
            let decoded = match status {
                Ok(out) if out.status.success() => decode_oriented(&converted),
                Ok(out) => Err(anyhow::anyhow!("sips failed: {}", String::from_utf8_lossy(&out.stderr))),
                Err(err) => Err(err.into()),
            };
            let _ = fs::remove_file(&converted);
            decoded?
        } else {
            decode_oriented(path)?
        };
        let thumb = image.thumbnail(480, 480);
        // Write then rename, so an interrupted write is never mistaken for a finished thumbnail.
        let partial = output.with_extension("jpg.partial");
        thumb.to_rgb8().save_with_format(&partial, image::ImageFormat::Jpeg)?;
        fs::rename(&partial, &output)?;
        Ok(output)
    }

    pub fn list_assets(&self, query: &str, offset: i64, limit: i64) -> anyhow::Result<AssetPage> {
        let needle = query.to_lowercase();
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let filter = "copy_rank=1 AND (?1='' OR instr(lumen_fold(v.filename), ?1) > 0)";
        let total = conn.query_row(
            &format!("{VISIBLE_ASSETS} SELECT COUNT(*) FROM visible v WHERE {filter}"), [&needle], |r| r.get(0))?;
        let mut stmt = conn.prepare(&format!(
            "{VISIBLE_ASSETS}
             SELECT v.id,v.filename,v.captured_at,v.width,v.height,t.thumbnail_path,v.media_type
             FROM visible v LEFT JOIN thumbnails t ON t.asset_id=v.id
             WHERE {filter}
             ORDER BY COALESCE(v.captured_at, datetime(CAST(v.modified_at AS INTEGER)/1000000000,'unixepoch')) DESC, v.id
             LIMIT ?3 OFFSET ?2"
        ))?;
        let rows = stmt.query_map(params![needle, offset.max(0), limit.clamp(1, 1000)], |r| Ok(Asset {
            id:r.get(0)?, filename:r.get(1)?, captured_at:r.get(2)?,
            width:r.get(3)?, height:r.get(4)?, thumbnail_path:r.get(5)?, media_type:r.get(6)?
        }))?;
        Ok(AssetPage { items: rows.collect::<Result<Vec<_>,_>>()?, total })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};
    use tempfile::tempdir;

    #[test]
    fn indexes_nested_media_builds_thumbnail_skips_unchanged_and_reconciles_missing() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("photos");
        let nested = root.join("2025").join("holiday");
        fs::create_dir_all(&nested).unwrap();
        let photo = nested.join("sample.png");
        let video = root.join("sample.mp4");
        ImageBuffer::from_pixel(2, 3, Rgb([220u8, 30, 40])).save(&photo).unwrap();
        fs::write(&video, b"video fixture").unwrap();
        fs::write(root.join("ignore.txt"), b"not media").unwrap();

        let db = Db::open(temp.path().join("catalogue.sqlite"), temp.path().join("cache")).unwrap();
        let source_id = db.add_source(&root).unwrap();

        let first = db.scan_source(&source_id).unwrap();
        assert_eq!(first.discovered, 2);
        assert_eq!(first.indexed, 2);
        assert_eq!(first.skipped, 0);
        assert_eq!(first.errors, 0);

        let assets = db.list_assets("", 0, 20).unwrap().items;
        assert_eq!(assets.len(), 2);
        let indexed_photo = assets.iter().find(|a| a.filename == "sample.png").unwrap();
        assert_eq!(indexed_photo.width, Some(2));
        assert_eq!(indexed_photo.height, Some(3));
        let thumbnail = indexed_photo.thumbnail_path.as_ref().unwrap();
        assert!(Path::new(thumbnail).is_file());

        let second = db.scan_source(&source_id).unwrap();
        assert_eq!(second.discovered, 2);
        assert_eq!(second.indexed, 0);
        assert_eq!(second.skipped, 2);
        assert_eq!(second.errors, 0);

        ImageBuffer::from_pixel(8, 9, Rgb([10u8, 80, 190])).save(&photo).unwrap();
        let changed = db.scan_source(&source_id).unwrap();
        assert_eq!(changed.indexed, 1);
        assert_eq!(changed.skipped, 1);
        let changed_photo = db.list_assets("", 0, 20).unwrap().items.into_iter().find(|a| a.filename == "sample.png").unwrap();
        assert_eq!(changed_photo.width, Some(8));
        assert_eq!(changed_photo.height, Some(9));

        fs::remove_file(&video).unwrap();
        let reconciled = db.scan_source(&source_id).unwrap();
        assert_eq!(reconciled.discovered, 1);
        let conn = db.conn.lock().unwrap();
        let missing_videos: i64 = conn.query_row(
            "SELECT COUNT(*) FROM assets WHERE source_id=?1 AND filename='sample.mp4' AND availability='missing'",
            [&source_id], |r| r.get(0)
        ).unwrap();
        assert_eq!(missing_videos, 1);
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, Db, String) {
        let temp = tempdir().unwrap();
        let root = temp.path().join("photos");
        fs::create_dir_all(&root).unwrap();
        let db = Db::open(temp.path().join("catalogue.sqlite"), temp.path().join("cache")).unwrap();
        let id = db.add_source(&root).unwrap();
        (temp, root, db, id)
    }

    /// JPEG with a minimal EXIF block containing only an Orientation tag.
    fn write_jpeg_with_orientation(path: &Path, w: u32, h: u32, orientation: u8) {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(ImageBuffer::from_pixel(w, h, Rgb([90u8, 90, 90])))
            .write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let jpeg = jpeg.into_inner();
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend(((exif.len() + 2) as u16).to_be_bytes());
        out.extend(exif);
        out.extend(&jpeg[2..]);
        fs::write(path, out).unwrap();
    }

    #[test]
    fn transparent_png_gets_a_thumbnail() {
        let (_t, root, db, id) = fixture();
        ImageBuffer::from_pixel(20, 20, image::Rgba([1u8, 2, 3, 100])).save(root.join("a.png")).unwrap();
        db.scan_source(&id).unwrap();
        assert!(db.list_assets("", 0, 10).unwrap().items[0].thumbnail_path.is_some());
    }

    #[test]
    fn thumbnail_respects_exif_orientation() {
        let (_t, root, db, id) = fixture();
        write_jpeg_with_orientation(&root.join("portrait.jpg"), 120, 60, 6);
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", 0, 10).unwrap().items[0].thumbnail_path.clone().unwrap();
        let (w, h) = image::image_dimensions(thumb).unwrap();
        assert!(h > w, "expected portrait, got {w}x{h}");
    }

    #[test]
    fn purged_thumbnail_is_regenerated_on_rescan() {
        let (_t, root, db, id) = fixture();
        ImageBuffer::from_pixel(20, 20, Rgb([1u8, 2, 3])).save(root.join("a.png")).unwrap();
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", 0, 10).unwrap().items[0].thumbnail_path.clone().unwrap();
        fs::remove_file(&thumb).unwrap();
        db.scan_source(&id).unwrap();
        assert!(Path::new(&thumb).is_file());
    }

    #[test]
    fn newest_first_across_exif_and_file_dates() {
        let (_t, root, db, id) = fixture();
        for n in ["old-exif.jpg", "new-no-exif.jpg"] { fs::write(root.join(n), n).unwrap(); }
        db.scan_source(&id).unwrap();
        {
            let c = db.conn.lock().unwrap();
            c.execute("UPDATE assets SET captured_at='2009-06-01 10:00:00' WHERE filename='old-exif.jpg'", []).unwrap();
            // 2026-12-01, in the nanosecond format the indexer stores
            c.execute("UPDATE assets SET captured_at=NULL, modified_at='1796083200000000000' WHERE filename='new-no-exif.jpg'", []).unwrap();
        }
        let names: Vec<_> = db.list_assets("", 0, 10).unwrap().items.into_iter().map(|a| a.filename).collect();
        assert_eq!(names, ["new-no-exif.jpg", "old-exif.jpg"]);
    }

    #[test]
    fn skips_appledouble_files_and_photos_library_internals() {
        let (_t, root, db, id) = fixture();
        fs::write(root.join("IMG_1.jpg"), b"real").unwrap();
        fs::write(root.join("._IMG_1.jpg"), b"resource fork").unwrap();
        fs::create_dir_all(root.join(".Trashes")).unwrap();
        fs::write(root.join(".Trashes/deleted.jpg"), b"trash").unwrap();
        fs::create_dir_all(root.join("Photos Library.photoslibrary/derivatives")).unwrap();
        fs::write(root.join("Photos Library.photoslibrary/derivatives/x.jpeg"), b"derivative").unwrap();
        assert_eq!(db.scan_source(&id).unwrap().discovered, 1);
    }

    #[test]
    fn disconnected_source_is_reported_offline() {
        let (_t, root, db, _id) = fixture();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(db.list_sources().unwrap()[0].status, "offline");
    }

    fn write_png(path: &Path, shade: u8) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        ImageBuffer::from_pixel(4, 4, Rgb([shade, 2, 3])).save(path).unwrap();
    }

    #[test]
    fn pages_past_1000_and_searches_the_whole_catalogue() {
        let (_t, _root, db, id) = fixture();
        {
            let c = db.conn.lock().unwrap();
            for i in 0..1500 {
                c.execute("INSERT INTO assets(id,source_id,relative_path,filename,media_type,captured_at,indexed_at) VALUES(?1,?2,?3,?3,'photo','2020-01-01 00:00:00','now')",
                    params![format!("{i:05}"), id, format!("IMG_{i:05}.jpg")]).unwrap();
            }
            c.execute("INSERT INTO assets(id,source_id,relative_path,filename,media_type,captured_at,indexed_at) VALUES('old',?1,'ÉTÉ_100%.jpg','ÉTÉ_100%.jpg','photo','1999-01-01 00:00:00','now')", [&id]).unwrap();
        }
        let mut ids = HashSet::new();
        for offset in (0..1600).step_by(200) {
            let page = db.list_assets("", offset, 200).unwrap();
            assert_eq!(page.total, 1501);
            ids.extend(page.items.into_iter().map(|a| a.id));
        }
        assert_eq!(ids.len(), 1501);
        assert_eq!(db.list_assets("été", 0, 200).unwrap().total, 1);
        assert_eq!(db.list_assets("%", 0, 200).unwrap().total, 1);
    }

    #[test]
    fn overlapping_sources_show_each_file_once_and_survive_removing_either() {
        let (_t, root, db, parent) = fixture();
        write_png(&root.join("trip/a.png"), 1);
        write_png(&root.join("b.png"), 2);
        let child = db.add_source(&root.join("trip")).unwrap();
        db.scan_source(&parent).unwrap();
        db.scan_source(&child).unwrap();
        assert_eq!(db.list_assets("", 0, 10).unwrap().total, 2);
        assert_eq!(db.stats().unwrap().0, 2);
        db.remove_source(&parent).unwrap();
        let left = db.list_assets("", 0, 10).unwrap();
        assert_eq!(left.total, 1);
        assert!(Path::new(left.items[0].thumbnail_path.as_ref().unwrap()).is_file(), "shared thumbnail must survive");
    }

    #[test]
    fn removing_a_source_cleans_the_catalogue_but_not_the_originals() {
        let (_t, root, db, id) = fixture();
        write_png(&root.join("a.png"), 1);
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", 0, 10).unwrap().items[0].thumbnail_path.clone().unwrap();
        let before = fs::read(root.join("a.png")).unwrap();
        db.remove_source(&id).unwrap();
        assert_eq!(db.stats().unwrap(), (0, 0));
        assert!(!Path::new(&thumb).exists());
        assert_eq!(fs::read(root.join("a.png")).unwrap(), before);
    }

    #[test]
    fn cannot_remove_a_source_during_a_scan() {
        let (_t, _root, db, id) = fixture();
        let _running = db.scan_lock.lock().unwrap();
        assert!(db.remove_source(&id).is_err());
        assert_eq!(db.stats().unwrap().1, 1);
    }

    #[test]
    fn unreadable_paths_protect_only_themselves() {
        let (_t, root, db, id) = fixture();
        for (n, p) in ["keep.png", "gone.png", "locked/inside.png", "locked-not/gone.png", "bad.png"].iter().enumerate() {
            write_png(&root.join(p), n as u8);
        }
        db.scan_source(&id).unwrap();
        let root = root.canonicalize().unwrap();
        // bad.png is listed but vanishes before it can be read: an indexing error.
        fs::remove_file(root.join("bad.png")).unwrap();
        let entries: Vec<WalkEntry> = vec![
            Ok(root.join("keep.png")),
            Ok(root.join("bad.png")),
            Err((Some(root.join("locked")), "permission denied".into())),
        ];
        assert_eq!(db.scan_entries(&id, &root, entries.into_iter()).unwrap().errors, 2);
        let state = |p: &str| -> String {
            db.conn.lock().unwrap().query_row("SELECT availability FROM assets WHERE relative_path=?1", [p], |r| r.get(0)).unwrap()
        };
        assert_eq!(state("keep.png"), "available");
        assert_eq!(state("gone.png"), "missing");
        assert_eq!(state("locked-not/gone.png"), "missing");
        assert_eq!(state("locked/inside.png"), "available");
    }

    #[test]
    fn unreadable_root_marks_nothing_missing() {
        let (_t, root, db, id) = fixture();
        write_png(&root.join("a.png"), 1);
        db.scan_source(&id).unwrap();
        let root = root.canonicalize().unwrap();
        for failed in [Some(root.clone()), None] {
            let entries: Vec<WalkEntry> = vec![Err((failed, "io error".into()))];
            db.scan_entries(&id, &root, entries.into_iter()).unwrap();
            assert_eq!(db.stats().unwrap().0, 1);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn heic_gets_an_upright_thumbnail_including_ones_indexed_before_support() {
        let (t, root, db, id) = fixture();
        let jpeg = t.path().join("src.jpg");
        write_jpeg_with_orientation(&jpeg, 640, 320, 6);
        let out = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "heic"]).arg(&jpeg).arg("--out").arg(root.join("IMG_0001.HEIC")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", 0, 10).unwrap().items[0].thumbnail_path.clone().expect("HEIC thumbnail");
        let (w, h) = image::image_dimensions(&thumb).unwrap();
        assert!(h > w, "expected portrait, got {w}x{h}");

        db.conn.lock().unwrap().execute("UPDATE thumbnails SET thumbnail_path=NULL", []).unwrap();
        db.scan_source(&id).unwrap();
        assert!(db.list_assets("", 0, 10).unwrap().items[0].thumbnail_path.is_some());
    }
}