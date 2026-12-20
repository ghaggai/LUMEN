mod catalogue;
mod analysis;
mod faces;
mod places;
mod tools;
mod dates;
mod intelligence;
mod photo_meta;
mod media;
mod scanner;
mod watcher;

use std::sync::Arc;
use serde::Serialize;
use tauri::Manager;

#[derive(Serialize)]
struct Stats { assets: i64, sources: i64 }

#[tauri::command]
async fn choose_folder(app: tauri::AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog().file().blocking_pick_folder().and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().to_string())
}
#[tauri::command]
fn list_sources(state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<Vec<catalogue::Source>, String> {
    state.list_sources().map_err(|e| e.to_string())
}
#[tauri::command]
fn get_library_stats(state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<Stats, String> {
    let (assets, sources) = state.stats().map_err(|e| e.to_string())?;
    Ok(Stats { assets, sources })
}
#[tauri::command]
fn add_folder_source(path: String, state: tauri::State<'_, Arc<catalogue::Db>>, watch: tauri::State<'_, Arc<watcher::LibraryWatcher>>) -> Result<String, String> {
    let p = std::path::PathBuf::from(&path);
    if !p.is_dir() { return Err("Selected location is not an accessible directory".into()); }
    let id = state.add_source(&p).map_err(|e| e.to_string())?;
    watch.resync();
    Ok(id)
}
#[tauri::command]
async fn scan_source(source_id: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<catalogue::ScanResult, String> {
    let db = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || db.scan_source(&source_id))
        .await
        .map_err(|e| format!("Indexing task failed: {e}"))?
        .map_err(|e| e.to_string())
}
#[tauri::command]
async fn list_assets(query: String, scope: String, offset: i64, limit: i64, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<catalogue::AssetPage, String> {
    let db = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || db.list_assets(&query, &scope, offset, limit))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
/// The original file for an asset, with permission for the webview to stream it (video needs range requests).
#[derive(Serialize)]
struct Playable { url: String, media_type: String, mime_type: String }
#[tauri::command]
fn asset_file(asset_id: String, db: tauri::State<'_, Arc<catalogue::Db>>, media: tauri::State<'_, media::MediaServer>) -> Result<Playable, String> {
    let file = db.asset_file(&asset_id).map_err(|e| e.to_string())?;
    Ok(Playable { url: media.url_for(&asset_id), media_type: file.media_type, mime_type: file.mime_type })
}
/// Opens the original in the system's default app, for formats the built-in player cannot handle.
#[tauri::command]
fn open_asset_externally(asset_id: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<(), String> {
    let file = state.asset_file(&asset_id).map_err(|e| e.to_string())?;
    let mut cmd = if cfg!(target_os = "macos") { std::process::Command::new("open") }
        else if cfg!(windows) { let mut c = std::process::Command::new("explorer"); c.arg(&file.path); return c.spawn().map(|_| ()).map_err(|e| e.to_string()); }
        else { std::process::Command::new("xdg-open") };
    cmd.arg(&file.path).spawn().map(|_| ()).map_err(|e| e.to_string())
}
#[tauri::command]
async fn remove_source(source_id: String, state: tauri::State<'_, Arc<catalogue::Db>>, watch: tauri::State<'_, Arc<watcher::LibraryWatcher>>) -> Result<(), String> {
    let db = Arc::clone(state.inner());
    let watch = Arc::clone(watch.inner());
    tauri::async_runtime::spawn_blocking(move || { db.remove_source(&source_id)?; watch.resync(); Ok::<(), anyhow::Error>(()) })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}


macro_rules! db_command {
    ($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty, $body:expr) => {
        #[tauri::command]
        async fn $name($($arg: $ty,)* state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<$ret, String> {
            let db = Arc::clone(state.inner());
            tauri::async_runtime::spawn_blocking(move || ($body)(&db, $($arg),*))
                .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
        }
    };
}
db_command!(set_favorite(ids: Vec<String>, favorite: bool) -> (), |db: &catalogue::Db, ids: Vec<String>, f: bool| db.set_favorite(&ids, f));
db_command!(list_albums() -> Vec<catalogue::Album>, |db: &catalogue::Db| db.list_albums());
db_command!(create_album(name: String) -> catalogue::Album, |db: &catalogue::Db, n: String| db.create_album(&n));
db_command!(rename_album(album_id: String, name: String) -> (), |db: &catalogue::Db, i: String, n: String| db.rename_album(&i, &n));
db_command!(delete_album(album_id: String) -> (), |db: &catalogue::Db, i: String| db.delete_album(&i));
db_command!(add_to_album(album_id: String, ids: Vec<String>) -> (), |db: &catalogue::Db, a: String, ids: Vec<String>| db.add_to_album(&a, &ids));
db_command!(remove_from_album(album_id: String, ids: Vec<String>) -> (), |db: &catalogue::Db, a: String, ids: Vec<String>| db.remove_from_album(&a, &ids));
db_command!(asset_details(asset_id: String) -> catalogue::AssetDetails, |db: &catalogue::Db, i: String| db.asset_details(&i));
db_command!(timeline_buckets(query: String, scope: String) -> Vec<catalogue::Bucket>, |db: &catalogue::Db, q: String, s: String| db.timeline_buckets(&q, &s));
db_command!(on_this_day(month_day: String, year: i32) -> Vec<catalogue::MemoryGroup>, |db: &catalogue::Db, m: String, y: i32| db.on_this_day(&m, y));
db_command!(list_people(include_hidden: bool) -> Vec<intelligence::Person>, |db: &catalogue::Db, h: bool| db.list_people(h));
db_command!(rename_person(person_id: String, name: String) -> (), |db: &catalogue::Db, i: String, n: String| db.rename_person(&i, &n));
db_command!(set_person_hidden(person_id: String, hidden: bool) -> (), |db: &catalogue::Db, i: String, h: bool| db.set_person_hidden(&i, h));
db_command!(merge_people(target: String, sources: Vec<String>) -> (), |db: &catalogue::Db, t: String, s: Vec<String>| db.merge_people(&t, &s));
db_command!(remove_from_person(person_id: String, ids: Vec<String>) -> (), |db: &catalogue::Db, p: String, ids: Vec<String>| db.remove_from_person(&p, &ids));
db_command!(list_places() -> places::PlacesOverview, |db: &catalogue::Db| db.list_places());
db_command!(suggested_albums() -> Vec<intelligence::SmartAlbum>, |db: &catalogue::Db| db.suggested_albums());
db_command!(create_album_from_scope(name: String, query: String, scope: String) -> String, |db: &catalogue::Db, n: String, q: String, s: String| db.create_album_from_scope(&n, &q, &s));
db_command!(list_duplicates() -> Vec<catalogue::DuplicateGroup>, |db: &catalogue::Db| db.list_duplicates());

/// Background understanding of photos (scene labels, faces). One photo at a time, newest first.
pub struct AnalysisControl { paused: std::sync::atomic::AtomicBool, available: bool }

#[derive(Serialize)]
struct AnalysisStatus { available: bool, paused: bool, done: i64, total: i64 }

fn start_analysis(app: tauri::AppHandle, db: Arc<catalogue::Db>) -> Arc<AnalysisControl> {
    use std::sync::atomic::Ordering;
    use tauri::Emitter;
    let analyzer = analysis::system_analyzer(db.cache_dir.clone());
    let control = Arc::new(AnalysisControl { paused: std::sync::atomic::AtomicBool::new(false), available: analyzer.is_some() });
    let worker = Arc::clone(&control);
    if let Some(analyzer) = analyzer {
        std::thread::spawn(move || {
            let mut since_grouping = 0usize;
            // The face model is fetched the first time; without it nothing is analysed (and retried later).
            loop {
                if !analysis::needs_face_models() { break; }
                match analysis::face_models(&db.cache_dir) {
                    Ok(_) => break,
                    Err(e) => {
                        eprintln!("lumen: face model unavailable, will retry: {e:#}");
                        std::thread::sleep(std::time::Duration::from_secs(300));
                    }
                }
            }
            loop {
                if worker.paused.load(Ordering::Relaxed) { std::thread::sleep(std::time::Duration::from_secs(1)); continue; }
                let batch = db.next_unanalyzed(12).unwrap_or_default();
                if batch.is_empty() {
                    if since_grouping > 0 { let _ = db.assign_faces(analysis::FACE_MATCH_DISTANCE); since_grouping = 0; let _ = app.emit("analysis-progress", ()); }
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
                for item in &batch {
                    if worker.paused.load(Ordering::Relaxed) { break; }
                    db.analyze_one(item, analyzer.as_ref());
                    since_grouping += 1;
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                if since_grouping >= 150 { let _ = db.assign_faces(analysis::FACE_MATCH_DISTANCE); since_grouping = 0; }
                let _ = app.emit("analysis-progress", ());
            }
        });
    }
    control
}

#[tauri::command]
fn analysis_status(state: tauri::State<'_, Arc<catalogue::Db>>, control: tauri::State<'_, Arc<AnalysisControl>>) -> Result<AnalysisStatus, String> {
    let p = state.analysis_progress().map_err(|e| e.to_string())?;
    Ok(AnalysisStatus { available: control.available, paused: control.paused.load(std::sync::atomic::Ordering::Relaxed), done: p.done, total: p.total })
}

#[tauri::command]
fn set_analysis_paused(paused: bool, control: tauri::State<'_, Arc<AnalysisControl>>) {
    control.paused.store(paused, std::sync::atomic::Ordering::Relaxed);
}

#[tauri::command]
fn open_location(latitude: f64, longitude: f64) -> Result<(), String> {
    if !(latitude.abs() <= 90.0 && longitude.abs() <= 180.0) { return Err("Invalid coordinates".into()); }
    let url = format!("https://www.openstreetmap.org/?mlat={latitude:.6}&mlon={longitude:.6}#map=15/{latitude:.6}/{longitude:.6}");
    let program = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" };
    std::process::Command::new(program).arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn reveal_asset(asset_id: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<(), String> {
    let file = state.asset_file(&asset_id).map_err(|e| e.to_string())?;
    let mut cmd;
    if cfg!(target_os = "macos") { cmd = std::process::Command::new("open"); cmd.arg("-R").arg(&file.path); }
    else if cfg!(windows) { cmd = std::process::Command::new("explorer"); cmd.arg(format!("/select,{}", file.path)); }
    else { cmd = std::process::Command::new("xdg-open"); cmd.arg(std::path::Path::new(&file.path).parent().unwrap_or(std::path::Path::new("/"))); }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct AppInfo { version: String, data_dir: String, preview_dir: String, preview_bytes: u64, preview_count: u64, face_model_ready: bool, face_model_dir: String, analysis_available: bool }

#[tauri::command]
fn app_info(app: tauri::AppHandle, state: tauri::State<'_, Arc<catalogue::Db>>, control: tauri::State<'_, Arc<AnalysisControl>>) -> Result<AppInfo, String> {
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let (mut bytes, mut count) = (0u64, 0u64);
    if let Ok(entries) = std::fs::read_dir(&state.cache_dir) {
        for e in entries.flatten() { if let Ok(m) = e.metadata() { if m.is_file() { bytes += m.len(); count += 1; } } }
    }
    let model_dir = faces::model_dir(&state.cache_dir);
    Ok(AppInfo { version: app.package_info().version.to_string(), data_dir: data_dir.to_string_lossy().to_string(), preview_dir: state.cache_dir.to_string_lossy().to_string(),
        preview_bytes: bytes, preview_count: count, face_model_ready: faces::models_present(&model_dir), face_model_dir: model_dir.to_string_lossy().to_string(), analysis_available: control.available })
}

/// Deletes the generated previews (never the photos); a rescan makes them again.
#[tauri::command]
fn clear_previews(state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<u64, String> {
    let mut removed = 0;
    for e in std::fs::read_dir(&state.cache_dir).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        if p.is_file() && p.extension().is_some_and(|x| x == "jpg") && std::fs::remove_file(&p).is_ok() { removed += 1; }
    }
    Ok(removed)
}

macro_rules! batch_command {
    ($name:ident, $method:ident) => {
        #[tauri::command]
        async fn $name(ids: Vec<String>, dest: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<tools::BatchResult, String> {
            let db = Arc::clone(&state);
            tauri::async_runtime::spawn_blocking(move || db.$method(&ids, std::path::Path::new(&dest))).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
        }
    };
}
batch_command!(export_assets, export_assets);

#[tauri::command]
async fn trash_assets(ids: Vec<String>, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<tools::BatchResult, String> {
    let db = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || db.trash_assets(&ids)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[tauri::command]
fn get_edit(asset_id: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<tools::Edit, String> { state.get_edit(&asset_id).map_err(|e| e.to_string()) }

#[tauri::command]
fn set_edit(asset_id: String, edit: tools::Edit, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<(), String> { state.set_edit(&asset_id, &edit).map_err(|e| e.to_string()) }

#[tauri::command]
async fn save_edited_copy(asset_id: String, dest: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<String, String> {
    let db = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || db.save_edited_copy(&asset_id, std::path::Path::new(&dest))).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[tauri::command]
fn reanalyze_everything(state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<(), String> { state.clear_analysis().map_err(|e| e.to_string()) }

#[tauri::command]
fn reveal_data_folder(app: tauri::AppHandle) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let program = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" };
    std::process::Command::new(program).arg(dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let cache = app.path().app_cache_dir()?.join("thumbnails");
            std::fs::create_dir_all(&dir)?;
            let db = catalogue::Db::open(dir.join("lumen.sqlite"), cache)?;
            let db = Arc::new(db);
            app.manage(media::MediaServer::start(Arc::clone(&db))?);
            app.manage(watcher::LibraryWatcher::start(app.handle().clone(), Arc::clone(&db)));
            app.manage(start_analysis(app.handle().clone(), Arc::clone(&db)));
            app.manage(db);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose_folder, list_sources, get_library_stats, add_folder_source, scan_source, list_assets, remove_source, asset_file, open_asset_externally,
            set_favorite, list_albums, create_album, rename_album, delete_album, add_to_album, remove_from_album, asset_details, list_duplicates, list_people, rename_person, set_person_hidden, merge_people, remove_from_person, list_places, app_info, export_assets, trash_assets, get_edit, set_edit, save_edited_copy, clear_previews, reanalyze_everything, reveal_data_folder, suggested_albums, create_album_from_scope, analysis_status, set_analysis_paused, timeline_buckets, on_this_day, reveal_asset, open_location
        ])
        .run(tauri::generate_context!())
        .expect("error while running Lumen");
}