use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub const PHOTO_EXTENSIONS: &[&str] = &[
    "jpg","jpeg","png","heic","heif","tif","tiff","dng","avif","webp","gif","bmp",
    "cr2","cr3","nef","arw","orf","rw2","raf","pef","srw"
];
pub const VIDEO_EXTENSIONS: &[&str] = &["mov","mp4","m4v","avi","mkv","3gp","mts","m2ts"];

pub fn discover_media(root: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    WalkDir::new(root).follow_links(false).into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            let ext = e.path().extension()?.to_string_lossy().to_ascii_lowercase();
            (PHOTO_EXTENSIONS.contains(&ext.as_str()) || VIDEO_EXTENSIONS.contains(&ext.as_str()))
                .then(|| e.into_path())
        })
}
