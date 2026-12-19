//! Watches connected folders so new, changed and deleted photos show up without a manual rescan.
use crate::catalogue::Db;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};

/// Hidden files and Photos libraries are never indexed, so changes inside them are noise.
pub fn is_relevant(path: &Path) -> bool {
    !path.components().any(|c| {
        let n = c.as_os_str().to_string_lossy();
        n.starts_with('.') && n.len() > 1 || n.to_ascii_lowercase().ends_with(".photoslibrary")
    })
}

/// Which sources contain the changed paths. The most specific source wins ties by listing all of them.
pub fn affected_sources(sources: &[(String, PathBuf)], paths: &[PathBuf]) -> Vec<String> {
    let mut ids: Vec<String> = sources.iter()
        .filter(|(_, root)| paths.iter().any(|p| p.starts_with(root)))
        .map(|(id, _)| id.clone()).collect();
    ids.sort(); ids.dedup();
    ids
}

pub struct LibraryWatcher {
    db: Arc<Db>,
    tx: mpsc::Sender<PathBuf>,
    watcher: Mutex<Option<RecommendedWatcher>>,
}

impl LibraryWatcher {
    pub fn start(app: AppHandle, db: Arc<Db>) -> Arc<Self> {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let me = Arc::new(Self { db: Arc::clone(&db), tx, watcher: Mutex::new(None) });
        std::thread::spawn(move || {
            // Wait for a burst of changes to go quiet (a copy of many files, a camera import) before announcing it.
            while let Ok(first) = rx.recv() {
                let mut paths = vec![first];
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(30) {
                    match rx.recv_timeout(Duration::from_millis(2500)) { Ok(p) => paths.push(p), Err(_) => break }
                }
                let sources: Vec<(String, PathBuf)> = db.list_sources().unwrap_or_default().into_iter()
                    .map(|s| (s.id, PathBuf::from(s.root_path))).collect();
                let ids = affected_sources(&sources, &paths);
                if !ids.is_empty() { let _ = app.emit("library-changed", ids); }
            }
        });
        me.resync();
        me
    }

    /// Re-reads the source list; call after adding or removing one.
    pub fn resync(&self) {
        let tx = self.tx.clone();
        let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res {
                if matches!(event.kind, EventKind::Access(_)) { return; }
                for p in event.paths { if is_relevant(&p) { let _ = tx.send(p); } }
            }
        }) else { return };
        for source in self.db.list_sources().unwrap_or_default() {
            let root = PathBuf::from(&source.root_path);
            if root.is_dir() { let _ = watcher.watch(&root, RecursiveMode::Recursive); }
        }
        if let Ok(mut slot) = self.watcher.lock() { *slot = Some(watcher); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_hidden_files_and_photos_libraries() {
        assert!(is_relevant(Path::new("/Users/me/Pictures/trip/IMG_1.jpg")));
        assert!(!is_relevant(Path::new("/Users/me/Pictures/.DS_Store")));
        assert!(!is_relevant(Path::new("/Users/me/Pictures/.Trashes/1/IMG.jpg")));
        assert!(!is_relevant(Path::new("/Users/me/Pictures/Photos Library.photoslibrary/originals/A.jpg")));
    }

    #[test]
    fn maps_changed_paths_to_sources() {
        let sources = vec![("a".to_string(), PathBuf::from("/photos")), ("b".to_string(), PathBuf::from("/photos/trip")), ("c".to_string(), PathBuf::from("/other"))];
        assert_eq!(affected_sources(&sources, &[PathBuf::from("/photos/trip/x.jpg")]), ["a", "b"]);
        assert_eq!(affected_sources(&sources, &[PathBuf::from("/photos/y.jpg"), PathBuf::from("/other/z.jpg")]), ["a", "c"]);
        assert!(affected_sources(&sources, &[PathBuf::from("/elsewhere/z.jpg")]).is_empty());
    }
}
