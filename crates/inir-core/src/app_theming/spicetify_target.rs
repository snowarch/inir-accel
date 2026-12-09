use super::editor_targets::toggle;
use super::{Paths, command_path, entries, files, lock_for, log};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs, io};

fn ini<'a>(text: &'a str, key: &str, section: Option<&str>) -> Option<&'a str> {
    let mut current = "";
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current = header;
            continue;
        }
        if line.starts_with(['#', ';']) || section.is_some_and(|s| s != current) {
            continue;
        }
        if let Some((k, v)) = line.split_once(['=', ':']) {
            if k.trim().eq_ignore_ascii_case(key) {
                return Some(v.trim());
            }
        }
    }
    None
}

fn template(p: &Paths, name: &str, roles: &BTreeMap<String, String>) -> io::Result<String> {
    files::render_template(&fs::read_to_string(p.colors.join("templates").join(name))?, roles)
}

fn xpui(p: &Paths, text: &str) -> Option<PathBuf> {
    let root = ini(text, "spotify_path", Some("Setting"))?;
    let path = if root == "~" {
        p.home.clone()
    } else if let Some(tail) = root.strip_prefix("~/") {
        p.home.join(tail)
    } else {
        PathBuf::from(root)
    };
    [path.join("Apps/xpui"), path.join("xpui")]
        .into_iter()
        .find(|p| p.join("index.html").is_file())
}

fn processes(p: &Paths) -> BTreeMap<i32, Option<String>> {
    entries(Path::new("/proc"))
        .into_iter()
        .filter_map(|path| {
            if !super::terminal_target::owned_process(p, &path) {
                return None;
            }
            let cmd = fs::read(path.join("cmdline")).ok()?;
            let args: Vec<_> = cmd.split(|b| *b == 0).filter_map(|s| std::str::from_utf8(s).ok()).collect();
            if !args
                .first()
                .is_some_and(|s| Path::new(s).file_name().is_some_and(|n| n == "spotify"))
            {
                return None;
            }
            let port = args
                .iter()
                .find_map(|s| s.strip_prefix("--remote-debugging-port="))
                .filter(|p| p.parse::<u16>().is_ok())
                .map(str::to_owned);
            Some((path.file_name()?.to_str()?.parse().ok()?, port))
        })
        .collect()
}

fn command(p: &Paths, args: &[&str]) -> io::Result<Output> {
    let output = Command::new("spicetify").args(args).stdin(Stdio::null()).output()?;
    if !output.status.success() {
        log(
            p,
            &format!(
                "Spicetify {}: {}{}",
                args.join(" "),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        );
    }
    Ok(output)
}

fn text_css(p: &Paths, path: &Path, old: &Option<Vec<u8>>) -> io::Result<String> {
    if let Some(bytes) = old {
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        if !text.contains("iNiR CSS variable bridge") {
            return Ok(text.into());
        }
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let tick = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let temporary = path.with_extension(format!("download-{}-{tick}", std::process::id()));
    let result = (|| -> io::Result<String> {
        let output = Command::new("curl")
            .args(["-L", "--fail", "--connect-timeout", "10", "--max-time", "30", "-o"])
            .arg(&temporary)
            .arg("https://raw.githubusercontent.com/spicetify/spicetify-themes/master/text/user.css")
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other("could not download Spotify text CSS"));
        }
        let text = fs::read_to_string(&temporary)?;
        if text.is_empty() {
            return Err(io::Error::other("empty Spotify text CSS"));
        }
        log(p, "downloaded Spotify text CSS");
        Ok(text)
    })();
    let _ = fs::remove_file(temporary);
    result
}

fn wrapper(p: &Paths, xpui: &Path) -> io::Result<()> {
    let index = fs::read_to_string(xpui.join("index.html"))?;
    let output = xpui.join("helper/spicetifyWrapper.js");
    if !index.contains("helper/spicetifyWrapper.js") || fs::metadata(&output).is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    let direct = Path::new("/opt/spicetify-cli/jsHelper/spicetifyWrapper.js");
    let mut candidates = Vec::new();
    if direct.is_file() {
        candidates.push(direct.to_path_buf());
    }
    for name in ["paru", "yay"] {
        let mut pending = vec![(p.home.join(format!(".cache/{name}/clone/spicetify-cli")), 0)];
        let mut found = Vec::new();
        while let Some((dir, depth)) = pending.pop() {
            for path in entries(&dir) {
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.is_dir() && depth < 4 {
                    pending.push((path, depth + 1));
                } else if meta.is_file() && path.ends_with("jsHelper/spicetifyWrapper.js") && meta.len() > 0 {
                    found.push(path);
                }
            }
        }
        found.sort_by(|a, b| version_cmp(b.as_os_str().as_encoded_bytes(), a.as_os_str().as_encoded_bytes()));
        candidates.extend(found);
    }
    if let Some(source) = candidates.first() {
        files::put(&output, &fs::read(source)?)?;
    } else {
        log(
            p,
            "Spicetify wrapper missing; dependency provisioning must supply jsHelper/spicetifyWrapper.js",
        );
    }
    Ok(())
}

fn version_cmp(mut a: &[u8], mut b: &[u8]) -> std::cmp::Ordering {
    while !a.is_empty() && !b.is_empty() {
        if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
            let end_a = a.iter().position(|c| !c.is_ascii_digit()).unwrap_or(a.len());
            let end_b = b.iter().position(|c| !c.is_ascii_digit()).unwrap_or(b.len());
            let number_a = &a[..end_a];
            let number_b = &b[..end_b];
            let number_a = &number_a[number_a.iter().position(|c| *c != b'0').unwrap_or(number_a.len())..];
            let number_b = &number_b[number_b.iter().position(|c| *c != b'0').unwrap_or(number_b.len())..];
            let cmp = (number_a.len(), number_a).cmp(&(number_b.len(), number_b));
            if !cmp.is_eq() {
                return cmp;
            }
            a = &a[end_a..];
            b = &b[end_b..];
        } else {
            let cmp = a[0].cmp(&b[0]);
            if !cmp.is_eq() {
                return cmp;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

fn patched(path: &Path) -> bool {
    fs::read_to_string(path.join("index.html"))
        .is_ok_and(|s| s.contains("helper/spicetifyWrapper.js") && s.contains("class='userCSS' href='user.css'"))
}

pub(super) fn run(p: &Paths, cfg: &Value, args: &[String]) -> io::Result<()> {
    if !toggle(cfg, "enableSpicetify", true)? || command_path("spicetify").is_none() {
        return Ok(());
    }
    let requested = match args {
        [] => cfg
            .pointer("/appearance/wallpaperTheming/spicetifyTheme")
            .and_then(Value::as_str)
            .unwrap_or("Inir"),
        [flag, theme] if flag == "--theme" => theme,
        _ => return Err(io::Error::other("invalid Spicetify arguments")),
    };
    let Some(palette) = super::media_targets::palette(p)? else {
        return Ok(());
    };
    let _guard = lock_for(&p.generated.join(".spicetify-theme.lock"), Duration::from_secs(180))?;
    let mut config_path = env::var_os("SPICETIFY_CONFIG_PATH")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| p.config.join("spicetify/config-xpui.ini"));
    let reported = command(p, &["-c"])?;
    if reported.status.success() {
        let path = String::from_utf8_lossy(&reported.stdout);
        if !path.trim().is_empty() {
            config_path = PathBuf::from(path.trim());
        }
    }
    let config = files::read(&config_path)?;
    let config = std::str::from_utf8(config.as_deref().unwrap_or_default()).map_err(io::Error::other)?;
    let active = if ["Inir", "InirTUI"].contains(&requested) {
        requested
    } else if ini(config, "current_theme", None) == Some("InirTUI") {
        "InirTUI"
    } else {
        "Inir"
    };
    let root = config_path
        .parent()
        .ok_or_else(|| io::Error::other("missing Spicetify config parent"))?;
    let mut roles = BTreeMap::new();
    for (name, keys, fallback) in ROLES {
        let hex = super::media_targets::color(&palette, keys, fallback)?.to_ascii_lowercase();
        let [r, g, b] = [1, 3, 5].map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
        roles.insert(format!("hex_{name}"), hex[1..].into());
        roles.insert(format!("rgb_{name}"), format!("{r},{g},{b}"));
    }
    roles.insert("spice_hover".into(), format!("rgba({}, 0.10)", roles["rgb_primary"]));
    roles.insert("spice_active".into(), format!("rgba({}, 0.18)", roles["rgb_primary"]));
    let mono = cfg
        .pointer("/appearance/typography/monospaceFont")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("JetBrainsMono Nerd Font");
    roles.insert(
        "mono_font".into(),
        mono.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\a ")
            .replace('\r', ""),
    );
    roles.insert(
        "tui_finish".into(),
        fs::read_to_string(p.colors.join("templates/spotify-tui-finish.css"))?
            .trim_end_matches('\n')
            .into(),
    );
    let font = super::media_targets::font(p)?;
    let mut css = format!(
        "/* iNiR for Spotify. Generated from the shell; edits are overwritten. */\n:root {{ --inir-font: \"{}\"; }}\n{}",
        if font.is_empty() { "Inter" } else { &font },
        fs::read_to_string(p.colors.join("templates/spotify-finish.css"))?
    );
    for (kind, name) in [("bridge", "spotify-bridge.css"), ("playback", "spotify-playback.css")] {
        css = crate::spicetify::place(&css, kind, template(p, name, &roles)?.trim_end_matches('\n')).unwrap();
    }
    let tui_path = root.join("Themes/InirTUI/user.css");
    let tui_old = files::read(&tui_path)?;
    let mut tui = text_css(p, &tui_path, &tui_old)?;
    for (kind, name) in [("colors", "spotify-tui-colors.css"), ("tui", "spotify-tui-overrides.css")] {
        tui = crate::spicetify::place(&tui, kind, template(p, name, &roles)?.trim_end_matches('\n')).unwrap();
    }
    files::put(&root.join("Themes/Inir/user.css"), css.as_bytes())?;
    files::write(&tui_path, &tui_old, tui.as_bytes())?;
    for (theme, name) in [("Inir", "spotify-colors.ini"), ("InirTUI", "spotify-tui-colors.ini")] {
        files::put(
            &root.join("Themes").join(theme).join("color.ini"),
            template(p, name, &roles)?.as_bytes(),
        )?;
    }
    let mut changes = vec!["config"];
    for (key, value) in [
        ("inject_css", "1"),
        ("replace_colors", "1"),
        ("current_theme", active),
        ("color_scheme", "matugen"),
    ] {
        if ini(config, key, None) != Some(value) {
            changes.extend([key, value]);
        }
    }
    if changes.len() > 1 && !command(p, &changes)?.status.success() {
        return Err(io::Error::other("Spicetify config failed"));
    }
    super::media_targets::ensure_cdp_flag(p, command_path("spotify").map(|path| ("spotify", path)), "spotify-flags.conf", 8976)?;
    let before = processes(p);
    let active_css = if active == "InirTUI" { &tui } else { &css };
    let mut live = xpui(p, config);
    if let Some(path) = &live {
        wrapper(p, path)?;
    }
    let mut synced = false;
    if let Some(path) = live.as_ref().filter(|path| patched(path)) {
        if !files::put(&path.join("user.css"), active_css.as_bytes())? {
            return Ok(());
        }
        synced = true;
    }
    if !synced {
        let mut output = command(p, &["-n", "apply"])?;
        if !output.status.success()
            && (String::from_utf8_lossy(&output.stdout).to_lowercase().contains("backup")
                || String::from_utf8_lossy(&output.stderr).to_lowercase().contains("backup"))
        {
            output = command(p, &["-n", "backup", "apply"])?;
        }
        let after = processes(p);
        if before.is_empty() {
            for pid in after.keys() {
                let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, *pid, 0) };
                if fd >= 0 {
                    unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            fd,
                            libc::SIGTERM,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        );
                        libc::close(fd as i32);
                    }
                }
            }
        }
        if !output.status.success() {
            return Err(io::Error::other("Spicetify apply failed; generated themes retained"));
        }
        let updated = files::read(&config_path)?.unwrap_or_default();
        let text = std::str::from_utf8(&updated).map_err(io::Error::other)?;
        live = xpui(p, text);
        if let Some(path) = &live {
            wrapper(p, path)?;
            if patched(path) {
                files::put(&path.join("user.css"), active_css.as_bytes())?;
            }
        }
    }
    if !before.is_empty() {
        if let Some(port) = before.values().flatten().next() {
            let _ = crate::spicetify::run_reload(&[port.clone()]);
        }
    }
    Ok(())
}

const ROLES: &[(&str, &[&str], &str)] = &[
    ("primary", &["app_accent", "primary"], "#8caaee"),
    ("on_primary", &["app_on_accent", "on_primary"], "#1e3a5f"),
    ("on_primary_container", &["app_on_selection", "on_primary_container"], "#dce0e8"),
    ("on_surface", &["app_foreground", "on_surface"], "#dce0e8"),
    ("on_surface_variant", &["app_subtext", "on_surface_variant"], "#a6adc8"),
    ("surface", &["app_background", "surface"], "#1e1e2e"),
    ("surface_variant", &["app_surface_elevated", "surface_variant"], "#45475a"),
    (
        "surface_container_low",
        &["app_sidebar_bg", "app_surface", "surface_container_low"],
        "#181825",
    ),
    ("surface_container", &["app_surface", "surface_container"], "#313244"),
    (
        "surface_container_high",
        &["app_card_bg", "app_surface_elevated", "surface_container_high"],
        "#45475a",
    ),
    (
        "surface_container_highest",
        &["app_surface_popup", "app_thumbnail_bg", "surface_container_highest"],
        "#494d64",
    ),
    ("primary_container", &["app_selection", "primary_container"], "#313244"),
    ("secondary", &["secondary"], "#89b4fa"),
    ("secondary_container", &["app_selection_hover", "secondary_container"], "#3d4c6b"),
    ("tertiary", &["tertiary"], "#94e2d5"),
    ("outline", &["app_border", "outline"], "#585b70"),
    ("outline_variant", &["app_border_subtle", "outline_variant"], "#45475a"),
    ("error", &["error"], "#f38ba8"),
    ("shadow", &["shadow"], "#000000"),
];
