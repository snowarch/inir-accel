//! Application theme dispatcher. The same manifest contract serves built-in
//! modules and Hub plugins; their individual writers remain independent.
mod firefox;
mod editor_targets;
mod targets;
mod terminal_target;
mod media_targets;
mod cava_target;
mod compositor_targets;
mod gtk_target;
mod chrome_target;
mod spicetify_target;
mod system_fonts;
pub(crate) mod files;
use crate::region::script::sha1_hex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn xdg(key: &str, home: &Path, fallback: &str) -> PathBuf {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(fallback))
}
struct Paths {
    colors: PathBuf,
    plugins: PathBuf,
    home: PathBuf,
    config: PathBuf,
    data: PathBuf,
    generated: PathBuf,
    config_file: PathBuf,
}
impl Paths {
    fn new(colors: PathBuf) -> io::Result<Self> {
        if !colors.is_absolute()
            || !(colors.join("targets").is_dir() || colors.join("applycolor.sh").is_file())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid colors payload",
            ));
        }
        let plugins = colors
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| io::Error::other("missing shell root"))?
            .join("modules");
        let home =
            PathBuf::from(env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?);
        Ok(Self {
            colors,
            plugins,
            config: xdg("XDG_CONFIG_HOME", &home, ".config"),
            data: xdg("XDG_DATA_HOME", &home, ".local/share"),
            generated: xdg("XDG_STATE_HOME", &home, ".local/state")
                .join("quickshell/user/generated"),
            config_file: crate::apps::shell_config_dir().join("config.json"),
            home,
        })
    }

    fn native_payload(&self) -> bool {
        self.colors.parent().and_then(Path::file_name).is_some_and(|n| n == "defaults")
    }

    fn shell_root(&self) -> &Path {
        self.colors.parent().and_then(Path::parent).expect("validated shell root")
    }
}
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}
fn command_path(name: &str) -> Option<PathBuf> {
    env::var_os("PATH")
        .into_iter()
        .flat_map(|p| env::split_paths(&p).collect::<Vec<_>>())
        .map(|p| p.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}
fn config(path: &Path) -> io::Result<Value> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(Into::into),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(e) => Err(e),
    }
}
fn enabled(cfg: &Value, key: &str) -> bool {
    let mut value = cfg;
    for part in key.split('.') {
        value = value.get(part).unwrap_or(&Value::Null);
    }
    *value != Value::Bool(false)
}
fn firefox_roots(p: &Paths) -> Vec<PathBuf> {
    [
        (true, "mozilla/firefox"),
        (false, ".mozilla/firefox"),
        (false, ".var/app/org.mozilla.firefox/config/mozilla/firefox"),
        (false, ".var/app/org.mozilla.firefox/.mozilla/firefox"),
        (false, ".librewolf"),
        (true, "librewolf/librewolf"),
        (false, ".var/app/io.gitlab.librewolf-community/.librewolf"),
        (false, ".floorp"),
        (false, ".var/app/one.ablaze.floorp/.floorp"),
        (false, ".waterfox"),
        (false, ".var/app/net.waterfox.waterfox/.waterfox"),
        (false, ".zen"),
        (true, "zen"),
        (false, ".var/app/app.zen_browser.zen/.zen"),
    ]
    .into_iter()
    .map(|(xdg, name)| {
        if xdg {
            p.config.join(name)
        } else {
            p.home.join(name)
        }
    })
    .collect()
}
fn firefox_profiles(p: &Paths) -> BTreeSet<PathBuf> {
    firefox_roots(p)
        .into_iter()
        .flat_map(|root| {
            fs::read_to_string(root.join("profiles.ini"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.strip_prefix("Path="))
                .map(|name| root.join(name))
                .filter(|path| path.is_dir())
                .collect::<Vec<_>>()
        })
        .collect()
}
fn installed_browsers(p: &Paths) -> Vec<String> {
    let mut found = Vec::new();
    for alternatives in [
        &["google-chrome-stable", "google-chrome"][..],
        &["google-chrome-beta"],
        &["google-chrome-unstable"],
        &["chromium", "chromium-browser"],
        &["brave", "brave-browser"],
        &["helium", "helium-browser"],
        &["thorium-browser", "thorium"],
    ] {
        if alternatives.iter().any(|s| command_path(s).is_some()) {
            found.push(alternatives[0].to_string());
        }
    }
    for id in [
        "com.google.Chrome",
        "com.brave.Browser",
        "org.chromium.Chromium",
        "io.github.ungoogled_software.ungoogled_chromium",
    ] {
        if p.data.join("flatpak/app").join(id).is_dir()
            || Path::new("/var/lib/flatpak/app").join(id).is_dir()
        {
            found.push(id.to_owned());
        }
    }
    found
}
fn content(out: &mut Vec<String>, path: &Path) -> io::Result<()> {
    match fs::read(path) {
        Ok(data) => out.push(format!("{:?}:{}", path, sha1_hex(&data))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}
// Do not follow arbitrary directory cycles in installed plugin links.
fn tree(out: &mut Vec<String>, dir: &Path, follow: bool, parents: &mut BTreeSet<(u64, u64)>) {
    let Ok(meta) = fs::metadata(dir) else { return };
    if !parents.insert((meta.dev(), meta.ino())) {
        return;
    }
    for path in entries(dir) {
        let meta = if follow {
            fs::metadata(&path)
        } else {
            fs::symlink_metadata(&path)
        };
        let Ok(meta) = meta else { continue };
        if meta.is_dir() {
            tree(out, &path, follow, parents);
        } else if meta.is_file() {
            out.push(format!(
                "{:?}:{}:{}:{}:{}",
                path,
                meta.len(),
                meta.ino(),
                meta.mtime(),
                meta.mtime_nsec()
            ));
        }
    }
    parents.remove(&(meta.dev(), meta.ino()));
}
fn fingerprint(p: &Paths) -> io::Result<String> {
    let mut rows = Vec::new();
    for name in [
        "colors.json",
        "palette.json",
        "app-palette.json",
        "terminal.json",
        "theme-meta.json",
        "material_colors.scss",
        "color.txt",
        "iris-surface.json",
    ] {
        content(&mut rows, &p.generated.join(name))?;
    }
    content(&mut rows, &p.config_file)?;
    tree(&mut rows, &p.colors, false, &mut BTreeSet::new());
    if p.native_payload() {
        content(&mut rows, &p.shell_root().join("scripts/lib/color-module-runtime.sh"))?;
    }
    for plugin in entries(&p.plugins) {
        let colors = plugin.join("colors");
        if colors.is_dir() {
            tree(&mut rows, &colors, true, &mut BTreeSet::new());
        }
    }
    for path in [
        PathBuf::from("/opt/spotify/Apps/xpui/index.html"),
        PathBuf::from("/usr/share/spotify/Apps/xpui/index.html"),
        p.home.join(".local/share/spotify-launcher/install/usr/share/spotify/Apps/xpui/index.html"),
        p.home.join(".local/share/flatpak/app/com.spotify.Client/current/active/files/extra/share/spotify/Apps/xpui/index.html"),
        PathBuf::from("/var/lib/flatpak/app/com.spotify.Client/current/active/files/extra/share/spotify/Apps/xpui/index.html"),
        p.home.join(".local/share/Steam/steamui/skins"),p.home.join(".steam/steam/steamui/skins")
    ]{
        if let Ok(m)=fs::metadata(&path){rows.push(format!("{:?}:{}:{}",path,m.len(),m.mtime()));}
    }
    // Profile identities, not the size of profiles.ini (same-length edits
    // used to miss new profiles).
    for path in firefox_profiles(p) {
        rows.push(format!("firefox:{path:?}"));
    }
    for browser in installed_browsers(p) {
        rows.push(format!("chromium:{browser}"));
    }
    if env::var_os("RIN_SOCKET").is_some_and(|v| !v.is_empty()) {
        rows.push("rin".into());
    }
    targets::fingerprint(p, &mut rows)?;
    rows.sort();
    Ok(format!(
        "native-v1:{}",
        sha1_hex(rows.join("\n").as_bytes())
    ))
}
fn lock(path: &Path) -> io::Result<File> {
    lock_for(path, Duration::from_secs(120))
}
pub(crate) fn lock_for(path: &Path, timeout: Duration) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !f.metadata()?.is_file() { return Err(io::Error::other("nonregular theme lock")); }
    let deadline = Instant::now() + timeout;
    loop {
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(f);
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
                "theme application lock",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_checked(path, data, || Ok(()))
}
fn atomic_write_checked(
    path: &Path,
    data: &[u8],
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    atomic_write_checked_links(path,data,verify,false)
}
fn atomic_write_checked_links(path: &Path, data: &[u8], verify: impl FnOnce() -> io::Result<()>, replace_link: bool) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = parent.join(format!(".theme-{}-{time}", std::process::id()));
    let mode = match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => m.permissions().mode() & 0o777,
        Ok(m) if replace_link && m.file_type().is_symlink() => fs::metadata(path).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o644),
        Ok(_) => return Err(io::Error::other("refusing nonregular theme output")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0o644,
        Err(e) => return Err(e),
    };
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    let result = f
        .set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|_| f.write_all(data))
        .and_then(|_| verify())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
fn log(p: &Paths, message: &str) {
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.generated.join("theming_modules.log"))
    {
        let _ = writeln!(f, "[applycolor-native] {message}");
    }
}
fn rotate(path: &Path) -> io::Result<()> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if f.metadata()?.len() > 1048576 {
        f.seek(SeekFrom::End(-262144))?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        atomic_write(path, &bytes)?;
    }
    Ok(())
}
fn gtk_current(p: &Paths) -> bool {
    let css = [
        p.config.join("gtk-3.0/gtk.css"),
        p.config.join("gtk-4.0/gtk.css"),
    ];
    if css
        .iter()
        .any(|path| !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()))
    {
        return false;
    }
    // Retain the existing public SHA-256 stamp format, including path names.
    if !gtk_target::current(p) {
        let Ok(digest) = Command::new("sha256sum").args(&css).output() else { return false; };
        if !digest.status.success() || fs::read(p.generated.join("gtk.outputs")).ok().as_deref() != Some(&digest.stdout) { return false; }
    }
    for version in ["gtk-3.0", "gtk-4.0"] {
        let Ok(settings) = fs::read_to_string(p.config.join(version).join("settings.ini")) else {
            return false;
        };
        if !settings.lines().any(|s| s.trim_end() == "[Settings]") {
            return false;
        }
        if settings.lines().any(|line| {
            line.split_once('=').is_some_and(|(key, value)| {
                key.trim() == "gtk-modules"
                    && value
                        .split(':')
                        .any(|s| s.trim() == "colorreload-gtk-module")
            })
        }) {
            return false;
        }
    }
    true
}
fn manifests(p: &Paths) -> Vec<PathBuf> {
    let mut dirs = vec![p.colors.join("targets")];
    dirs.extend(
        entries(&p.plugins)
            .into_iter()
            .filter(|p| {
                !p.file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
            })
            .map(|d| d.join("colors/targets")),
    );
    dirs.into_iter()
        .flat_map(|dir| entries(&dir))
        .filter(|path| {
            !path
                .file_name()
                .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
                && path.extension().is_some_and(|e| e == "json")
                && path.is_file()
        })
        .collect()
}
struct Module {
    path: PathBuf,
    native: Option<targets::Target>,
}
fn resolve_manifest(p: &Paths, path: &Path, manifest: &Value) -> io::Result<Module> {
    if let Some(target) = targets::declared(p, path, manifest) {
        return Ok(Module { path: path.to_owned(), native: Some(target) });
    }
    let name = manifest["module"]
        .as_str()
        .filter(|name| {
            !name.is_empty() && *name != "." && *name != ".." && !name.contains('/')
        })
        .ok_or_else(|| io::Error::other("invalid module name"))?;
    let module = path.parent().and_then(Path::parent)
        .ok_or_else(|| io::Error::other("invalid manifest path"))?
        .join("modules").join(name);
    if !module.is_file() {
        return Err(io::Error::other(format!("missing module {module:?}")));
    }
    Ok(Module { path: module, native: None })
}

fn modules(p: &Paths, cfg: &Value) -> io::Result<(Vec<Module>, bool)> {
    let manifests = manifests(p);
    if manifests.is_empty() {
        let modules: Vec<_> = entries(&p.colors.join("modules"))
            .into_iter()
            .filter(|p| {
                p.extension().is_some_and(|e| e == "sh")
                    && fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
            })
            .map(|path| Module { path, native: None })
            .collect();
        if modules.is_empty() {
            return Err(io::Error::other("no theming modules"));
        }
        return Ok((modules, false));
    }
    let mut selected = Vec::new();
    let mut seen = BTreeSet::new();
    let mut invalid = false;
    for path in manifests {
        let resolve = || -> io::Result<Option<Module>> {
            let manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
            if manifest["configKey"]
                .as_str()
                .is_some_and(|k| !k.is_empty() && !enabled(cfg, k))
            {
                return Ok(None);
            }
            resolve_manifest(p, &path, &manifest).map(Some)
        };
        match resolve() {
            Ok(Some(module)) => match fs::canonicalize(&module.path) {
                Ok(identity) if seen.insert(identity.clone()) => selected.push(module),
                Ok(_) => {}
                Err(e) => {
                    invalid = true;
                    log(p, &format!("module {:?}: {e}", module.path));
                }
            },
            Ok(None) => {}
            Err(e) => {
                invalid = true;
                log(p, &format!("invalid target {path:?}: {e}"));
            }
        }
    }
    Ok((selected, invalid))
}

fn run_module(p: &Paths, module: &Module, cfg: &Value) -> bool {
    if let Some(target) = module.native {
        return match target.run(p, cfg) {
            Ok(()) => true,
            Err(e) => {
                log(p, &format!("{}: {e}", target.id()));
                false
            }
        };
    }
    let mut cmd = if command_path("ionice").is_some() {
        let mut cmd = Command::new("ionice");
        cmd.args(["-c", "3", "nice", "-n", "10", "bash"]);
        cmd
    } else {
        let mut cmd = Command::new("nice");
        cmd.args(["-n", "10", "bash"]);
        cmd
    };
    cmd.arg(&module.path)
        .env("INIR_COLOR_RUNTIME", if p.native_payload() {
            p.shell_root().join("scripts/lib/color-module-runtime.sh")
        } else {
            p.colors.join("lib/module-runtime.sh")
        })
        .status()
        .is_ok_and(|s| s.success())
}
fn run(p: &Paths, force: bool, overlay: Option<&Value>) -> io::Result<()> {
    fs::create_dir_all(&p.generated)?;
    let _guard = lock(&p.generated.join("applycolor.lock"))?;
    if let Some(overlay) = overlay {
        // The overlay consists of flat palette roles. Serialize its publication
        // with the palette generator, not with an intermediate jq temp file.
        let _palette = lock_for(&p.generated.join("palette-generation.lock"), Duration::from_secs(30))?;
        let path = p.generated.join("app-palette.json");
        if let Some(old) = files::read(&path)? {
            let mut palette = files::json_object(&old)?;
            if let (Some(base), Some(roles)) = (palette.as_object_mut(), overlay.as_object()) {
                base.extend(roles.clone());
                let mut bytes = serde_json::to_vec_pretty(&palette)?;
                bytes.push(b'\n');
                files::write(&path, &Some(old), &bytes)?;
            }
        }
    }
    let stamp = p.generated.join("applycolor.inputs");
    let before = fingerprint(p)?;
    let cfg = config(&p.config_file)?;
    if !force && fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == before) {
        if enabled(&cfg, "appearance.wallpaperTheming.enableAppsAndShell") && !gtk_current(p) {
            log(p, "repairing GTK outputs; other targets left alone");
            let manifest = p.colors.join("targets/gtk-kde.json");
            let native = config(&manifest).is_ok_and(|m| targets::declared(p,&manifest,&m).is_some());
            if native {
                gtk_target::run(p,&cfg,&["--repair-gtk".into()])?;
            } else if !Command::new("bash")
                .arg(p.colors.join("apply-gtk-theme.sh"))
                .arg("--repair-gtk")
                .status()?
                .success()
            {
                return Err(io::Error::other("GTK repair failed"));
            }
        } else {
            log(p, "inputs unchanged; apps left alone");
        }
        return Ok(());
    }
    let (modules, invalid) = modules(p, &cfg)?;
    if modules.is_empty() {
        return if invalid {
            Err(io::Error::other("invalid theming targets"))
        } else {
            Ok(())
        };
    }
    for name in [
        "theming_modules",
        "terminal_colors",
        "code_editor_themes",
        "spicetify_theme",
    ] {
        rotate(&p.generated.join(format!("{name}.log")))?;
    }
    // Once writers start, the previous generation no longer describes their
    // output, even if a failed or superseded request returns to old inputs.
    match fs::remove_file(&stamp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let workers = env::var("INIR_THEME_MAX_JOBS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|v| v.get() / 2)
                .unwrap_or(2)
        })
        .clamp(1, 4);
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(modules.len()) {
            scope.spawn(|| {
                while let Some(module) = modules.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if !run_module(p, module, &cfg) {
                        failed.store(true, Ordering::Relaxed);
                        log(p, &format!("module failed: {:?}", module.path));
                    }
                }
            });
        }
    });
    if invalid || failed.load(Ordering::Relaxed) {
        return Err(io::Error::other("one or more theming modules failed"));
    }
    // Record only a generation that has completed. If a new input arrived
    // during execution, the queued dispatcher sees it and reapplies.
    if fingerprint(p)? != before {
        return Err(io::Error::other("theme inputs changed during application; retry"));
    }
    atomic_write(&stamp, format!("{before}\n").as_bytes())
}
pub fn run_cli(args: &[String]) -> i32 {
    if args.len() == 1 && args[0] == "--capability" {
        println!("applycolor-native-v1");
        return 0;
    }
    let Some((root, args)) = args.split_first() else {
        return 2;
    };
    let result = Paths::new(PathBuf::from(root)).and_then(|p| {
        if args == ["--fingerprint"] {
            println!("{}", fingerprint(&p)?);
            return Ok(());
        }
        let mut force = env::var("INIR_THEME_FORCE").is_ok_and(|s| s == "1");
        let mut overlay = None;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--force" => force = true,
                "--overlay" => {
                    let value = args.next().ok_or_else(|| io::Error::other("missing overlay JSON"))?;
                    let value: Value = serde_json::from_str(value)?;
                    if !value.as_object().is_some_and(|roles| roles.values().all(Value::is_string)) {
                        return Err(io::Error::other("overlay must contain string palette roles"));
                    }
                    overlay = Some(value);
                }
                _ => return Err(io::Error::other(format!("unknown applycolor argument {arg}"))),
            }
        }
        run(&p, force, overlay.as_ref())
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("applycolor: {e}");
            1
        }
    }
}

pub fn firefox_cli(args: &[String]) -> i32 {
    if args.len() == 1 && args[0] == "--capability" {
        println!("firefox-theme-native-v1");
        return 0;
    }
    let [root] = args else {
        return 2;
    };
    match Paths::new(PathBuf::from(root)).and_then(|p| {
        fs::create_dir_all(&p.generated)?;
        firefox::run(&p)
    }) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("firefox-theme: {e}");
            1
        }
    }
}

pub fn editor_target_cli(args: &[String]) -> i32 {
    if args == ["--capability"] {
        println!("editor-target-native-v1");
        return 0;
    }
    let [root, name, extra @ ..] = args else { return 2 };
    let Some(target) = targets::Target::parse(name) else { return 2 };
    if !extra.is_empty() && !["umbriel","gtk-kde","spicetify","cava"].contains(&name.as_str()) { return 2; }
    match Paths::new(PathBuf::from(root)).and_then(|p| {
        fs::create_dir_all(&p.generated)?;
        let cfg = config(&p.config_file)?;
        match name.as_str() {
            "umbriel" if extra.len() <= 1 => compositor_targets::umbriel(&p,&cfg,extra.first().map(String::as_str)),
            "gtk-kde" => gtk_target::run(&p,&cfg,extra),
            "spicetify" => spicetify_target::run(&p,&cfg,extra),
            "cava" if extra.len() == 1 => {
                let _guard = lock(&p.generated.join("applycolor.lock"))?;
                if !extra[0].is_empty() {
                    files::put(&p.generated.join("cava-active-cover.path"), format!("{}\n", extra[0]).as_bytes())?;
                }
                target.run(&p, &cfg)
            }
            _ if extra.is_empty() => target.run(&p,&cfg),
            _ => Err(io::Error::other("invalid app target arguments")),
        }
    }) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}: {e}", target.id());
            1
        }
    }
}

pub fn app_target_cli(args: &[String]) -> i32 {
    if args.first().is_some_and(|s| s == "--capability") {
        if args.len() == 1 || (args.len() == 2 && targets::Target::parse(&args[1]).is_some()) {
            println!("app-target-native-v1");
            return 0;
        }
        return 2;
    }
    editor_target_cli(args)
}

/// Explicit target application (including installed Hub targets). Unlike the
/// automatic dispatcher, the requested writer owns its enable/disable policy.
pub fn apply_targets_cli(args: &[String]) -> i32 {
    if args == ["--capability"] {
        println!("apply-targets-native-v1");
        return 0;
    }
    let [root, ids @ ..] = args else { return 2 };
    if ids.is_empty() || (ids.iter().any(|id| id == "all") && ids.len() != 1) {
        return 2;
    }
    let result = Paths::new(PathBuf::from(root)).and_then(|p| {
        fs::create_dir_all(&p.generated)?;
        let _guard = lock(&p.generated.join("applycolor.lock"))?;
        let cfg = config(&p.config_file)?;
        let paths = manifests(&p);
        let mut by_id = std::collections::BTreeMap::new();
        for path in &paths {
            if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                by_id.entry(id).or_insert(path);
            }
        }
        let mut seen = BTreeSet::new();
        let ids: Vec<&str> = if ids == ["all"] {
            by_id.keys().copied().collect()
        } else {
            ids.iter().map(String::as_str).collect()
        };
        let mut failed = false;
        for id in ids {
            if !seen.insert(id) { continue; }
            let result = by_id.get(id).ok_or_else(|| io::Error::other(format!("unknown theming target: {id}")))
                .and_then(|path| {
                    let manifest = config(path)?;
                    resolve_manifest(&p, path, &manifest)
                });
            match result {
                Ok(module) if run_module(&p, &module, &cfg) => {},
                Ok(_) => {
                    eprintln!("theme target {id} failed");
                    failed = true;
                }
                Err(e) => {
                    eprintln!("{e}");
                    failed = true;
                }
            }
        }
        if failed { Err(io::Error::other("one or more theming targets failed")) } else { Ok(()) }
    });
    match result {
        Ok(()) => 0,
        Err(e) => { eprintln!("apply-targets: {e}"); 1 }
    }
}

pub fn system_fonts_cli(args: &[String]) -> i32 {
    system_fonts::run_cli(args)
}
