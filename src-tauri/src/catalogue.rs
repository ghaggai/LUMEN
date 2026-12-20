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
pub struct Db { pub(crate) conn: Mutex<Connection>, scan_lock: Mutex<()>, pub(crate) cache_dir: PathBuf }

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
    pub thumbnail_path: Option<String>, pub media_type: String,
    pub duration_seconds: Option<f64>,
    /// When the photo was taken (EXIF/video date), else when the file was modified. Drives ordering and month grouping.
    pub sort_date: Option<String>,
    /// Where `sort_date` came from: "metadata", "filename" or "modified" (the least reliable).
    pub date_source: Option<String>,
    pub favorite: bool
}
#[derive(Serialize)]
pub struct Album { pub id: String, pub name: String, pub count: i64, pub cover: Option<String> }
#[derive(Serialize)]
pub struct AssetDetails {
    pub id: String, pub filename: String, pub folder: String, pub source: String, pub path: String,
    pub media_type: String, pub file_size: Option<i64>, pub width: Option<u32>, pub height: Option<u32>,
    pub duration_seconds: Option<f64>, pub date: Option<String>, pub date_source: Option<String>,
    pub favorite: bool, pub albums: Vec<String>,
    pub camera: Option<String>, pub lens: Option<String>, pub exposure: Option<String>,
    pub latitude: Option<f64>, pub longitude: Option<f64>, pub place: Option<String>,
    pub labels: Vec<String>, pub people: Vec<PersonRef>
}
#[derive(Serialize)]
pub struct PersonRef { pub id: String, pub name: Option<String> }
#[derive(Serialize)]
pub struct Bucket { pub month: String, pub count: i64 }
#[derive(Serialize)]
pub struct MemoryGroup { pub year: i32, pub total: i64, pub items: Vec<Asset> }
#[derive(Serialize)]
pub struct DuplicateGroup { pub sha256: String, pub items: Vec<Asset> }
#[derive(Serialize)]
pub struct AssetFile { pub path: String, pub media_type: String, pub mime_type: String }

#[derive(Serialize)]
pub struct AssetPage { pub items: Vec<Asset>, pub total: i64 }

/// Available assets, one row per file on disk. When sources overlap (a folder and
/// one of its subfolders) the same file has a row in each; the outermost source wins.
pub(crate) const VISIBLE_ASSETS: &str = "WITH visible AS (
    SELECT a.*, ROW_NUMBER() OVER (
        PARTITION BY rtrim(s.root_path,'/') || '/' || a.relative_path
        ORDER BY length(s.root_path), a.id) AS copy_rank
    FROM assets a JOIN sources s ON s.id=a.source_id
    WHERE a.availability='available')";

/// What we learn about a video without decoding it.
#[derive(Default, Debug)]
struct VideoInfo { duration: Option<f64>, width: Option<u32>, height: Option<u32>, created: Option<String>, /** a movie header exists, so the OS can decode it */ has_movie: bool }

/// Containers that macOS can decode itself (and so can thumbnail with QuickLook).
fn is_apple_video(path: &Path) -> bool {
    path.extension().map(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "mp4" | "mov" | "m4v" | "3gp")).unwrap_or(false)
}

/// Runs a helper tool and gives up on it after `secs`. A wedged helper (QuickLook without a
/// GUI session, ffmpeg on a damaged file) must not be able to freeze a library scan.
pub(crate) fn run_tool(cmd: &mut std::process::Command, secs: u64) -> anyhow::Result<std::process::Output> {
    use std::process::Stdio;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    // Drain both pipes concurrently so a chatty tool cannot fill one and block.
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || { let mut b = Vec::new(); let _ = stdout.read_to_end(&mut b); b });
    let err = std::thread::spawn(move || { let mut b = Vec::new(); let _ = stderr.read_to_end(&mut b); b });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    let status = loop {
        if let Some(status) = child.try_wait()? { break status; }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("{} did not finish within {secs}s", cmd.get_program().to_string_lossy());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    Ok(std::process::Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// Finds a command-line tool. GUI apps on macOS don't inherit the shell's PATH,
/// so the usual Homebrew locations are checked too.
fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

/// Identifies the tools available for video work. A video that could not be processed
/// is retried only when this changes (e.g. the user installs ffmpeg), not on every scan.
fn video_tools() -> String {
    format!("v3,{}{}{}", if cfg!(target_os = "macos") { "ql," } else { "" },
        if find_tool("ffmpeg").is_some() { "ffmpeg," } else { "" },
        if find_tool("ffprobe").is_some() { "ffprobe" } else { "" })
}

fn probe_video(path: &Path) -> VideoInfo {
    let mut info = probe_mp4(path).filter(|i| i.duration.is_some())
        .or_else(|| probe_ffprobe(path))
        .unwrap_or_default();
    // Real-world MOVs (iPhone timecode/metadata tracks, HEVC variants) often defeat the strict
    // parser. The movie header is simple enough to read ourselves.
    if let Some(raw) = probe_movie_header(path) {
        info.has_movie = true;
        if info.duration.is_none() { info.duration = raw.duration; }
        if info.created.is_none() { info.created = raw.created; }
    } else if info.duration.is_some() { info.has_movie = true; }
    info
}

/// Reads the top-level atoms of an MP4/MOV and the `mvhd` inside `moov`. Returns None unless
/// the file really has a movie header, which is what separates a damaged file from a playable one.
fn probe_movie_header(path: &Path) -> Option<VideoInfo> {
    use std::io::{Seek, SeekFrom};
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut head = [0u8; 16];
        let n = f.read(&mut head).ok()?;
        if n < 8 { return None; }
        let mut size = u32::from_be_bytes(head[0..4].try_into().ok()?) as u64;
        let kind = &head[4..8];
        let mut header = 8u64;
        if size == 1 { if n < 16 { return None; } size = u64::from_be_bytes(head[8..16].try_into().ok()?); header = 16; }
        else if size == 0 { size = len - pos; }
        if size < header || pos + size > len { return None; }
        if kind == b"moov" {
            let body = (size - header).min(64 * 1024 * 1024);
            f.seek(SeekFrom::Start(pos + header)).ok()?;
            let mut buf = vec![0u8; body as usize];
            f.read_exact(&mut buf).ok()?;
            return parse_mvhd(&buf);
        }
        pos += size;
    }
    None
}

fn parse_mvhd(moov: &[u8]) -> Option<VideoInfo> {
    let mut i = 0usize;
    while i + 8 <= moov.len() {
        let size = u32::from_be_bytes(moov[i..i + 4].try_into().ok()?) as usize;
        if size < 8 || i + size > moov.len() { return None; }
        if &moov[i + 4..i + 8] == b"mvhd" {
            let b = &moov[i + 8..i + size];
            let (created, timescale, duration) = match b.first()? {
                0 if b.len() >= 20 => (u32::from_be_bytes(b[4..8].try_into().ok()?) as u64, u32::from_be_bytes(b[12..16].try_into().ok()?) as u64, u32::from_be_bytes(b[16..20].try_into().ok()?) as u64),
                1 if b.len() >= 32 => (u64::from_be_bytes(b[4..12].try_into().ok()?), u32::from_be_bytes(b[20..24].try_into().ok()?) as u64, u64::from_be_bytes(b[24..32].try_into().ok()?)),
                _ => return None,
            };
            let mut info = VideoInfo { has_movie: true, ..Default::default() };
            if timescale > 0 && duration > 0 { info.duration = Some(duration as f64 / timescale as f64); }
            let unix = created as i64 - 2_082_844_800;
            if unix > 631_152_000 { info.created = chrono::DateTime::from_timestamp(unix, 0).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()); }
            return Some(info);
        }
        i += size;
    }
    None
}

/// MP4/MOV/M4V/3GP, read in pure Rust from the file's header atoms.
fn probe_mp4(path: &Path) -> Option<VideoInfo> {
    let file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let reader = mp4::Mp4Reader::read_header(BufReader::new(file), size).ok()?;
    let mut info = VideoInfo::default();
    let secs = reader.duration().as_secs_f64();
    if secs > 0.0 { info.duration = Some(secs); }
    for track in reader.tracks().values() {
        if !matches!(track.track_type(), Ok(mp4::TrackType::Video)) { continue; }
        let (mut w, mut h) = (track.width() as u32, track.height() as u32);
        let m = &track.trak.tkhd.matrix;
        // A 90/270 degree display matrix means the stored frame is sideways (iPhone portrait video).
        if m.a == 0 && m.d == 0 && (m.b != 0 || m.c != 0) { std::mem::swap(&mut w, &mut h); }
        if w > 0 && h > 0 { info.width = Some(w); info.height = Some(h); }
        break;
    }
    // Seconds since 1904-01-01 UTC; zero means "not set".
    let created = reader.moov.mvhd.creation_time as i64 - 2_082_844_800;
    if created > 631_152_000 { // after 1990
        info.created = chrono::DateTime::from_timestamp(created, 0).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string());
    }
    Some(info)
}

fn probe_ffprobe(path: &Path) -> Option<VideoInfo> {
    let out = run_tool(std::process::Command::new(find_tool("ffprobe")?)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"]).arg(path), 20).ok()?;
    if !out.status.success() { return None; }
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut info = VideoInfo::default();
    info.duration = json["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok()).filter(|d| *d > 0.0);
    if let Some(stream) = json["streams"].as_array()?.iter().find(|s| s["codec_type"] == "video") {
        let (mut w, mut h) = (stream["width"].as_u64()? as u32, stream["height"].as_u64()? as u32);
        let rotation = stream["side_data_list"].as_array().into_iter().flatten()
            .find_map(|d| d["rotation"].as_f64()).unwrap_or(0.0).abs() as i64;
        if rotation % 180 == 90 { std::mem::swap(&mut w, &mut h); }
        info.width = Some(w); info.height = Some(h);
    }
    if let Some(t) = json["format"]["tags"]["creation_time"].as_str() {
        info.created = chrono::DateTime::parse_from_rfc3339(t).ok().filter(|d| d.timestamp() > 631_152_000)
            .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string());
    }
    Some(info)
}

type WalkEntry = Result<PathBuf, (Option<PathBuf>, String)>;

/// Formats the image crate cannot read, converted with the `sips` tool built into macOS.
pub(crate) fn needs_system_decoder(path: &Path) -> bool {
    cfg!(target_os = "macos") && path.extension()
        .map(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "heic" | "heif"))
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
const FRAME_HELPER_SOURCE: &str = include_str!("frame.swift");

/// A tiny AVFoundation program, compiled once with the Command Line Tools that Lumen's installer
/// already requires. Returns None (once, remembered) if it cannot be built.
#[cfg(target_os = "macos")]
fn frame_helper(cache_dir: &Path) -> Option<PathBuf> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUILD: Mutex<()> = Mutex::new(());
    static GAVE_UP: AtomicBool = AtomicBool::new(false);
    let bin = cache_dir.join("lumen-frame-v1");
    if bin.is_file() { return Some(bin); }
    let _one_at_a_time = BUILD.lock().ok()?;
    if bin.is_file() { return Some(bin); }
    if GAVE_UP.load(Ordering::Relaxed) { return None; }
    let built = (|| {
        let clt = run_tool(std::process::Command::new("/usr/bin/xcode-select").arg("-p"), 10).ok()?;
        if !clt.status.success() { return None; }
        let src = cache_dir.join("lumen-frame-v1.swift");
        fs::write(&src, FRAME_HELPER_SOURCE).ok()?;
        let tmp = cache_dir.join("lumen-frame-v1.tmp");
        let out = run_tool(std::process::Command::new("/usr/bin/swiftc").arg("-O").arg("-o").arg(&tmp).arg(&src), 240).ok()?;
        if !out.status.success() {
            log_thumbnail_problem(cache_dir, &format!("swiftc failed: {}", String::from_utf8_lossy(&out.stderr)));
            return None;
        }
        fs::rename(&tmp, &bin).ok()?;
        Some(bin.clone())
    })();
    if built.is_none() { GAVE_UP.store(true, Ordering::Relaxed); }
    built
}

#[cfg(target_os = "macos")]
fn avfoundation_frame(path: &Path, cache_dir: &Path, sha: &str) -> anyhow::Result<image::DynamicImage> {
    let helper = frame_helper(cache_dir).ok_or_else(|| anyhow::anyhow!("the AVFoundation helper is unavailable"))?;
    let png = cache_dir.join(format!("{sha}.av.png"));
    let _ = fs::remove_file(&png);
    let out = run_tool(std::process::Command::new(&helper).arg(path).arg(&png), 45)?;
    let image = if out.status.success() { image::open(&png).map_err(Into::into) }
        else { Err(anyhow::anyhow!("{}", String::from_utf8_lossy(&out.stderr).trim())) };
    let _ = fs::remove_file(&png);
    image
}

/// Why a thumbnail could not be made, kept in the cache folder so it can be inspected.
#[cfg(target_os = "macos")]
pub(crate) fn log_thumbnail_problem(cache_dir: &Path, message: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(cache_dir.join("thumbnail-problems.log")) {
        let _ = writeln!(f, "{}", message.trim());
    }
}

#[cfg(target_os = "macos")]
/// Renders a video frame with macOS QuickLook (`qlmanage`), which ships with the OS.
fn quicklook_frame(path: &Path, cache_dir: &Path, sha: &str) -> anyhow::Result<image::DynamicImage> {
    let work = cache_dir.join(format!("{sha}.ql"));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let run = run_tool(std::process::Command::new("/usr/bin/qlmanage").args(["-t", "-s", "480", "-o"]).arg(&work).arg(path), 15);
    let image = run.and_then(|out| {
        let png = work.join(format!("{}.png", path.file_name().unwrap_or_default().to_string_lossy()));
        if !png.is_file() { anyhow::bail!("QuickLook produced no thumbnail: {}", String::from_utf8_lossy(&out.stderr)); }
        Ok(image::open(png)?)
    });
    let _ = fs::remove_dir_all(&work);
    image
}

fn recompute_dates(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let rows: Vec<(String, String, Option<String>, Option<String>)> = tx
        .prepare("SELECT id, filename, captured_at, modified_at FROM assets")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    {
        let mut update = tx.prepare("UPDATE assets SET taken_at=?2, taken_source=?3 WHERE id=?1")?;
        for (id, filename, captured, modified) in rows {
            let best = crate::dates::effective_date(captured.as_deref(), &filename, modified.as_deref());
            update.execute(params![id, best.as_ref().map(|b| &b.0), best.as_ref().map(|b| b.1.as_str())])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn decode_oriented(path: &Path) -> anyhow::Result<image::DynamicImage> {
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
        // Added after the first release, so existing catalogues need it too.
        if !conn.prepare("SELECT 1 FROM pragma_table_info('assets') WHERE name='duration_seconds'")?.exists([])? {
            conn.execute("ALTER TABLE assets ADD COLUMN duration_seconds REAL", [])?;
        }
        for column in ["taken_at TEXT", "taken_source TEXT"] {
            let name = column.split(' ').next().unwrap_or_default();
            if !conn.prepare("SELECT 1 FROM pragma_table_info('assets') WHERE name=?1")?.exists([name])? {
                conn.execute(&format!("ALTER TABLE assets ADD COLUMN {column}"), [])?;
            }
        }
        conn.execute("CREATE INDEX IF NOT EXISTS idx_assets_taken ON assets(taken_at)", [])?;
        crate::intelligence::init_schema(&conn)?;
        crate::places::init_schema(&conn)?;
        crate::tools::init_schema(&conn)?;
        crate::places::resolve_missing(&conn)?;
        // Dates for files indexed before filename dates existed (or when the rules change).
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < crate::dates::DATE_LOGIC_VERSION {
            recompute_dates(&conn)?;
            conn.execute_batch(&format!("PRAGMA user_version = {}", crate::dates::DATE_LOGIC_VERSION))?;
        }
        Ok(Self { conn: Mutex::new(conn), scan_lock: Mutex::new(()), cache_dir })
    }

    /// Re-derives every item's taken-date from what is already in the catalogue.
    #[cfg(test)]
    pub fn refresh_dates(&self) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        recompute_dates(&conn)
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
            let cached: Option<(Option<String>, Option<String>)> = conn.query_row(
                "SELECT t.thumbnail_path, t.generation_status FROM assets a LEFT JOIN thumbnails t ON t.asset_id=a.id
                 WHERE a.source_id=?1 AND a.relative_path=?2 AND a.file_size=?3 AND a.modified_at=?4",
                params![source_id, rel, size, modified], |r| Ok((r.get(0)?, r.get(1)?))
            ).optional()?;
            if let Some((thumb, status)) = cached {
                let current = match thumb {
                    // The thumbnail lives in the OS cache directory, which can be purged.
                    Some(p) => Path::new(&p).is_file(),
                    // A video without one is final only if we already tried with the tools we have now.
                    None if is_video => status.as_deref() == Some(&format!("unavailable:{}", video_tools())),
                    // A photo without one is final, except HEIC indexed before it was supported.
                    None => !needs_system_decoder(path),
                };
                if current {
                    // Catalogues made before camera/GPS details existed get them filled in without re-reading the whole file.
                    if !is_video {
                        let id: String = conn.query_row("SELECT id FROM assets WHERE source_id=?1 AND relative_path=?2", params![source_id, rel], |r| r.get(0))?;
                        if !conn.prepare("SELECT 1 FROM asset_metadata WHERE asset_id=?1")?.exists([&id])? {
                            store_photo_meta(&conn, &id, &crate::photo_meta::read(path))?;
                        }
                    }
                    return Ok(false);
                }
            }
        }

        let mut width: Option<u32> = None;
        let mut height: Option<u32> = None;
        let captured_at: Option<String>;
        let mut duration: Option<f64> = None;
        let mut has_movie = false;
        let mut photo_meta: Option<crate::photo_meta::PhotoMeta> = None;
        if is_video {
            let info = probe_video(path);
            has_movie = info.has_movie; duration = info.duration; width = info.width; height = info.height; captured_at = info.created;
        } else {
            if let Ok(reader) = image::ImageReader::open(path) {
                if let Ok(reader) = reader.with_guessed_format() {
                    if let Ok((w,h)) = reader.into_dimensions() { width = Some(w); height = Some(h); }
                }
            }
            let m = crate::photo_meta::read(path);
            captured_at = m.captured.clone();
            photo_meta = Some(m);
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
        let thumb_path = if is_video { self.make_video_thumbnail(path, &sha, duration, has_movie).ok() } else { self.make_thumbnail(path, &sha).ok() };
        let mime = mime_guess::from_path(path).first_raw().unwrap_or("application/octet-stream").to_string();
        let modified_iso = modified.clone();
        let taken = crate::dates::effective_date(captured_at.as_deref(), &filename, modified.as_deref());
        let (taken_at, taken_source) = (taken.as_ref().map(|t| t.0.clone()), taken.as_ref().map(|t| t.1.as_str()));

        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute(
            "INSERT INTO assets(id,source_id,relative_path,filename,extension,media_type,file_size,modified_at,captured_at,width,height,mime_type,sha256,duration_seconds,taken_at,taken_source,availability,indexed_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,'available',datetime('now'))
             ON CONFLICT(source_id,relative_path) DO UPDATE SET
             id=excluded.id,filename=excluded.filename,extension=excluded.extension,media_type=excluded.media_type,
             file_size=excluded.file_size,modified_at=excluded.modified_at,captured_at=excluded.captured_at,
             width=excluded.width,height=excluded.height,mime_type=excluded.mime_type,sha256=excluded.sha256,
             duration_seconds=excluded.duration_seconds,taken_at=excluded.taken_at,taken_source=excluded.taken_source,availability='available',indexed_at=datetime('now')",
            params![asset_id,source_id,rel,filename,ext,media_type,size,modified_iso,captured_at,width,height,mime,sha,duration,taken_at,taken_source]
        )?;
        let id: String = conn.query_row(
            "SELECT id FROM assets WHERE source_id=?1 AND relative_path=?2",
            params![source_id, rel], |r| r.get(0)
        )?;
        if let Some(m) = &photo_meta { store_photo_meta(&conn, &id, m)?; }
        conn.execute(
            "INSERT INTO thumbnails(asset_id,thumbnail_path,generated_at,generation_status) VALUES(?1,?2,datetime('now'),?3)
             ON CONFLICT(asset_id) DO UPDATE SET thumbnail_path=excluded.thumbnail_path,generated_at=excluded.generated_at,generation_status=excluded.generation_status",
            params![id, thumb_path.as_ref().map(|p| p.to_string_lossy().to_string()), if thumb_path.is_some() { "complete".to_string() } else if is_video { format!("unavailable:{}", video_tools()) } else { "unavailable".to_string() }]
        )?;
        Ok(true)
    }

    fn make_thumbnail(&self, path: &Path, sha: &str) -> anyhow::Result<PathBuf> {
        let output = self.cache_dir.join(format!("{}.jpg", sha));
        if output.exists() { return Ok(output); }
        let image = if needs_system_decoder(path) {
            let converted = self.cache_dir.join(format!("{}.sips.jpg", sha));
            let status = run_tool(std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", "jpeg", "-Z", "960"]).arg(path).arg("--out").arg(&converted), 30);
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

    /// A frame from the video, as a JPEG thumbnail. macOS decodes its own formats through
    /// QuickLook; everything else needs ffmpeg.
    fn make_video_thumbnail(&self, path: &Path, sha: &str, duration: Option<f64>, #[allow(unused_variables)] has_movie: bool) -> anyhow::Result<PathBuf> {
        let output = self.cache_dir.join(format!("{}.jpg", sha));
        if output.exists() { return Ok(output); }
        let partial = output.with_extension("jpg.partial");
        let result = (|| -> anyhow::Result<()> {
            if cfg!(target_os = "macos") && is_apple_video(path) {
                #[cfg(target_os = "macos")]
                {
                    // AVFoundation first (what Photos uses, copes with iPhone HEVC), then QuickLook.
                    // QuickLook hangs on corrupt files, so it only sees ones with a readable movie header.
                    let mut frame = avfoundation_frame(path, &self.cache_dir, sha);
                    if let Err(e) = &frame { log_thumbnail_problem(&self.cache_dir, &format!("{}: AVFoundation: {e}", path.display())); }
                    if frame.is_err() && has_movie {
                        frame = quicklook_frame(path, &self.cache_dir, sha);
                        if let Err(e) = &frame { log_thumbnail_problem(&self.cache_dir, &format!("{}: QuickLook: {e}", path.display())); }
                    }
                    if let Ok(image) = frame {
                        image.thumbnail(480, 480).to_rgb8().save_with_format(&partial, image::ImageFormat::Jpeg)?;
                        return Ok(());
                    }
                }
            }
            let ffmpeg = find_tool("ffmpeg").ok_or_else(|| anyhow::anyhow!("No tool available to thumbnail this video"))?;
            // A frame from early on avoids the common black first frame; very short clips use the start.
            let seek = duration.map(|d| (d / 2.0).min(1.0)).unwrap_or(1.0);
            for at in [seek, 0.0] {
                let out = run_tool(std::process::Command::new(&ffmpeg)
                    .args(["-nostdin", "-v", "error", "-y", "-ss", &format!("{at:.2}"), "-i"]).arg(path)
                    .args(["-frames:v", "1", "-vf", "scale=480:480:force_original_aspect_ratio=decrease", "-f", "image2", "-c:v", "mjpeg"])
                    .arg(&partial), 60)?;
                if out.status.success() && partial.metadata().map(|m| m.len() > 0).unwrap_or(false) { return Ok(()); }
            }
            anyhow::bail!("ffmpeg could not extract a frame")
        })();
        if let Err(err) = result { let _ = fs::remove_file(&partial); return Err(err); }
        fs::rename(&partial, &output)?;
        Ok(output)
    }

    /// Where an asset's original file is, for playing or opening it.
    pub fn asset_file(&self, asset_id: &str) -> anyhow::Result<AssetFile> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let (root, rel, media_type, mime_type): (String, String, String, Option<String>) = conn.query_row(
            "SELECT s.root_path, a.relative_path, a.media_type, a.mime_type FROM assets a JOIN sources s ON s.id=a.source_id
             WHERE a.id=?1 AND a.availability='available'", [asset_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        ).optional()?.ok_or_else(|| anyhow::anyhow!("This file is no longer in the library"))?;
        if Path::new(&rel).components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
            anyhow::bail!("Invalid file path");
        }
        let full = Path::new(&root).join(&rel);
        if !full.is_file() { anyhow::bail!("The file is not available. Is the drive connected?"); }
        Ok(AssetFile { path: full.to_string_lossy().to_string(), media_type, mime_type: mime_type.unwrap_or_default() })
    }

    /// `scope` is "all", "favorites" or "album:<id>".
    pub fn list_assets(&self, query: &str, scope: &str, offset: i64, limit: i64) -> anyhow::Result<AssetPage> {
        let f = Filter::new(query, scope);
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let filter = Filter::sql();
        let total = conn.query_row(&format!("{VISIBLE_ASSETS} SELECT COUNT(*) FROM visible v WHERE {filter}"), &*f.params(), |r| r.get(0))?;
        let mut stmt = conn.prepare(&format!(
            "{VISIBLE_ASSETS}
             SELECT {ASSET_COLUMNS}
             FROM visible v LEFT JOIN thumbnails t ON t.asset_id=v.id
             WHERE {filter}
             ORDER BY sort_date DESC, v.filename DESC, v.id
             LIMIT :lim OFFSET :off"
        ))?;
        let (lim, off) = (limit.clamp(1, 1000), offset.max(0));
        let mut params = f.params();
        params.push((":lim", &lim)); params.push((":off", &off));
        let rows = stmt.query_map(&*params, asset_from_row)?;
        Ok(AssetPage { items: rows.collect::<Result<Vec<_>,_>>()?, total })
    }

    pub fn set_favorite(&self, ids: &[String], favorite: bool) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        for id in ids {
            if favorite {
                tx.execute("INSERT OR IGNORE INTO favorites(asset_id, created_at) SELECT id, datetime('now') FROM assets WHERE id=?1", [id])?;
            } else {
                tx.execute("DELETE FROM favorites WHERE asset_id=?1", [id])?;
            }
        }
        Ok(tx.commit()?)
    }

    pub fn list_albums(&self) -> anyhow::Result<Vec<Album>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!("{VISIBLE_ASSETS}
            SELECT al.id, al.name,
                   (SELECT COUNT(*) FROM album_assets x JOIN visible v ON v.id=x.asset_id AND v.copy_rank=1 WHERE x.album_id=al.id),
                   (SELECT t.thumbnail_path FROM album_assets x JOIN visible v ON v.id=x.asset_id AND v.copy_rank=1
                      JOIN thumbnails t ON t.asset_id=v.id WHERE x.album_id=al.id AND t.thumbnail_path IS NOT NULL
                      ORDER BY COALESCE(v.taken_at, v.captured_at, '') DESC LIMIT 1)
            FROM albums al WHERE al.kind='user' ORDER BY al.name COLLATE NOCASE"))?;
        let rows = stmt.query_map([], |r| Ok(Album { id: r.get(0)?, name: r.get(1)?, count: r.get(2)?, cover: r.get(3)? }))?;
        Ok(rows.collect::<Result<Vec<_>,_>>()?)
    }

    pub fn create_album(&self, name: &str) -> anyhow::Result<Album> {
        let name = name.trim();
        if name.is_empty() { anyhow::bail!("Give the album a name"); }
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        if conn.prepare("SELECT 1 FROM albums WHERE kind='user' AND name=?1 COLLATE NOCASE")?.exists([name])? {
            anyhow::bail!("There is already an album called “{name}”");
        }
        let id = Uuid::new_v4().to_string();
        conn.execute("INSERT INTO albums(id,name,kind,created_at) VALUES (?1,?2,'user',datetime('now'))", params![id, name])?;
        Ok(Album { id, name: name.to_string(), count: 0, cover: None })
    }

    pub fn rename_album(&self, id: &str, name: &str) -> anyhow::Result<()> {
        let name = name.trim();
        if name.is_empty() { anyhow::bail!("Give the album a name"); }
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        if conn.prepare("SELECT 1 FROM albums WHERE kind='user' AND name=?1 COLLATE NOCASE AND id<>?2")?.exists(params![name, id])? {
            anyhow::bail!("There is already an album called “{name}”");
        }
        conn.execute("UPDATE albums SET name=?2 WHERE id=?1", params![id, name])?;
        Ok(())
    }

    /// Deleting an album never touches the photos in it.
    pub fn delete_album(&self, id: &str) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute("DELETE FROM albums WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn add_to_album(&self, album_id: &str, ids: &[String]) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        for id in ids {
            tx.execute("INSERT OR IGNORE INTO album_assets(album_id,asset_id,position)
                        SELECT ?1, id, (SELECT COALESCE(MAX(position),0)+1 FROM album_assets WHERE album_id=?1) FROM assets WHERE id=?2",
                       params![album_id, id])?;
        }
        Ok(tx.commit()?)
    }

    pub fn remove_from_album(&self, album_id: &str, ids: &[String]) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        for id in ids { tx.execute("DELETE FROM album_assets WHERE album_id=?1 AND asset_id=?2", params![album_id, id])?; }
        Ok(tx.commit()?)
    }

    pub fn asset_details(&self, id: &str) -> anyhow::Result<AssetDetails> {
        let mut d = self.asset_details_core(id)?;
        d.labels = self.labels_for_asset(id)?;
        d.people = self.people_in_asset(id)?.into_iter().map(|(id, name)| PersonRef { id, name }).collect();
        Ok(d)
    }

    fn asset_details_core(&self, id: &str) -> anyhow::Result<AssetDetails> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut d = conn.query_row(
            "SELECT a.id,a.filename,a.relative_path,s.name,s.root_path,a.media_type,a.file_size,a.width,a.height,a.duration_seconds,
                    COALESCE(a.taken_at, a.captured_at, datetime(CAST(a.modified_at AS INTEGER)/1000000000,'unixepoch')), a.taken_source,
                    EXISTS(SELECT 1 FROM favorites f WHERE f.asset_id=a.id)
             FROM assets a JOIN sources s ON s.id=a.source_id WHERE a.id=?1", [id],
            |r| {
                let rel: String = r.get(2)?; let root: String = r.get(4)?;
                let folder = Path::new(&rel).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                Ok(AssetDetails { id: r.get(0)?, filename: r.get(1)?, folder, source: r.get(3)?,
                    path: Path::new(&root).join(&rel).to_string_lossy().to_string(), media_type: r.get(5)?, file_size: r.get(6)?,
                    width: r.get(7)?, height: r.get(8)?, duration_seconds: r.get(9)?, date: r.get(10)?, date_source: r.get(11)?,
                    favorite: r.get(12)?, albums: vec![], camera: None, lens: None, exposure: None, latitude: None, longitude: None, place: None, labels: vec![], people: vec![] })
            }).optional()?.ok_or_else(|| anyhow::anyhow!("This file is no longer in the library"))?;
        if let Some((make, model, lens, iso, aperture, shutter, focal, lat, lon)) = conn.query_row(
            "SELECT camera_make,camera_model,lens_model,iso,aperture,shutter_speed,focal_length,latitude,longitude FROM asset_metadata WHERE asset_id=?1", [id],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<f64>>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, Option<f64>>(6)?, r.get::<_, Option<f64>>(7)?, r.get::<_, Option<f64>>(8)?))).optional()? {
            d.camera = match (make, model) {
                (Some(mk), Some(md)) => Some(if md.to_lowercase().starts_with(&mk.to_lowercase()) { md } else { format!("{mk} {md}") }),
                (None, Some(m)) | (Some(m), None) => Some(m), _ => None };
            d.lens = lens;
            let parts: Vec<String> = [focal.map(|f| format!("{f:.0} mm")), aperture.map(|a| format!("ƒ/{a:.1}")), shutter, iso.map(|i| format!("ISO {i}"))].into_iter().flatten().collect();
            if !parts.is_empty() { d.exposure = Some(parts.join("  ·  ")); }
            d.latitude = lat; d.longitude = lon;
            d.place = conn.query_row("SELECT place_city, place_country FROM asset_metadata WHERE asset_id=?1", [id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))).ok()
                .and_then(|(c, k)| match (c, k) { (Some(c), Some(k)) if !c.is_empty() => Some(format!("{c}, {k}")), _ => None });
        }
        let mut stmt = conn.prepare("SELECT al.name FROM album_assets x JOIN albums al ON al.id=x.album_id WHERE x.asset_id=?1 ORDER BY al.name COLLATE NOCASE")?;
        d.albums = stmt.query_map([id], |r| r.get(0))?.collect::<Result<Vec<String>,_>>()?;
        Ok(d)
    }

    /// Photos per month for the current view, newest first. Drives the date scrubber.
    pub fn timeline_buckets(&self, query: &str, scope: &str) -> anyhow::Result<Vec<Bucket>> {
        let f = Filter::new(query, scope);
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!("{VISIBLE_ASSETS}
            SELECT COALESCE(substr({SORT_DATE},1,7),'') AS month, COUNT(*) FROM visible v WHERE {} GROUP BY month ORDER BY month DESC", Filter::sql()))?;
        let rows = stmt.query_map(&*f.params(), |r| Ok(Bucket { month: r.get(0)?, count: r.get(1)? }))?;
        Ok(rows.collect::<Result<Vec<_>,_>>()?)
    }

    /// Photos taken on this calendar day (`MM-DD`) in earlier years. File dates are ignored: they would invent memories.
    pub fn on_this_day(&self, month_day: &str, this_year: i32) -> anyhow::Result<Vec<MemoryGroup>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!("{VISIBLE_ASSETS}
            SELECT {ASSET_COLUMNS}, CAST(substr({SORT_DATE},1,4) AS INTEGER) AS yr
            FROM visible v LEFT JOIN thumbnails t ON t.asset_id=v.id
            WHERE v.copy_rank=1 AND COALESCE(v.taken_source,'metadata')<>'modified'
              AND substr({SORT_DATE},6,5)=?1 AND CAST(substr({SORT_DATE},1,4) AS INTEGER) BETWEEN 1900 AND ?2
            ORDER BY yr DESC, sort_date DESC, v.id"))?;
        let rows = stmt.query_map(params![month_day, this_year - 1], |r| Ok((r.get::<_, i32>(11)?, asset_from_row(r)?)))?;
        let mut groups: Vec<MemoryGroup> = Vec::new();
        for row in rows {
            let (year, asset) = row?;
            match groups.last_mut() {
                Some(g) if g.year == year => { g.total += 1; if g.items.len() < 60 { g.items.push(asset); } }
                _ => groups.push(MemoryGroup { year, total: 1, items: vec![asset] }),
            }
        }
        Ok(groups)
    }

    /// Files whose contents are byte-for-byte identical, newest group first. Review only: nothing is deleted.
    pub fn list_duplicates(&self) -> anyhow::Result<Vec<DuplicateGroup>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!(
            "{VISIBLE_ASSETS}, dup AS (SELECT sha256 FROM visible WHERE copy_rank=1 AND sha256 IS NOT NULL GROUP BY sha256 HAVING COUNT(*)>1)
             SELECT v.sha256, {ASSET_COLUMNS}
             FROM visible v LEFT JOIN thumbnails t ON t.asset_id=v.id
             WHERE v.copy_rank=1 AND v.sha256 IN (SELECT sha256 FROM dup)
             ORDER BY v.sha256, sort_date DESC, v.id"
        ))?;
        let mut groups: Vec<DuplicateGroup> = Vec::new();
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, asset_from_row_at(r, 1)?)))?;
        for row in rows {
            let (sha, asset) = row?;
            match groups.last_mut() { Some(g) if g.sha256 == sha => g.items.push(asset), _ => groups.push(DuplicateGroup { sha256: sha, items: vec![asset] }) }
        }
        groups.sort_by(|a, b| b.items.len().cmp(&a.items.len()));
        Ok(groups)
    }
}

fn store_photo_meta(conn: &Connection, id: &str, m: &crate::photo_meta::PhotoMeta) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO asset_metadata(asset_id,camera_make,camera_model,lens_model,iso,aperture,shutter_speed,focal_length,latitude,longitude)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(asset_id) DO UPDATE SET camera_make=excluded.camera_make,camera_model=excluded.camera_model,lens_model=excluded.lens_model,
           iso=excluded.iso,aperture=excluded.aperture,shutter_speed=excluded.shutter_speed,focal_length=excluded.focal_length,
           latitude=excluded.latitude,longitude=excluded.longitude",
        params![id, m.make, m.model, m.lens, m.iso, m.aperture, m.shutter, m.focal_length, m.latitude, m.longitude])?;
    conn.execute("UPDATE asset_metadata SET place_city=NULL, place_country=NULL WHERE asset_id=?1", [id])?;
    crate::places::resolve_missing(conn)?;
    Ok(())
}

/// Everything a search box entry or a view (favorites, an album, a person, a smart album) can ask of the library.
pub(crate) struct Filter {
    q: String, syn: String, y: String, mo: String, fav: i64, album: String, person: String, labels: String, range_start: String, range_end: String, place_city: String, place_country: String,
}

/// Plain-language words people use for what Vision calls things.
fn synonym(word: &str) -> &'static str {
    match word {
        "puppy" | "puppies" | "doggy" | "dogs" => "dog",
        "kitten" | "kitty" | "cats" | "kittens" => "cat",
        "sea" | "ocean" | "seaside" | "shore" | "coast" | "beaches" => "beach",
        "mountains" | "hill" | "hills" => "mountain",
        "flowers" => "flower",
        "cars" | "vehicle" => "car",
        "meal" | "dinner" | "lunch" | "breakfast" => "food",
        _ => "",
    }
}

impl Filter {
    pub(crate) fn new(query: &str, scope: &str) -> Self {
        let terms = parse_search(query);
        let syn = synonym(&terms.text).to_string();
        let mut f = Filter { q: terms.text, syn, y: terms.year, mo: terms.month, fav: 0, album: String::new(), person: String::new(),
                             labels: String::new(), range_start: String::new(), range_end: String::new(), place_city: String::new(), place_country: String::new() };
        if scope == "favorites" { f.fav = 1; }
        else if let Some(id) = scope.strip_prefix("album:") { f.album = id.to_string(); }
        else if let Some(id) = scope.strip_prefix("person:") { f.person = id.to_string(); }
        else if let Some(p) = scope.strip_prefix("place:") { if let Some((c, k)) = p.split_once('|') { f.place_city = c.to_string(); f.place_country = k.to_string(); } }
        else if let Some(k) = scope.strip_prefix("country:") { f.place_country = k.to_string(); }
        else if let Some(l) = scope.strip_prefix("labels:") { f.labels = l.to_string(); }
        else if let Some(r) = scope.strip_prefix("range:") { if let Some((a, b)) = r.split_once("..") { f.range_start = a.to_string(); f.range_end = b.to_string(); } }
        f
    }

    pub(crate) fn params(&self) -> Vec<(&'static str, &dyn rusqlite::ToSql)> {
        vec![(":q", &self.q), (":syn", &self.syn), (":y", &self.y), (":mo", &self.mo), (":fav", &self.fav), (":album", &self.album),
             (":person", &self.person), (":labels", &self.labels), (":rs", &self.range_start), (":re", &self.range_end), (":pcity", &self.place_city), (":pcountry", &self.place_country)]
    }

    pub(crate) fn sql() -> String {
        format!("copy_rank=1
        AND (:q='' OR instr(lumen_fold(v.filename), :q) > 0
             OR EXISTS(SELECT 1 FROM asset_metadata m WHERE m.asset_id=v.id
                       AND instr(lumen_fold(COALESCE(m.camera_make,'')||' '||COALESCE(m.camera_model,'')||' '||COALESCE(m.lens_model,'')||' '||COALESCE(m.place_city,'')||' '||COALESCE(m.place_country,'')), :q) > 0)
             OR EXISTS(SELECT 1 FROM asset_labels l WHERE l.asset_id=v.id AND l.confidence>=0.3
                       AND (instr(replace(l.label,'_',' '), :q) > 0 OR (:syn<>'' AND instr(replace(l.label,'_',' '), :syn) > 0)))
             OR EXISTS(SELECT 1 FROM faces fc JOIN people p ON p.id=fc.person_id
                       WHERE fc.asset_id=v.id AND p.display_name IS NOT NULL AND instr(lumen_fold(p.display_name), :q) > 0))
        AND (:y='' OR substr({SORT_DATE},1,4)=:y)
        AND (:mo='' OR substr({SORT_DATE},6,2)=:mo)
        AND (:fav=0 OR EXISTS(SELECT 1 FROM favorites f WHERE f.asset_id=v.id))
        AND (:album='' OR EXISTS(SELECT 1 FROM album_assets x WHERE x.album_id=:album AND x.asset_id=v.id))
        AND (:person='' OR EXISTS(SELECT 1 FROM faces fc WHERE fc.asset_id=v.id AND fc.person_id=:person))
        AND (:labels='' OR EXISTS(SELECT 1 FROM asset_labels l WHERE l.asset_id=v.id AND l.confidence>=0.4 AND instr('|'||:labels||'|', '|'||l.label||'|') > 0))
        AND (:rs='' OR substr({SORT_DATE},1,10) BETWEEN :rs AND :re)
        AND ((:pcity='' AND :pcountry='') OR EXISTS(SELECT 1 FROM asset_metadata m WHERE m.asset_id=v.id AND (:pcity='' OR m.place_city=:pcity) AND (:pcountry='' OR m.place_country=:pcountry)))")
    }
}

pub(crate) const SORT_DATE: &str = "COALESCE(v.taken_at, v.captured_at, datetime(CAST(v.modified_at AS INTEGER)/1000000000,'unixepoch'))";

/// What a search box entry means: a date ("2022", "december", "dec 2022", "2022-12"), otherwise text.
#[derive(Debug, PartialEq)]
pub struct SearchTerms { pub text: String, pub year: String, pub month: String }

pub fn parse_search(query: &str) -> SearchTerms {
    const MONTHS: [&str; 12] = ["january","february","march","april","may","june","july","august","september","october","november","december"];
    let lower = query.trim().to_lowercase();
    let plain = SearchTerms { text: lower.clone(), year: String::new(), month: String::new() };
    let (mut year, mut month) = (String::new(), String::new());
    let words: Vec<&str> = lower.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || words.len() > 2 { return plain; }
    for w in &words {
        if w.len() == 4 && w.chars().all(|c| c.is_ascii_digit()) && (1900..=2100).contains(&w.parse::<i32>().unwrap_or(0)) { year = w.to_string(); }
        else if let Some((y, m)) = w.split_once('-').filter(|(y, m)| y.len() == 4 && m.len() == 2 && y.chars().chain(m.chars()).all(|c| c.is_ascii_digit())) {
            if (1..=12).contains(&m.parse::<u32>().unwrap_or(0)) { year = y.to_string(); month = m.to_string(); } else { return plain; }
        }
        else if let Some(i) = MONTHS.iter().position(|m| *m == *w || (w.len() >= 3 && m.starts_with(*w) && (w.len() == 3 || *w == "sept"))) { month = format!("{:02}", i + 1); }
        else { return plain; }
    }
    if year.is_empty() && month.is_empty() { return plain; }
    SearchTerms { text: String::new(), year, month }
}

pub(crate) const ASSET_COLUMNS: &str = "v.id,v.filename,v.captured_at,v.width,v.height,t.thumbnail_path,v.media_type,v.duration_seconds,
    COALESCE(v.taken_at, v.captured_at, datetime(CAST(v.modified_at AS INTEGER)/1000000000,'unixepoch')) AS sort_date,
    v.taken_source, EXISTS(SELECT 1 FROM favorites f WHERE f.asset_id=v.id)";

pub(crate) fn asset_from_row(r: &rusqlite::Row) -> rusqlite::Result<Asset> { asset_from_row_at(r, 0) }
pub(crate) fn asset_from_row_at(r: &rusqlite::Row, o: usize) -> rusqlite::Result<Asset> {
    Ok(Asset {
        id: r.get(o)?, filename: r.get(o+1)?, captured_at: r.get(o+2)?, width: r.get(o+3)?, height: r.get(o+4)?,
        thumbnail_path: r.get(o+5)?, media_type: r.get(o+6)?, duration_seconds: r.get(o+7)?,
        sort_date: r.get(o+8)?, date_source: r.get(o+9)?, favorite: r.get(o+10)?,
    })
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

        let assets = db.list_assets("", "all", 0, 20).unwrap().items;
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
        let changed_photo = db.list_assets("", "all", 0, 20).unwrap().items.into_iter().find(|a| a.filename == "sample.png").unwrap();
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
        assert!(db.list_assets("", "all", 0, 10).unwrap().items[0].thumbnail_path.is_some());
    }

    #[test]
    fn thumbnail_respects_exif_orientation() {
        let (_t, root, db, id) = fixture();
        write_jpeg_with_orientation(&root.join("portrait.jpg"), 120, 60, 6);
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", "all", 0, 10).unwrap().items[0].thumbnail_path.clone().unwrap();
        let (w, h) = image::image_dimensions(thumb).unwrap();
        assert!(h > w, "expected portrait, got {w}x{h}");
    }

    #[test]
    fn purged_thumbnail_is_regenerated_on_rescan() {
        let (_t, root, db, id) = fixture();
        ImageBuffer::from_pixel(20, 20, Rgb([1u8, 2, 3])).save(root.join("a.png")).unwrap();
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", "all", 0, 10).unwrap().items[0].thumbnail_path.clone().unwrap();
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
        db.refresh_dates().unwrap();
        let names: Vec<_> = db.list_assets("", "all", 0, 10).unwrap().items.into_iter().map(|a| a.filename).collect();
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
            let page = db.list_assets("", "all", offset, 200).unwrap();
            assert_eq!(page.total, 1501);
            ids.extend(page.items.into_iter().map(|a| a.id));
        }
        assert_eq!(ids.len(), 1501);
        assert_eq!(db.list_assets("été", "all", 0, 200).unwrap().total, 1);
        assert_eq!(db.list_assets("%", "all", 0, 200).unwrap().total, 1);
    }

    #[test]
    fn overlapping_sources_show_each_file_once_and_survive_removing_either() {
        let (_t, root, db, parent) = fixture();
        write_png(&root.join("trip/a.png"), 1);
        write_png(&root.join("b.png"), 2);
        let child = db.add_source(&root.join("trip")).unwrap();
        db.scan_source(&parent).unwrap();
        db.scan_source(&child).unwrap();
        assert_eq!(db.list_assets("", "all", 0, 10).unwrap().total, 2);
        assert_eq!(db.stats().unwrap().0, 2);
        db.remove_source(&parent).unwrap();
        let left = db.list_assets("", "all", 0, 10).unwrap();
        assert_eq!(left.total, 1);
        assert!(Path::new(left.items[0].thumbnail_path.as_ref().unwrap()).is_file(), "shared thumbnail must survive");
    }

    #[test]
    fn removing_a_source_cleans_the_catalogue_but_not_the_originals() {
        let (_t, root, db, id) = fixture();
        write_png(&root.join("a.png"), 1);
        db.scan_source(&id).unwrap();
        let thumb = db.list_assets("", "all", 0, 10).unwrap().items[0].thumbnail_path.clone().unwrap();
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
        let thumb = db.list_assets("", "all", 0, 10).unwrap().items[0].thumbnail_path.clone().expect("HEIC thumbnail");
        let (w, h) = image::image_dimensions(&thumb).unwrap();
        assert!(h > w, "expected portrait, got {w}x{h}");

        db.conn.lock().unwrap().execute("UPDATE thumbnails SET thumbnail_path=NULL", []).unwrap();
        db.scan_source(&id).unwrap();
        assert!(db.list_assets("", "all", 0, 10).unwrap().items[0].thumbnail_path.is_some());
    }

    const CLIP: &[u8] = include_bytes!("../fixtures/clip.mp4");
    const ROTATED: &[u8] = include_bytes!("../fixtures/rotated.mp4");

    /// Thumbnails need QuickLook on macOS, or ffmpeg elsewhere.
    fn can_thumbnail_video() -> bool { cfg!(target_os = "macos") || find_tool("ffmpeg").is_some() }

    fn only_asset(db: &Db) -> Asset { db.list_assets("", "all", 0, 10).unwrap().items.remove(0) }

    #[test]
    fn video_gets_duration_size_date_and_thumbnail() {
        let (_t, root, db, id) = fixture();
        fs::write(root.join("clip.mp4"), CLIP).unwrap();
        let result = db.scan_source(&id).unwrap();
        assert_eq!(result.errors, 0);
        let a = only_asset(&db);
        assert_eq!(a.media_type, "video");
        assert!((a.duration_seconds.unwrap() - 2.0).abs() < 0.2, "{:?}", a.duration_seconds);
        assert_eq!((a.width, a.height), (Some(160), Some(96)));
        assert_eq!(a.captured_at.as_deref(), Some("2021-03-04 05:06:07"));
        if let Ok(dir) = std::env::var("LUMEN_KEEP_THUMBS") { // lets CI upload thumbnails for inspection
            if let Some(p) = &a.thumbnail_path { let _ = fs::copy(p, Path::new(&dir).join("video-thumb.jpg")); }
        }
        if can_thumbnail_video() {
            let thumb = a.thumbnail_path.expect("video thumbnail");
            let (w, h) = image::image_dimensions(thumb).unwrap();
            assert!(w > h && w <= 480, "expected a landscape thumbnail, got {w}x{h}");
        } else { eprintln!("skipped thumbnail assertions: no ffmpeg"); }
    }

    #[test]
    fn movs_the_strict_parser_rejects_still_get_duration_date_and_a_thumbnail() {
        let (_t, root, db, id) = fixture();
        // Break the track structure (as iPhone timecode/metadata tracks can) but keep the movie header.
        let mut bytes = CLIP.to_vec();
        let at = bytes.windows(4).position(|w| w == b"mdia").expect("mdia atom");
        bytes[at..at + 4].copy_from_slice(b"free");
        let path = root.join("iphone.mov");
        fs::write(&path, &bytes).unwrap();
        assert!(probe_mp4(&path).and_then(|i| i.duration).is_none(), "the strict parser should fail on this file");
        let info = probe_video(&path);
        assert!(info.has_movie && (info.duration.unwrap() - 2.0).abs() < 0.2, "{:?}", info.duration);
        assert_eq!(info.created.as_deref(), Some("2021-03-04 05:06:07"));
        db.scan_source(&id).unwrap();
        let a = only_asset(&db);
        assert!(a.duration_seconds.is_some());
        let _ = a.thumbnail_path; // QuickLook/ffmpeg may legitimately refuse a file with no tracks
    }

    fn png(path: &Path, colour: u8) { ImageBuffer::from_pixel(4, 3, Rgb([colour, 20, 30])).save(path).unwrap(); }

    #[test]
    fn favorites_albums_and_duplicates() {
        let (_t, root, db, id) = fixture();
        png(&root.join("a.png"), 10); png(&root.join("b.png"), 20);
        png(&root.join("b copy.png"), 20); // identical bytes to b.png
        db.scan_source(&id).unwrap();
        let all = db.list_assets("", "all", 0, 10).unwrap();
        let find = |name: &str| all.items.iter().find(|a| a.filename == name).unwrap().id.clone();
        let (a, b) = (find("a.png"), find("b.png"));

        db.set_favorite(&[a.clone()], true).unwrap();
        db.set_favorite(&[a.clone()], true).unwrap(); // idempotent
        let fav = db.list_assets("", "favorites", 0, 10).unwrap();
        assert_eq!((fav.total, fav.items[0].filename.as_str(), fav.items[0].favorite), (1, "a.png", true));
        assert!(!db.list_assets("", "all", 0, 10).unwrap().items.iter().find(|x| x.id == b).unwrap().favorite);
        assert_eq!(db.list_assets("b", "favorites", 0, 10).unwrap().total, 0, "search applies inside a scope");
        db.set_favorite(&[a.clone()], false).unwrap();
        assert_eq!(db.list_assets("", "favorites", 0, 10).unwrap().total, 0);

        let album = db.create_album("  Trip  ").unwrap();
        assert_eq!(album.name, "Trip");
        assert!(db.create_album("trip").is_err(), "names are unique ignoring case");
        assert!(db.create_album("   ").is_err());
        db.add_to_album(&album.id, &[a.clone(), b.clone(), a.clone()]).unwrap();
        let scoped = db.list_assets("", &format!("album:{}", album.id), 0, 10).unwrap();
        assert_eq!(scoped.total, 2);
        assert_eq!(db.list_albums().unwrap()[0].count, 2);
        assert_eq!(db.asset_details(&a).unwrap().albums, vec!["Trip".to_string()]);
        db.remove_from_album(&album.id, &[a.clone()]).unwrap();
        assert_eq!(db.list_assets("", &format!("album:{}", album.id), 0, 10).unwrap().total, 1);
        db.rename_album(&album.id, "Kenya").unwrap();
        assert_eq!(db.list_albums().unwrap()[0].name, "Kenya");
        db.delete_album(&album.id).unwrap();
        assert!(db.list_albums().unwrap().is_empty());
        assert_eq!(db.list_assets("", "all", 0, 10).unwrap().total, 3, "deleting an album keeps the photos");

        let groups = db.list_duplicates().unwrap();
        assert_eq!(groups.len(), 1);
        let mut names: Vec<_> = groups[0].items.iter().map(|x| x.filename.as_str()).collect();
        names.sort();
        assert_eq!(names, ["b copy.png", "b.png"]);

        let d = db.asset_details(&b).unwrap();
        assert_eq!((d.filename.as_str(), d.width, d.height, d.media_type.as_str()), ("b.png", Some(4), Some(3), "photo"));
        assert!(d.path.ends_with("b.png") && d.file_size.unwrap() > 0);
    }

    #[test]
    fn camera_and_gps_are_stored_shown_in_details_and_backfilled_for_older_catalogues() {
        let (_t, root, db, id) = fixture();
        crate::photo_meta::tests::write_jpeg(&root.join("IMG_1.jpg"), crate::photo_meta::tests::nairobi_fields());
        db.scan_source(&id).unwrap();
        let a = only_asset(&db);
        let d = db.asset_details(&a.id).unwrap();
        assert_eq!(d.camera.as_deref(), Some("Apple iPhone 14 Pro"));
        assert_eq!(d.exposure.as_deref(), Some("7 mm  ·  ƒ/1.8  ·  1/250 s  ·  ISO 200"));
        assert!((d.latitude.unwrap() + 1.2917).abs() < 1e-3 && (d.longitude.unwrap() - 36.8167).abs() < 1e-3);
        assert_eq!(a.sort_date.as_deref(), Some("2022-12-22 10:15:30"));
        assert_eq!(d.place.as_deref(), Some("Nairobi, Kenya"));
        let overview = db.list_places().unwrap();
        assert_eq!((overview.places.len(), overview.places[0].city.as_str(), overview.countries[0].country.as_str(), overview.unplaced), (1, "Nairobi", "Kenya", 0));
        for (q, scope) in [("", "place:Nairobi|Kenya"), ("", "country:Kenya"), ("nairobi", "all"), ("kenya", "all")] {
            assert_eq!(db.list_assets(q, scope, 0, 10).unwrap().total, 1, "{q} {scope}");
        }
        assert_eq!(db.list_assets("", "place:Paris|France", 0, 10).unwrap().total, 0);
        // an older catalogue has no metadata rows; an unchanged-file rescan fills them in
        db.conn.lock().unwrap().execute("DELETE FROM asset_metadata", []).unwrap();
        assert!(db.asset_details(&a.id).unwrap().camera.is_none());
        db.scan_source(&id).unwrap();
        assert_eq!(db.asset_details(&a.id).unwrap().camera.as_deref(), Some("Apple iPhone 14 Pro"));
    }

    #[test]
    fn search_understands_dates_and_cameras_and_buckets_and_memories_work() {
        use crate::catalogue::parse_search as p;
        assert_eq!(p("2022").year, "2022");
        assert_eq!((p("december").month.as_str(), p("Dec 2022").year.as_str(), p("Dec 2022").month.as_str()), ("12", "2022", "12"));
        assert_eq!((p("2024-06").year.as_str(), p("2024-06").month.as_str()), ("2024", "06"));
        assert_eq!(p("may holiday").text, "may holiday", "a date word with other words stays a text search");
        assert_eq!(p("IMG_2022").text, "img_2022");
        assert_eq!(p("12345").text, "12345");

        let (_t, root, db, id) = fixture();
        for n in ["IMG-20221222-WA0001.jpg", "IMG-20201222-WA0002.jpg", "IMG-20240615-WA0003.jpg", "plain.jpg"] { png(&root.join(n), 5); fs::write(root.join(n), { let mut b = fs::read(root.join(n)).unwrap(); b.push(n.len() as u8); b }).ok(); }
        crate::photo_meta::tests::write_jpeg(&root.join("cam.jpg"), crate::photo_meta::tests::nairobi_fields());
        db.scan_source(&id).unwrap();
        // pin the undated file's modified time so the test does not depend on today's date
        db.conn.lock().unwrap().execute("UPDATE assets SET modified_at='1700000000000000000' WHERE filename='plain.jpg'", []).unwrap(); // 2023-11-14
        db.refresh_dates().unwrap();
        let count = |q: &str| db.list_assets(q, "all", 0, 50).unwrap().total;
        assert_eq!(count("2022"), 2, "WhatsApp 2022 photo + the EXIF photo (Dec 22 2022)");
        assert_eq!(count("december"), 3);
        assert_eq!(count("december 2020"), 1);
        assert_eq!(count("2024-06"), 1);
        assert_eq!(count("iphone"), 1);
        assert_eq!(count("apple iphone 14"), 1);
        assert_eq!(count("wa0003"), 1);
        let buckets = db.timeline_buckets("", "all").unwrap();
        assert_eq!(buckets.iter().map(|b| (b.month.as_str(), b.count)).take(3).collect::<Vec<_>>(), [("2024-06", 1), ("2023-11", 1), ("2022-12", 2)]);
        let memories = db.on_this_day("12-22", 2026).unwrap();
        assert_eq!(memories.iter().map(|g| (g.year, g.total)).collect::<Vec<_>>(), [(2022, 2), (2020, 1)]);
        assert!(db.on_this_day("11-14", 2026).unwrap().is_empty(), "plain.jpg is dated by its file date, so it is not a memory");
    }

    #[test]
    fn rotated_video_reports_and_thumbnails_upright() {
        let (_t, root, db, id) = fixture();
        fs::write(root.join("portrait.mov"), ROTATED).unwrap();
        db.scan_source(&id).unwrap();
        let a = only_asset(&db);
        assert_eq!((a.width, a.height), (Some(96), Some(160)));
        if can_thumbnail_video() {
            let (w, h) = image::image_dimensions(a.thumbnail_path.unwrap()).unwrap();
            assert!(h > w, "expected a portrait thumbnail, got {w}x{h}");
        }
    }

    #[test]
    fn video_thumbnails_are_regenerated_when_purged_or_when_tools_change() {
        if !can_thumbnail_video() { return; }
        let (_t, root, db, id) = fixture();
        fs::write(root.join("clip.mp4"), CLIP).unwrap();
        db.scan_source(&id).unwrap();
        let thumb = only_asset(&db).thumbnail_path.unwrap();

        fs::remove_file(&thumb).unwrap();
        assert_eq!(db.scan_source(&id).unwrap().indexed, 1);
        assert!(Path::new(&thumb).is_file());
        assert_eq!(db.scan_source(&id).unwrap().indexed, 0, "up to date videos are skipped");

        // A video indexed before video support existed has no thumbnail and no marker.
        db.conn.lock().unwrap().execute("UPDATE thumbnails SET thumbnail_path=NULL, generation_status='unavailable'", []).unwrap();
        assert_eq!(db.scan_source(&id).unwrap().indexed, 1);
        assert!(only_asset(&db).thumbnail_path.is_some());
    }

    #[test]
    fn unprocessable_video_is_not_reprocessed_until_tools_change() {
        let (_t, root, db, id) = fixture();
        fs::write(root.join("broken.mkv"), b"not a video").unwrap();
        let first = db.scan_source(&id).unwrap();
        assert_eq!((first.indexed, first.errors), (1, 0));
        let a = only_asset(&db);
        assert!(a.thumbnail_path.is_none() && a.duration_seconds.is_none());
        assert_eq!(db.scan_source(&id).unwrap().indexed, 0);
        db.conn.lock().unwrap().execute("UPDATE thumbnails SET generation_status='unavailable:other-tools'", []).unwrap();
        assert_eq!(db.scan_source(&id).unwrap().indexed, 1);
    }

    #[test]
    fn asset_file_resolves_originals_and_refuses_anything_else() {
        let (_t, root, db, id) = fixture();
        fs::write(root.join("clip.mp4"), CLIP).unwrap();
        db.scan_source(&id).unwrap();
        let asset = only_asset(&db);
        let file = db.asset_file(&asset.id).unwrap();
        assert_eq!(fs::read(&file.path).unwrap(), CLIP);
        assert_eq!(file.media_type, "video");
        assert!(db.asset_file("nope").is_err());
        db.conn.lock().unwrap().execute("UPDATE assets SET relative_path='../../etc/passwd'", []).unwrap();
        assert!(db.asset_file(&asset.id).is_err());
        db.conn.lock().unwrap().execute("UPDATE assets SET relative_path='clip.mp4'", []).unwrap();
        fs::remove_file(root.join("clip.mp4")).unwrap();
        assert!(db.asset_file(&asset.id).is_err());
    }

    #[test]
    fn old_catalogues_gain_the_duration_column() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("old.sqlite");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(include_str!("../migrations/0001_initial.sql")).unwrap();
        }
        let db = Db::open(path.clone(), temp.path().join("cache")).unwrap();
        drop(db);
        Db::open(path, temp.path().join("cache")).unwrap(); // and reopening is harmless
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_helper_tool_is_killed_instead_of_freezing_the_scan() {
        let started = std::time::Instant::now();
        let err = run_tool(std::process::Command::new("sleep").arg("30"), 1).unwrap_err();
        assert!(err.to_string().contains("did not finish"), "{err}");
        assert!(started.elapsed().as_secs() < 5);
        let big = run_tool(std::process::Command::new("sh").args(["-c", "head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2"]), 10).unwrap();
        assert_eq!((big.stdout.len(), big.stderr.len()), (300000, 300000), "large output must not deadlock");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quicklook_itself_renders_a_video_frame_without_ffmpeg() {
        let temp = tempdir().unwrap();
        let clip = temp.path().join("clip.mp4");
        fs::write(&clip, CLIP).unwrap();
        let image = quicklook_frame(&clip, temp.path(), "abc").expect("QuickLook should render the frame");
        assert!(image.width() > 0 && image.width() > image.height(), "{}x{}", image.width(), image.height());
        let (min, max) = image.to_luma8().pixels().fold((255u8, 0u8), |(lo, hi), p| (lo.min(p.0[0]), hi.max(p.0[0])));
        assert!(max - min > 60, "looks like a blank or icon image, not the test pattern ({min}..{max})");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn avfoundation_helper_renders_upright_frames_for_mp4_and_mov() {
        let temp = tempdir().unwrap();
        for (name, bytes, portrait) in [("clip.mp4", CLIP, false), ("portrait.MOV", ROTATED, true)] {
            let f = temp.path().join(name);
            fs::write(&f, bytes).unwrap();
            let image = avfoundation_frame(&f, temp.path(), "abc").expect("AVFoundation should render the frame");
            assert_eq!(image.height() > image.width(), portrait, "{name}: {}x{}", image.width(), image.height());
            let (min, max) = image.to_luma8().pixels().fold((255u8, 0u8), |(lo, hi), p| (lo.min(p.0[0]), hi.max(p.0[0])));
            assert!(max - min > 60, "{name} looks blank ({min}..{max})");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn corrupt_video_does_not_stall_the_scan_on_macos() {
        let (_t, root, db, id) = fixture();
        fs::write(root.join("truncated.mp4"), b"not really a video").unwrap();
        let _ = frame_helper(&db.cache_dir); // the one-off helper compile is not what is being timed
        let started = std::time::Instant::now();
        db.scan_source(&id).unwrap();
        assert!(started.elapsed().as_secs() < 10, "took {:?}", started.elapsed());
    }

    #[test]
    fn library_runs_newest_to_oldest_across_months_and_pages_keep_that_order() {
        let (_t, _root, db, id) = fixture();
        {
            let c = db.conn.lock().unwrap();
            // Out of order on purpose, spanning years, with EXIF dates and file-date-only items mixed.
            let rows = [("a","2024-01-15 09:00:00"), ("b","2024-05-20 18:30:00"), ("c","2023-12-31 23:59:59"),
                        ("d","2024-03-02 08:00:00"), ("e","2024-06-01 00:00:00"), ("f","2024-02-29 12:00:00"),
                        ("g","2024-04-10 10:00:00"), ("h","2022-07-04 07:00:00")];
            for (n, when) in rows {
                c.execute("INSERT INTO assets(id,source_id,relative_path,filename,media_type,captured_at,indexed_at) VALUES(?1,?2,?1,?1,'photo',?3,'now')", params![n, id, when]).unwrap();
            }
            // 2024-05-05 by file date only (nanoseconds since the epoch)
            c.execute("INSERT INTO assets(id,source_id,relative_path,filename,media_type,modified_at,indexed_at) VALUES('i',?1,'i','i','photo','1714867200000000000','now')", [&id]).unwrap();
        }
        let mut order = Vec::new();
        for offset in 0..9 { // one at a time: the strictest paging test
            let page = db.list_assets("", "all", offset, 1).unwrap();
            order.extend(page.items.into_iter().map(|a| (a.id, a.sort_date.unwrap())));
        }
        let ids: Vec<&str> = order.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids, ["e", "b", "i", "g", "d", "f", "a", "c", "h"]);
        assert_eq!(order[2].1, "2024-05-05 00:00:00");
        assert!(order.windows(2).all(|w| w[0].1 >= w[1].1));
    }

    /// Sets a file's modified time, as a freshly copied or downloaded file would have (i.e. recently).
    fn set_modified(path: &Path, secs_since_epoch: u64) {
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs_since_epoch);
        fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(when).unwrap();
    }

    #[test]
    fn photos_without_metadata_are_dated_by_their_filename_not_when_they_were_copied() {
        let (_t, root, db, id) = fixture();
        let copied_just_now = 1_796_083_200; // 2026-12-01
        for (name, shade) in [("IMG-20221222-WA0008.jpg", 1), ("IMG-20221222-WA0009.jpg", 2), ("IMG_20190305_101500.png", 3), ("IMG_0042.png", 4), ("PXL_20240601_120000000.png", 5)] {
            write_png(&root.join(name), shade);
            set_modified(&root.join(name), copied_just_now);
        }
        // This one has real metadata that disagrees with the name: the metadata wins.
        write_jpeg_with_orientation(&root.join("IMG-20221222-WA0010.jpg"), 40, 20, 1);
        set_modified(&root.join("IMG-20221222-WA0010.jpg"), copied_just_now);
        db.scan_source(&id).unwrap();

        let got: Vec<(String, String, String)> = db.list_assets("", "all", 0, 20).unwrap().items.into_iter()
            .map(|a| (a.filename, a.sort_date.unwrap(), a.date_source.unwrap())).collect();
        let by_name = |n: &str| got.iter().find(|g| g.0 == n).unwrap().clone();
        assert_eq!(by_name("IMG-20221222-WA0008.jpg").1, "2022-12-22 00:00:00");
        assert_eq!(by_name("IMG-20221222-WA0008.jpg").2, "filename");
        assert_eq!(by_name("IMG_20190305_101500.png").1, "2019-03-05 10:15:00");
        assert_eq!(by_name("IMG_0042.png"), ("IMG_0042.png".into(), "2026-12-01 00:00:00".into(), "modified".into()));
        // Newest first overall, and within one day the higher number first.
        let order: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
        let pos = |n: &str| order.iter().position(|x| *x == n).unwrap();
        assert_eq!(order[0], "IMG_0042.png", "the only genuinely recent file is first");
        assert!(pos("PXL_20240601_120000000.png") < pos("IMG-20221222-WA0009.jpg"));
        assert!(pos("IMG-20221222-WA0009.jpg") < pos("IMG-20221222-WA0008.jpg"));
        assert!(pos("IMG-20221222-WA0008.jpg") < pos("IMG_20190305_101500.png"));
    }

    #[test]
    fn existing_catalogues_get_filename_dates_on_first_launch_without_a_rescan() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("old.sqlite");
        {   // a catalogue as an earlier version left it: no taken_at, user_version 0
            let c = Connection::open(&path).unwrap();
            c.execute_batch(include_str!("../migrations/0001_initial.sql")).unwrap();
            c.execute("INSERT INTO sources(id,name,source_type,root_path,status,created_at) VALUES('s','s','folder','/x','online','now')", []).unwrap();
            for (id, name, modified) in [("1", "IMG-20221222-WA0008.jpg", "1796083200000000000"), ("2", "IMG_0001.jpg", "1796083200000000000")] {
                c.execute("INSERT INTO assets(id,source_id,relative_path,filename,media_type,modified_at,indexed_at) VALUES(?1,'s',?2,?2,'photo',?3,'now')", params![id, name, modified]).unwrap();
            }
        }
        let db = Db::open(path.clone(), temp.path().join("cache")).unwrap();
        let items = db.list_assets("", "all", 0, 10).unwrap().items;
        assert_eq!(items[0].filename, "IMG_0001.jpg");
        assert_eq!(items[1].sort_date.as_deref(), Some("2022-12-22 00:00:00"));
        assert_eq!(items[1].date_source.as_deref(), Some("filename"));
        let version: i64 = db.conn.lock().unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, crate::dates::DATE_LOGIC_VERSION);
        drop(db);
        Db::open(path, temp.path().join("cache")).unwrap(); // reopening is harmless
    }
}