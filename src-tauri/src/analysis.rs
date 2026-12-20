//! Understanding what is in a photo: scene labels and faces. Runs entirely on the device.
//! macOS uses Apple's Vision framework through a small Swift helper; other systems have no analyzer.
use anyhow::Context;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Bump to re-analyze every photo (for example after improving the helper).
pub const ANALYSIS_VERSION: i64 = 2;
/// How alike two faces must be (cosine distance between ArcFace vectors) to be called the same person. Real portraits: same person up to 0.29, different people from 0.95.
pub const FACE_MATCH_DISTANCE: f32 = 0.55;
/// A new person needs at least this many faces, so one-off passers-by do not clutter People.
pub const MIN_FACES_PER_PERSON: usize = 2;

#[derive(Debug, Clone, Deserialize)]
pub struct Label { pub name: String, pub confidence: f64 }

#[derive(Debug, Clone)]
pub struct FoundFace { pub x: f64, pub y: f64, pub w: f64, pub h: f64, pub quality: f64, pub embedding: Vec<f32>, pub crop: Option<PathBuf> }

#[derive(Debug, Clone, Default)]
pub struct Analysis { pub labels: Vec<Label>, pub faces: Vec<FoundFace> }

/// `(image, folder for face crops) -> what was found`
pub type Analyzer = dyn Fn(&Path, &Path) -> anyhow::Result<Analysis> + Send + Sync;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Deserialize)]
struct RawAnalysis { labels: Vec<Label>, image: Option<String> }

/// What the Swift helper prints: scene labels and the file name of the upright working copy it saved for face finding.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_helper_output(json: &[u8], work_dir: &Path) -> anyhow::Result<(Vec<Label>, Option<PathBuf>)> {
    let raw: RawAnalysis = serde_json::from_slice(json).context("unreadable analyzer output")?;
    Ok((raw.labels, raw.image.map(|f| work_dir.join(f))))
}

pub fn vec_to_blob(v: &[f32]) -> Vec<u8> { v.iter().flat_map(|f| f.to_le_bytes()).collect() }
pub fn blob_to_vec(b: &[u8]) -> Vec<f32> { b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() }

/// Cosine distance of two unit vectors: 0 is identical, 1 is unrelated.
pub fn distance(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() { return 2.0; }
    (1.0 - a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>()).max(0.0)
}

fn normalised(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

pub fn centroid<'a>(vectors: impl Iterator<Item = &'a Vec<f32>>) -> Vec<f32> {
    let mut sum: Vec<f32> = Vec::new();
    for v in vectors {
        if sum.is_empty() { sum = vec![0.0; v.len()]; }
        if v.len() == sum.len() { sum.iter_mut().zip(v).for_each(|(s, x)| *s += x); }
    }
    normalised(sum)
}

/// Groups vectors that are close to each other. Callers pass the best-quality faces first.
pub fn cluster(vectors: &[Vec<f32>], threshold: f32) -> Vec<Vec<usize>> {
    let mut groups: Vec<(Vec<f32>, Vec<usize>)> = Vec::new();
    for (i, v) in vectors.iter().enumerate() {
        let best = groups.iter().enumerate().map(|(g, (c, _))| (g, distance(c, v))).min_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((g, d)) if d < threshold => { groups[g].1.push(i); groups[g].0 = centroid(groups[g].1.iter().map(|&k| &vectors[k])); }
            _ => groups.push((v.clone(), vec![i])),
        }
    }
    // Groups that drifted toward each other while filling up are one person.
    loop {
        let mut closest: Option<(usize, usize, f32)> = None;
        for a in 0..groups.len() { for b in a + 1..groups.len() {
            let d = distance(&groups[a].0, &groups[b].0);
            if d < threshold * 0.9 && closest.map_or(true, |c| d < c.2) { closest = Some((a, b, d)); }
        } }
        let Some((a, b, _)) = closest else { break };
        let (_, members) = groups.remove(b);
        groups[a].1.extend(members);
        groups[a].0 = centroid(groups[a].1.iter().map(|&k| &vectors[k]));
    }
    groups.into_iter().map(|(_, m)| m).collect()
}

// ---------------------------------------------------------------- faces (all platforms)

static FACE_MODELS: std::sync::Mutex<Option<std::sync::Arc<crate::faces::FaceModels>>> = std::sync::Mutex::new(None);

/// The loaded face models, downloading and loading them the first time. Errors if they cannot be had right now.
pub fn face_models(cache_dir: &Path) -> anyhow::Result<std::sync::Arc<crate::faces::FaceModels>> {
    let mut slot = FACE_MODELS.lock().map_err(|_| anyhow::anyhow!("face model lock poisoned"))?;
    if let Some(m) = slot.as_ref() { return Ok(m.clone()); }
    let dir = crate::faces::model_dir(cache_dir);
    crate::faces::ensure_models(&dir)?;
    let models = std::sync::Arc::new(crate::faces::FaceModels::load(&dir)?);
    *slot = Some(models.clone());
    Ok(models)
}

/// False only for the filename-driven development stand-in, which has no models.
pub fn needs_face_models() -> bool { !(cfg!(debug_assertions) && std::env::var_os("LUMEN_FAKE_ANALYZER").is_some()) }

/// Finds and describes the faces in an upright image file.
pub fn faces_in(cache_dir: &Path, image: &Path, crop_dir: &Path) -> anyhow::Result<Vec<FoundFace>> {
    let models = face_models(cache_dir)?;
    let img = image::open(image).with_context(|| format!("cannot read {}", image.display()))?.to_rgb8();
    models.analyze(&img, crop_dir)
}

// ---------------------------------------------------------------- macOS: Apple Vision

#[cfg(target_os = "macos")]
const VISION_SOURCE: &str = include_str!("vision.swift");

#[cfg(target_os = "macos")]
fn vision_helper(cache_dir: &Path) -> Option<PathBuf> {
    use std::sync::{atomic::{AtomicBool, Ordering}, Mutex};
    static BUILD: Mutex<()> = Mutex::new(());
    static GAVE_UP: AtomicBool = AtomicBool::new(false);
    let bin = cache_dir.join("lumen-vision-v2");
    if bin.is_file() { return Some(bin); }
    let _one_at_a_time = BUILD.lock().ok()?;
    if bin.is_file() { return Some(bin); }
    if GAVE_UP.load(Ordering::Relaxed) { return None; }
    let built = (|| {
        let clt = crate::catalogue::run_tool(std::process::Command::new("/usr/bin/xcode-select").arg("-p"), 10).ok()?;
        if !clt.status.success() { return None; }
        std::fs::create_dir_all(cache_dir).ok()?;
        let src = cache_dir.join("lumen-vision-v2.swift");
        std::fs::write(&src, VISION_SOURCE).ok()?;
        let tmp = cache_dir.join("lumen-vision-v2.tmp");
        let out = crate::catalogue::run_tool(std::process::Command::new("/usr/bin/swiftc").arg("-O").arg("-o").arg(&tmp).arg(&src), 480).ok()?;
        if !out.status.success() {
            crate::catalogue::log_thumbnail_problem(cache_dir, &format!("vision helper failed to build: {}", String::from_utf8_lossy(&out.stderr)));
            return None;
        }
        std::fs::rename(&tmp, &bin).ok()?;
        Some(bin.clone())
    })();
    if built.is_none() { GAVE_UP.store(true, Ordering::Relaxed); }
    built
}

#[cfg(target_os = "macos")]
pub fn vision_analyze(helper_dir: &Path, image: &Path, work_dir: &Path) -> anyhow::Result<Analysis> {
    let helper = vision_helper(helper_dir).context("the Vision helper could not be built (are the Xcode Command Line Tools installed?)")?;
    std::fs::create_dir_all(work_dir)?;
    let out = crate::catalogue::run_tool(std::process::Command::new(&helper).arg(image).arg(work_dir), 60)?;
    if !out.status.success() { anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr).trim()); }
    let (labels, work_image) = parse_helper_output(&out.stdout, work_dir)?;
    let faces = match work_image { Some(p) => faces_in(helper_dir, &p, work_dir)?, None => Vec::new() };
    Ok(Analysis { labels, faces })
}

// ---------------------------------------------------------------- development stand-in

/// For developing the interface on systems without Vision. Reads hints from the file name:
/// `beach-anna-ben.jpg` is labelled "beach" and shows two faces. Only in debug builds, and only when asked for.
#[cfg(any(test, debug_assertions))]
pub fn fake_analyze(image: &Path, crop_dir: &Path) -> anyhow::Result<Analysis> {
    const LABELS: [&str; 12] = ["beach", "dog", "cat", "food", "sunset", "mountain", "snow", "flower", "car", "document", "sky", "water"];
    const PEOPLE: [&str; 5] = ["anna", "ben", "carl", "dina", "eli"];
    let stem = image.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let tokens: Vec<&str> = stem.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    let labels = tokens.iter().filter(|t| LABELS.contains(t)).map(|t| Label { name: t.to_string(), confidence: 0.9 }).collect();
    let mut faces = Vec::new();
    std::fs::create_dir_all(crop_dir)?;
    for (n, name) in tokens.iter().filter(|t| PEOPLE.contains(t)).enumerate() {
        // A stable direction per person plus a little per-photo noise.
        let seed = |s: &str, salt: u64| -> Vec<f32> {
            let mut h = s.bytes().fold(0xcbf29ce484222325u64 ^ salt, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
            (0..64).map(|_| { h ^= h << 13; h ^= h >> 7; h ^= h << 17; (h % 2000) as f32 / 1000.0 - 1.0 }).collect()
        };
        let base = seed(name, 1);
        let noise = seed(&stem, 2);
        let v: Vec<f32> = base.iter().zip(&noise).map(|(b, n)| b + 0.15 * n).collect();
        let v = normalised(v);
        let crop = crop_dir.join(format!("face-{n}.jpg"));
        let shade = (name.bytes().map(|b| b as u32).sum::<u32>() % 200 + 40) as u8;
        image::ImageBuffer::from_pixel(96, 96, image::Rgb([shade, 120, 255 - shade])).save(&crop)?;
        faces.push(FoundFace { x: 0.2 + 0.25 * n as f64, y: 0.2, w: 0.2, h: 0.25, quality: 0.8, embedding: v, crop: Some(crop) });
    }
    Ok(Analysis { labels, faces })
}

/// The analyzer for this system, or None when there isn't one.
pub fn system_analyzer(cache_dir: PathBuf) -> Option<Box<Analyzer>> {
    #[cfg(target_os = "macos")]
    { return Some(Box::new(move |image, crops| vision_analyze(&cache_dir, image, crops))); }
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(debug_assertions)]
        {
            if std::env::var_os("LUMEN_FAKE_ANALYZER").is_some() { return Some(Box::new(fake_analyze)); }
            // Real faces without scene labels, for developing on systems that have no Vision.
            if std::env::var_os("LUMEN_FACES_ONLY").is_some() {
                let dir = cache_dir.clone();
                return Some(Box::new(move |image, crops| Ok(Analysis { labels: Vec::new(), faces: faces_in(&dir, image, crops)? })));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(v: &[f32]) -> Vec<f32> { normalised(v.to_vec()) }

    #[test]
    fn distance_and_clustering() {
        let a = unit(&[1.0, 0.0, 0.0]);
        assert!(distance(&a, &a) < 1e-6);
        assert!((distance(&a, &unit(&[0.0, 1.0, 0.0])) - 1.0).abs() < 1e-6);
        assert_eq!(distance(&a, &[1.0]), 2.0, "mismatched vectors never match");
        let vs = vec![unit(&[1.0, 0.05, 0.0]), unit(&[0.0, 1.0, 0.1]), unit(&[1.0, 0.0, 0.05]), unit(&[0.05, 1.0, 0.0]), unit(&[0.0, 0.0, 1.0])];
        let mut groups = cluster(&vs, 0.2);
        groups.iter_mut().for_each(|g| g.sort());
        groups.sort();
        assert_eq!(groups, vec![vec![0, 2], vec![1, 3], vec![4]]);
    }

    #[test]
    fn helper_json_is_parsed() {
        let dir = Path::new("/work");
        let json = br#"{"labels":[{"name":"beach","confidence":0.93}],"image":"work.jpg"}"#;
        let (labels, image) = parse_helper_output(json, dir).unwrap();
        assert_eq!(labels[0].name, "beach");
        assert_eq!(image.as_deref(), Some(Path::new("/work/work.jpg")));
        assert!(parse_helper_output(b"nope", dir).is_err());
    }

    #[test]
    fn the_stand_in_reads_hints_from_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let a = fake_analyze(Path::new("/x/beach-anna-ben-1.jpg"), dir.path()).unwrap();
        assert_eq!(a.labels.len(), 1);
        assert_eq!(a.faces.len(), 2);
        let again = fake_analyze(Path::new("/x/sunset-anna-7.jpg"), dir.path()).unwrap();
        assert!(distance(&a.faces[0].embedding, &again.faces[0].embedding) < FACE_MATCH_DISTANCE, "same person, different photo");
        assert!(distance(&a.faces[0].embedding, &a.faces[1].embedding) > FACE_MATCH_DISTANCE, "different people");
    }

    /// Runs the real Apple Vision helper on sample photos downloaded by CI (LUMEN_SAMPLES=dir with
    /// obama.jpg, obama2.jpg, biden.jpg, dog.jpg). Checks the Swift helper's labels and the whole Vision-to-faces path.
    #[cfg(target_os = "macos")]
    #[test]
    fn real_vision_on_sample_photos() {
        let Ok(dir) = std::env::var("LUMEN_SAMPLES") else { eprintln!("LUMEN_SAMPLES not set, skipping"); return };
        let dir = Path::new(&dir);
        let cache = tempfile::tempdir().unwrap();
        let mut run = |name: &str| -> Option<Analysis> {
            let path = dir.join(name);
            if !path.is_file() { eprintln!("sample {name} missing, skipping"); return None; }
            let crops = cache.path().join(name.replace('.', "-"));
            std::fs::create_dir_all(&crops).unwrap();
            let a = vision_analyze(cache.path(), &path, &crops).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            let labels: Vec<String> = a.labels.iter().take(8).map(|l| format!("{}={:.2}", l.name, l.confidence)).collect();
            eprintln!("VISION {name}: {} faces; labels: {}", a.faces.len(), labels.join(", "));
            Some(a)
        };
        let (o1, o2, b, dog) = (run("obama.jpg"), run("obama2.jpg"), run("biden.jpg"), run("dog.jpg"));
        if let Some(d) = &dog { assert!(!d.labels.is_empty(), "the dog photo should get scene labels"); }
        let first = |a: &Option<Analysis>| a.as_ref().and_then(|a| a.faces.first().map(|f| f.embedding.clone()));
        if let (Some(x), Some(y)) = (first(&o1), first(&o2)) { eprintln!("VISION same person distance: {:.3}", distance(&x, &y)); }
        if let (Some(x), Some(y)) = (first(&o1), first(&b)) { eprintln!("VISION different person distance: {:.3}", distance(&x, &y)); }
        if let (Some(x), Some(y)) = (first(&o2), first(&b)) { eprintln!("VISION different person distance: {:.3}", distance(&x, &y)); }
    }
}
