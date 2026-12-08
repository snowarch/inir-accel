//! One publisher for wallpaper generations and exact QML presets.
//! All outputs are staged before replacing any, with metadata last.
use super::script;
use serde::Deserialize;
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const OUTPUTS: &[&str] = &[
    "palette.json",
    "app-palette.json",
    "terminal.json",
    "material_colors.scss",
    "colors.json",
    "theme-meta.json",
];
const LOCK: &str = "palette-generation.lock";

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn object(text: &str) -> io::Result<Value> {
    let value: Value = serde_json::from_str(text)?;
    if !value.is_object() {
        return Err(invalid("expected palette object"));
    }
    Ok(value)
}

pub(super) fn lock(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        let err = io::Error::last_os_error();
        if !matches!(
            err.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Err(err);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "palette generation lock",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// switchwall already holds the lock across its config read, wallpaper
// selection and generation. Reuse that exact open file description, not a
// second lock acquisition which would deadlock against our parent.
fn generation_lock(dir: &Path) -> io::Result<Option<File>> {
    let Ok(raw) = std::env::var("INIR_PALETTE_LOCK_FD") else {
        return lock(dir).map(Some);
    };
    let fd: i32 = raw
        .parse()
        .map_err(|_| invalid("invalid inherited palette lock fd"))?;
    let inherited = fs::metadata(format!("/proc/self/fd/{fd}"))?;
    let expected = fs::metadata(dir.join(LOCK))?;
    if inherited.dev() != expected.dev() || inherited.ino() != expected.ino() {
        return Err(invalid("inherited palette lock is not the generation lock"));
    }
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(None)
}

struct Stage {
    path: PathBuf,
}

impl Stage {
    fn new(dir: &Path) -> io::Result<Self> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = dir.join(format!(".palette-stage-{}-{stamp}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self { path })
    }

    fn write(&self, name: &str, text: &str) -> io::Result<()> {
        fs::write(self.path.join(name), text)
    }

    fn publish(&self, dir: &Path, chromium: bool) -> io::Result<()> {
        let mut names = OUTPUTS.to_vec();
        if chromium {
            names.insert(4, "chromium.theme");
        }
        // Reject incomplete stages and invalid destinations before the first
        // rename. A watcher never sees a partially written individual file.
        for name in &names {
            let src = fs::symlink_metadata(self.path.join(name))?;
            if !src.is_file() || src.len() == 0 {
                return Err(invalid("missing or empty staged palette output"));
            }
            if fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_dir()) {
                return Err(invalid("palette destination is a directory"));
            }
        }
        for name in names {
            fs::rename(self.path.join(name), dir.join(name))?;
        }
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Deserialize)]
struct Preset {
    colors: String,
    palette: String,
    apps: String,
    terminal: String,
    scss: String,
    meta: String,
    chromium: String,
}

fn publish_preset(config: &Path, dir: &Path, request: &str) -> io::Result<bool> {
    let preset: Preset = serde_json::from_str(request)?;
    for text in [
        &preset.colors,
        &preset.palette,
        &preset.apps,
        &preset.terminal,
    ] {
        object(text)?;
    }
    let meta = object(&preset.meta)?;
    let id = meta["preset"]
        .as_str()
        .filter(|id| !id.is_empty() && *id != "auto")
        .ok_or_else(|| invalid("missing preset identity"))?;
    if meta["source"] != "preset" || !matches!(meta["mode"].as_str(), Some("dark" | "light")) {
        return Err(invalid("invalid preset metadata"));
    }
    let _lock = lock(dir)?;
    let current = || -> io::Result<bool> {
        let cfg = object(&fs::read_to_string(config)?)?;
        Ok(cfg["appearance"]["theme"].as_str() == Some(id)
            && cfg["appearance"]["palette"]["type"]
                .as_str()
                .unwrap_or("auto")
                == "auto")
    };
    if !current()? {
        return Ok(false);
    }
    let stage = Stage::new(dir)?;
    for (name, text) in [
        ("palette.json", &preset.palette),
        ("app-palette.json", &preset.apps),
        ("terminal.json", &preset.terminal),
        ("material_colors.scss", &preset.scss),
        ("colors.json", &preset.colors),
        ("theme-meta.json", &preset.meta),
    ] {
        stage.write(name, text)?;
    }
    let chromium = !preset.chromium.is_empty();
    if chromium {
        stage.write("chromium.theme", &preset.chromium)?;
    }
    if !current()? {
        return Ok(false);
    }
    stage.publish(dir, chromium)?;
    Ok(true)
}

pub fn preset_cli(args: &[String]) -> i32 {
    let [config, generated, request] = args else {
        eprintln!("usage: preset-publish CONFIG GENERATED REQUEST_JSON");
        return 2;
    };
    match publish_preset(Path::new(config), Path::new(generated), request) {
        Ok(true) => {
            println!("published");
            0
        }
        Ok(false) => {
            println!("superseded");
            0
        }
        Err(err) => {
            eprintln!("preset-publish: {err}");
            1
        }
    }
}

fn publish_material(
    dir: &Path,
    templates: &str,
    force_dark: bool,
    args: &[String],
) -> io::Result<()> {
    let _lock = generation_lock(dir)?;
    publish_material_locked(dir, templates, force_dark, args, || Ok(true)).map(|_| ())
}

// The native wallpaper coordinator owns the same generation lock while it
// selects the source and reads the configuration. Recheck Auto at publication.
pub(super) fn publish_material_locked(
    dir: &Path,
    templates: &str,
    force_dark: bool,
    args: &[String],
    current: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    let stage = Stage::new(dir)?;
    let ctx = script::Context {
        site_packages: super::site_packages(),
        emit_scss: false,
        published_dir: Some(dir.to_path_buf()),
        deferred_templates: Some(std::cell::RefCell::new(Vec::new())),
    };
    let code = script::generate_to_stage(args, &stage.path, templates, force_dark, &ctx);
    if code != 0 {
        return Err(invalid("material generation failed"));
    }
    if !current()? { return Ok(false); }
    if !script::publish_templates(&ctx) {
        return Err(invalid("template publication failed"));
    }
    stage.publish(dir, false)?;
    Ok(true)
}

pub fn material_cli(args: &[String]) -> i32 {
    let [generated, templates, force_dark, rest @ ..] = args else {
        eprintln!(
            "usage: material-publish GENERATED TEMPLATES FORCE_DARK [material-colors options]"
        );
        return 2;
    };
    let force_dark = match force_dark.as_str() {
        "true" => true,
        "false" => false,
        _ => return 2,
    };
    match publish_material(Path::new(generated), templates, force_dark, rest) {
        Ok(()) => {
            println!("published");
            0
        }
        Err(err) => {
            eprintln!("material-publish: {err}");
            1
        }
    }
}
