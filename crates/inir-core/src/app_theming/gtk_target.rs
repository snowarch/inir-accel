use super::editor_targets::toggle;
use super::{Paths, command_path, config, entries, files, lock_for};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, fs, io};

type Roles = BTreeMap<String, String>;

fn rgb(hex: &str) -> [i32; 3] {
    [1, 3, 5].map(|i| i32::from_str_radix(&hex[i..i + 2], 16).unwrap())
}
fn adjust(hex: &str, delta: i32) -> String {
    let [r, g, b] = rgb(hex).map(|c| (c + delta).clamp(0, 255));
    format!("#{r:02x}{g:02x}{b:02x}")
}
fn blend(base: &str, top: &str, percent: i32) -> String {
    let a = rgb(base);
    let b = rgb(top);
    let [r, g, b] = [0, 1, 2].map(|i| (a[i] * (100 - percent) + b[i] * percent + 50) / 100);
    format!("#{r:02X}{g:02X}{b:02X}")
}
fn fallback(r: &mut Roles, key: &str, value: String) {
    if r.get(key).is_none_or(String::is_empty) {
        r.insert(key.into(), value);
    }
}
fn alias(r: &mut Roles, key: &str, source: &str) {
    r.insert(key.into(), r[source].clone());
}

fn roles(palette: &Value, args: &[String]) -> io::Result<Roles> {
    let mut r = Roles::new();
    for (name, keys) in ROLES {
        let value = keys
            .iter()
            .find_map(|k| palette.get(*k).filter(|v| !v.is_null()))
            .and_then(Value::as_str)
            .unwrap_or("");
        let valid = value.len() == 7 && value.starts_with('#') && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit);
        r.insert((*name).into(), if valid { value } else { "" }.into());
    }
    for (name, value) in [
        ("BG", "#1e1e2e"),
        ("FG", "#cdd6f4"),
        ("PRIMARY", "#cba6f7"),
        ("ON_PRIMARY", "#1e1e2e"),
    ] {
        fallback(&mut r, name, value.into());
    }
    for (name, source) in [("SURFACE", "BG"), ("ON_SURFACE", "FG")] {
        let value = r[source].clone();
        fallback(&mut r, name, value);
    }
    if !args.is_empty() {
        if args.len() > 8 {
            return Err(io::Error::other("too many GTK colour arguments"));
        }
        for (key, value) in [
            "BG",
            "FG",
            "PRIMARY",
            "ON_PRIMARY",
            "SURFACE",
            "SURFACE_DIM",
            "PRIMARY_CONTAINER",
            "ON_PRIMARY_CONTAINER",
        ]
        .iter()
        .zip(args)
        {
            if value.is_empty() {
                continue;
            }
            let value = super::media_targets::color(&serde_json::json!({"value":value}), &["value"], "#000000")?;
            r.insert((*key).into(), value);
        }
        for (key, source) in [
            ("ON_SURFACE", "FG"),
            ("SURFACE_CONTAINER", "SURFACE"),
            ("SURFACE_CONTAINER_HIGH", "SURFACE"),
            ("SURFACE_CONTAINER_LOW", "SURFACE_DIM"),
            ("OUTLINE_VARIANT", "SURFACE_DIM"),
            ("SURFACE_CONTAINER_HIGHEST", "SURFACE"),
        ] {
            alias(&mut r, key, source);
        }
    }
    for (key, source, delta) in [
        ("SURFACE_DIM", "BG", -10),
        ("SURFACE_CONTAINER", "BG", 13),
        ("SURFACE_CONTAINER_LOW", "BG", 9),
        ("SURFACE_CONTAINER_HIGH", "BG", 23),
        ("SURFACE_CONTAINER_HIGHEST", "BG", 34),
        ("OUTLINE_VARIANT", "BG", 52),
        ("PRIMARY_CONTAINER", "PRIMARY", -26),
        ("APP_SUBTEXT", "FG", -45),
        ("APP_SURFACE_HOVER", "SURFACE_CONTAINER_LOW", 14),
        ("APP_SURFACE_POPUP_HOVER", "SURFACE_CONTAINER_HIGH", 18),
        ("APP_SURFACE_POPUP_ACTIVE", "SURFACE_CONTAINER_HIGH", 34),
    ] {
        let value = adjust(&r[source], delta);
        fallback(&mut r, key, value);
    }
    for (key, source) in [
        ("ON_PRIMARY_CONTAINER", "FG"),
        ("APP_HEADERBAR_BG", "BG"),
        ("APP_SIDEBAR_BG", "BG"),
        ("APP_CARD_BG", "SURFACE_CONTAINER_LOW"),
        ("APP_POPOVER_BG", "SURFACE_CONTAINER"),
        ("APP_DIALOG_BG", "SURFACE_CONTAINER_HIGH"),
    ] {
        let value = r[source].clone();
        fallback(&mut r, key, value);
    }
    for (key, value) in [("ERROR_COLOR", "#ff6b6b"), ("TERTIARY", "#ffa94d"), ("SECONDARY", "#69db7c")] {
        fallback(&mut r, key, value.into());
    }
    let value = adjust(&r["PRIMARY_CONTAINER"], 8);
    fallback(&mut r, "SECONDARY_CONTAINER", value);
    for (key, app, source) in [
        ("FG_NEGATIVE", "APP_ERROR", "ERROR_COLOR"),
        ("FG_NEUTRAL", "APP_WARNING", "TERTIARY"),
        ("FG_POSITIVE", "APP_SUCCESS", "SECONDARY"),
    ] {
        let source = if r[app].is_empty() { source } else { app };
        alias(&mut r, key, source);
    }
    let dark = rgb(&r["BG"]).iter().sum::<i32>() / 3 < 40;
    r.insert("BG_ALT".into(), adjust(&r["BG"], if dark { 12 } else { 20 }));
    r.insert("BG_DARK".into(), adjust(&r["BG"], if dark { -10 } else { -20 }));
    alias(&mut r, "FG_INACTIVE", "APP_SUBTEXT");
    for (key, base, percent) in [
        ("ROW_HOVER_BG", "SURFACE_CONTAINER", 12),
        ("ROW_ACTIVE_BG", "SURFACE_CONTAINER_HIGH", 18),
        ("ROW_ACTIVE_HOVER_BG", "SURFACE_CONTAINER_HIGH", 26),
    ] {
        r.insert(key.into(), blend(&r[base], &r["PRIMARY"], percent));
    }
    alias(&mut r, "ROW_SELECTED_FG", "FG");
    for (key, source) in [
        ("ROW_ACTIVE_BG", "APP_SELECTION"),
        ("ROW_ACTIVE_HOVER_BG", "APP_SELECTION_HOVER"),
        ("ROW_SELECTED_FG", "APP_ON_SELECTION"),
    ] {
        if !r[source].is_empty() {
            alias(&mut r, key, source);
        }
    }
    for (key, source) in [
        ("KDE_BUTTON_BG", "APP_CARD_BG"),
        ("KDE_BUTTON_ALT", "APP_SURFACE_HOVER"),
        ("KDE_WINDOW_BG", "BG"),
        ("KDE_WINDOW_ALT", "SURFACE_CONTAINER_LOW"),
        ("KDE_VIEW_BG", "BG"),
        ("KDE_VIEW_ALT", "SURFACE_CONTAINER_LOW"),
        ("KDE_HEADER_BG", "BG"),
        ("KDE_HEADER_ALT", "SURFACE_CONTAINER_LOW"),
        ("KDE_MENU_BG", "APP_POPOVER_BG"),
        ("KDE_MENU_ALT", "APP_SURFACE_POPUP_HOVER"),
        ("KDE_TOOLTIP_BG", "APP_POPOVER_BG"),
        ("KDE_TOOLTIP_ALT", "APP_SURFACE_POPUP_HOVER"),
        ("KDE_COMPLEMENTARY_BG", "APP_DIALOG_BG"),
        ("KDE_COMPLEMENTARY_ALT", "APP_SURFACE_POPUP_ACTIVE"),
        ("KDE_SELECTION_FG", "ROW_SELECTED_FG"),
        ("KDE_DECORATION_HOVER", "ROW_ACTIVE_BG"),
        ("KDE_DECORATION_FOCUS", "ROW_ACTIVE_HOVER_BG"),
        ("KDE_ACTIVE_FG", "PRIMARY"),
    ] {
        alias(&mut r, key, source);
    }
    for (key, app, base, percent) in [
        ("KDE_SELECTION_BG", "APP_SELECTION", "ROW_ACTIVE_BG", 15),
        ("KDE_SELECTION_ALT", "APP_SELECTION_HOVER", "ROW_ACTIVE_HOVER_BG", 12),
    ] {
        let value = if r[app].is_empty() {
            blend(&r[base], &r["PRIMARY"], percent)
        } else {
            r[app].clone()
        };
        r.insert(key.into(), value);
    }
    r.insert(
        "KDE_SELECTION_FG_INACTIVE".into(),
        blend(&r["KDE_SELECTION_FG"], &r["KDE_SELECTION_BG"], 18),
    );
    for (key, source) in RGB_ROLES {
        let [red, green, blue] = rgb(&r[*source]);
        r.insert((*key).into(), format!("{red},{green},{blue}"));
    }
    Ok(r)
}

fn template(p: &Paths, name: &str, r: &Roles) -> io::Result<String> {
    files::render_template(&fs::read_to_string(p.colors.join("templates").join(name))?, r)
}

fn setting(key: &str) -> String {
    let mut cmd = if command_path("dconf").is_some() {
        let mut c = Command::new("dconf");
        c.args(["read", &format!("/org/gnome/desktop/interface/{key}")]);
        c
    } else {
        let mut c = Command::new("gsettings");
        c.args(["get", "org.gnome.desktop.interface", key]);
        c
    };
    cmd.output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().replace('\'', ""))
        .unwrap_or_default()
}

fn ini_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|s| s.split_once('='))
        .find(|(k, v)| k.trim() == key && !v.trim().is_empty())
        .map(|(_, v)| v.trim())
}

fn merge_ini(text: &str, generated: &str) -> String {
    if text.is_empty() {
        return generated.into();
    }
    let mut section = "";
    let mut out = text.to_string();
    for line in generated.lines() {
        if line.starts_with('[') && line.ends_with(']') {
            section = &line[1..line.len() - 1];
        } else if let Some((key, value)) = line.split_once('=') {
            if section == "General" && ["fixed", "font", "menuFont", "toolBarFont"].contains(&key) && ini_value(text, key).is_some() {
                continue;
            }
            out = crate::inifile::set(&out, section, key, value);
        }
    }
    out
}

fn qt_roles(r: &Roles, disabled: bool) -> String {
    let (fg, bright, high, high_fg, link) = if disabled {
        (
            "FG_INACTIVE",
            "KDE_SELECTION_FG_INACTIVE",
            "KDE_VIEW_ALT",
            "FG_INACTIVE",
            "FG_INACTIVE",
        )
    } else {
        ("FG", "KDE_SELECTION_FG", "KDE_SELECTION_BG", "KDE_SELECTION_FG", "PRIMARY")
    };
    let shade = |percent: i32| {
        let [red, green, blue] = rgb(&r["KDE_BUTTON_BG"]).map(|c| (c * percent / 100).min(255));
        format!("#ff{red:02x}{green:02x}{blue:02x}")
    };
    let hex = |key: &str| format!("#ff{}", r[key][1..].to_ascii_lowercase());
    [
        hex(fg),
        hex("KDE_BUTTON_BG"),
        shade(150),
        shade(125),
        shade(67),
        shade(80),
        hex(fg),
        hex(bright),
        hex(fg),
        hex("KDE_VIEW_BG"),
        hex("KDE_WINDOW_BG"),
        "#ff000000".into(),
        hex(high),
        hex(high_fg),
        hex(link),
        hex(link),
        hex("KDE_VIEW_ALT"),
        hex("KDE_WINDOW_BG"),
        hex("KDE_TOOLTIP_BG"),
        hex(fg),
        hex("FG_INACTIVE"),
        hex(link),
    ]
    .join(", ")
}

fn sync_settings(p: &Paths, version: &str, settings: &BTreeMap<&str, String>, icon: &str, mode: &str) -> io::Result<bool> {
    let path = p.config.join(version).join("settings.ini");
    let old = files::read(&path)?;
    let original = std::str::from_utf8(old.as_deref().unwrap_or_default()).map_err(io::Error::other)?;
    let mut text = original.to_string();
    if !text.lines().any(|s| s.trim_end() == "[Settings]") {
        if !text.is_empty() {
            let backup = path.with_file_name(format!(
                "settings.ini.corrupt-{}-{}.bak",
                crate::pyrt::now_strftime("%Y%m%d-%H%M%S"),
                &crate::region::script::sha1_hex(text.as_bytes())[..12]
            ));
            files::put(&backup, text.as_bytes())?;
        }
        text = fs::read_to_string(p.colors.join("../../defaults").join(version).join("settings.ini"))
            .unwrap_or_else(|_| "[Settings]\n".into());
    }
    text = text
        .split_inclusive('\n')
        .filter_map(|line| {
            if let Some((key, value)) = line.trim_end_matches('\n').split_once('=') {
                if key.trim() == "gtk-modules" {
                    let kept: Vec<_> = value.split(':').filter(|s| s.trim() != "colorreload-gtk-module").collect();
                    if kept.len() != value.split(':').count() {
                        return if kept.is_empty() {
                            None
                        } else {
                            Some(format!("{key}={}\n", kept.join(":")))
                        };
                    }
                }
                if version == "gtk-4.0" && key.trim() == "gtk-application-prefer-dark-theme" {
                    return None;
                }
            }
            Some(line.to_string())
        })
        .collect();
    for (key, value) in [
        ("gtk-icon-theme-name", icon),
        ("gtk-cursor-theme-name", settings["cursor-theme"].as_str()),
        ("gtk-font-name", settings["font-name"].as_str()),
        ("gtk-theme-name", settings["gtk-theme"].as_str()),
    ] {
        if !value.is_empty() {
            text = crate::inifile::set(&text, "Settings", key, value);
        }
    }
    if version == "gtk-3.0" {
        let dark = settings["color-scheme"] == "prefer-dark" || (settings["color-scheme"].is_empty() && mode == "dark");
        text = crate::inifile::set(&text, "Settings", "gtk-application-prefer-dark-theme", if dark { "1" } else { "0" });
    }
    files::write(&path, &old, text.as_bytes())
}

fn native_stamp(p: &Paths) -> io::Result<String> {
    let mut out = String::from("gtk-native-v1\n");
    for path in [
        p.config.join("gtk-3.0/gtk.css"),
        p.config.join("gtk-4.0/gtk.css"),
        p.generated.join("gtk.outputs"),
    ] {
        let bytes = files::read(&path)?.ok_or_else(|| io::Error::other("missing GTK output"))?;
        out.push_str(&crate::region::script::sha1_hex(&bytes));
        out.push('\n');
    }
    Ok(out)
}
pub(super) fn current(p: &Paths) -> bool {
    native_stamp(p).is_ok_and(|s| files::read(&p.generated.join("gtk-native.outputs")).ok().flatten().as_deref() == Some(s.as_bytes()))
}
fn record(p: &Paths) -> io::Result<()> {
    if !current(p) {
        let output = Command::new("sha256sum")
            .args([p.config.join("gtk-3.0/gtk.css"), p.config.join("gtk-4.0/gtk.css")])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other("cannot record GTK outputs"));
        }
        files::put(&p.generated.join("gtk.outputs"), &output.stdout)?;
        files::put(&p.generated.join("gtk-native.outputs"), native_stamp(p)?.as_bytes())?;
    }
    Ok(())
}

pub(super) fn run(p: &Paths, cfg: &Value, args: &[String]) -> io::Result<()> {
    let repair = args.first().is_some_and(|s| s == "--repair-gtk");
    let args = if repair { &args[1..] } else { args };
    let gtk = toggle(cfg, "enableAppsAndShell", true)?;
    let qt = !repair && toggle(cfg, "enableQtApps", true)?;
    if !gtk && !qt {
        return Ok(());
    }
    let Some(palette) = super::media_targets::palette(p)? else {
        return if repair {
            Err(io::Error::other("missing GTK palette"))
        } else {
            Ok(())
        };
    };
    let _guard = lock_for(&p.generated.join("app-theme.lock"), Duration::from_secs(15))?;
    let settings: BTreeMap<_, _> = [
        "icon-theme",
        "cursor-theme",
        "font-name",
        "monospace-font-name",
        "gtk-theme",
        "color-scheme",
    ]
    .into_iter()
    .map(|k| (k, setting(k)))
    .collect();
    let meta = config(&p.generated.join("theme-meta.json"))?;
    let mode = meta["mode"]
        .as_str()
        .filter(|m| ["light", "dark"].contains(m))
        .unwrap_or(if settings["color-scheme"] == "prefer-light" {
            "light"
        } else {
            "dark"
        });
    let chosen = cfg
        .pointer("/appearance/iconTheme")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&settings["icon-theme"]);
    let icon = if chosen.is_empty() {
        String::new()
    } else {
        crate::apps::icon_theme_for_mode(chosen, mode)
    };
    if !icon.is_empty() {
        let actual = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "icon-theme"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().replace('\'', ""))
            .unwrap_or_default();
        if actual != icon {
            let _ = Command::new("gsettings")
                .args(["set", "org.gnome.desktop.interface", "icon-theme", &icon])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        polarity(p, &icon)?;
    }
    let fallback_icon = if p.home.join(".local/share/icons/WhiteSur-dark").is_dir() || Path::new("/usr/share/icons/WhiteSur-dark").is_dir()
    {
        crate::apps::icon_theme_for_mode("WhiteSur-dark", mode)
    } else {
        "Adwaita".into()
    };
    let applied_icon = if icon.is_empty() { fallback_icon.as_str() } else { icon.as_str() };
    let mut r = roles(&palette, args)?;
    r.insert("ACTION_TINT".into(), if mode == "light" { "#000000" } else { "#ffffff" }.into());
    r.insert("icon_theme".into(), applied_icon.into());
    let font = settings["font-name"].rsplit_once(' ').map(|(n, s)| (n.trim_end(), s));
    let mono = settings["monospace-font-name"].rsplit_once(' ').map(|(n, s)| (n.trim_end(), s));
    for (token, key) in [
        ("FIXED", "fixed"),
        ("FONT", "font"),
        ("MENUFONT", "menuFont"),
        ("TOOLBARFONT", "toolBarFont"),
    ] {
        let value = font
            .map(|f| {
                let (n, s) = if key == "fixed" { mono.unwrap_or(f) } else { f };
                format!("{key}={n},{s},-1,5,50,0,0,0,0,0")
            })
            .unwrap_or_default();
        r.insert(format!("FONT_{token}"), value);
    }
    if qt {
        let path = p.config.join("kdeglobals");
        let old = files::read(&path)?;
        let text = std::str::from_utf8(old.as_deref().unwrap_or_default()).map_err(io::Error::other)?;
        files::write(&path, &old, merge_ini(text, &template(p, "kdeglobals.ini", &r)?).as_bytes())?;
        files::put(
            &p.data.join("color-schemes/Darkly.colors"),
            template(p, "darkly.colors", &r)?.as_bytes(),
        )?;
        let palette_path = p.data.join("color-schemes/iNiR-qtct.conf");
        files::put(
            &palette_path,
            format!(
                "[ColorScheme]\nactive_colors={}\ndisabled_colors={}\ninactive_colors={}\n",
                qt_roles(&r, false),
                qt_roles(&r, true),
                qt_roles(&r, false)
            )
            .as_bytes(),
        )?;
        for version in ["qt6ct", "qt5ct"] {
            let path = p.config.join(version).join(format!("{version}.conf"));
            let old = files::read(&path)?;
            let mut text = String::from_utf8(old.clone().unwrap_or_default()).map_err(io::Error::other)?;
            for (key, value) in [
                ("color_scheme_path", palette_path.to_string_lossy().as_ref()),
                ("custom_palette", "true"),
            ] {
                text = crate::inifile::set(&text, "Appearance", key, value);
            }
            if !icon.is_empty() || ini_value(&text, "icon_theme").is_none() {
                text = crate::inifile::set(&text, "Appearance", "icon_theme", applied_icon);
            }
            if ini_value(&text, "style").is_none() {
                text = crate::inifile::set(&text, "Appearance", "style", "Darkly");
            }
            files::write(&path, &old, text.as_bytes())?;
        }
    }
    if gtk && !repair {
        let wallpaper = fs::read_to_string(p.generated.join("wallpaper/path.txt"))
            .unwrap_or_default()
            .replace('\n', "");
        let text = format!(
            "{{\n  \"wallpaper\": {},\n  \"alpha\": \"100\",\n  \"special\": {{\n    \"background\": \"{}\",\n    \"foreground\": \"{}\",\n    \"cursor\": \"{}\"\n  }}\n}}\n",
            serde_json::to_string(&wallpaper)?,
            r["BG"],
            r["FG"],
            r["PRIMARY"]
        );
        files::put(&p.generated.join("pywalfox-colors.json"), text.as_bytes())?;
    }
    let mut changed = false;
    if gtk {
        for (version, name) in [("gtk-3.0", "gtk3.css"), ("gtk-4.0", "gtk4.css")] {
            let dir = p.config.join(version);
            fs::create_dir_all(&dir)?;
            changed |= files::generated(&dir.join("gtk.css"), template(p, name, &r)?.as_bytes())?;
            changed |= sync_settings(p, version, &settings, &icon, mode)?;
        }
        record(p)?;
    }
    if changed {
        if super::media_targets::process_running(p, &["nautilus"]) {
            let _ = Command::new("nautilus")
                .arg("-q")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        use std::os::unix::fs::FileTypeExt;
        let runtime = super::xdg("XDG_RUNTIME_DIR", &p.home, ".runtime");
        if fs::metadata(runtime.join("systemd/private")).is_ok_and(|m| m.file_type().is_socket()) && command_path("systemctl").is_some() {
            let _ = Command::new("systemctl")
                .args(["--user", "try-restart", "xdg-desktop-portal-gtk.service"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    Ok(())
}

fn polarity(p: &Paths, theme: &str) -> io::Result<()> {
    let Some(light) = theme.strip_suffix("-dark").or_else(|| theme.strip_suffix("-Dark")) else {
        return Ok(());
    };
    let dirs: Vec<_> = env::split_paths(&env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into())).collect();
    let find = |name| {
        dirs.iter()
            .map(|d| d.join("icons").join(name))
            .find(|d| d.join("index.theme").is_file())
    };
    let (Some(dark_dir), Some(light_dir)) = (find(theme), find(light)) else {
        return Ok(());
    };
    let pattern = regex::Regex::new(r"ColorScheme-Text *\{ *color: *(#[0-9A-Fa-f]{6})").unwrap();
    let read = |path: &Path| {
        fs::read_to_string(path.join("places/16/folder.svg"))
            .ok()
            .and_then(|s| pattern.captures(&s).map(|c| c[1].to_owned()))
    };
    let (Some(dark_color), Some(light_color)) = (read(&dark_dir), read(&light_dir)) else {
        return Ok(());
    };
    if dark_color.eq_ignore_ascii_case(&light_color) {
        return Ok(());
    }
    use std::os::unix::fs::MetadataExt;
    let signature = format!(
        "{light_color} {dark_color} {} {} \n",
        fs::metadata(&dark_dir)?.mtime(),
        fs::metadata(&light_dir)?.mtime()
    );
    let overlay = p.data.join("icons").join(theme);
    let receipt = overlay.join(".inir-polarity");
    if files::read(&receipt)?.as_deref() == Some(signature.as_bytes()) {
        return Ok(());
    }
    let replace = regex::Regex::new(&format!("(?i){}", regex::escape(&light_color))).unwrap();
    let select = regex::Regex::new(&format!("(?i)color: *{}", regex::escape(&light_color))).unwrap();
    let mut seen = BTreeSet::new();
    for group in entries(&dark_dir) {
        for link in entries(&group) {
            if !fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
                continue;
            }
            let Ok(target) = fs::canonicalize(&link) else {
                continue;
            };
            if !target.starts_with(&light_dir) {
                continue;
            }
            let mut pending = vec![target.clone()];
            while let Some(dir) = pending.pop() {
                let identity = fs::metadata(&dir)?;
                if !seen.insert((identity.dev(), identity.ino(), link.clone())) {
                    continue;
                }
                for icon in entries(&dir) {
                    if icon.is_dir() {
                        pending.push(icon);
                        continue;
                    }
                    if !icon.extension().is_some_and(|e| e == "svg") {
                        continue;
                    }
                    let content = fs::read_to_string(&icon)?;
                    if select.is_match(&content) {
                        files::put(
                            &overlay
                                .join(link.strip_prefix(&dark_dir).unwrap())
                                .join(icon.strip_prefix(&target).unwrap()),
                            replace.replace_all(&content, dark_color.as_str()).as_bytes(),
                        )?;
                    }
                }
            }
        }
    }
    files::put(&receipt, signature.as_bytes())?;
    Ok(())
}

const ROLES: &[(&str, &[&str])] = &[
    ("BG", &["app_background", "background"]),
    ("FG", &["app_foreground", "on_background"]),
    ("PRIMARY", &["app_accent", "primary"]),
    ("ON_PRIMARY", &["app_on_accent", "on_primary"]),
    ("PRIMARY_CONTAINER", &["primary_container"]),
    ("ON_PRIMARY_CONTAINER", &["on_primary_container"]),
    ("SURFACE", &["app_view_bg", "surface"]),
    ("ON_SURFACE", &["app_foreground", "on_surface"]),
    ("SURFACE_CONTAINER", &["app_surface_elevated", "surface_container"]),
    ("SURFACE_CONTAINER_HIGH", &["app_surface_popup", "surface_container_high"]),
    ("SURFACE_CONTAINER_LOW", &["app_surface", "surface_container_low"]),
    ("SURFACE_DIM", &["app_window_bg", "surface_dim"]),
    ("OUTLINE_VARIANT", &["app_border_subtle", "outline_variant"]),
    ("SURFACE_CONTAINER_HIGHEST", &["app_thumbnail_bg", "surface_container_highest"]),
    ("APP_HEADERBAR_BG", &["app_headerbar_bg"]),
    ("APP_SIDEBAR_BG", &["app_sidebar_bg"]),
    ("APP_CARD_BG", &["app_card_bg"]),
    ("APP_POPOVER_BG", &["app_popover_bg"]),
    ("APP_DIALOG_BG", &["app_dialog_bg"]),
    ("APP_SUBTEXT", &["app_subtext"]),
    ("APP_SURFACE_HOVER", &["app_surface_hover"]),
    ("APP_SURFACE_POPUP_HOVER", &["app_surface_popup_hover"]),
    ("APP_SURFACE_POPUP_ACTIVE", &["app_surface_popup_active"]),
    ("APP_SELECTION", &["app_selection"]),
    ("APP_SELECTION_HOVER", &["app_selection_hover"]),
    ("APP_ON_SELECTION", &["app_on_selection"]),
    ("APP_SUCCESS", &["app_success"]),
    ("APP_WARNING", &["app_warning"]),
    ("APP_ERROR", &["app_error"]),
    ("ERROR_COLOR", &["error"]),
    ("TERTIARY", &["tertiary"]),
    ("SECONDARY", &["secondary"]),
    ("SECONDARY_CONTAINER", &["secondary_container"]),
];

const RGB_ROLES: &[(&str, &str)] = &[
    ("selection_fg_inactive_rgb", "KDE_SELECTION_FG_INACTIVE"),
    ("bg_rgb", "BG"),
    ("bg_dark_rgb", "BG_DARK"),
    ("fg_rgb", "FG"),
    ("fg_inactive_rgb", "FG_INACTIVE"),
    ("primary_rgb", "PRIMARY"),
    ("error_rgb", "FG_NEGATIVE"),
    ("neutral_rgb", "FG_NEUTRAL"),
    ("positive_rgb", "FG_POSITIVE"),
    ("button_bg_rgb", "KDE_BUTTON_BG"),
    ("button_alt_rgb", "KDE_BUTTON_ALT"),
    ("window_bg_rgb", "KDE_WINDOW_BG"),
    ("window_alt_rgb", "KDE_WINDOW_ALT"),
    ("view_bg_rgb", "KDE_VIEW_BG"),
    ("view_alt_rgb", "KDE_VIEW_ALT"),
    ("header_bg_rgb", "KDE_HEADER_BG"),
    ("header_alt_rgb", "KDE_HEADER_ALT"),
    ("menu_bg_rgb", "KDE_MENU_BG"),
    ("menu_alt_rgb", "KDE_MENU_ALT"),
    ("tooltip_bg_rgb", "KDE_TOOLTIP_BG"),
    ("tooltip_alt_rgb", "KDE_TOOLTIP_ALT"),
    ("complementary_bg_rgb", "KDE_COMPLEMENTARY_BG"),
    ("complementary_alt_rgb", "KDE_COMPLEMENTARY_ALT"),
    ("selection_bg_rgb", "KDE_SELECTION_BG"),
    ("selection_alt_rgb", "KDE_SELECTION_ALT"),
    ("selection_fg_rgb", "KDE_SELECTION_FG"),
    ("decoration_hover_rgb", "KDE_DECORATION_HOVER"),
    ("decoration_focus_rgb", "KDE_DECORATION_FOCUS"),
];
