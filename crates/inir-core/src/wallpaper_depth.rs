//! One-shot monocular depth preparation, never part of the render process.
//! Depth Anything V2 Small (Apache-2.0), official ONNX-community export.
//! No automatic model/runtime downloads. An absent pack is an optional miss.
//! This code was written by: Hikari.

use crate::thumbgen::{cache_lock, md5_hex, source_stamp};
use image::{GrayImage, ImageReader, imageops::FilterType};
use ort::{session::Session, value::Tensor};
use std::{error::Error, fs, io, path::{Path, PathBuf}, time::SystemTime};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const RECIPE: &str = "depth-anything-v2-small-518-v1";
const MAX_SIDE: u32 = 518;
const MAX_MAPS: usize = 96;

fn bounded_size(w: u32, h: u32) -> (u32, u32) {
    let scale = f64::from(MAX_SIDE) / f64::from(w.max(h).max(1));
    let side = |n| ((f64::from(n) * scale / 14.0).round() as u32 * 14).clamp(28, MAX_SIDE);
    (side(w), side(h))
}

fn normalize(values: &[f32], w: u32, h: u32) -> Result<GrayImage> {
    if values.len() != w as usize * h as usize || values.iter().any(|v| !v.is_finite()) {
        return Err(io::Error::other("invalid depth tensor").into());
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    let lo = sorted[sorted.len() / 50];
    let hi = sorted[sorted.len() - 1 - sorted.len() / 50];
    let span = hi - lo;
    if span < 1e-6 {
        return Ok(GrayImage::from_pixel(w, h, image::Luma([128])));
    }
    let pixels = values.iter().map(|v| (((v - lo) / span).clamp(0., 1.) * 255.).round() as u8).collect();
    GrayImage::from_raw(w, h, pixels).ok_or_else(|| io::Error::other("depth dimensions").into())
}

fn infer(source: &Path, model: &Path, library: &Path) -> Result<GrayImage> {
    // The worker is deliberately short-lived, CPU bounded, and independent
    // of the GPU rendering context. It releases all model memory on exit.
    let mut reader = ImageReader::open(source)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    let (w, h) = bounded_size(image.width(), image.height());
    let image = image.resize_exact(w, h, FilterType::CatmullRom).to_rgb8();
    let n = (w * h) as usize;
    let mut input = vec![0f32; n * 3];
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    for (i, pixel) in image.pixels().enumerate() {
        for c in 0..3 {
            input[c*n+i] = (f32::from(pixel[c]) / 255.0 - mean[c]) / std[c];
        }
    }
    let env = ort::init_from(library)?.with_name("inir-wallpaper-depth").with_telemetry(false).build()?;
    let mut session = Session::builder(&env)?.with_intra_threads(2)?.with_inter_threads(1)?.commit_from_file(model)?;
    let tensor = Tensor::from_array(([1usize,3,h as usize,w as usize], input.into_boxed_slice()))?;
    let outputs = session.run(ort::inputs![tensor])?;
    let (shape, data) = outputs[0].try_extract_tensor::<f32>()?;
    if shape.len() < 2 || shape[shape.len()-2] <= 0 || shape[shape.len()-1] <= 0 {
        return Err(io::Error::other("unexpected depth output").into());
    }
    normalize(data, shape[shape.len()-1].try_into()?, shape[shape.len()-2].try_into()?)
}

fn prune(cache: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(cache) else { return };
    let mut maps: Vec<_> = entries.flatten().filter_map(|e| {
        let path = e.path();
        let name = path.file_name()?.to_str()?;
        if !name.starts_with("depth-") || !name.ends_with(".png") || name.len() != 42 {
            return None;
        }
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() { return None }
        Some((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), path))
    }).collect();
    maps.sort_unstable_by(|a,b| b.0.cmp(&a.0));
    for (_, path) in maps.into_iter().skip(MAX_MAPS) {
        if path != keep { let _ = fs::remove_file(path); }
    }
}

fn prepare(source: &Path, cache: &Path, pack: &Path) -> Result<PathBuf> {
    let model = pack.join("depth.onnx");
    let runtime = pack.join("lib/libonnxruntime.so");
    let source_stamp_before = source_stamp(source)?;
    let model_stamp_before = source_stamp(&model)?;
    let identity = format!("{RECIPE}\n{}\n{}", source_stamp_before.identity(), model_stamp_before.identity());
    let output = cache.join(format!("depth-{}.png", md5_hex(identity.as_bytes())));
    fs::create_dir_all(cache)?;
    // Across surfaces/processes, one inference runs at a time. Cache hits
    // don't initialize ORT or decode the source at all.
    let _guard = cache_lock(&cache.join("depth-prepare"))?;
    if source_stamp(source)? != source_stamp_before || source_stamp(&model)? != model_stamp_before {
        return Err(io::Error::other("media changed during preparation").into());
    }
    if fs::symlink_metadata(&output).is_ok_and(|m| m.is_file() && m.len() > 0)
        && image::image_dimensions(&output).is_ok() {
        let _ = fs::File::open(&output).and_then(|f| f.set_modified(SystemTime::now()));
        return Ok(output);
    }
    let map = infer(source, &model, &runtime)?;
    if source_stamp(source)? != source_stamp_before || source_stamp(&model)? != model_stamp_before {
        return Err(io::Error::other("media changed during inference").into());
    }
    let tick = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
    let temporary = cache.join(format!(".depth-{}-{tick}.png", std::process::id()));
    let result = (|| -> Result<()> {
        map.save(&temporary)?;
        fs::rename(&temporary, &output)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result?;
    prune(cache, &output);
    Ok(output)
}

pub fn run_cli(args: &[String]) -> i32 {
    if args == ["--supported"] { return 0 }
    if args.len() != 3 { return 2 }
    let (source, cache, pack) = (Path::new(&args[0]), Path::new(&args[1]), Path::new(&args[2]));
    if !pack.join("depth.onnx").is_file() || !pack.join("lib/libonnxruntime.so").is_file() {
        return 77;
    }
    // Skip unsupported formats and absurdly large media rather than fail the
    // wallpaper swap. No video model invocation; the regular shader works.
    if !matches!(source.extension().and_then(|s| s.to_str()).map(str::to_ascii_lowercase).as_deref(), Some("jpg"|"jpeg"|"png"|"webp"|"bmp"|"tif"|"tiff")) { return 77 }
    // SAFETY: nice only lowers this worker's own scheduling priority.
    unsafe { libc::nice(10); }
    match prepare(source, cache, pack) {
        Ok(path) => { println!("{}", path.display()); 0 }
        Err(error) => { eprintln!("wallpaper-depth: {error}"); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_aspect_and_normalization() {
        assert_eq!(bounded_size(1920, 1080), (518,294));
        assert_eq!(bounded_size(1080,1920), (294,518));
        let map = normalize(&[1.,2.,3.,4.],2,2).unwrap();
        assert_eq!(map.as_raw(), &[0,85,170,255]);
        assert_eq!(normalize(&[1.,1.],2,1).unwrap().as_raw(), &[128,128]);
        assert!(normalize(&[f32::NAN],1,1).is_err());
    }
}
