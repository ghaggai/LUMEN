use std::path::{Path, PathBuf};
use walkdir::{DirEntry, WalkDir};

pub const PHOTO_EXTENSIONS: &[&str] = &[
    "jpg","jpeg","png","heic","heif","tif","tiff","dng","avif","webp","gif","bmp",
    "cr2","cr3","nef","arw","orf","rw2","raf","pef","srw"
];
pub const VIDEO_EXTENSIONS: &[&str] = &["mov","mp4","m4v","avi","mkv","3gp","mts","m2ts"];

fn is_media(entry: &DirEntry) -> bool {
    if !entry.file_type().is_file() { return false; }
    entry.path().extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .map(|ext| PHOTO_EXTENSIONS.contains(&ext.as_str()) || VIDEO_EXTENSIONS.contains(&ext.as_str()))
        .unwrap_or(false)
}

/// Hidden files (including macOS `._*` AppleDouble files and `.Trashes`) and the
/// internals of Apple Photos libraries are not user photos. The root is always walked.
fn should_visit(entry: &DirEntry) -> bool {
    if entry.depth() == 0 { return true; }
    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
    !name.starts_with('.') && !(entry.file_type().is_dir() && name.ends_with(".photoslibrary"))
}

/// Walks a source without following symbolic links. Traversal errors are retained
/// so callers can report incomplete scans instead of silently claiming success.
pub fn discover_media(root: &Path) -> impl Iterator<Item = Result<PathBuf, walkdir::Error>> + '_ {
    WalkDir::new(root).follow_links(false).into_iter().filter_entry(should_visit).filter_map(|entry| match entry {
        Ok(entry) if is_media(&entry) => Some(Ok(entry.into_path())),
        Ok(_) => None,
        Err(error) => Some(Err(error)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn discovers_nested_media_but_not_other_files_or_symlink_targets() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("nested/deeper")).unwrap();
        fs::write(dir.path().join("nested/deeper/photo.JPG"), b"image").unwrap();
        fs::write(dir.path().join("nested/clip.MOV"), b"video").unwrap();
        fs::write(dir.path().join("notes.txt"), b"text").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("nested/deeper"), dir.path().join("linked-folder")).unwrap();

        let mut found: Vec<String> = discover_media(dir.path())
            .map(Result::unwrap)
            .map(|path| path.strip_prefix(dir.path()).unwrap().to_string_lossy().to_string())
            .collect();
        found.sort();
        assert_eq!(found, vec!["nested/clip.MOV", "nested/deeper/photo.JPG"]);
    }
}