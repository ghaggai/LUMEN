PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS sources (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, source_type TEXT NOT NULL CHECK(source_type IN ('folder','apple_photos','external_drive')),
 root_path TEXT NOT NULL UNIQUE, volume_uuid TEXT, status TEXT NOT NULL DEFAULT 'online',
 created_at TEXT NOT NULL, last_scan_at TEXT, last_scan_cursor TEXT
);
CREATE TABLE IF NOT EXISTS assets (
 id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
 relative_path TEXT NOT NULL, filename TEXT NOT NULL, extension TEXT, media_type TEXT NOT NULL CHECK(media_type IN ('photo','video')),
 file_size INTEGER, modified_at TEXT, captured_at TEXT, width INTEGER, height INTEGER,
 duration_ms INTEGER, mime_type TEXT, sha256 TEXT, perceptual_hash TEXT,
 availability TEXT NOT NULL DEFAULT 'available' CHECK(availability IN ('available','offline','cloud_only','missing','unsupported')),
 indexed_at TEXT NOT NULL, UNIQUE(source_id,relative_path)
);
CREATE INDEX IF NOT EXISTS idx_assets_captured_at ON assets(captured_at DESC);
CREATE INDEX IF NOT EXISTS idx_assets_filename ON assets(filename COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_assets_source ON assets(source_id);
CREATE INDEX IF NOT EXISTS idx_assets_sha256 ON assets(sha256);
CREATE TABLE IF NOT EXISTS asset_metadata (
 asset_id TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
 camera_make TEXT, camera_model TEXT, lens_model TEXT, iso INTEGER, aperture REAL,
 shutter_speed TEXT, focal_length REAL, latitude REAL, longitude REAL, orientation INTEGER,
 metadata_json TEXT
);
CREATE TABLE IF NOT EXISTS thumbnails (
 asset_id TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
 thumbnail_path TEXT, preview_path TEXT, generated_at TEXT, generation_status TEXT NOT NULL DEFAULT 'pending'
);
CREATE TABLE IF NOT EXISTS albums (id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'user', created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS album_assets (album_id TEXT REFERENCES albums(id) ON DELETE CASCADE, asset_id TEXT REFERENCES assets(id) ON DELETE CASCADE, position INTEGER, PRIMARY KEY(album_id,asset_id));
CREATE TABLE IF NOT EXISTS favorites (asset_id TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE, created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS tags (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, origin TEXT NOT NULL DEFAULT 'user');
CREATE TABLE IF NOT EXISTS asset_tags (asset_id TEXT REFERENCES assets(id) ON DELETE CASCADE, tag_id TEXT REFERENCES tags(id) ON DELETE CASCADE, PRIMARY KEY(asset_id,tag_id));
CREATE TABLE IF NOT EXISTS people (id TEXT PRIMARY KEY, display_name TEXT, created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS face_detections (id TEXT PRIMARY KEY, asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE, person_id TEXT REFERENCES people(id), x REAL NOT NULL, y REAL NOT NULL, width REAL NOT NULL, height REAL NOT NULL, embedding BLOB, confidence REAL);
CREATE TABLE IF NOT EXISTS edits (id TEXT PRIMARY KEY, asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE, recipe_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS scan_jobs (id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE, status TEXT NOT NULL, files_seen INTEGER NOT NULL DEFAULT 0, files_indexed INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0, started_at TEXT, updated_at TEXT);
CREATE TABLE IF NOT EXISTS scan_errors (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
 path TEXT NOT NULL, message TEXT NOT NULL, created_at TEXT NOT NULL
);