use super::editor_targets::toggle;
use super::media_targets::color;
use super::{Paths, command_path, config, entries, files, lock_for, log, xdg};
use serde_json::Value;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, io};

fn cover_path(p: &Paths) -> Option<PathBuf> {
    if let Ok(path) = fs::read_to_string(p.generated.join("cava-active-cover.path")) {
        let path = PathBuf::from(path.replace('\n', ""));
        if path.is_file() {
            return Some(path);
        }
    }
    let mut pending = vec![xdg("XDG_CACHE_HOME", &p.home, ".cache").join("media/coverart")];
    let mut latest = None;
    while let Some(dir) = pending.pop() {
        for path in entries(&dir) {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                pending.push(path);
                continue;
            }
            if !meta.is_file()
                || !path
                    .extension()
                    .is_some_and(|e| ["jpg", "jpeg", "png", "webp"].contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
            {
                continue;
            }
            let rank = (meta.mtime(), meta.mtime_nsec(), path);
            if latest.as_ref().is_none_or(|current| rank > *current) {
                latest = Some(rank);
            }
        }
    }
    latest.map(|(_, _, path)| path)
}

fn stamp(path: &Path, count: usize) -> io::Result<String> {
    let m = fs::metadata(path)?;
    Ok(format!(
        "cover-v1:{count}:{}:{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    ))
}

fn refresh_cover(p: &Paths, count: usize) -> io::Result<()> {
    let Some(path) = cover_path(p) else {
        return Ok(());
    };
    let signature = stamp(&path, count)?;
    let output = p.generated.join("cover-colors.json");
    let receipt = p.generated.join("cover-colors.inputs");
    let old = files::read(&output)?;
    if let Some(bytes) = &old {
        let expected = format!("{signature}\n{}\n", crate::region::script::sha1_hex(bytes));
        if files::read(&receipt)?.as_deref() == Some(expected.as_bytes()) {
            return Ok(());
        }
    }
    let colors = crate::helpers::extract_cover_colors(path.to_str().ok_or_else(|| io::Error::other("non-UTF-8 cover path"))?, count)
        .map_err(io::Error::other)?;
    let bytes = serde_json::to_vec(&colors)?;
    if stamp(&path, count)? != signature {
        return Err(io::Error::other("cover changed during extraction"));
    }
    files::write(&output, &old, &bytes)?;
    files::put(
        &receipt,
        format!("{signature}\n{}\n", crate::region::script::sha1_hex(&bytes)).as_bytes(),
    )?;
    Ok(())
}

fn gradient(p: &Paths, palette: &Value, source: &str, count: usize) -> io::Result<Vec<String>> {
    if source == "cover" {
        if let Err(e) = refresh_cover(p, count) {
            log(p, &format!("Cava cover: {e}"));
        }
        let colors = config(&p.generated.join("cover-colors.json"))?;
        if let Some(values) = colors.as_array() {
            let mut out = Vec::new();
            for value in values.iter().take(count).filter(|v| !v.is_null()) {
                out.push(color(&serde_json::json!({"value":value}), &["value"], "#000000")?);
            }
            if !out.is_empty() {
                return Ok(out);
            }
        }
    }
    let mut colors = Vec::new();
    for key in [
        "primary",
        "tertiary",
        "secondary",
        "error",
        "success",
        "primary_fixed",
        "tertiary_fixed",
        if source == "vibrant" {
            "inverse_primary"
        } else {
            "primary_container"
        },
    ] {
        if palette.get(key).is_none_or(Value::is_null) {
            continue;
        }
        let mut hex = color(palette, &[key], "#000000")?;
        if source == "vibrant" {
            let rgb = [1, 3, 5].map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
            let (h, s, v) = crate::helpers::rgb_to_hsv(rgb[0], rgb[1], rgb[2]);
            let (r, g, b) = crate::helpers::hsv_to_rgb(h, (s * 1.6).min(1.0), (v * 1.1).min(1.0));
            hex = format!("#{r:02x}{g:02x}{b:02x}");
        }
        colors.push(hex);
        if colors.len() == count {
            break;
        }
    }
    if colors.is_empty() {
        return Err(io::Error::other("Cava palette has no gradient colours"));
    }
    Ok(colors)
}

fn input() -> (bool, String) {
    if let Some(source) = crate::helpers::resolve_audio_source("", "[]") {
        return source;
    }
    let read = |args: &[&str]| {
        Command::new("pactl")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let pipewire = read(&["info"]).to_ascii_lowercase().contains("pipewire");
    let source = if read(&["list", "sink-inputs"]).lines().any(|s| s.starts_with("Sink Input #")) {
        "__inir_no_music__".into()
    } else {
        let sink = read(&["get-default-sink"]);
        if sink.trim().is_empty() {
            "auto".into()
        } else {
            format!("{}.monitor", sink.trim())
        }
    };
    (pipewire, source)
}

fn replace_block(text: &str, block: &str) -> io::Result<String> {
    let mut out = String::new();
    let mut inside = None;
    let mut found = false;
    for line in text.split_inclusive('\n') {
        let clean = line.trim_end_matches(['\r', '\n']);
        if ["# BEGIN inir-managed", "# BEGIN inir-generated-colors"].contains(&clean) {
            if inside.is_some() {
                return Err(io::Error::other("nested Cava theme markers"));
            }
            inside = Some(clean.replace("BEGIN", "END"));
        } else if ["# END inir-managed", "# END inir-generated-colors"].contains(&clean) {
            if inside.as_deref() != Some(clean) {
                return Err(io::Error::other("unmatched Cava theme marker"));
            }
            inside = None;
            if !found {
                out.push_str(block);
                found = true;
            }
        } else if inside.is_none() {
            out.push_str(line);
        }
    }
    if inside.is_some() {
        return Err(io::Error::other("unterminated Cava theme block"));
    }
    if !found && !block.is_empty() {
        if !out.is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
        }
        out.push_str(block);
    }
    Ok(out)
}

pub(super) fn run(p: &Paths, cfg: &Value) -> io::Result<()> {
    let _guard = lock_for(&p.generated.join(".cava-theme.lock"), Duration::from_secs(30))?;
    let output = p.config.join("cava/config");
    let old = files::read(&output)?;
    let text = std::str::from_utf8(old.as_deref().unwrap_or_default()).map_err(io::Error::other)?;
    if !toggle(cfg, "enableCava", true)? {
        if old.is_some() {
            files::write(&output, &old, replace_block(text, "")?.as_bytes())?;
        }
        return Ok(());
    }
    if command_path("cava").is_none() {
        return Ok(());
    }
    let palette = config(&p.generated.join("palette.json"))?;
    if palette.is_null() {
        return Ok(());
    }
    let options = &cfg["appearance"]["cava"];
    let string = |key: &str, default: &str| -> io::Result<String> {
        match options.get(key).filter(|v| !v.is_null()) {
            Some(Value::String(s)) if !s.chars().any(char::is_control) => Ok(s.clone()),
            None => Ok(default.into()),
            _ => Err(io::Error::other(format!("invalid Cava {key}"))),
        }
    };
    let number = |key: &str, default: i64| -> io::Result<i64> {
        match options.get(key).filter(|v| !v.is_null()) {
            Some(v) => v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                .ok_or_else(|| io::Error::other(format!("invalid Cava {key}"))),
            None => Ok(default),
        }
    };
    let count = number("gradientCount", 8)?.clamp(1, 8) as usize;
    let gradient = gradient(p, &palette, &string("colorSource", "theme")?, count)?;
    let background = string("background", "")?;
    let background = if background.is_empty() {
        color(&palette, &["background", "surface"], "#000000")?
    } else {
        color(&serde_json::json!({"value":background}), &["value"], "#000000")?
    };
    let foreground = string("foreground", "")?;
    if !foreground.is_empty() {
        color(&serde_json::json!({"value":foreground}), &["value"], "#000000")?;
    }
    let (pipewire, source) = input();
    if source.chars().any(char::is_control) {
        return Err(io::Error::other("invalid Cava audio source"));
    }
    let mut block = format!(
        "# BEGIN inir-managed\n[general]\nframerate = {}\nsensitivity = {}\n",
        number("framerate", 60)?,
        number("sensitivity", 100)?
    );
    let bars = number("bars", 0)?;
    if bars > 0 {
        block.push_str(&format!("bars = {bars}\n"));
    }
    block.push_str(&format!("bar_width = {}\nbar_spacing = {}\n\n[input]\nmethod = {}\nsource = {source}\n\n[output]\nchannels = {}\n\n[color]\nbackground = '{background}'\n",
        number("barWidth",2)?,number("barSpacing",1)?,if pipewire {"pipewire"} else {"pulse"},
        if options["stereo"] == false || options["stereo"] == "false" {"mono"} else {"stereo"}));
    if !foreground.is_empty() || gradient.len() == 1 {
        block.push_str(&format!(
            "foreground = '{}'\ngradient = 0\n",
            if foreground.is_empty() { &gradient[0] } else { &foreground }
        ));
    } else {
        block.push_str("gradient = 1\n");
        for (i, color) in gradient.iter().enumerate() {
            block.push_str(&format!("gradient_color_{} = '{color}'\n", i + 1));
        }
    }
    block.push_str("# END inir-managed\n");
    files::write(&output, &old, replace_block(text, &block)?.as_bytes())?;
    Ok(())
}
