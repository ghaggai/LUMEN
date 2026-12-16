use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, BufReader},
    path::{Path, PathBuf},
    sync::Mutex,
    time::UNIX_EPOCH,
};
use uuid::Uuid;

pub struct Db { conn: Mutex<Connection>, cache_dir: PathBuf }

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

impl Db {
    pub fn open(path: PathBuf, cache_dir: PathBuf) -> anyhow::Result<Self> {
        fs::create_dir_all(&cache_dir)?;
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.execute_batch(include_str!("../migrations/0001_initial.sql"))?;
        Ok(Self { conn: Mutex::new(conn), cache_dir })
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
        Ok(rows.collect::<Result<Vec<_>,_>>()?)
    }

    pub fn stats(&self) -> anyhow::Result<(i64,i64)> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let assets = conn.query_row("SELECT COUNT(*) FROM assets WHERE availability='available'", [], |r| r.get(0))?;
        let sources = conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))?;
        Ok((assets,sources))
    }

    pub fn scan_source(&self, source_id: &str) -> anyhow::Result<ScanResult> {
        let root: String = {
            let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
            conn.query_row("SELECT root_path FROM sources WHERE id=?1", [source_id], |r| r.get(0))?
        };
        let root_path = PathBuf::from(&root);
        if !root_path.is_dir() { anyhow::bail!("Source is not currently available: {}", root); }

        // Keep only the current run's errors. A partial scan must never mark unseen
        // files as missing because an unreadable directory may contain them.
        {
            let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
            conn.execute("DELETE FROM scan_errors WHERE source_id=?1", [source_id])?;
        }

        let mut result = ScanResult { discovered: 0, indexed: 0, skipped: 0, errors: 0 };
        let mut seen = Vec::<String>::new();
        for entry in crate::scanner::discover_media(&root_path) {
            let path = match entry {
                Ok(path) => path,
                Err(err) => {
                    result.errors += 1;
                    let path = err.path().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                    if let Ok(conn) = self.conn.lock() {
                        let _ = conn.execute(
                            "INSERT INTO scan_errors(source_id,path,message,created_at) VALUES(?1,?2,?3,datetime('now'))",
                            params![source_id, path, err.to_string()]
                        );
                    }
                    continue;
                }
            };
            result.discovered += 1;
            if let Ok(relative) = path.strip_prefix(&root_path) {
                seen.push(relative.to_string_lossy().to_string());
            }
            match self.index_one(source_id, &root_path, &path) {
                Ok(true) => result.indexed += 1,
                Ok(false) => result.skipped += 1,
                Err(err) => {
                    result.errors += 1;
                    if let Ok(conn) = self.conn.lock() {
                        let _ = conn.execute(
                            "INSERT INTO scan_errors(source_id,path,message,created_at) VALUES(?1,?2,?3,datetime('now'))",
                            params![source_id, path.to_string_lossy(), err.to_string()]
                        );
                    }
                }
            }
        }

        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        if result.errors == 0 {
            // Reconcile only after a complete scan. Retain missing catalogue rows
            // so albums, favourites and history are not destroyed.
            let tx = conn.transaction()?;
            tx.execute("UPDATE assets SET availability='missing' WHERE source_id=?1", [source_id])?;
            {
                let mut stmt = tx.prepare("UPDATE assets SET availability='available' WHERE source_id=?1 AND relative_path=?2")?;
                for relative in &seen {
                    stmt.execute(params![source_id, relative])?;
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
            let unchanged: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM assets WHERE source_id=?1 AND relative_path=?2 AND file_size=?3 AND modified_at=?4)",
                params![source_id, rel, size, modified], |r| r.get(0)
            )?;
            if unchanged { return Ok(false); }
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
        let mut buffer = [0u8; 1024 * 1024];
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
        let image = image::ImageReader::open(path)?.with_guessed_format()?.decode()?;
        let thumb = image.thumbnail(480, 480);
        thumb.save_with_format(&output, image::ImageFormat::Jpeg)?;
        Ok(output)
    }

    pub fn list_assets(&self, limit: i64) -> anyhow::Result<Vec<Asset>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT a.id,a.filename,a.captured_at,a.width,a.height,t.thumbnail_path,a.media_type
             FROM assets a LEFT JOIN thumbnails t ON t.asset_id=a.id
             WHERE a.availability='available'
             ORDER BY COALESCE(a.captured_at,a.modified_at) DESC LIMIT ?1"
        )?;
        let rows = stmt.query_map([limit.clamp(1, 2000)], |r| Ok(Asset {
            id:r.get(0)?, filename:r.get(1)?, captured_at:r.get(2)?,
            width:r.get(3)?, height:r.get(4)?, thumbnail_path:r.get(5)?, media_type:r.get(6)?
        }))?;
        Ok(rows.collect::<Result<Vec<_>,_>>()?)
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

        let assets = db.list_assets(20).unwrap();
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
        let changed_photo = db.list_assets(20).unwrap().into_iter().find(|a| a.filename == "sample.png").unwrap();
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
}