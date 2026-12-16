mod catalogue;
mod scanner;

use serde::Serialize;
use tauri::Manager;

#[derive(Serialize)]
struct Stats { assets: i64, sources: i64 }

#[tauri::command]
fn choose_folder(app: tauri::AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog().file().blocking_pick_folder().map(|p| p.to_string())
}
#[tauri::command]
fn list_sources(state: tauri::State<'_, catalogue::Db>) -> Result<Vec<catalogue::Source>, String> {
    state.list_sources().map_err(|e| e.to_string())
}
#[tauri::command]
fn get_library_stats(state: tauri::State<'_, catalogue::Db>) -> Result<Stats, String> {
    let (assets, sources) = state.stats().map_err(|e| e.to_string())?;
    Ok(Stats { assets, sources })
}
#[tauri::command]
fn add_folder_source(path: String, state: tauri::State<'_, catalogue::Db>) -> Result<String, String> {
    let p = std::path::PathBuf::from(&path);
    if !p.is_dir() { return Err("Selected location is not an accessible directory".into()); }
    state.add_source(&p).map_err(|e| e.to_string())
}
#[tauri::command]
async fn scan_source(source_id: String, state: tauri::State<'_, catalogue::Db>) -> Result<catalogue::ScanResult, String> {
    state.scan_source(&source_id).map_err(|e| e.to_string())
}
#[tauri::command]
fn list_assets(limit: Option<i64>, state: tauri::State<'_, catalogue::Db>) -> Result<Vec<catalogue::Asset>, String> {
    state.list_assets(limit.unwrap_or(500)).map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let cache = app.path().app_cache_dir()?.join("thumbnails");
            std::fs::create_dir_all(&dir)?;
            let db = catalogue::Db::open(dir.join("lumen.sqlite"), cache)?;
            app.manage(db);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose_folder, list_sources, get_library_stats, add_folder_source, scan_source, list_assets
        ])
        .run(tauri::generate_context!())
        .expect("error while running Lumen");
}