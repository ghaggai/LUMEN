mod catalogue;
mod scanner;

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
fn add_folder_source(path: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<String, String> {
    let p = std::path::PathBuf::from(&path);
    if !p.is_dir() { return Err("Selected location is not an accessible directory".into()); }
    state.add_source(&p).map_err(|e| e.to_string())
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
async fn list_assets(query: String, offset: i64, limit: i64, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<catalogue::AssetPage, String> {
    let db = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || db.list_assets(&query, offset, limit))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
#[tauri::command]
async fn remove_source(source_id: String, state: tauri::State<'_, Arc<catalogue::Db>>) -> Result<(), String> {
    let db = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || db.remove_source(&source_id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let cache = app.path().app_cache_dir()?.join("thumbnails");
            std::fs::create_dir_all(&dir)?;
            let db = catalogue::Db::open(dir.join("lumen.sqlite"), cache)?;
            app.manage(Arc::new(db));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose_folder, list_sources, get_library_stats, add_folder_source, scan_source, list_assets, remove_source
        ])
        .run(tauri::generate_context!())
        .expect("error while running Lumen");
}