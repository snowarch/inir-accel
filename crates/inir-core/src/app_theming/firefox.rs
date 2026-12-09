//! Firefox-family system colour preferences. Preserve every user-owned line;
//! only the explicitly delimited iNiR block belongs to this writer.
use super::{Paths, atomic_write_checked, config, firefox_profiles, lock_for, log};
use serde_json::Value;
use std::fs;
use std::io;

const BEGIN: &str = "// iNiR colours: begin (rewritten by iNiR on every wallpaper change)";
const END: &str = "// iNiR colours: end";

fn valid(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
}
fn rgb(s: &str) -> Option<[f64; 3]> {
    if !valid(s) {
        return None;
    }
    Some([1, 3, 5].map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap() as f64))
}
fn luma(s: &str) -> f64 {
    rgb(s)
        .map(|[r, g, b]| r * 0.2126 + g * 0.7152 + b * 0.0722)
        .unwrap_or(0.)
}
fn under_white(s: &str) -> String {
    let Some([r, g, b]) = rgb(s) else {
        return String::new();
    };
    let lift = ((255_f64 * 0.15).ceil() - r.min(g).min(b)).max(0.);
    let [r, g, b] =
        [r, g, b].map(|v| ((v + lift - 255. * 0.15) / 0.85).clamp(0., 255.).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}
fn pick<'a>(p: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|key| p.get(*key).and_then(Value::as_str))
        .unwrap_or("")
}
fn block(p: &Value, on: bool) -> io::Result<String> {
    let a = pick(p, &["app_headerbar_bg", "surface"]);
    let b = pick(p, &["app_surface_popup", "surface_container_high"]);
    let (frame, raised) = if luma(a) <= luma(b) { (a, b) } else { (b, a) };
    let text = pick(p, &["app_foreground", "on_surface"]);
    let subtext = pick(p, &["app_subtext", "on_surface_variant"]);
    let on_raised = pick(p, &["app_on_surface_popup", "on_surface"]);
    let selection = pick(p, &["app_selection", "secondary_container"]);
    let on_selection = pick(p, &["app_on_selection", "on_secondary_container"]);
    let accent = pick(p, &["app_accent", "primary"]);
    let border = pick(p, &["app_border_subtle", "outline_variant"]);
    let dialog = under_white(raised);
    let fallback = |key| p.get(key).and_then(Value::as_str).unwrap_or(raised);
    let pairs = [
        ("-moz-headerbar", frame),
        ("-moz-headerbartext", text),
        ("-moz-headerbarinactive", frame),
        ("-moz-headerbarinactivetext", subtext),
        ("activecaption", frame),
        ("captiontext", text),
        ("inactivecaption", frame),
        ("inactivecaptiontext", subtext),
        ("-moz-dialog", &dialog),
        ("-moz-dialogtext", on_raised),
        (
            "window",
            p.get("app_window_bg")
                .and_then(Value::as_str)
                .unwrap_or(frame),
        ),
        ("windowtext", text),
        ("-moz-field", raised),
        ("-moz-fieldtext", on_raised),
        ("menu", raised),
        ("menutext", on_raised),
        ("infobackground", raised),
        ("infotext", on_raised),
        ("-moz_menuhover", selection),
        ("-moz_menuhovertext", on_selection),
        ("-moz_menubarhovertext", on_selection),
        ("selecteditem", selection),
        ("selecteditemtext", on_selection),
        ("-moz-cellhighlight", selection),
        ("-moz_cellhighlighttext", on_selection),
        ("highlight", selection),
        ("highlighttext", on_selection),
        ("accentcolor", accent),
        ("accentcolortext", pick(p, &["app_on_accent", "on_primary"])),
        ("-moz-hyperlinktext", accent),
        ("-moz-activehyperlinktext", accent),
        ("-moz-visitedhyperlinktext", accent),
        ("-moz-sidebar", frame),
        ("-moz-sidebartext", text),
        ("-moz-sidebarborder", border),
        ("buttonface", fallback("app_surface_elevated")),
        ("buttontext", text),
        (
            "-moz-buttonhoverface",
            fallback("app_surface_elevated_hover"),
        ),
        ("-moz_buttonhovertext", text),
        (
            "-moz-buttonactiveface",
            fallback("app_surface_elevated_active"),
        ),
        ("-moz-buttonactivetext", text),
        ("buttonborder", border),
        ("graytext", subtext),
    ];
    let mut out = format!("{BEGIN}\n");
    for (name, color) in pairs {
        if on && !valid(color) {
            return Err(io::Error::other(format!("bad colour for {name}")));
        }
        out.push_str(&format!(
            "user_pref(\"ui.{name}\", \"{}\");\n",
            if on { color } else { "" }
        ));
    }
    out.push_str(END);
    out.push('\n');
    Ok(out)
}
fn merge(old: &str, replacement: &str, on: bool) -> io::Result<Option<String>> {
    let mut out = String::new();
    let mut inside = false;
    let mut found = false;
    for line in old.split_terminator('\n') {
        if line == BEGIN {
            if inside {
                return Err(io::Error::other("nested iNiR block"));
            }
            inside = true;
            found = true;
        } else if line == END {
            if !inside {
                return Err(io::Error::other("unmatched iNiR block end"));
            }
            inside = false;
        } else if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if inside {
        return Err(io::Error::other("unterminated iNiR block"));
    }
    if !found && !on {
        return Ok(None);
    }
    out.push_str(replacement);
    Ok((out != old).then_some(out))
}
pub(super) fn run(p: &Paths) -> io::Result<()> {
    let cfg = config(&p.config_file)?;
    run_with_config(p, &cfg)
}

pub(super) fn run_with_config(p: &Paths, cfg: &Value) -> io::Result<()> {
    let _guard = lock_for(&p.generated.join(".firefox-theme.lock"), std::time::Duration::from_secs(15))?;
    let on = cfg
        .pointer("/appearance/wallpaperTheming/enableFirefox")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let palette = if on {
        match fs::read(p.generated.join("app-palette.json")) {
            Ok(data) if !data.is_empty() => serde_json::from_slice(&data)?,
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
    } else {
        Value::Null
    };
    let block = block(&palette, on)?;
    let mut failed = false;
    for profile in firefox_profiles(p) {
        let file = profile.join("user.js");
        if fs::symlink_metadata(&file).is_ok_and(|m| !m.is_file()) {
            log(
                p,
                &format!("firefox: left {file:?} alone (not a regular file)"),
            );
            continue;
        }
        let old = match fs::read_to_string(&file) {
            Ok(old) => Some(old),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                failed = true;
                log(p, &format!("firefox: {file:?}: {e}"));
                continue;
            }
        };
        match merge(old.as_deref().unwrap_or(""), &block, on) {
            Ok(Some(new)) => {
                if let Err(e) = atomic_write_checked(&file, new.as_bytes(), || {
                    let current = match fs::symlink_metadata(&file) {
                        Ok(m) if m.is_file() => Some(fs::read_to_string(&file)?),
                        Ok(_) => {
                            return Err(io::Error::other(
                                "profile preferences are no longer a regular file",
                            ));
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                        Err(e) => return Err(e),
                    };
                    if current != old {
                        return Err(io::Error::other(
                            "profile preferences changed during update",
                        ));
                    }
                    Ok(())
                }) {
                    failed = true;
                    log(p, &format!("firefox: {file:?}: {e}"));
                } else {
                    log(p, &format!("firefox: wrote {file:?}"));
                }
            }
            Ok(None) => {}
            Err(e) => {
                failed = true;
                log(p, &format!("firefox: {file:?}: {e}"));
            }
        }
    }
    if failed {
        Err(io::Error::other(
            "one or more Firefox profiles could not be updated",
        ))
    } else {
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocks_are_owned_not_user_preferences() {
        let off = block(&Value::Null, false).unwrap();
        let personal = "user_pref(\"test\", true);\n";
        assert_eq!(merge(personal, &off, false).unwrap(), None);
        assert_eq!(
            merge(&format!("{personal}{off}"), &off, false).unwrap(),
            None
        );
        assert!(merge(&format!("{BEGIN}\n{personal}"), &off, true).is_err());
        assert_eq!(under_white("#ffffff"), "#ffffff");
        assert_eq!(under_white("#000000"), "#010101");
    }
}
