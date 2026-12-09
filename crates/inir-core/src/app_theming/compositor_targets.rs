use super::media_targets::{color, mode};
use super::{Paths, command_path, config, files, lock_for, log};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, fs, io};

pub(super) fn managed(path: &Path, marker: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s.lines().any(|line| line.starts_with(marker)))
}

fn render(p: &Paths, palette: &Value, template: &str, lua: bool) -> io::Result<String> {
    let mut text = fs::read_to_string(p.colors.join("templates").join(template))?;
    let pattern = regex::Regex::new(r"\$\{([a-z_]+)_([a-fA-F0-9]+)\}").unwrap();
    let fields: Vec<_> = pattern
        .captures_iter(&text)
        .map(|c| (c[0].to_owned(), c[1].to_owned(), c[2].to_owned()))
        .collect();
    for (field, key, alpha) in fields {
        let value = color(palette, &[&key], "#808080")?;
        let value = if lua {
            format!("rgba({}{alpha})", value[1..].to_ascii_lowercase())
        } else {
            format!("{}{alpha}", value.to_ascii_uppercase())
        };
        text = text.replace(&field, &value);
    }
    Ok(text)
}

pub(super) fn hyprland(p: &Paths) -> io::Result<()> {
    if !managed(&p.config.join("hypr/hyprland.lua"), "-- iNiR — Hyprland configuration") {
        return Ok(());
    }
    let colors = config(&p.generated.join("colors.json"))?;
    if colors.is_null() {
        return Ok(());
    }
    let _guard = lock_for(&p.generated.join(".hyprland-theme.lock"), Duration::from_secs(15))?;
    let output = p.generated.join("hyprland-colors.lua");
    let old = files::read(&output)?;
    let changed = files::write(&output, &old, render(p, &colors, "hyprland-colors.lua", true)?.as_bytes())?;
    if changed
        && old.is_none()
        && env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|s| !s.is_empty())
        && command_path("hyprctl").is_some()
    {
        let _ = Command::new("hyprctl")
            .arg("reload")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

pub(super) fn umbriel(p: &Paths, cfg: &Value, snapshot: Option<&str>) -> io::Result<()> {
    if !managed(&p.config.join("umbriel/config.toml"), "# iNiR — Umbriel configuration") {
        return Ok(());
    }
    let family = cfg["panelFamily"].as_str().unwrap_or("ii");
    let palette = config(&p.generated.join("colors.json"))?;
    if family != "ii" && palette.is_null() {
        return Ok(());
    }
    let snapshot: Option<Value> = snapshot.filter(|s| !s.is_empty()).map(serde_json::from_str).transpose()?;
    let _guard = lock_for(&p.generated.join(".umbriel-theme.lock"), Duration::from_secs(15))?;
    let mut text = if palette.is_null() {
        "# iNiR managed compositor glass; generated without theme colours.\n".into()
    } else {
        render(p, &palette, "umbriel-colors.toml", false)?
    };
    if family == "iris" && cfg.pointer("/iris/appearance/glass/mode").and_then(Value::as_str) == Some("compositor") {
        text.push_str(&fs::read_to_string(p.colors.join("templates/umbriel-iris.toml"))?);
    }
    if family == "ii" {
        let policy: Value = if let Some(snapshot) = snapshot {
            snapshot
        } else {
            let material = &cfg["material"];
            let performance = &cfg["performance"];
            let framed = material["framed"] == true && material["bar"]["appearanceStyle"] == "m3" && material["bar"]["vertical"] != true;
            json!({"enabled":performance["compositorBlur"] != false && performance["lowPower"] != true,
                "style":material.pointer("/style/globalStyle").and_then(Value::as_str).unwrap_or("material"),
                "backend":performance["blurBackend"].as_str().unwrap_or("auto"),"areas":performance["blurAreas"],
                "barArea":if !framed && material["bar"]["appearanceStyle"] == "islands" {"islands"} else {"bar"},
                "dockArea":if !framed && material["dock"]["style"] == "island" {"islands"} else {"dock"},
                "scrim":material.pointer("/settingsUi/overlayAppearance/scrimDim").and_then(Value::as_f64).unwrap_or(35.0)/200.0,
                "backdrop":material.pointer("/settingsUi/overlayAppearance/backdropBlur").and_then(Value::as_f64).unwrap_or(0.0)>0.0})
        };
        if !policy.is_object() {
            return Err(io::Error::other("invalid compositor policy snapshot"));
        }
        let wants = |area: &str| {
            let mut backend = policy["areas"][area].as_str().unwrap_or("inherit");
            if backend == "inherit" {
                backend = policy["backend"].as_str().unwrap_or("auto");
            }
            policy["enabled"] == true
                && (backend == "compositor" || (backend == "auto" && matches!(policy["style"].as_str(), Some("material" | "cards"))))
        };
        let areas: Vec<_> = ["bar", "dock", "panels", "islands"].into_iter().filter(|s| wants(s)).collect();
        text.push_str(&format!("\n# iNiR native glass areas: {}\n", areas.join(",")));
        let scrim = policy["scrim"].as_f64().unwrap_or(0.175).clamp(0.0, 1.0);
        let threshold = if policy["backdrop"] == true {
            0.001
        } else {
            scrim + (1.0 - scrim) * 0.075
        };
        for (name, area, alpha) in [
            ("^quickshell:bar$", policy["barArea"].as_str().unwrap_or("bar"), 0.1),
            ("^(quickshell:(verticalBar|material-frame)|inir-pill)$", "bar", 0.1),
            ("^quickshell:dock$", policy["dockArea"].as_str().unwrap_or("dock"), 0.1),
            (
                "^(quickshell:(sidebarLeft|sidebarRight|controlPanel|dashboard|notificationPopup|onScreenDisplay|m3-popup|popup)|inir-pill-tray)$",
                "panels",
                0.1,
            ),
            ("^quickshell:settingsOverlay$", "panels", threshold),
        ] {
            let blur = wants(area);
            let popups = wants("panels");
            if blur || popups {
                text.push_str(&format!("\n[[layer_rule]]\nmatch.namespace = \"{name}\"\nblur = {blur}\nblur_popups = {popups}\nblur_ignore_alpha = {alpha}\nblur_optimized = false\n"));
            }
        }
        if !areas.is_empty() {
            text.push_str("\n[appearance.blur]\npasses = 3\nradius = 3\nbrightness = 1.0\ncontrast = 1.0\nsaturation = 1.5\n");
        }
    }
    files::put(&p.generated.join("umbriel-colors.toml"), text.as_bytes())?;
    Ok(())
}

pub(super) fn rin(p: &Paths) -> io::Result<()> {
    if !env::var_os("RIN_SOCKET").is_some_and(|s| !s.is_empty()) || command_path("rin").is_none() {
        return Ok(());
    }
    let meta = config(&p.generated.join("theme-meta.json"))?;
    let Some(seed) = ["accent_seed", "seed_color"]
        .iter()
        .find_map(|k| meta[*k].as_str().filter(|s| !s.is_empty()))
    else {
        return Ok(());
    };
    let seed = color(&json!({"seed":seed}), &["seed"], "#000000")?.to_ascii_lowercase();
    let style = meta["scheme"].as_str().unwrap_or("").trim_start_matches("scheme-");
    let style = if [
        "tonal-spot",
        "vibrant",
        "expressive",
        "neutral",
        "monochrome",
        "fidelity",
        "content",
        "rainbow",
        "fruit-salad",
    ]
    .contains(&style)
    {
        style
    } else {
        "tonal-spot"
    };
    let theme = if mode(p)? == "light" {
        "material-you-light"
    } else {
        "material-you"
    };
    let _guard = lock_for(&p.generated.join(".rin-theme.lock"), Duration::from_secs(15))?;
    let current = Command::new("rin").args(["msg", "settings", "read", "rin.appearance"]).output()?;
    if !current.status.success() {
        return Ok(());
    }
    let Ok(current) = serde_json::from_slice::<Value>(&current.stdout) else {
        return Ok(());
    };
    if !current.is_object() {
        return Ok(());
    }
    for (key, value) in [("material-source", seed.as_str()), ("material-style", style), ("theme", theme)] {
        if current[key] == value {
            continue;
        }
        let status = Command::new("rin")
            .args(["msg", "settings", "set", "rin.appearance", key, value])
            .output()?;
        if !status.status.success() {
            return Err(io::Error::other(format!("Rin rejected {key}")));
        }
        log(p, &format!("Rin {key} = {value}"));
    }
    Ok(())
}
