//! Wallpaper/colour coordination. The solver and publisher remain the sole
//! owners of palette output; selection, config mutations and the generation
//! lock now live here rather than in the shell launcher.
use super::publication;
use crate::thumbgen::{md5_hex, video_still};
use serde_json::{Value, json};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}
fn xdg(name: &str, fallback: &str) -> PathBuf {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(fallback))
}
struct Paths {
    root: PathBuf,
    config: PathBuf,
    templates: PathBuf,
    generated: PathBuf,
    cache: PathBuf,
}
impl Paths {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            config: crate::apps::shell_config_dir().join("config.json"),
            templates: xdg("XDG_CONFIG_HOME", ".config").join("matugen"),
            generated: xdg("XDG_STATE_HOME", ".local/state").join("quickshell/user/generated"),
            cache: xdg("XDG_CACHE_HOME", ".cache").join("quickshell"),
        }
    }
}
fn text<'a>(cfg: &'a Value, pointer: &str, default: &'a str) -> &'a str {
    cfg.pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or(default)
}
fn flag(cfg: &Value, pointer: &str, default: bool) -> bool {
    cfg.pointer(pointer)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}
fn number(cfg: &Value, pointer: &str, default: &str) -> String {
    match cfg.pointer(pointer) {
        Some(v) if v.is_number() => v.to_string(),
        Some(Value::String(s)) if !s.is_empty() && s != "null" => s.clone(),
        _ => default.to_owned(),
    }
}
fn read_config(path: &Path) -> io::Result<Value> {
    match fs::read(path) {
        Ok(b) => {
            let v: Value = serde_json::from_slice(&b)?;
            if !v.is_object() {
                return Err(invalid("config must be an object"));
            }
            Ok(v)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e),
    }
}
fn put(cfg: &mut Value, keys: &[&str], value: Value) -> io::Result<()> {
    let Some((key, rest)) = keys.split_first() else {
        *cfg = value;
        return Ok(());
    };
    if cfg.is_null() {
        *cfg = json!({});
    }
    let map = cfg
        .as_object_mut()
        .ok_or_else(|| invalid(format!("config is not an object at {key}")))?;
    put(map.entry(*key).or_insert(Value::Null), rest, value)
}
fn lock_config(path: &Path) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(format!("{}.lock", path.display()))?;
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(f);
        }
        let e = io::Error::last_os_error();
        if !matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Err(e);
        }
        if Instant::now() >= end {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "config lock"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn atomic_write(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| invalid("missing parent"))?;
    fs::create_dir_all(parent)?;
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = parent.join(format!(".switchwall-{}-{tick}", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = f
        .write_all(bytes)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)))
        .and_then(|_| verify())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
// QML owns normal wallpaper writes; this is for explicit standalone commands.
// One mutation per request, preserving all unrelated keys and rejecting a
// concurrent FileView replacement rather than overwriting it.
fn update_config(path: &Path, edit: impl FnOnce(&mut Value) -> io::Result<()>) -> io::Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let _lock = lock_config(path)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(invalid("refusing linked config file"));
    }
    let old = fs::read(path)?;
    let mut cfg: Value = serde_json::from_slice(&old)?;
    let before = cfg.clone();
    edit(&mut cfg)?;
    if before == cfg {
        return Ok(());
    }
    let mut data = serde_json::to_vec_pretty(&cfg)?;
    data.push(b'\n');
    atomic_write(path, &data, meta.permissions().mode() & 0o777, || {
        if fs::read(path)? != old {
            return Err(io::Error::other("config changed during wallpaper update"));
        }
        Ok(())
    })
}
fn valid_color(s: &str) -> bool {
    let s = s.strip_prefix('#').unwrap_or(s);
    s.len() == 6 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn video(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "mp4" | "webm" | "mkv" | "avi" | "mov"
    )
}
fn gif(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
}
fn absolute(s: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(s);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(env::current_dir()?.join(path))
    }
}
fn output(name: &str, args: &[&str], seconds: &str) -> Option<String> {
    let out = Command::new("timeout")
        .args(["-k", "2", seconds, name])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
fn compositor() -> String {
    let desktop = env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_lowercase();
    if let Some(name) = desktop
        .split(':')
        .find(|d| matches!(*d, "niri" | "umbriel" | "hyprland" | "rin" | "jay"))
    {
        return name.to_owned();
    }
    if !desktop.is_empty() {
        return String::new();
    }
    for (key, name) in [
        ("RIN_SOCKET", "rin"),
        ("UMBRIEL_SOCKET", "umbriel"),
        ("NIRI_SOCKET", "niri"),
        ("HYPRLAND_INSTANCE_SIGNATURE", "hyprland"),
    ] {
        if env::var_os(key).is_some_and(|v| !v.is_empty()) {
            return name.to_owned();
        }
    }
    String::new()
}
fn compositor_json(name: &str, args: &[&str]) -> Option<Value> {
    serde_json::from_str(&output(name, args, "3")?).ok()
}
fn focused_output() -> String {
    let data = match compositor().as_str() {
        "niri" => {
            return compositor_json("niri", &["msg", "-j", "focused-output"])
                .and_then(|v| v["name"].as_str().map(str::to_owned))
                .unwrap_or_default();
        }
        "umbriel" => compositor_json("umbriel", &["outputs", "--json"]),
        "hyprland" => compositor_json("hyprctl", &["monitors", "-j"]),
        "rin" => compositor_json("rin", &["msg", "outputs"]).map(|v| v["ok"].clone()),
        "jay" => {
            let mut names = Vec::new();
            if let Some(v) = compositor_json("jay", &["--json", "randr", "show"]) {
                for d in v["drm_devices"].as_array().into_iter().flatten() {
                    for c in d["connectors"].as_array().into_iter().flatten() {
                        if !c["output"].is_null() {
                            if let Some(s) = c["name"].as_str() {
                                names.push(s.to_owned());
                            }
                        }
                    }
                }
            }
            return if names.len() == 1 {
                names.remove(0)
            } else {
                String::new()
            };
        }
        _ => None,
    };
    data.and_then(|v| {
        v.as_array()?.iter().find(|o| o["focused"] == true)?["name"]
            .as_str()
            .map(str::to_owned)
    })
    .unwrap_or_default()
}
fn effective_wallpaper(cfg: &Value, focused: &str) -> String {
    let entry = if flag(cfg, "/background/multiMonitor/enable", false) && !focused.is_empty() {
        cfg.pointer("/background/wallpapersByMonitor")
            .and_then(Value::as_array)
            .and_then(|a| a.iter().find(|v| v["monitor"].as_str() == Some(focused)))
    } else {
        None
    };
    let main = entry.and_then(|v| v["path"].as_str()).unwrap_or(text(
        cfg,
        "/background/wallpaperPath",
        "",
    ));
    let waffle = text(cfg, "/panelFamily", "ii") == "waffle";
    let main = if waffle && !flag(cfg, "/waffles/background/useMainWallpaper", true) {
        text(cfg, "/waffles/background/wallpaperPath", main)
    } else {
        main
    };
    if flag(
        cfg,
        "/appearance/wallpaperTheming/useBackdropForColors",
        false,
    ) {
        if !waffle {
            if let Some(path) = entry
                .and_then(|v| v["backdropPath"].as_str())
                .filter(|v| !v.is_empty())
            {
                return path.to_owned();
            }
        }
        let (use_main, path) = if waffle {
            (
                "/waffles/background/backdrop/useMainWallpaper",
                "/waffles/background/backdrop/wallpaperPath",
            )
        } else {
            (
                "/background/backdrop/useMainWallpaper",
                "/background/backdrop/wallpaperPath",
            )
        };
        if !flag(cfg, use_main, true) {
            return text(cfg, path, main).to_owned();
        }
    }
    main.to_owned()
}
#[derive(Debug, Default, PartialEq)]
enum Accent {
    #[default]
    None,
    Clear,
    Seed(String),
    Pick,
}
#[derive(Debug, Default)]
struct Options {
    image: String,
    mode: String,
    scheme: String,
    accent: Accent,
    no_switch: bool,
    auto_only: bool,
    skip_config: bool,
    skip_accent: bool,
    monitor: String,
    first: i64,
    last: i64,
}
fn parse(args: &[String]) -> io::Result<Options> {
    let mut o = Options {
        first: 1,
        last: 10,
        ..Options::default()
    };
    let mut args = args.iter().peekable();
    while let Some(a) = args.next() {
        let mut take = || {
            args.next()
                .filter(|v| !v.starts_with("--"))
                .cloned()
                .ok_or_else(|| invalid(format!("missing value for {a}")))
        };
        match a.as_str() {
            "--image" => o.image = take()?,
            "--mode" => {
                o.mode = take()?;
                if !matches!(o.mode.as_str(), "dark" | "light") {
                    return Err(invalid("expected dark or light"));
                }
            }
            "--type" => o.scheme = take()?,
            "--monitor" => o.monitor = take()?,
            "--start-workspace" => {
                o.first = take()?
                    .parse()
                    .map_err(|_| invalid("invalid first workspace"))?
            }
            "--end-workspace" => {
                o.last = take()?
                    .parse()
                    .map_err(|_| invalid("invalid last workspace"))?
            }
            "--noswitch" => {
                o.no_switch = true;
                o.skip_config = true;
            }
            "--auto-only" => o.auto_only = true,
            "--skip-config-write" => o.skip_config = true,
            "--skip-accent-write" => o.skip_accent = true,
            "--color" => {
                o.accent = match args.peek().filter(|v| !v.starts_with("--")) {
                    Some(_) => {
                        let v = args.next().unwrap();
                        if v == "clear" {
                            Accent::Clear
                        } else if valid_color(v) {
                            Accent::Seed(v.clone())
                        } else {
                            Accent::Pick
                        }
                    }
                    None => Accent::Pick,
                }
            }
            v if !v.starts_with('-') && o.image.is_empty() => o.image = v.to_owned(),
            _ => return Err(invalid(format!("unknown wallpaper option {a}"))),
        }
    }
    if !o.monitor.is_empty() && (o.first < 1 || o.last < o.first) {
        return Err(invalid("invalid workspace range"));
    }
    Ok(o)
}
fn choose(o: &mut Options, cfg: &Value) -> io::Result<bool> {
    if o.accent == Accent::Pick {
        let seed = Command::new("hyprpicker").arg("--no-fancy").output()?;
        let seed_text = String::from_utf8_lossy(&seed.stdout).trim().to_owned();
        if !seed.status.success() || !valid_color(&seed_text) {
            return Ok(false);
        }
        o.accent = Accent::Seed(seed_text);
    }
    if !o.image.is_empty() || o.no_switch || matches!(o.accent, Accent::Seed(_)) {
        return Ok(true);
    }
    if o.accent != Accent::Clear
        && text(cfg, "/appearance/theme", "auto") != "auto"
        && valid_color(text(cfg, "/appearance/palette/accentColor", ""))
    {
        return Ok(true);
    }
    let pictures = output("xdg-user-dir", &["PICTURES"], "3")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join("Pictures"));
    let start = [
        pictures.join("Wallpapers/showcase"),
        pictures.join("Wallpapers"),
        pictures,
    ]
    .into_iter()
    .find(|p| p.is_dir())
    .ok_or_else(|| invalid("pictures directory missing"))?;
    let out = Command::new("kdialog")
        .arg("--getopenfilename")
        .arg(start)
        .args(["--title", "Choose wallpaper"])
        .output()?;
    o.image = String::from_utf8_lossy(&out.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    Ok(out.status.success() && !o.image.is_empty())
}
fn thumbnail(paths: &Paths, source: &Path) -> io::Result<PathBuf> {
    let dest = paths.cache.join("video_thumbnails").join(format!(
        "{}.jpg",
        md5_hex(source.as_os_str().as_encoded_bytes())
    ));
    video_still(source, &dest, false)?;
    Ok(dest)
}
fn surface_snapshot(paths: &Paths, cfg: &Value) -> io::Result<PathBuf> {
    let source = paths.generated.join("iris-surface.json");
    let mut data: Value = fs::read(&source)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(Value::is_object)
        .unwrap_or(json!({}));
    let material = flag(cfg, "/iris/appearance/materialForApps", true);
    let accent = flag(cfg, "/iris/appearance/accentForApps", true);
    if (!material && !text(&data, "/seed", "").is_empty()
        || !accent && !text(&data, "/accent", "").is_empty())
        && data.get("generation").is_some()
    {
        data["generation"] = json!("stale");
    }
    if !material {
        data["seed"] = json!("");
        data["roles"] = json!({});
    }
    if !accent {
        data["accent"] = json!("");
    }
    let snapshot = paths
        .generated
        .join(format!(".iris-surface-{}.snapshot", std::process::id()));
    atomic_write(&snapshot, &serde_json::to_vec(&data)?, 0o600, || Ok(()))?;
    Ok(snapshot)
}
struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn set_system_mode(mode: &str) {
    let (scheme, gtk) = if mode == "light" {
        ("prefer-light", "adw-gtk3")
    } else {
        ("prefer-dark", "adw-gtk3-dark")
    };
    let _ = output(
        "gsettings",
        &["set", "org.gnome.desktop.interface", "color-scheme", scheme],
        "3",
    );
    let _ = output(
        "gsettings",
        &["set", "org.gnome.desktop.interface", "gtk-theme", gtk],
        "3",
    );
}
fn max_resolution() -> (u64, u64) {
    let mut modes = Vec::new();
    match compositor().as_str() {
        "niri" => {
            if let Some(v) = compositor_json("niri", &["msg", "-j", "outputs"]) {
                if let Some(m) = v.as_object() {
                    for o in m.values() {
                        if let Some(mode) = o["current_mode"]
                            .as_u64()
                            .and_then(|i| o["modes"].get(i as usize))
                        {
                            modes.push(mode.clone());
                        }
                    }
                }
            }
        }
        "umbriel" | "rin" => {
            let v = if compositor() == "rin" {
                compositor_json("rin", &["msg", "outputs"]).map(|v| v["ok"].clone())
            } else {
                compositor_json("umbriel", &["outputs", "--json"])
            };
            if let Some(v) = v {
                for o in v.as_array().into_iter().flatten() {
                    modes.extend(
                        o["modes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|m| m["current"] == true)
                            .cloned(),
                    );
                }
            }
        }
        "hyprland" => {
            if let Some(v) = compositor_json("hyprctl", &["monitors", "-j"]) {
                modes.extend(v.as_array().into_iter().flatten().cloned());
            }
        }
        "jay" => {
            if let Some(v) = compositor_json("jay", &["--json", "randr", "show"]) {
                for d in v["drm_devices"].as_array().into_iter().flatten() {
                    for c in d["connectors"].as_array().into_iter().flatten() {
                        modes.push(c["output"]["mode"].clone());
                    }
                }
            }
        }
        _ => {}
    }
    modes
        .iter()
        .filter_map(|m| Some((m["width"].as_u64()?, m["height"].as_u64()?)))
        .max_by_key(|(w, _)| *w)
        .unwrap_or((1920, 1080))
}
fn spawn_upscale(source: &Path) {
    if video(source) {
        return;
    }
    if let Ok(exe) = env::current_exe() {
        let _ = Command::new(exe)
            .arg("__wallpaper-upscale")
            .arg(source)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}
pub fn upscale_cli(args: &[String]) -> i32 {
    let [source] = args else {
        return 2;
    };
    let path = Path::new(source);
    if !path.is_file() || video(path) {
        return 0;
    }
    let size = image::image_dimensions(path)
        .ok()
        .map(|(w, h)| (u64::from(w), u64::from(h)))
        .or_else(|| {
            let dim = output(
                "identify",
                &["-format", "%w %h", &format!("{source}[0]")],
                "10",
            )?;
            let (w, h) = dim.split_once(' ')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        });
    let Some((w, h)) = size else {
        return 0;
    };
    let (sw, sh) = max_resolution();
    if w >= sw && h >= sh {
        return 0;
    }
    let body = format!("Image resolution ({w}x{h}) is lower than screen resolution ({sw}x{sh})");
    if output(
        "notify-send",
        &[
            "-t",
            "60000",
            "Upscale?",
            &body,
            "-A",
            "open_upscayl=Open Upscayl",
            "-a",
            "Wallpaper switcher",
        ],
        "120",
    )
    .as_deref()
        != Some("open_upscayl")
    {
        return 0;
    }
    if Command::new("upscayl")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
    {
        return 0;
    }
    let helper = ["yay", "paru"]
        .into_iter()
        .find(|s| output("which", &[s], "3").is_some());
    if let Some(helper) = helper {
        if output(
            "notify-send",
            &[
                "-t",
                "60000",
                "-a",
                "Wallpaper switcher",
                "-c",
                "im.error",
                "-A",
                "install_upscayl=Install Upscayl (Arch)",
                "Install Upscayl?",
                &format!("{helper} -S upscayl-bin"),
            ],
            "120",
        )
        .as_deref()
            == Some("install_upscayl")
        {
            if Command::new("kitty")
                .args(["-1", helper, "-S", "upscayl-bin"])
                .status()
                .is_ok_and(|s| s.success())
            {
                let _ = Command::new("upscayl")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    } else {
        let _ = output(
            "notify-send",
            &[
                "-a",
                "Wallpaper switcher",
                "Upscayl is not installed",
                "Install Upscayl manually for this distribution.",
            ],
            "3",
        );
    }
    0
}
fn vesktop(paths: &Paths) {
    let log = paths.generated.join("system24_themegen.log");
    if fs::metadata(&log).is_ok_and(|m| m.len() > 1048576) {
        if let Ok(data) = fs::read(&log) {
            let _ = atomic_write(
                &log,
                &data[data.len().saturating_sub(262144)..],
                0o600,
                || Ok(()),
            );
        }
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(log) {
        if let (Ok(exe), Ok(err)) = (env::current_exe(), f.try_clone()) {
            let _ = Command::new(exe)
                .arg("system24-themegen")
                .stdout(f)
                .stderr(err)
                .status();
        }
    }
}
fn run(paths: &Paths, mut o: Options) -> io::Result<()> {
    // Do not serialize the person's time in a chooser behind the generation lock.
    if o.accent == Accent::Pick
        || (o.image.is_empty() && !o.no_switch && !matches!(o.accent, Accent::Seed(_)))
    {
        if !choose(&mut o, &read_config(&paths.config)?)? {
            return Ok(());
        }
    }
    let guard = publication::lock(&paths.generated)?;
    let mut cfg = read_config(&paths.config)?;
    if o.auto_only && text(&cfg, "/appearance/theme", "auto") != "auto" {
        return Ok(());
    }

    let explicit = match &o.accent {
        Accent::Seed(s) => Some(s.as_str()),
        _ => None,
    };
    let seed = explicit.map(str::to_owned).or_else(|| {
        let a = text(&cfg, "/appearance/palette/accentColor", "");
        (o.accent != Accent::Clear
            && text(&cfg, "/appearance/theme", "auto") != "auto"
            && valid_color(a))
        .then(|| a.to_owned())
    });
    let resolved_source = o.image.is_empty() && o.no_switch && seed.is_none();
    if resolved_source {
        let focused = if flag(&cfg, "/background/multiMonitor/enable", false) {
            focused_output()
        } else {
            String::new()
        };
        o.image = effective_wallpaper(&cfg, &focused);
    }
    let image = if o.image.is_empty() {
        None
    } else {
        Some(absolute(&o.image)?)
    };
    if let Some(path) = &image {
        if !path.is_file() {
            if resolved_source {
                if o.accent == Accent::Clear && !o.skip_accent {
                    update_config(&paths.config, |cfg| {
                        put(cfg, &["appearance", "palette", "accentColor"], json!(""))
                    })?;
                }
                return Ok(());
            }
            return Err(invalid(format!(
                "wallpaper unavailable: {}",
                path.display()
            )));
        }
    }
    if !o.monitor.is_empty() {
        let path = image
            .as_ref()
            .ok_or_else(|| invalid("monitor wallpaper requires an image"))?;
        update_config(&paths.config, |cfg| {
            let mut entries = cfg
                .pointer("/background/wallpapersByMonitor")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            entries.retain(|v| v["monitor"].as_str() != Some(o.monitor.as_str()));
            entries.push(json!({"monitor":o.monitor,"path":path,"workspaceFirst":o.first,"workspaceLast":o.last}));
            put(
                cfg,
                &["background", "wallpapersByMonitor"],
                Value::Array(entries),
            )
        })?;
        println!(
            "Per-monitor wallpaper set for {}, skipping global color generation",
            o.monitor
        );
        return Ok(());
    }
    if seed.is_none() && image.is_none() {
        if o.accent == Accent::Clear && !o.skip_accent {
            update_config(&paths.config, |cfg| {
                put(cfg, &["appearance", "palette", "accentColor"], json!(""))
            })?;
        }
        return Ok(());
    }
    let mut thumb = None;
    let mut source = image.clone();
    if seed.is_none() {
        let path = image.as_ref().unwrap();
        if video(path) {
            let preview = thumbnail(paths, path)?;
            thumb = Some(preview.clone());
            source = Some(preview);
        } else if gif(path) {
            if let Ok(preview) = thumbnail(paths, path) {
                source = Some(preview);
            }
        }
        if !resolved_source
            && flag(
                &cfg,
                "/appearance/wallpaperTheming/useBackdropForColors",
                false,
            )
        {
            let (use_main, path) = if text(&cfg, "/panelFamily", "ii") == "waffle" {
                (
                    "/waffles/background/backdrop/useMainWallpaper",
                    "/waffles/background/backdrop/wallpaperPath",
                )
            } else {
                (
                    "/background/backdrop/useMainWallpaper",
                    "/background/backdrop/wallpaperPath",
                )
            };
            let value = text(&cfg, path, "");
            if !flag(&cfg, use_main, true) && !value.is_empty() {
                let backdrop = absolute(value)?;
                if backdrop.is_file() {
                    if video(&backdrop) {
                        if let Ok(preview) = thumbnail(paths, &backdrop) {
                            source = Some(preview);
                        }
                    } else {
                        source = Some(backdrop);
                    }
                }
            }
        }
    }
    // Explicit color and wallpaper updates are committed together, not as
    // several jq read/modify/write cycles. --skip-accent-write is order independent.
    let accent_write = if o.skip_accent {
        None
    } else {
        match &o.accent {
            Accent::Clear => Some(""),
            Accent::Seed(s) => Some(s.as_str()),
            _ => None,
        }
    };
    if accent_write.is_some() || (!o.skip_config && image.is_some()) {
        update_config(&paths.config, |cfg| {
            if let Some(color) = accent_write {
                put(cfg, &["appearance", "palette", "accentColor"], json!(color))?;
            }
            if let Some(path) = image.as_ref().filter(|_| !o.skip_config) {
                put(cfg, &["background", "wallpaperPath"], json!(path))?;
                put(
                    cfg,
                    &["background", "thumbnailPath"],
                    json!(
                        thumb
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ),
                )?;
            }
            Ok(())
        })?;
        cfg = read_config(&paths.config)?;
    }
    if let Some(path) = &image {
        let _ = fs::remove_file(paths.cache.join("scripts/__restore_video_wallpaper.sh"));
        if seed.is_none()
            && !o.no_switch
            && !flag(&cfg, "/background/hideUpscaleNotification", false)
        {
            spawn_upscale(path);
        }
        if flag(&cfg, "/background/clock/cookie/aiStyling", false) {
            let category = paths.generated.join("wallpaper/category.txt");
            if let Some(parent) = category.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Ok(out) = File::create(category) {
                let _ = Command::new(std::env::var_os("INIR_CLI")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| xdg("XDG_DATA_HOME", ".local/share").join("inir/cli/inir")))
                    .arg("__gemini-categorize-wallpaper")
                    .arg(path)
                    .stdin(Stdio::null())
                    .stdout(out)
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    }
    if o.mode.is_empty() && text(&cfg, "/panelFamily", "ii") == "iris" {
        o.mode = match text(&cfg, "/iris/appearance/scheme", "auto") {
            "dark" => "dark",
            "light" | "ink" => "light",
            _ => "",
        }
        .to_owned();
    }
    if o.mode.is_empty()
        && flag(
            &cfg,
            "/appearance/wallpaperTheming/autoDarkLightMode",
            false,
        )
    {
        if let Some(path) = source.as_ref().filter(|p| p.is_file()) {
            if let Some(lum) = output(
                "magick",
                &[
                    &format!("{}[0]", path.display()),
                    "-alpha",
                    "off",
                    "-resize",
                    "64x64!",
                    "-colorspace",
                    "Gray",
                    "-format",
                    "%[fx:mean]",
                    "info:",
                ],
                "10",
            )
            .and_then(|s| s.parse::<f64>().ok())
            {
                o.mode = if lum > 0.5 { "light" } else { "dark" }.to_owned();
            }
        }
    }
    if o.mode.is_empty() {
        o.mode = if flag(&cfg, "/appearance/customTheme/darkmode", true) {
            "dark"
        } else {
            "light"
        }
        .to_owned();
    }
    if o.scheme.is_empty() {
        o.scheme = text(&cfg, "/appearance/palette/type", "auto").to_owned();
    }
    if !matches!(
        o.scheme.as_str(),
        "scheme-content"
            | "scheme-expressive"
            | "scheme-fidelity"
            | "scheme-fruit-salad"
            | "scheme-monochrome"
            | "scheme-neutral"
            | "scheme-rainbow"
            | "scheme-tonal-spot"
            | "scheme-vibrant"
            | "auto"
    ) {
        o.scheme = "auto".to_owned();
    }
    let apps = flag(
        &cfg,
        "/appearance/wallpaperTheming/enableAppsAndShell",
        true,
    );
    let terminal = flag(&cfg, "/appearance/wallpaperTheming/enableTerminal", true);
    let mut args = if let Some(seed) = seed {
        vec!["--color".to_owned(), seed]
    } else {
        vec![
            "--path".to_owned(),
            source
                .ok_or_else(|| invalid("missing palette source"))?
                .to_string_lossy()
                .into_owned(),
        ]
    };
    args.extend([
        "--mode".into(),
        o.mode.clone(),
        "--scheme".into(),
        o.scheme,
        "--termscheme".into(),
        paths
            .root
            .join(if paths.root.join("defaults/colors").is_dir() {
                "defaults/colors/terminal/scheme-base.json"
            } else {
                "scripts/colors/terminal/scheme-base.json"
            })
            .to_string_lossy()
            .into_owned(),
        "--blend_bg_fg".into(),
    ]);
    let snapshot = if text(&cfg, "/panelFamily", "ii") == "iris"
        && text(&cfg, "/appearance/theme", "auto") == "auto"
    {
        let path = surface_snapshot(paths, &cfg)?;
        let data: Value = serde_json::from_slice(&fs::read(&path)?)?;
        for (key, opt) in [("/seed", "--surface-seed"), ("/accent", "--accent-seed")] {
            let value = text(&data, key, "");
            if value.starts_with('#') && valid_color(value) {
                args.extend([opt.to_owned(), value.to_owned()]);
            }
        }
        args.extend(["--washi-roles".into(), path.to_string_lossy().into_owned()]);
        Some(RemoveOnDrop(path))
    } else {
        None
    };
    args.extend([
        "--cache".into(),
        paths
            .generated
            .join("color.txt")
            .to_string_lossy()
            .into_owned(),
    ]);
    let harmony = number(
        &cfg,
        "/appearance/wallpaperTheming/terminalGenerationProps/harmony",
        "0.40",
    );
    for (opt, pointer, default) in [
        (
            "--term_saturation",
            "/appearance/wallpaperTheming/terminalColorAdjustments/saturation",
            "0.65",
        ),
        (
            "--term_brightness",
            "/appearance/wallpaperTheming/terminalColorAdjustments/brightness",
            "0.60",
        ),
        (
            "--harmony",
            "/appearance/wallpaperTheming/terminalColorAdjustments/harmony",
            harmony.as_str(),
        ),
        (
            "--term_bg_brightness",
            "/appearance/wallpaperTheming/terminalColorAdjustments/backgroundBrightness",
            "0.50",
        ),
        (
            "--color-strength",
            "/appearance/wallpaperTheming/colorStrength",
            "1.0",
        ),
        (
            "--harmonize_threshold",
            "/appearance/wallpaperTheming/terminalGenerationProps/harmonizeThreshold",
            "100",
        ),
        (
            "--term_fg_boost",
            "/appearance/wallpaperTheming/terminalGenerationProps/termFgBoost",
            "0.35",
        ),
    ] {
        args.extend([opt.to_owned(), number(&cfg, pointer, default)]);
    }
    if flag(&cfg, "/appearance/softenColors", false) {
        args.push("--soften".to_owned());
    }
    if flag(&cfg, "/appearance/colorInvert", false) {
        args.push("--invert-hue".to_owned());
    }
    if apps || terminal {
        let published = publication::publish_material_locked(
            &paths.generated,
            &paths.templates.to_string_lossy(),
            flag(
                &cfg,
                "/appearance/wallpaperTheming/terminalGenerationProps/forceDarkMode",
                false,
            ),
            &args,
            || {
                Ok(!o.auto_only
                    || text(&read_config(&paths.config)?, "/appearance/theme", "auto") == "auto")
            },
        )?;
        if !published {
            return Ok(());
        }
    }
    // Do not claim a new generation or change GTK mode after a failed solve.
    set_system_mode(&o.mode);
    fs::create_dir_all(paths.cache.join("user/generated"))?;
    let marker = paths.generated.join("wallpaper/path.txt");
    atomic_write(
        &marker,
        format!(
            "{}\n",
            image
                .as_ref()
                .map(|p| p.to_string_lossy())
                .unwrap_or_default()
        )
        .as_bytes(),
        0o644,
        || Ok(()),
    )?;
    drop(snapshot);
    drop(guard);
    if apps && flag(&cfg, "/appearance/wallpaperTheming/enableVesktop", true) {
        vesktop(paths);
    }
    Ok(())
}
pub fn run_cli(args: &[String]) -> i32 {
    if args.len() == 1 && args[0] == "--capability" {
        println!("switchwall-native-v1");
        return 0;
    }
    let Some((root, args)) = args.split_first() else {
        return 2;
    };
    let root = PathBuf::from(root);
    if !root.is_absolute() || !root.join("defaults/config.json").is_file() {
        eprintln!("switchwall: invalid shell payload");
        return 2;
    }
    match parse(args).and_then(|o| run(&Paths::new(root), o)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("switchwall: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_and_sources() {
        let args = ["--color", "#abcdef", "--skip-accent-write", "--noswitch"].map(str::to_owned);
        let o = parse(&args).unwrap();
        assert!(o.skip_config && o.skip_accent);
        assert_eq!(o.accent, Accent::Seed("#abcdef".into()));
        assert!(
            parse(&[
                "--monitor".into(),
                "DP-1".into(),
                "--start-workspace".into(),
                "8".into(),
                "--end-workspace".into(),
                "3".into()
            ])
            .is_err()
        );
        let cfg = json!({"panelFamily":"ii","background":{"wallpaperPath":"/main","multiMonitor":{"enable":true},"wallpapersByMonitor":[{"monitor":"DP-1","path":"/screen","backdropPath":"/behind"}]},"appearance":{"wallpaperTheming":{"useBackdropForColors":true}}});
        assert_eq!(effective_wallpaper(&cfg, "DP-1"), "/behind");
        assert_eq!(effective_wallpaper(&cfg, "DP-2"), "/main");
        let cfg = json!({"panelFamily":"waffle","background":{"wallpaperPath":"/main"},"waffles":{"background":{"useMainWallpaper":false,"wallpaperPath":"/waffle","backdrop":{"useMainWallpaper":false,"wallpaperPath":"/behind"}}},"appearance":{"wallpaperTheming":{"useBackdropForColors":true}}});
        assert_eq!(effective_wallpaper(&cfg, ""), "/behind");
    }
}
