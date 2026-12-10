use super::editor_targets::toggle;
use super::{Paths, command_path, config, files, lock_for, log};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs, io};

pub(super) fn browsers(p: &Paths) -> Vec<(PathBuf, PathBuf)> {
    let mut found = Vec::new();
    for (policy, data, commands) in [
        (
            "/etc/opt/chrome/policies/managed",
            "google-chrome",
            vec!["google-chrome-stable", "google-chrome"],
        ),
        ("/etc/opt/chrome/policies/managed", "google-chrome-beta", vec!["google-chrome-beta"]),
        (
            "/etc/opt/chrome/policies/managed",
            "google-chrome-unstable",
            vec!["google-chrome-unstable"],
        ),
        ("/etc/chromium/policies/managed", "chromium", vec!["chromium", "chromium-browser"]),
        (
            "/etc/brave/policies/managed",
            "BraveSoftware/Brave-Browser",
            vec!["brave", "brave-browser"],
        ),
        (
            "/etc/chromium/policies/managed",
            "net.imput.helium",
            vec!["helium", "helium-browser"],
        ),
        ("/etc/chromium/policies/managed", "thorium", vec!["thorium-browser", "thorium"]),
    ] {
        if commands.iter().any(|c| command_path(c).is_some()) {
            found.push((PathBuf::from(policy), p.config.join(data)));
        }
    }
    let ext = env::var_os("FLATPAK_USER_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| p.data.join("flatpak"))
        .join("extension");
    for (id, data, policy) in [
        (
            "com.google.Chrome",
            "google-chrome",
            PathBuf::from("/etc/opt/chrome/policies/managed"),
        ),
        (
            "com.brave.Browser",
            "BraveSoftware/Brave-Browser",
            PathBuf::from("/etc/brave/policies/managed"),
        ),
        (
            "org.chromium.Chromium",
            "chromium",
            ext.join(format!(
                "org.chromium.Chromium.Extension.inir/{}/1/policies/managed",
                env::consts::ARCH
            )),
        ),
        (
            "io.github.ungoogled_software.ungoogled_chromium",
            "chromium",
            ext.join(format!(
                "io.github.ungoogled_software.ungoogled_chromium.Extension.inir/{}/1/policies/managed",
                env::consts::ARCH
            )),
        ),
    ] {
        if p.data.join("flatpak/app").join(id).is_dir() || Path::new("/var/lib/flatpak/app").join(id).is_dir() {
            found.push((policy, p.home.join(".var/app").join(id).join("config").join(data)));
        }
    }
    found
}

fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.is_dir() && std::ffi::CString::new(path.as_os_str().as_bytes()).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::W_OK) == 0 })
}

// Preserve the one-time, explicit privilege request used by the old browser
// adapter. Only the built-in managed policy directories can be provisioned.
fn prepare_policy_dirs(p: &Paths, roots: Vec<&PathBuf>) -> io::Result<()> {
    use std::io::IsTerminal;
    use std::process::Stdio;
    let missing: Vec<_> = roots.into_iter().filter(|path| !writable(path)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    if missing.iter().any(|path| !matches!(path.to_str(),
        Some("/etc/opt/chrome/policies/managed" | "/etc/chromium/policies/managed" | "/etc/brave/policies/managed"))) {
        return Err(io::Error::other("unexpected Chromium policy directory"));
    }
    let names = missing.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>().join(" ");
    let declined = p.generated.join("chrome-policy.declined");
    if fs::read_to_string(&declined).is_ok_and(|value| value.trim_end() == names) {
        return Ok(());
    }
    let sudo = command_path("sudo");
    let cached = sudo.as_ref().is_some_and(|bin| {
        Command::new(bin).args(["-n", "true"]).stdin(Stdio::null())
            .stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
    });
    let terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
    let mut command = if let Some(bin) = sudo.filter(|_| terminal || cached) {
        let mut command = Command::new(bin);
        if !terminal { command.arg("-n"); }
        Some(command)
    } else if env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        command_path("pkexec").map(Command::new)
    } else {
        None
    };
    // The permission contract is unchanged from the existing setup. The
    // fixed command receives only allowlisted paths as separate arguments.
    let success = command.as_mut().is_some_and(|command| {
        command.args(["sh", "-c", "for d; do mkdir -p \"$d\" && chmod a+rw \"$d\" || exit 1; done", "sh"])
            .args(&missing).status().is_ok_and(|status| status.success())
    });
    let old = files::read(&declined)?;
    if success {
        files::remove(&declined, &old)?;
    } else {
        files::write(&declined, &old, format!("{names}\n").as_bytes())?;
        log(p, &format!("Chromium policy provisioning remains unavailable: {names}"));
        if let Some(notify) = command_path("notify-send") {
            let _ = Command::new(notify)
                .args(["Chrome Theme", "Browser colours need writable policy folders. Use inir theme apply chrome to retry after preparing them.", "-a", "Chrome Theme"])
                .status();
        }
    }
    Ok(())
}

fn prepare_preferences(data: &Path, scheme: i32) -> io::Result<Option<(PathBuf, Option<Vec<u8>>, Vec<u8>)>> {
    if fs::symlink_metadata(data.join("SingletonLock")).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(None);
    }
    let path = data.join("Default/Preferences");
    let old = files::read(&path)?;
    let Some(bytes) = &old else {
        return Ok(None);
    };
    let mut value = files::json_object(bytes)?;
    files::value_set(&mut value, &["browser", "theme", "color_scheme"], json!(scheme))?;
    files::value_set(&mut value, &["browser", "theme", "color_scheme2"], json!(scheme))?;
    let updated = files::json_set(bytes, "browser", Some(&value["browser"]))?;
    Ok(Some((path, old, updated)))
}

pub(super) fn run(p: &Paths, cfg: &Value) -> io::Result<()> {
    let browsers = browsers(p);
    if browsers.is_empty() {
        return Ok(());
    }
    let _guard = lock_for(&p.generated.join(".chrome-theme.lock"), Duration::from_secs(120))?;
    if !toggle(cfg, "enableChrome", true)? {
        for (policy, _) in browsers {
            let path = policy.join("ii-theme.json");
            let old = files::read(&path)?;
            if let Some(bytes) = &old {
                let value = files::json_object(bytes)?;
                if value["BrowserThemeColor"].is_string()
                    && value["BackgroundModeEnabled"] == false
                    && value.as_object().unwrap().len() == 2
                {
                    match files::remove(&path, &old) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => log(p, &format!("cannot remove Chromium policy {path:?}")),
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        return Ok(());
    }
    let mut header = None;
    for name in ["app-palette.json", "palette.json"] {
        let palette = config(&p.generated.join(name))?;
        let keys = ["app_headerbar_bg", "app_surface", "surface_container_low", "surface", "background"];
        if keys.iter().any(|k| palette.get(*k).is_some_and(|v| !v.is_null())) {
            header = Some(super::media_targets::color(&palette, &keys, "#000000")?);
            break;
        }
    }
    let Some(header) = header else {
        return Ok(());
    };
    let scheme = if super::media_targets::mode(p)? == "dark" { 2 } else { 1 };
    let mut prefs = Vec::new();
    for (_, data) in &browsers {
        if let Some(plan) = prepare_preferences(data, scheme)? {
            prefs.push((data.clone(), plan));
        }
    }
    let mut seen = BTreeSet::new();
    let roots: Vec<_> = browsers
        .iter()
        .map(|(p, _)| p)
        .filter(|p| p.starts_with("/etc") && seen.insert((*p).clone()))
        .collect();
    prepare_policy_dirs(p, roots)?;
    seen.clear();
    for (policy, _) in browsers {
        if !seen.insert(policy.clone()) {
            continue;
        }
        if !policy.starts_with("/etc") {
            fs::create_dir_all(&policy)?;
        }
        if !writable(&policy) {
            log(p, &format!("Chromium policy directory not writable: {policy:?}"));
            continue;
        }
        let path = policy.join("ii-theme.json");
        let old = files::read(&path)?;
        let value = match &old {
            Some(bytes) => files::json_object(bytes)?,
            None => json!({}),
        };
        if value
            .as_object()
            .unwrap()
            .keys()
            .any(|k| k != "BrowserThemeColor" && k != "BackgroundModeEnabled")
        {
            return Err(io::Error::other("foreign ii-theme Chromium policy"));
        }
        files::write(
            &path,
            &old,
            format!("{{\"BrowserThemeColor\": \"{header}\", \"BackgroundModeEnabled\": false}}\n").as_bytes(),
        )?;
    }
    for (data, (path, old, bytes)) in prefs {
        if fs::symlink_metadata(data.join("SingletonLock")).is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        files::write(&path, &old, &bytes)?;
    }
    Ok(())
}
