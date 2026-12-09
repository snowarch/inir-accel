use super::editor_targets::toggle;
use super::{Paths, command_path, config, entries, files, lock_for, log};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs, io};

pub(super) fn palette(p: &Paths) -> io::Result<Option<Value>> {
    for name in ["app-palette.json", "palette.json", "colors.json"] {
        let path = p.generated.join(name);
        if path.is_file() {
            let value = config(&path)?;
            if !value.is_object() {
                return Err(io::Error::other("invalid application palette"));
            }
            return Ok(Some(value));
        }
    }
    Ok(None)
}

pub(super) fn color(palette: &Value, keys: &[&str], fallback: &str) -> io::Result<String> {
    let value = keys.iter().find_map(|k| palette.get(*k).filter(|v| !v.is_null()));
    let color = value
        .map_or(Some(fallback), Value::as_str)
        .ok_or_else(|| io::Error::other("invalid colour value"))?;
    if color.len() != 7 || !color.starts_with('#') || !color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
        return Err(io::Error::other(format!("invalid colour for {}", keys.join("/"))));
    }
    Ok(color.into())
}

pub(super) fn mode(p: &Paths) -> io::Result<&'static str> {
    Ok(if config(&p.generated.join("theme-meta.json"))?["mode"] == "light" {
        "light"
    } else {
        "dark"
    })
}

pub(super) fn font(p: &Paths) -> io::Result<String> {
    let path = p.config.join("gtk-3.0/settings.ini");
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    let font = text
        .lines()
        .find_map(|line| line.strip_prefix("gtk-font-name="))
        .unwrap_or("")
        .replace('"', "");
    let font = font
        .rsplit_once(' ')
        .filter(|(_, size)| size.parse::<f64>().is_ok())
        .map_or(font.as_str(), |(name, _)| name);
    Ok(font.replace('\\', "\\\\").replace('\n', "\\a ").replace('\r', ""))
}

fn css(p: &Paths, palette: &Value, name: &str, roles: &[(&str, &[&str], &str)]) -> io::Result<String> {
    let text = fs::read_to_string(p.colors.join("templates").join(name))?;
    let mut values = std::collections::BTreeMap::new();
    for (name, keys, fallback) in roles {
        values.insert((*name).into(), color(palette, keys, fallback)?);
    }
    values.insert("mode".into(), mode(p)?.into());
    files::render_template(&text, &values)
}

pub(super) fn process_running(p: &Paths, names: &[&str]) -> bool {
    entries(Path::new("/proc")).into_iter().any(|process| {
        super::terminal_target::owned_process(p, &process)
            && fs::read(process.join("cmdline")).is_ok_and(|cmd| {
                let args: Vec<_> = cmd.split(|b| *b == 0).filter_map(|s| std::str::from_utf8(s).ok()).collect();
                names.iter().any(|name| {
                    args.first()
                        .is_some_and(|arg| Path::new(arg).file_name().is_some_and(|n| n == *name))
                        || args.iter().any(|arg| arg.ends_with(&format!("/{name}/app.asar")))
                })
            })
    })
}

fn data_dirs() -> Vec<PathBuf> {
    env::split_paths(&env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into())).collect()
}

fn launchers(p: &Paths) -> Vec<PathBuf> {
    let mut dirs = vec![p.home.join(".local/share/applications")];
    dirs.extend(data_dirs().into_iter().map(|d| d.join("applications")));
    dirs.into_iter()
        .flat_map(|d| entries(&d))
        .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
        .collect()
}

fn edit_lines(text: &str, edit: impl Fn(&str) -> String) -> String {
    let mut out = text.split_terminator('\n').map(edit).collect::<Vec<_>>().join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub(super) fn ensure_cdp_flag(p: &Paths, binary: Option<(&str, PathBuf)>, flag_file: &str, port: u16) -> io::Result<()> {
    let Some((name, executable)) = binary else {
        return Ok(());
    };
    let flag = format!("--remote-debugging-port={port}");
    if fs::read(executable).is_ok_and(|b| b.windows(flag_file.len()).any(|w| w == flag_file.as_bytes())) {
        let path = p.config.join(flag_file);
        let old = files::read(&path)?;
        let mut text = String::from_utf8(old.clone().unwrap_or_default()).map_err(io::Error::other)?;
        if !text.lines().any(|line| line == flag) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&flag);
            text.push('\n');
            files::write(&path, &old, text.as_bytes())?;
        }
        return Ok(());
    }
    let matches = |body: &str| {
        let command = body.split_whitespace().next().unwrap_or("");
        command == name || command == format!("/usr/bin/{name}")
    };
    for source in launchers(p) {
        let text = fs::read_to_string(&source)?;
        if !text.lines().any(|line| line.strip_prefix("Exec=").is_some_and(matches)) {
            continue;
        }
        let target = p.home.join(".local/share/applications").join(source.file_name().unwrap());
        let old = files::read(&target)?;
        let text = old
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(io::Error::other)?
            .unwrap_or(&text);
        let updated = edit_lines(text, |line| {
            if let Some(body) = line.strip_prefix("Exec=") {
                if matches(body) && !body.contains("--remote-debugging-port=") {
                    let command = body.split_whitespace().next().unwrap();
                    return format!("Exec={command} {flag}{}", &body[command.len()..]);
                }
            }
            line.into()
        });
        files::write(&target, &old, updated.as_bytes())?;
        break;
    }
    Ok(())
}

pub(super) fn pear(p: &Paths, cfg: &Value) -> io::Result<()> {
    if !toggle(cfg, "enablePearDesktop", true)? {
        return Ok(());
    }
    let binary = ["pear-desktop", "youtube-music"]
        .into_iter()
        .find_map(|name| command_path(name).map(|path| (name, path)));
    let dir = p.config.join("YouTube Music");
    if binary.is_none() && !dir.is_dir() {
        return Ok(());
    }
    let Some(palette) = palette(p)? else {
        return Ok(());
    };
    let _guard = lock_for(&p.generated.join(".pear-theme.lock"), Duration::from_secs(15))?;
    let mut text = css(p, &palette, "pear-desktop.css", PEAR)?;
    for name in ["pear-desktop-literals.css", "pear-desktop-chips.css"] {
        text.push_str(&fs::read_to_string(p.colors.join("templates").join(name))?);
    }
    let font = font(p)?;
    text.push_str(&format!(
        "\n:root {{ --inir-font: \"{}\"; }}\n",
        if font.is_empty() { "Roboto" } else { &font }
    ));
    text.push_str(&fs::read_to_string(p.colors.join("templates/pear-desktop-finish.css"))?);
    let path = dir.join("config.json");
    let old = files::read(&path)?;
    let bytes = old.as_deref().unwrap_or(b"{}");
    let mut value = files::json_object(bytes)?;
    if value["options"].is_null() {
        value["options"] = json!({});
    }
    if !value["options"].is_object() {
        return Err(io::Error::other("invalid Pear options"));
    }
    if value["options"]["themes"].is_null() {
        value["options"]["themes"] = json!([]);
    }
    let themes = value["options"]["themes"]
        .as_array_mut()
        .ok_or_else(|| io::Error::other("invalid Pear themes"))?;
    let output = p.generated.join("pear-desktop-theme.css");
    let theme_path = json!(output);
    if !themes.contains(&theme_path) {
        themes.push(theme_path);
    }
    let updated = files::json_set(bytes, "options", Some(&value["options"]))?;
    files::put(&output, text.as_bytes())?;
    files::write(&path, &old, &updated)?;
    ensure_cdp_flag(p, binary, "pear-flags.conf", 9223)?;
    if process_running(p, &["pear-desktop", "youtube-music"]) {
        let _ = crate::pear::run_cli(&[output.to_string_lossy().into_owned(), "--port".into(), "9223".into()]);
    }
    Ok(())
}

fn limusic_launchers(p: &Paths, enabled: bool) -> io::Result<()> {
    let library = p.generated.join("bin/libinir-webkit-theme.so");
    let prefix = format!("env \"GTK_MODULES={}\" ", library.display());
    for source in launchers(p) {
        let text = fs::read_to_string(&source)?;
        if !text
            .lines()
            .any(|line| line.starts_with("Exec=") && line.to_lowercase().contains("limusic"))
        {
            continue;
        }
        let target = p.home.join(".local/share/applications").join(source.file_name().unwrap());
        if !enabled && source != target {
            continue;
        }
        if source != target && target.exists() {
            continue;
        }
        let old = files::read(&target)?;
        let updated = edit_lines(&text, |line| {
            if let Some(body) = line.strip_prefix("Exec=") {
                if !enabled {
                    return format!("Exec={}", body.replacen(&prefix, "", 1));
                }
                let command = body.split_whitespace().next().unwrap_or("");
                if !body.contains("GTK_MODULES=") && command.to_lowercase().contains("limusic") {
                    return format!("Exec={prefix}{body}");
                }
            }
            line.into()
        });
        files::write(&target, &old, updated.as_bytes())?;
    }
    Ok(())
}

pub(super) fn limusic(p: &Paths, cfg: &Value) -> io::Result<()> {
    let _guard = lock_for(&p.generated.join(".limusic-theme.lock"), Duration::from_secs(15))?;
    let output = p.config.join("limusic/matugen.css");
    let old = files::read(&output)?;
    if !toggle(cfg, "enableLimusic", false)? {
        if old
            .as_deref()
            .is_some_and(|b| String::from_utf8_lossy(b).lines().next().is_some_and(|s| s.contains("iNiR")))
        {
            files::remove(&output, &old)?;
        }
        return limusic_launchers(p, false);
    }
    if !p.config.join("limusic").is_dir()
        && !p.config.join("com.limusic.desktop").is_dir()
        && !p.data.join("com.limusic.desktop").is_dir()
        && command_path("limusic").is_none()
        && command_path("limusic-app").is_none()
    {
        return Ok(());
    }
    let Some(palette) = palette(p)? else {
        return Ok(());
    };
    let text = css(p, &palette, "limusic.css", LIMUSIC)?;
    files::write(&output, &old, text.as_bytes())?;
    let source = p.colors.join("webkit-theme/inir-webkit-theme.c");
    let library = p.generated.join("bin/libinir-webkit-theme.so");
    let source_bytes = fs::read(&source)?;
    let receipt = library.with_extension("so.inputs");
    let signature = crate::region::script::sha1_hex(&source_bytes);
    let previous = files::read(&library)?;
    let current = previous.as_deref().is_some_and(|bytes| {
        let expected = format!("webkit-theme-v1\n{signature}\n{}\n", crate::region::script::sha1_hex(bytes));
        files::read(&receipt).ok().flatten().as_deref() == Some(expected.as_bytes())
    });
    if !current {
        let Some(compiler) = ["cc", "gcc", "clang"].into_iter().find_map(command_path) else {
            log(p, "LiMusic CSS ready; install a C compiler for older releases");
            return Ok(());
        };
        fs::create_dir_all(library.parent().unwrap())?;
        let stage = library.with_extension(format!("tmp-{}", std::process::id()));
        let status = Command::new(compiler)
            .args(["-shared", "-fPIC", "-O2", "-o"])
            .arg(&stage)
            .arg(&source)
            .arg("-ldl")
            .output()?;
        if !status.status.success() {
            let _ = fs::remove_file(stage);
            return Err(io::Error::other(format!(
                "LiMusic theme module: {}",
                String::from_utf8_lossy(&status.stderr)
            )));
        }
        let result = (|| -> io::Result<()> {
            let bytes = fs::read(&stage)?;
            if fs::read(&source)? != source_bytes {
                return Err(io::Error::other("LiMusic theme module source changed"));
            }
            files::write(&library, &previous, &bytes)?;
            files::put(
                &receipt,
                format!("webkit-theme-v1\n{signature}\n{}\n", crate::region::script::sha1_hex(&bytes)).as_bytes(),
            )?;
            Ok(())
        })();
        let _ = fs::remove_file(stage);
        result?;
    }
    limusic_launchers(p, true)
}

fn steam_roots(p: &Paths) -> Vec<PathBuf> {
    [
        ".steam/steam",
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.steam/steam",
    ]
    .into_iter()
    .map(|s| p.home.join(s))
    .collect()
}

pub(super) fn steam_installed(p: &Paths) -> bool {
    steam_roots(p).iter().any(|p| p.is_dir()) || command_path("steam").is_some()
}

fn steam_themes(p: &Paths) -> Vec<PathBuf> {
    let mut found = std::collections::BTreeSet::new();
    for root in steam_roots(p) {
        let path = root.join("millennium/themes/Material-Theme");
        if path.join("skin.json").is_file() {
            if let Ok(path) = fs::canonicalize(path) {
                found.insert(path);
            }
        }
    }
    found.into_iter().collect()
}

pub(super) fn steam(p: &Paths, cfg: &Value) -> io::Result<()> {
    if !toggle(cfg, "enableSteam", true)? || !steam_installed(p) {
        return Ok(());
    }
    let runtime = Path::new("/usr/lib/millennium").is_dir()
        || (command_path("pacman").is_some()
            && ["millennium-bin", "millennium", "millennium-git"].iter().any(|name| {
                Command::new("pacman")
                    .args(["-Q", name])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            }));
    if !runtime {
        log(p, "Steam theming requires Millennium");
        return Ok(());
    }
    let _guard = lock_for(&p.generated.join(".steam-theme.lock"), Duration::from_secs(120))?;
    let mut themes = steam_themes(p);
    if themes.is_empty() {
        let root = steam_roots(p)
            .into_iter()
            .find(|p| p.is_dir())
            .unwrap_or_else(|| p.home.join(".steam/steam"));
        let target = root.join("millennium/themes/Material-Theme");
        if target.symlink_metadata().is_ok() {
            return Err(io::Error::other("existing Material-Theme has no skin.json"));
        }
        let parent = target.parent().unwrap();
        fs::create_dir_all(parent)?;
        let tick = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let stage = parent.join(format!(".Material-Theme-{}-{tick}", std::process::id()));
        fs::create_dir(&stage)?;
        let result = (|| -> io::Result<()> {
            let result = Command::new("git")
                .args(["clone", "--depth=1", "https://github.com/kuska1/Material-Theme.git"])
                .arg(&stage)
                .stdin(Stdio::null())
                .output()?;
            if !result.status.success() || !stage.join("skin.json").is_file() {
                return Err(io::Error::other("could not install Millennium Material-Theme"));
            }
            if target.symlink_metadata().is_ok() {
                return Err(io::Error::other("Material-Theme appeared during installation"));
            }
            fs::rename(&stage, &target)
        })();
        if stage.exists() {
            let _ = fs::remove_dir_all(&stage);
        }
        result?;
        themes = steam_themes(p);
    }
    let path = p.config.join("millennium/config.json");
    let old = files::read(&path)?;
    let mut value = files::json_object(old.as_deref().unwrap_or(b"{}"))?;
    let original = value.clone();
    for (keys, new) in [
        (vec!["general", "injectCSS"], json!(true)),
        (vec!["general", "injectJavascript"], json!(true)),
        (vec!["themes", "activeTheme"], json!("Material-Theme")),
        (vec!["themes", "allowedStyles"], json!(true)),
        (vec!["themes", "allowedScripts"], json!(true)),
        (vec!["themes", "conditions", "Material-Theme", "Color"], json!("Matugen")),
        (
            vec!["themes", "conditions", "Material-Theme", "Appearance"],
            json!(if mode(p)? == "light" { "Light" } else { "Dark" }),
        ),
    ] {
        files::value_set(&mut value, &keys, new)?;
    }
    let palette = palette(p)?;
    if let Some(palette) = palette {
        let mut css = ":root {\n    --theme-color: \"Matugen\";\n    --hue-rotate: 220deg;\n\n".to_string();
        for (name, keys) in STEAM {
            let hex = color(&palette, keys, "#000000")?;
            let rgb = [1, 3, 5].map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
            css.push_str(&format!("    {name}: rgb({}, {}, {});\n", rgb[0], rgb[1], rgb[2]));
        }
        css.push_str("}\n");
        css.push_str(&fs::read_to_string(p.colors.join("templates/steam-finish.css"))?);
        let font = font(p)?;
        if !font.is_empty() {
            css.push_str(&format!("\n/* The shell's interface font */\n:root *:not(.SVGIcon_Button):not([class*=\"Icon\"]):not(code):not(pre) {{\n    font-family: \"{font}\", \"Open Sans\", sans-serif !important;\n}}\n"));
        }
        let mut outputs = std::collections::BTreeSet::new();
        outputs.insert(p.generated.join("steam-millennium-material.css"));
        outputs.extend(themes.into_iter().map(|path| path.join("css/main/colors/matugen.css")));
        outputs.extend(
            steam_roots(p)
                .into_iter()
                .filter(|path| path.is_dir())
                .map(|path| path.join("steamui/skins/Material-Theme/css/main/colors/matugen.css")),
        );
        for output in outputs {
            files::put(&output, css.as_bytes())?;
        }
    }
    if value != original {
        let bytes = format!("{}\n", serde_json::to_string_pretty(&value)?);
        files::write(&path, &old, bytes.as_bytes())?;
    }
    Ok(())
}

const PEAR: &[(&str, &[&str], &str)] = &[
    ("bg", &["app_background", "surface"], "#121318"),
    ("surface", &["app_surface", "surface_container_low"], "#1a1b20"),
    ("raised", &["app_surface_elevated", "surface_container"], "#1e1f25"),
    ("popup", &["app_surface_popup", "surface_container_high"], "#292a2f"),
    ("fg", &["app_foreground", "on_surface"], "#e3e2e9"),
    ("subtext", &["app_subtext", "on_surface_variant"], "#c5c6d0"),
    ("border", &["app_border_subtle", "outline_variant"], "#44464f"),
    ("accent", &["app_accent", "primary"], "#b2c5ff"),
    ("on_accent", &["app_on_accent", "on_primary"], "#182e60"),
    ("accent_container", &["app_accent_container", "primary_container"], "#304578"),
    ("on_accent_container", &["on_primary_container"], "#dae2ff"),
    ("error", &["error"], "#ffb4ab"),
    ("selection", &["app_selection", "secondary_container"], "#404659"),
];

const LIMUSIC: &[(&str, &[&str], &str)] = &[
    ("bg", &["app_background", "surface"], "#121318"),
    ("fg", &["app_foreground", "on_surface"], "#e3e2e9"),
    ("card", &["app_surface", "surface_container_low"], "#1a1b20"),
    ("popover", &["app_surface_popup", "surface_container_high"], "#292a2f"),
    ("raised", &["app_surface_elevated", "surface_container"], "#1e1f25"),
    ("hover", &["app_surface_hover", "surface_container_high"], "#292a2f"),
    ("subtext", &["app_subtext", "on_surface_variant"], "#c5c6d0"),
    ("border", &["app_border_subtle", "outline_variant"], "#44464f"),
    ("accent", &["app_accent", "primary"], "#b2c5ff"),
    ("on_accent", &["app_on_accent", "on_primary"], "#182e60"),
    ("sidebar", &["app_sidebar_bg", "app_background", "surface"], "#121318"),
    ("error", &["error"], "#ffb4ab"),
    ("chart2", &["secondary"], "#c1c6dd"),
    ("chart3", &["tertiary"], "#e1bbdc"),
    ("chart4", &["app_accent_container", "primary_container"], "#304578"),
    ("chart5", &["outline"], "#8e9099"),
];

const STEAM: &[(&str, &[&str])] = &[
    ("--md-sys-color-primary", &["app_accent", "primary"]),
    ("--md-sys-color-on-primary", &["app_on_accent", "on_primary"]),
    ("--md-sys-color-primary-container", &["app_accent_container", "primary_container"]),
    ("--md-sys-color-on-primary-container", &["on_primary_container"]),
    ("--md-sys-color-primary-fixed", &["primary_fixed", "primary_container"]),
    ("--md-sys-color-primary-fixed-dim", &["primary_fixed_dim", "primary"]),
    ("--md-sys-color-on-primary-fixed", &["on_primary_fixed", "on_primary_container"]),
    (
        "--md-sys-color-on-primary-fixed-variant",
        &["on_primary_fixed_variant", "on_primary_container"],
    ),
    ("--md-sys-color-secondary", &["secondary"]),
    ("--md-sys-color-on-secondary", &["on_secondary"]),
    ("--md-sys-color-secondary-container", &["secondary_container"]),
    ("--md-sys-color-on-secondary-container", &["on_secondary_container"]),
    ("--md-sys-color-secondary-fixed", &["secondary_fixed", "secondary_container"]),
    ("--md-sys-color-secondary-fixed-dim", &["secondary_fixed_dim", "secondary"]),
    (
        "--md-sys-color-on-secondary-fixed",
        &["on_secondary_fixed", "on_secondary_container"],
    ),
    (
        "--md-sys-color-on-secondary-fixed-variant",
        &["on_secondary_fixed_variant", "on_secondary_container"],
    ),
    ("--md-sys-color-tertiary", &["tertiary"]),
    ("--md-sys-color-on-tertiary", &["on_tertiary"]),
    ("--md-sys-color-tertiary-container", &["tertiary_container"]),
    ("--md-sys-color-on-tertiary-container", &["on_tertiary_container"]),
    ("--md-sys-color-tertiary-fixed", &["tertiary_fixed", "tertiary_container"]),
    ("--md-sys-color-tertiary-fixed-dim", &["tertiary_fixed_dim", "tertiary"]),
    ("--md-sys-color-on-tertiary-fixed", &["on_tertiary_fixed", "on_tertiary_container"]),
    (
        "--md-sys-color-on-tertiary-fixed-variant",
        &["on_tertiary_fixed_variant", "on_tertiary_container"],
    ),
    ("--md-sys-color-error", &["error"]),
    ("--md-sys-color-on-error", &["on_error"]),
    ("--md-sys-color-error-container", &["error_container"]),
    ("--md-sys-color-on-error-container", &["on_error_container"]),
    ("--md-sys-color-background", &["app_background", "background"]),
    ("--md-sys-color-on-background", &["app_foreground", "on_background"]),
    ("--md-sys-color-surface", &["app_background", "surface"]),
    ("--md-sys-color-on-surface", &["app_foreground", "on_surface"]),
    ("--md-sys-color-surface-variant", &["app_surface_elevated", "surface_variant"]),
    ("--md-sys-color-on-surface-variant", &["app_subtext", "on_surface_variant"]),
    ("--md-sys-color-surface-dim", &["app_background", "surface_dim"]),
    ("--md-sys-color-surface-bright", &["app_surface_popup", "surface_bright"]),
    (
        "--md-sys-color-surface-container-lowest",
        &["app_background", "surface_container_lowest"],
    ),
    ("--md-sys-color-surface-container-low", &["app_surface", "surface_container_low"]),
    ("--md-sys-color-surface-container", &["app_surface", "surface_container"]),
    (
        "--md-sys-color-surface-container-high",
        &["app_surface_elevated", "surface_container_high"],
    ),
    (
        "--md-sys-color-surface-container-highest",
        &["app_surface_popup", "surface_container_highest"],
    ),
    ("--md-sys-color-outline", &["app_border", "outline"]),
    ("--md-sys-color-outline-variant", &["app_border_subtle", "outline_variant"]),
    ("--md-sys-color-inverse-surface", &["inverse_surface", "app_foreground"]),
    ("--md-sys-color-inverse-on-surface", &["inverse_on_surface", "app_background"]),
    ("--md-sys-color-inverse-primary", &["inverse_primary", "app_accent"]),
    ("--md-sys-color-shadow", &["shadow"]),
    ("--md-sys-color-scrim", &["scrim", "shadow"]),
    ("--md-sys-color-surface-tint", &["app_accent", "primary"]),
    ("--md-sys-color-source-color", &["source_color", "app_accent", "primary"]),
];
