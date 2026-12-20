//! Scene labels, faces and people, and the albums Lumen suggests from them.
use crate::analysis::{self, Analysis, Analyzer, ANALYSIS_VERSION, MIN_FACES_PER_PERSON};
use crate::catalogue::{Db, Filter, SORT_DATE, VISIBLE_ASSETS};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::{fs, path::{Path, PathBuf}};
use uuid::Uuid;

pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("
        CREATE TABLE IF NOT EXISTS asset_labels (
            asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
            label TEXT NOT NULL, confidence REAL NOT NULL, PRIMARY KEY(asset_id, label));
        CREATE INDEX IF NOT EXISTS idx_labels_label ON asset_labels(label);
        CREATE TABLE IF NOT EXISTS asset_analysis (
            asset_id TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
            version INTEGER NOT NULL, face_count INTEGER NOT NULL DEFAULT 0, analyzed_at TEXT NOT NULL, error TEXT);
        CREATE TABLE IF NOT EXISTS faces (
            id TEXT PRIMARY KEY, asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
            x REAL NOT NULL, y REAL NOT NULL, w REAL NOT NULL, h REAL NOT NULL, quality REAL NOT NULL DEFAULT 0,
            embedding BLOB NOT NULL, person_id TEXT REFERENCES people(id) ON DELETE SET NULL, rejected_person TEXT);
        CREATE INDEX IF NOT EXISTS idx_faces_person ON faces(person_id);
        CREATE INDEX IF NOT EXISTS idx_faces_asset ON faces(asset_id);")?;
    for column in ["hidden INTEGER NOT NULL DEFAULT 0", "centroid BLOB", "face_count INTEGER NOT NULL DEFAULT 0"] {
        let name = column.split(' ').next().unwrap_or_default();
        if !conn.prepare("SELECT 1 FROM pragma_table_info('people') WHERE name=?1")?.exists([name])? {
            conn.execute(&format!("ALTER TABLE people ADD COLUMN {column}"), [])?;
        }
    }
    // Faces described by the first version (Apple Vision) cannot be compared with ArcFace vectors: start over once so every photo is re-read.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS intelligence_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")?;
    if !conn.prepare("SELECT 1 FROM intelligence_meta WHERE key='face_model'")?.exists([])? {
        conn.execute_batch("DELETE FROM faces; DELETE FROM people; DELETE FROM asset_analysis; INSERT INTO intelligence_meta(key,value) VALUES('face_model','arcface-mbf-v1');")?;
    }
    Ok(())
}

pub struct Pending { pub id: String, pub path: Option<PathBuf> }

#[derive(Serialize)]
pub struct Person { pub id: String, pub name: Option<String>, pub count: i64, pub cover: Option<String>, pub hidden: bool }

#[derive(Serialize)]
pub struct SmartAlbum { pub key: String, pub title: String, pub subtitle: String, pub kind: String, pub count: i64, pub cover: Option<String> }

#[derive(Serialize, Default, Clone, Copy)]
pub struct AnalysisProgress { pub done: i64, pub total: i64 }

/// Themes worth an album when enough photos match. The labels are Vision's scene names.
const THEMES: &[(&str, &[&str])] = &[
    ("Beaches", &["beach", "coast", "sand", "shore", "seashore"]),
    ("Sunsets and sunrises", &["sunset", "sunrise", "sunset_sunrise"]),
    ("Mountains", &["mountain", "mountainous_landforms", "hill", "volcano"]),
    ("Snow", &["snow", "winter", "ski"]),
    ("Dogs", &["dog", "puppy"]),
    ("Cats", &["cat", "kitten"]),
    ("Birds", &["bird"]),
    ("Wildlife", &["animal", "wildlife", "zebra", "elephant", "giraffe", "lion"]),
    ("Food", &["food", "meal", "dessert", "fruit", "vegetable", "pizza", "cake", "drink"]),
    ("Flowers and gardens", &["flower", "plant", "garden", "blossom"]),
    ("Cars", &["car", "vehicle", "automobile", "truck", "motorcycle"]),
    ("Boats", &["boat", "ship", "watercraft", "sailboat"]),
    ("Cities", &["city", "skyscraper", "street", "downtown"]),
    ("Documents and receipts", &["document", "text", "receipt", "paper", "handwriting", "screenshot"]),
    ("Weddings", &["wedding", "bride"]),
    ("Babies", &["baby", "toddler"]),
];

impl Db {
    // ------------------------------------------------------------------ analysis queue

    pub fn analysis_progress(&self) -> anyhow::Result<AnalysisProgress> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM assets WHERE availability='available'", [], |r| r.get(0))?;
        let done: i64 = conn.query_row("SELECT COUNT(*) FROM assets a JOIN asset_analysis x ON x.asset_id=a.id AND x.version>=?1 WHERE a.availability='available'", [ANALYSIS_VERSION], |r| r.get(0))?;
        Ok(AnalysisProgress { done, total })
    }

    /// Newest photos first, so what you see on screen is understood before the archive.
    /// Makes the background worker read every photo again (people keep their names; faces re-attach to them).
    pub fn clear_analysis(&self) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute("DELETE FROM asset_analysis", [])?;
        Ok(())
    }

    pub fn next_unanalyzed(&self, limit: i64) -> anyhow::Result<Vec<Pending>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!(
            "SELECT a.id, s.root_path, a.relative_path, a.media_type, t.thumbnail_path
             FROM assets a JOIN sources s ON s.id=a.source_id LEFT JOIN thumbnails t ON t.asset_id=a.id
             LEFT JOIN asset_analysis x ON x.asset_id=a.id
             WHERE a.availability='available' AND (x.asset_id IS NULL OR x.version<?1)
             ORDER BY COALESCE(a.taken_at, a.captured_at, '') DESC, a.id LIMIT ?2"))?;
        let rows = stmt.query_map(params![ANALYSIS_VERSION, limit], |r| {
            let (root, rel, kind, thumb): (String, String, String, Option<String>) = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            let is_video = kind == "video";
            // A video is understood from its preview frame.
            let path = if is_video { thumb.map(PathBuf::from) } else { Some(Path::new(&root).join(rel)) };
            Ok(Pending { id: r.get(0)?, path })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn analyze_one(&self, item: &Pending, analyzer: &Analyzer) {
        let tmp = self.cache_dir.join("analysis-tmp").join(&item.id);
        let _ = fs::remove_dir_all(&tmp);
        let result = match &item.path {
            Some(p) if p.is_file() => analyzer(p, &tmp),
            Some(p) => Err(anyhow::anyhow!("file not found: {}", p.display())),
            None => Err(anyhow::anyhow!("no preview frame to analyze")),
        };
        let stored = match result {
            Ok(analysis) => self.store_analysis(&item.id, &analysis),
            Err(e) => self.record_analysis_error(&item.id, &e.to_string()),
        };
        if let Err(e) = stored { eprintln!("lumen: could not store analysis for {}: {e}", item.id); }
        let _ = fs::remove_dir_all(&tmp);
    }

    fn record_analysis_error(&self, id: &str, error: &str) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute("INSERT INTO asset_analysis(asset_id,version,face_count,analyzed_at,error) VALUES(?1,?2,0,datetime('now'),?3)
                      ON CONFLICT(asset_id) DO UPDATE SET version=excluded.version, analyzed_at=excluded.analyzed_at, error=excluded.error", params![id, ANALYSIS_VERSION, error])?;
        Ok(())
    }

    pub fn store_analysis(&self, id: &str, a: &Analysis) -> anyhow::Result<()> {
        let faces_dir = self.cache_dir.join("faces");
        fs::create_dir_all(&faces_dir)?;
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        // Re-analysis replaces earlier results (and forgets which person a face was given to).
        let old: Vec<String> = { let mut s = tx.prepare("SELECT id FROM faces WHERE asset_id=?1")?; let r = s.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?; r };
        for f in old { let _ = fs::remove_file(faces_dir.join(format!("{f}.jpg"))); }
        tx.execute("UPDATE people SET centroid=NULL WHERE id IN (SELECT person_id FROM faces WHERE asset_id=?1 AND person_id IS NOT NULL)", [id])?;
        tx.execute("DELETE FROM faces WHERE asset_id=?1", [id])?;
        tx.execute("DELETE FROM asset_labels WHERE asset_id=?1", [id])?;
        for l in &a.labels {
            tx.execute("INSERT OR REPLACE INTO asset_labels(asset_id,label,confidence) VALUES(?1,?2,?3)", params![id, l.name.to_lowercase(), l.confidence])?;
        }
        for f in &a.faces {
            let face_id = Uuid::new_v4().to_string();
            if let Some(crop) = &f.crop { let _ = fs::copy(crop, faces_dir.join(format!("{face_id}.jpg"))); }
            tx.execute("INSERT INTO faces(id,asset_id,x,y,w,h,quality,embedding) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                       params![face_id, id, f.x, f.y, f.w, f.h, f.quality, analysis::vec_to_blob(&f.embedding)])?;
        }
        tx.execute("INSERT INTO asset_analysis(asset_id,version,face_count,analyzed_at,error) VALUES(?1,?2,?3,datetime('now'),NULL)
                    ON CONFLICT(asset_id) DO UPDATE SET version=excluded.version, face_count=excluded.face_count, analyzed_at=excluded.analyzed_at, error=NULL",
                   params![id, ANALYSIS_VERSION, a.faces.len() as i64])?;
        Ok(tx.commit()?)
    }

    // ------------------------------------------------------------------ people

    /// Puts unassigned faces with the person they look like, and starts new people from groups of similar faces.
    /// Returns how many faces were newly assigned.
    pub fn assign_faces(&self, threshold: f32) -> anyhow::Result<usize> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        // Each person is summarised by the average of their faces, kept up to date as faces arrive,
        // so a big library never has to be loaded into memory at once.
        let mut people: Vec<(String, Vec<f32>, usize)> = Vec::new();
        let rows: Vec<(String, Option<Vec<u8>>, i64)> = {
            let mut s = tx.prepare("SELECT id, centroid, face_count FROM people")?;
            let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?; r
        };
        for (pid, centroid, count) in rows {
            match centroid {
                Some(blob) if count > 0 => people.push((pid, analysis::blob_to_vec(&blob), count as usize)),
                _ => {
                    let vs: Vec<Vec<f32>> = { let mut s = tx.prepare("SELECT embedding FROM faces WHERE person_id=?1")?; let r = s.query_map([&pid], |r| Ok(analysis::blob_to_vec(&r.get::<_, Vec<u8>>(0)?)))?.collect::<Result<_, _>>()?; r };
                    if !vs.is_empty() { people.push((pid, analysis::centroid(vs.iter()), vs.len())); }
                }
            }
        }
        struct Loose { id: String, vec: Vec<f32>, rejected: Option<String> }
        let loose: Vec<Loose> = {
            let mut s = tx.prepare("SELECT id, embedding, rejected_person FROM faces WHERE person_id IS NULL ORDER BY quality DESC, id LIMIT 5000")?;
            let r = s.query_map([], |r| Ok(Loose { id: r.get(0)?, vec: analysis::blob_to_vec(&r.get::<_, Vec<u8>>(1)?), rejected: r.get(2)? }))?.collect::<Result<_, _>>()?; r
        };
        let mut assigned = 0usize;
        let mut pool: Vec<&Loose> = Vec::new();
        for face in &loose {
            let best = people.iter().enumerate().filter(|(_, (pid, _, _))| face.rejected.as_deref() != Some(pid.as_str()))
                .map(|(i, (_, c, _))| (i, analysis::distance(c, &face.vec))).min_by(|a, b| a.1.total_cmp(&b.1));
            match best {
                Some((i, d)) if d < threshold => {
                    tx.execute("UPDATE faces SET person_id=?1 WHERE id=?2", params![people[i].0, face.id])?;
                    let n = people[i].2 as f32;
                    let merged: Vec<f32> = people[i].1.iter().zip(&face.vec).map(|(c, v)| c * n + v).collect();
                    people[i].1 = analysis::centroid(std::iter::once(&merged)); people[i].2 += 1;
                    assigned += 1;
                }
                _ => pool.push(face),
            }
        }
        let vectors: Vec<Vec<f32>> = pool.iter().map(|f| f.vec.clone()).collect();
        for group in analysis::cluster(&vectors, threshold) {
            if group.len() < MIN_FACES_PER_PERSON { continue; }
            let pid = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO people(id, display_name, created_at) VALUES(?1, NULL, datetime('now'))", [&pid])?;
            for &i in &group { tx.execute("UPDATE faces SET person_id=?1 WHERE id=?2", params![pid, pool[i].id])?; assigned += 1; }
            people.push((pid, analysis::centroid(group.iter().map(|&i| &pool[i].vec)), group.len()));
        }
        for (pid, c, n) in &people { tx.execute("UPDATE people SET centroid=?2, face_count=?3 WHERE id=?1", params![pid, analysis::vec_to_blob(c), *n as i64])?; }
        // People who lost all their faces (merged away, or photos removed) and were never named are noise.
        tx.execute("DELETE FROM people WHERE display_name IS NULL AND id NOT IN (SELECT person_id FROM faces WHERE person_id IS NOT NULL)", [])?;
        tx.commit()?;
        Ok(assigned)
    }

    pub fn list_people(&self, include_hidden: bool) -> anyhow::Result<Vec<Person>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!("{VISIBLE_ASSETS}
            SELECT p.id, p.display_name, p.hidden,
                   (SELECT COUNT(DISTINCT v.id) FROM faces f JOIN visible v ON v.id=f.asset_id AND v.copy_rank=1 WHERE f.person_id=p.id),
                   (SELECT f.id FROM faces f WHERE f.person_id=p.id ORDER BY f.quality DESC, f.id LIMIT 1)
            FROM people p WHERE (?1 OR p.hidden=0) ORDER BY 4 DESC, p.display_name COLLATE NOCASE"))?;
        let faces_dir = self.cache_dir.join("faces");
        let rows = stmt.query_map([include_hidden], |r| {
            let face: Option<String> = r.get(4)?;
            let cover = face.map(|f| faces_dir.join(format!("{f}.jpg"))).filter(|p| p.is_file()).map(|p| p.to_string_lossy().to_string());
            Ok(Person { id: r.get(0)?, name: r.get(1)?, hidden: r.get::<_, i64>(2)? != 0, count: r.get(3)?, cover })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().filter(|p| p.count > 0).collect())
    }

    pub fn rename_person(&self, id: &str, name: &str) -> anyhow::Result<()> {
        let name = name.trim();
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute("UPDATE people SET display_name=?2 WHERE id=?1", params![id, if name.is_empty() { None } else { Some(name) }])?;
        Ok(())
    }

    pub fn set_person_hidden(&self, id: &str, hidden: bool) -> anyhow::Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        conn.execute("UPDATE people SET hidden=?2 WHERE id=?1", params![id, hidden])?;
        Ok(())
    }

    /// Several clusters that turned out to be one person.
    pub fn merge_people(&self, target: &str, sources: &[String]) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        for s in sources.iter().filter(|s| s.as_str() != target) {
            let name: Option<String> = tx.query_row("SELECT display_name FROM people WHERE id=?1", [s], |r| r.get(0)).optional()?.flatten();
            tx.execute("UPDATE faces SET person_id=?1, rejected_person=NULL WHERE person_id=?2", params![target, s])?;
            if let Some(n) = name { tx.execute("UPDATE people SET display_name=COALESCE(display_name, ?2) WHERE id=?1", params![target, n])?; }
            tx.execute("DELETE FROM people WHERE id=?1", [s])?;
            tx.execute("UPDATE people SET centroid=NULL WHERE id=?1", [target])?;
        }
        Ok(tx.commit()?)
    }

    /// "This isn't them": the faces in these photos leave the person and won't be matched back to them.
    pub fn remove_from_person(&self, person_id: &str, asset_ids: &[String]) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let tx = conn.transaction()?;
        for a in asset_ids {
            tx.execute("UPDATE faces SET person_id=NULL, rejected_person=?1 WHERE person_id=?1 AND asset_id=?2", params![person_id, a])?;
        }
        tx.execute("UPDATE people SET centroid=NULL WHERE id=?1", [person_id])?;
        Ok(tx.commit()?)
    }

    pub fn people_in_asset(&self, asset_id: &str) -> anyhow::Result<Vec<(String, Option<String>)>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut s = conn.prepare("SELECT DISTINCT p.id, p.display_name FROM faces f JOIN people p ON p.id=f.person_id WHERE f.asset_id=?1 ORDER BY p.display_name IS NULL, p.display_name")?;
        let rows = s.query_map([asset_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn labels_for_asset(&self, asset_id: &str) -> anyhow::Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut s = conn.prepare("SELECT label FROM asset_labels WHERE asset_id=?1 AND confidence>=0.3 ORDER BY confidence DESC LIMIT 8")?;
        let rows = s.query_map([asset_id], |r| r.get::<_, String>(0).map(|l| l.replace('_', " ")))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ------------------------------------------------------------------ smart albums

    fn scope_summary(&self, scope: &str) -> anyhow::Result<(i64, Option<String>)> {
        let page = self.list_assets("", scope, 0, 1)?;
        Ok((page.total, page.items.into_iter().next().and_then(|a| a.thumbnail_path)))
    }

    /// Albums Lumen proposes: recurring themes found in your photos, and trips or events found from when they were taken.
    pub fn suggested_albums(&self) -> anyhow::Result<Vec<SmartAlbum>> {
        let mut out = Vec::new();
        for (title, labels) in THEMES {
            let key = format!("labels:{}", labels.join("|"));
            let (count, cover) = self.scope_summary(&key)?;
            if count >= 6 { out.push(SmartAlbum { key, title: title.to_string(), subtitle: format!("{count} photos"), kind: "theme".into(), count, cover }); }
        }
        // Events: runs of days with photos, split where nothing was taken for more than two days.
        let days: Vec<(String, i64)> = {
            let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
            let mut s = conn.prepare(&format!("{VISIBLE_ASSETS}
                SELECT substr({SORT_DATE},1,10) AS d, COUNT(*) FROM visible v
                WHERE v.copy_rank=1 AND COALESCE(v.taken_source,'metadata')<>'modified' AND length({SORT_DATE})>=10 GROUP BY d ORDER BY d"))?;
            let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?; r
        };
        let mut events: Vec<(String, String, i64)> = Vec::new();
        for (day, n) in days {
            let date = match chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d") { Ok(d) => d, Err(_) => continue };
            match events.last_mut() {
                Some((_, end, count)) if chrono::NaiveDate::parse_from_str(end, "%Y-%m-%d").map_or(false, |e| (date - e).num_days() <= 2) => { *end = day; *count += n; }
                _ => events.push((day.clone(), day, n)),
            }
        }
        events.retain(|e| e.2 >= 15);
        events.reverse();
        for (start, end, _) in events.into_iter().take(24) {
            let key = format!("range:{start}..{end}");
            let (count, cover) = self.scope_summary(&key)?;
            out.push(SmartAlbum { title: describe_range(&start, &end), subtitle: format!("{count} photos"), key, kind: "event".into(), count, cover });
        }
        Ok(out)
    }

    /// Freezes whatever a view currently shows (a suggestion, a person, a search) into a normal album.
    pub fn create_album_from_scope(&self, name: &str, query: &str, scope: &str) -> anyhow::Result<String> {
        let album = self.create_album(name)?;
        let f = Filter::new(query, scope);
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let sql = format!("{VISIBLE_ASSETS}
            INSERT OR IGNORE INTO album_assets(album_id, asset_id, position)
            SELECT :new_album, v.id, ROW_NUMBER() OVER (ORDER BY {SORT_DATE} DESC, v.id) FROM visible v WHERE {}", Filter::sql());
        let mut params = f.params();
        params.push((":new_album", &album.id));
        conn.execute(&sql, &*params)?;
        Ok(album.id)
    }
}

fn describe_range(start: &str, end: &str) -> String {
    let (Ok(a), Ok(b)) = (chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d"), chrono::NaiveDate::parse_from_str(end, "%Y-%m-%d")) else { return format!("{start} – {end}") };
    use chrono::Datelike;
    if a == b { a.format("%b %-d, %Y").to_string() }
    else if a.year() == b.year() && a.month() == b.month() { format!("{} {}–{}, {}", a.format("%b"), a.day(), b.day(), a.year()) }
    else if a.year() == b.year() { format!("{} – {}, {}", a.format("%b %-d"), b.format("%b %-d"), a.year()) }
    else { format!("{} – {}", a.format("%b %-d, %Y"), b.format("%b %-d, %Y")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{fake_analyze, FACE_MATCH_DISTANCE};

    #[test]
    fn ranges_read_naturally() {
        assert_eq!(describe_range("2024-06-12", "2024-06-15"), "Jun 12–15, 2024");
        assert_eq!(describe_range("2024-06-30", "2024-07-02"), "Jun 30 – Jul 2, 2024");
        assert_eq!(describe_range("2023-12-30", "2024-01-02"), "Dec 30, 2023 – Jan 2, 2024");
        assert_eq!(describe_range("2024-06-12", "2024-06-12"), "Jun 12, 2024");
    }

    fn library(names: &[&str]) -> (tempfile::TempDir, std::path::PathBuf, Db, String) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("photos"); fs::create_dir_all(&root).unwrap();
        for (i, n) in names.iter().enumerate() {
            image::ImageBuffer::from_pixel(6, 4, image::Rgb([i as u8 * 7, 40, 90])).save(root.join(n)).unwrap();
        }
        let db = Db::open(t.path().join("db.sqlite"), t.path().join("cache")).unwrap();
        let id = db.add_source(&root).unwrap();
        db.scan_source(&id).unwrap();
        (t, root, db, id)
    }

    fn analyze_all(db: &Db) {
        loop {
            let batch = db.next_unanalyzed(10).unwrap();
            if batch.is_empty() { break; }
            for p in &batch { db.analyze_one(p, &fake_analyze); }
        }
        db.assign_faces(FACE_MATCH_DISTANCE).unwrap();
    }

    #[test]
    fn labels_are_searchable_with_plain_words_and_people_cluster_and_can_be_corrected() {
        let (_t, _r, db, _id) = library(&["beach-anna-1.png", "beach-anna-2.png", "sunset-anna-ben-3.png", "dog-ben-4.png", "dog-ben-5.png", "carl-6.png", "plain-7.png"]);
        assert_eq!(db.analysis_progress().unwrap().done, 0);
        analyze_all(&db);
        let p = db.analysis_progress().unwrap();
        assert_eq!((p.done, p.total), (7, 7));

        let count = |q: &str| db.list_assets(q, "all", 0, 50).unwrap().total;
        assert_eq!(count("beach"), 2);
        assert_eq!(count("sea"), 2, "plain-language synonym for beach");
        assert_eq!(count("puppy"), 2, "puppy finds dogs");
        assert_eq!(count("sunrise"), 0);
        assert_eq!(count("sunset"), 1);

        // Anna (3 photos) and Ben (3 photos) become people; Carl has one photo so stays out.
        let people = db.list_people(false).unwrap();
        assert_eq!(people.iter().map(|p| p.count).collect::<Vec<_>>(), [3, 3]);
        assert!(people[0].cover.as_deref().map_or(false, |c| Path::new(c).is_file()));
        let anna = people.iter().find(|p| db.list_assets("", &format!("person:{}", p.id), 0, 50).unwrap().items.iter().any(|a| a.filename.starts_with("beach-anna-1"))).unwrap();
        db.rename_person(&anna.id, "Anna").unwrap();
        assert_eq!(count("anna"), 3, "searching a name finds their photos");
        assert_eq!(db.list_assets("", &format!("person:{}", anna.id), 0, 50).unwrap().total, 3);

        // "This isn't her": the face is removed, and re-running grouping does not put it back.
        let wrong = db.list_assets("", &format!("person:{}", anna.id), 0, 50).unwrap().items.iter().find(|a| a.filename.starts_with("sunset")).unwrap().id.clone();
        db.remove_from_person(&anna.id, &[wrong]).unwrap();
        db.assign_faces(FACE_MATCH_DISTANCE).unwrap();
        assert_eq!(db.list_assets("", &format!("person:{}", anna.id), 0, 50).unwrap().total, 2);

        // Hiding and merging
        db.set_person_hidden(&anna.id, true).unwrap();
        assert_eq!(db.list_people(false).unwrap().len(), 1);
        assert_eq!(db.list_people(true).unwrap().len(), 2);
        let ben = db.list_people(false).unwrap().remove(0);
        db.merge_people(&ben.id, &[anna.id.clone()]).unwrap();
        let merged = db.list_people(true).unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].name.as_deref(), Some("Anna"), "a name survives a merge");
        assert!(merged[0].count >= 5);
        assert!(db.people_in_asset(&db.list_assets("carl", "all", 0, 5).unwrap().items[0].id).unwrap().is_empty());
        assert_eq!(db.labels_for_asset(&db.list_assets("sunset", "all", 0, 5).unwrap().items[0].id).unwrap(), ["sunset"]);
    }

    #[test]
    fn suggested_albums_group_themes_and_trips_and_can_be_saved() {
        let mut names: Vec<String> = (0..7).map(|i| format!("beach-{i}.png")).collect();
        // 16 photos over three days in June 2024, then one stray photo far away in time
        names.extend((0..16).map(|i| format!("IMG-202406{:02}-WA{i:04}.png", 12 + i % 3)));
        names.push("IMG-20230101-WA0001.png".into());
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let (_t, _r, db, _id) = library(&refs);
        analyze_all(&db);
        let albums = db.suggested_albums().unwrap();
        let beaches = albums.iter().find(|a| a.title == "Beaches").expect("7 beach photos make a theme");
        assert_eq!((beaches.count, beaches.kind.as_str()), (7, "theme"));
        let trip = albums.iter().find(|a| a.kind == "event").expect("the June run is an event");
        assert_eq!((trip.title.as_str(), trip.count), ("Jun 12–14, 2024", 16));
        assert_eq!(albums.iter().filter(|a| a.kind == "event").count(), 1, "one stray photo is not an event");
        assert!(albums.iter().all(|a| a.title != "Dogs"), "too few photos, no album");

        let id = db.create_album_from_scope("Beach days", "", &beaches.key).unwrap();
        assert_eq!(db.list_assets("", &format!("album:{id}"), 0, 50).unwrap().total, 7);
        assert!(db.create_album_from_scope("beach days", "", &beaches.key).is_err(), "names stay unique");
    }
}
