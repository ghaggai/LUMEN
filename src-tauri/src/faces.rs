//! Face detection and recognition with pretrained ONNX models (InsightFace "buffalo_s": SCRFD detector +
//! ArcFace/MobileFaceNet recognizer), run on the CPU with `tract`. No native libraries and nothing leaves the Mac.
//! The weights are downloaded once on first use into the cache folder (personal, non-commercial use).
use crate::analysis::FoundFace;
use anyhow::Context;
use std::path::{Path, PathBuf};
use tract_onnx::prelude::*;

const MODEL_ZIP_URL: &str = "https://github.com/deepinsight/insightface/releases/download/v0.7/buffalo_s.zip";
const DETECTOR_FILE: &str = "det_500m.onnx";
const RECOGNIZER_FILE: &str = "w600k_mbf.onnx";
const DET_SIZE: usize = 640;
const DET_THRESHOLD: f32 = 0.5;
const NMS_THRESHOLD: f32 = 0.4;
/// Faces smaller than this (in pixels, on the analysed image) are too small to tell people apart.
const MIN_FACE_PIXELS: f32 = 40.0;
const MAX_FACES: usize = 20;
/// Where the five landmarks of an upright face land in the 112x112 image the recognizer expects.
const ARC_TEMPLATE: [[f32; 2]; 5] = [[38.2946, 51.6963], [73.5318, 51.5014], [56.0252, 71.7366], [41.5493, 92.3655], [70.7299, 92.2041]];

type Model = std::sync::Arc<TypedRunnableModel>;

pub struct FaceModels { detector: Model, recognizer: Model }

#[derive(Debug, Clone)]
struct Detection { bbox: [f32; 4], score: f32, kps: [[f32; 2]; 5] }

/// Folder holding the model files under the cache folder (or `LUMEN_MODEL_DIR` when set, for tests and offline use).
pub fn model_dir(cache_dir: &Path) -> PathBuf {
    std::env::var_os("LUMEN_MODEL_DIR").map(PathBuf::from).unwrap_or_else(|| cache_dir.join("models"))
}

pub fn models_present(dir: &Path) -> bool { dir.join(DETECTOR_FILE).is_file() && dir.join(RECOGNIZER_FILE).is_file() }

/// Makes sure the two model files exist, downloading them the first time. Uses the `curl` and `unzip` that ship with macOS.
pub fn ensure_models(dir: &Path) -> anyhow::Result<()> {
    if models_present(dir) { return Ok(()); }
    std::fs::create_dir_all(dir)?;
    let zip = dir.join("buffalo_s.zip.part");
    let run = |cmd: &mut std::process::Command, secs| crate::catalogue::run_tool(cmd, secs);
    let dl = run(std::process::Command::new("curl").args(["-fsSL", "--retry", "3", "-o"]).arg(&zip).arg(MODEL_ZIP_URL), 1200)
        .context("could not run curl to fetch the face model")?;
    if !dl.status.success() { let _ = std::fs::remove_file(&zip); anyhow::bail!("downloading the face model failed: {}", String::from_utf8_lossy(&dl.stderr).trim()); }
    let un = run(std::process::Command::new("unzip").args(["-oq"]).arg(&zip).args([DETECTOR_FILE, RECOGNIZER_FILE]).arg("-d").arg(dir), 120)
        .context("could not run unzip")?;
    let _ = std::fs::remove_file(&zip);
    if !un.status.success() || !models_present(dir) { anyhow::bail!("unpacking the face model failed: {}", String::from_utf8_lossy(&un.stderr).trim()); }
    Ok(())
}

impl FaceModels {
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let detector = tract_onnx::onnx().model_for_path(dir.join(DETECTOR_FILE))?
            .with_input_fact(0, f32::fact([1, 3, DET_SIZE, DET_SIZE]).into())?
            .into_optimized()?.into_runnable()?;
        let recognizer = tract_onnx::onnx().model_for_path(dir.join(RECOGNIZER_FILE))?
            .with_input_fact(0, f32::fact([1, 3, 112, 112]).into())?
            .into_optimized()?.into_runnable()?;
        Ok(Self { detector, recognizer })
    }

    /// Finds the faces in an (already upright) image and describes each with a 512-number unit vector.
    pub fn analyze(&self, image: &image::RgbImage, crop_dir: &Path) -> anyhow::Result<Vec<FoundFace>> {
        let (w, h) = (image.width() as f32, image.height() as f32);
        let mut found = self.detect(image)?;
        found.sort_by(|a, b| ((b.bbox[2] - b.bbox[0]) * (b.bbox[3] - b.bbox[1])).total_cmp(&((a.bbox[2] - a.bbox[0]) * (a.bbox[3] - a.bbox[1]))));
        let mut faces = Vec::new();
        std::fs::create_dir_all(crop_dir)?;
        for d in found.into_iter().filter(|d| (d.bbox[2] - d.bbox[0]).min(d.bbox[3] - d.bbox[1]) >= MIN_FACE_PIXELS).take(MAX_FACES) {
            let embedding = self.embed(image, &d.kps)?;
            // A square crop with some context, for the person's picture.
            let (cx, cy) = ((d.bbox[0] + d.bbox[2]) / 2.0, (d.bbox[1] + d.bbox[3]) / 2.0);
            let side = (d.bbox[2] - d.bbox[0]).max(d.bbox[3] - d.bbox[1]) * 1.5;
            let (x0, y0) = ((cx - side / 2.0).max(0.0), (cy - side / 2.0).max(0.0));
            let (x1, y1) = ((cx + side / 2.0).min(w), (cy + side / 2.0).min(h));
            let crop = image::imageops::crop_imm(image, x0 as u32, y0 as u32, ((x1 - x0) as u32).max(1), ((y1 - y0) as u32).max(1)).to_image();
            let crop = if crop.width().max(crop.height()) > 192 { image::imageops::resize(&crop, 192 * crop.width() / crop.width().max(crop.height()), 192 * crop.height() / crop.width().max(crop.height()), image::imageops::FilterType::Triangle) } else { crop };
            let file = crop_dir.join(format!("face-{}.jpg", faces.len()));
            crop.save(&file)?;
            // Small or half-turned faces describe a person less reliably.
            let size = ((d.bbox[2] - d.bbox[0]).min(d.bbox[3] - d.bbox[1]) / 112.0).min(1.0);
            faces.push(FoundFace {
                x: (d.bbox[0] / w).clamp(0.0, 1.0) as f64, y: (d.bbox[1] / h).clamp(0.0, 1.0) as f64,
                w: ((d.bbox[2] - d.bbox[0]) / w).clamp(0.0, 1.0) as f64, h: ((d.bbox[3] - d.bbox[1]) / h).clamp(0.0, 1.0) as f64,
                quality: (d.score * (0.5 + 0.5 * size)) as f64, embedding, crop: Some(file),
            });
        }
        Ok(faces)
    }

    fn detect(&self, image: &image::RgbImage) -> anyhow::Result<Vec<Detection>> {
        // Fit the image into the 640x640 square, top-left, padding with black (as the model was trained).
        let scale = DET_SIZE as f32 / image.width().max(image.height()) as f32;
        let (nw, nh) = (((image.width() as f32 * scale).round() as u32).max(1), ((image.height() as f32 * scale).round() as u32).max(1));
        let resized = image::imageops::resize(image, nw, nh, image::imageops::FilterType::Triangle);
        let mut input = tract_ndarray::Array4::<f32>::from_elem((1, 3, DET_SIZE, DET_SIZE), (0.0 - 127.5) / 128.0);
        for (x, y, p) in resized.enumerate_pixels() {
            for c in 0..3 { input[[0, c, y as usize, x as usize]] = (p[c] as f32 - 127.5) / 128.0; }
        }
        let out = self.detector.run(tvec!(Tensor::from(input).into()))?;
        let mut all = Vec::new();
        for (i, stride) in [8usize, 16, 32].into_iter().enumerate() {
            let scores = out[i].to_plain_array_view::<f32>()?;
            let boxes = out[i + 3].to_plain_array_view::<f32>()?;
            let kps = out[i + 6].to_plain_array_view::<f32>()?;
            let cols = DET_SIZE / stride;
            let s = stride as f32;
            for n in 0..scores.shape()[0] {
                let score = scores[[n, 0]];
                if score < DET_THRESHOLD { continue; }
                let cell = n / 2; // two anchors per cell
                let (cx, cy) = ((cell % cols) as f32 * s, (cell / cols) as f32 * s);
                let bbox = [cx - boxes[[n, 0]] * s, cy - boxes[[n, 1]] * s, cx + boxes[[n, 2]] * s, cy + boxes[[n, 3]] * s].map(|v| v / scale);
                let mut k = [[0.0f32; 2]; 5];
                for (j, p) in k.iter_mut().enumerate() { *p = [(cx + kps[[n, 2 * j]] * s) / scale, (cy + kps[[n, 2 * j + 1]] * s) / scale]; }
                all.push(Detection { bbox, score, kps: k });
            }
        }
        Ok(non_max_suppression(all, NMS_THRESHOLD))
    }

    fn embed(&self, image: &image::RgbImage, kps: &[[f32; 2]; 5]) -> anyhow::Result<Vec<f32>> {
        let m = similarity_transform(kps, &ARC_TEMPLATE);
        let aligned = warp(image, &m, 112);
        let mut input = tract_ndarray::Array4::<f32>::zeros((1, 3, 112, 112));
        for (x, y, p) in aligned.enumerate_pixels() {
            for c in 0..3 { input[[0, c, y as usize, x as usize]] = (p[c] as f32 - 127.5) / 127.5; }
        }
        let out = self.recognizer.run(tvec!(Tensor::from(input).into()))?;
        let v: Vec<f32> = out[0].to_plain_array_view::<f32>()?.iter().copied().collect();
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
        Ok(v.into_iter().map(|x| x / n).collect())
    }
}

fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let (iw, ih) = ((a[2].min(b[2]) - a[0].max(b[0])).max(0.0), (a[3].min(b[3]) - a[1].max(b[1])).max(0.0));
    let inter = iw * ih;
    inter / ((a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter).max(1e-6)
}

fn non_max_suppression(mut all: Vec<Detection>, threshold: f32) -> Vec<Detection> {
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for d in all { if kept.iter().all(|k| iou(&k.bbox, &d.bbox) <= threshold) { kept.push(d); } }
    kept
}

/// Least-squares rotation + uniform scale + shift taking `from` onto `to` (Umeyama). Returns [[a,-b,tx],[b,a,ty]].
fn similarity_transform(from: &[[f32; 2]; 5], to: &[[f32; 2]; 5]) -> [[f32; 3]; 2] {
    let n = 5.0;
    let mean = |p: &[[f32; 2]; 5]| (p.iter().map(|q| q[0]).sum::<f32>() / n, p.iter().map(|q| q[1]).sum::<f32>() / n);
    let ((fx, fy), (tx, ty)) = (mean(from), mean(to));
    let (mut num_a, mut num_b, mut den) = (0.0, 0.0, 0.0);
    for i in 0..5 {
        let (x, y) = (from[i][0] - fx, from[i][1] - fy);
        let (u, v) = (to[i][0] - tx, to[i][1] - ty);
        num_a += x * u + y * v;
        num_b += x * v - y * u;
        den += x * x + y * y;
    }
    let (a, b) = (num_a / den.max(1e-9), num_b / den.max(1e-9));
    [[a, -b, tx - (a * fx - b * fy)], [b, a, ty - (b * fx + a * fy)]]
}

/// Warps `image` into a `size`x`size` square with the forward transform `m` (bilinear, black outside).
fn warp(image: &image::RgbImage, m: &[[f32; 3]; 2], size: u32) -> image::RgbImage {
    let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    let inv = [[m[1][1] / det, -m[0][1] / det], [-m[1][0] / det, m[0][0] / det]];
    let mut out = image::RgbImage::new(size, size);
    let (w, h) = (image.width() as i64, image.height() as i64);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f32 - m[0][2], y as f32 - m[1][2]);
            let (sx, sy) = (inv[0][0] * dx + inv[0][1] * dy, inv[1][0] * dx + inv[1][1] * dy);
            let (x0, y0) = (sx.floor() as i64, sy.floor() as i64);
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let px = |xx: i64, yy: i64, c: usize| if xx < 0 || yy < 0 || xx >= w || yy >= h { 0.0 } else { image.get_pixel(xx as u32, yy as u32)[c] as f32 };
            let mut pixel = [0u8; 3];
            for c in 0..3 {
                let v = px(x0, y0, c) * (1.0 - fx) * (1.0 - fy) + px(x0 + 1, y0, c) * fx * (1.0 - fy) + px(x0, y0 + 1, c) * (1.0 - fx) * fy + px(x0 + 1, y0 + 1, c) * fx * fy;
                pixel[c] = v.round().clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(x, y, image::Rgb(pixel));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_recovers_a_known_transform() {
        // Rotate by 30 degrees, scale 1.5, shift (10, -4).
        let (a, b) = (1.5 * 30f32.to_radians().cos(), 1.5 * 30f32.to_radians().sin());
        let from = ARC_TEMPLATE;
        let mut to = [[0.0; 2]; 5];
        for i in 0..5 { to[i] = [a * from[i][0] - b * from[i][1] + 10.0, b * from[i][0] + a * from[i][1] - 4.0]; }
        let m = similarity_transform(&from, &to);
        assert!((m[0][0] - a).abs() < 1e-3 && (m[1][0] - b).abs() < 1e-3 && (m[0][2] - 10.0).abs() < 1e-2 && (m[1][2] + 4.0).abs() < 1e-2, "{m:?}");
    }

    #[test]
    fn overlapping_detections_collapse_to_the_best() {
        let d = |x: f32, score| Detection { bbox: [x, 0.0, x + 100.0, 100.0], score, kps: [[0.0; 2]; 5] };
        let kept = non_max_suppression(vec![d(0.0, 0.7), d(5.0, 0.9), d(300.0, 0.6)], 0.4);
        assert_eq!(kept.len(), 2);
        assert!((kept[0].score - 0.9).abs() < 1e-6);
    }

    /// Runs the real models on sample portraits (LUMEN_SAMPLES) with the model files in LUMEN_MODEL_DIR;
    /// skipped when either is missing. Prints a distance table so the match threshold can be checked.
    #[test]
    fn real_models_tell_people_apart() {
        let (Some(samples), Some(models_dir)) = (std::env::var_os("LUMEN_SAMPLES"), std::env::var_os("LUMEN_MODEL_DIR")) else { eprintln!("samples or models not set, skipping"); return };
        let models = FaceModels::load(Path::new(&models_dir)).expect("models load");
        let out = tempfile::tempdir().unwrap();
        let people: [(&str, &[&str]); 4] = [("obama", &["obama.jpg", "obama2.jpg", "obama_small.jpg"]), ("biden", &["biden.jpg"]), ("alex", &["alex-lacamoire.png"]), ("lin", &["lin-manuel-miranda.png"])];
        let mut vectors: Vec<(String, Vec<f32>)> = Vec::new();
        for (name, files) in people { for f in files {
            let path = Path::new(&samples).join(f);
            if !path.is_file() { eprintln!("FACES {f} missing"); continue; }
            let img = image::open(&path).unwrap().to_rgb8();
            let faces = models.analyze(&img, &out.path().join(f)).unwrap();
            eprintln!("FACES {f}: {} face(s), quality {:?}", faces.len(), faces.iter().map(|x| (x.quality * 100.0).round() / 100.0).collect::<Vec<_>>());
            assert!(!faces.is_empty(), "{f}: no face found");
            assert_eq!(faces[0].embedding.len(), 512);
            vectors.push((format!("{name}:{f}"), faces[0].embedding.clone()));
        } }
        let (mut same_max, mut diff_min) = (0.0f32, 2.0f32);
        for a in 0..vectors.len() { for b in a + 1..vectors.len() {
            let d = crate::analysis::distance(&vectors[a].1, &vectors[b].1);
            let same = vectors[a].0.split(':').next() == vectors[b].0.split(':').next();
            eprintln!("FACES {} {} {:.3} {}", vectors[a].0, vectors[b].0, d, if same { "same" } else { "different" });
            if same { same_max = same_max.max(d) } else { diff_min = diff_min.min(d) }
        } }
        eprintln!("FACES same-person max {same_max:.3}, different-person min {diff_min:.3}");
        assert!(same_max < diff_min, "faces of one person must be closer than faces of different people");
    }
}
