//! Local, explicit YouTube Music account connection. The browser's live
//! profile is never modified and credentials are never printed. yt-dlp owns
//! browser-cookie support; only the existing YouTube Music jar is retained.

use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FIREFOX: &[(&str, &str, &[&str])] = &[
    (
        "zen",
        "Zen",
        &[".zen", ".config/zen", ".var/app/app.zen_browser.zen/.zen"],
    ),
    (
        "librewolf",
        "LibreWolf",
        &[
            ".librewolf",
            ".var/app/io.gitlab.librewolf-community/.librewolf",
        ],
    ),
    (
        "floorp",
        "Floorp",
        &[".floorp", ".var/app/one.ablaze.floorp/.floorp"],
    ),
    ("waterfox", "Waterfox", &[".waterfox"]),
    (
        "firefox",
        "Firefox",
        &[
            ".config/mozilla/firefox",
            ".mozilla/firefox",
            ".var/app/org.mozilla.firefox/.mozilla/firefox",
            ".var/app/org.mozilla.firefox/config/mozilla/firefox",
        ],
    ),
];
const CHROMIUM: &[(&str, &str, &[&str])] = &[
    (
        "brave",
        "Brave",
        &[
            ".config/BraveSoftware/Brave-Browser",
            ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser",
        ],
    ),
    (
        "chrome",
        "Chrome",
        &[
            ".config/google-chrome",
            ".var/app/com.google.Chrome/config/google-chrome",
        ],
    ),
    (
        "chromium",
        "Chromium",
        &[
            ".config/chromium",
            ".var/app/org.chromium.Chromium/config/chromium",
        ],
    ),
    (
        "vivaldi",
        "Vivaldi",
        &[
            ".config/vivaldi",
            ".var/app/com.vivaldi.Vivaldi/config/vivaldi",
        ],
    ),
    (
        "edge",
        "Edge",
        &[
            ".config/microsoft-edge",
            ".var/app/com.microsoft.Edge/config/microsoft-edge",
        ],
    ),
    (
        "opera",
        "Opera",
        &[".config/opera", ".var/app/com.opera.Opera/config/opera"],
    ),
    ("thorium", "Thorium", &[".config/thorium"]),
];

const DOMAINS: &[&str] = &[
    ".youtube.com",
    "youtube.com",
    "www.youtube.com",
    "music.youtube.com",
    ".google.com",
    "google.com",
];
const COOKIE_NAMES: &[&str] = &[
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-3PSID",
    "__Secure-1PAPISID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "SIDCC",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "LOGIN_INFO",
    "VISITOR_INFO1_LIVE",
    "VISITOR_PRIVACY_METADATA",
    "YSC",
    "PREF",
    "CONSENT",
    "SOCS",
];

type Result<T> = std::result::Result<T, String>;

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn children(base: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}

fn firefox_profile(base: &Path) -> Option<PathBuf> {
    let valid = |p: &Path| p.join("cookies.sqlite").is_file();
    // Install-specific Default is authoritative, then the profile marked
    // Default=1. Keep section order and paths containing spaces.
    let mut sections: Vec<(String, HashMap<String, String>)> = Vec::new();
    if let Ok(text) = fs::read_to_string(base.join("profiles.ini")) {
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                sections.push((name.to_string(), HashMap::new()));
            } else if let Some((key, value)) = line.split_once('=') {
                if let Some((_, values)) = sections.last_mut() {
                    values.insert(key.trim().to_string(), value.trim().to_string());
                }
            }
        }
    }
    for (name, values) in &sections {
        if name.starts_with("Install") {
            if let Some(path) = values
                .get("Default")
                .map(|v| base.join(v))
                .filter(|p| valid(p))
            {
                return Some(path);
            }
        }
    }
    for default_only in [true, false] {
        for (name, values) in &sections {
            if !name.starts_with("Profile")
                || (default_only && values.get("Default").map(String::as_str) != Some("1"))
            {
                continue;
            }
            if let Some(value) = values.get("Path") {
                let p = if values.get("IsRelative").map(String::as_str) == Some("0") {
                    value
                        .strip_prefix("~/")
                        .map(|s| home().join(s))
                        .unwrap_or_else(|| PathBuf::from(value))
                } else {
                    base.join(value)
                };
                if valid(&p) {
                    return Some(p);
                }
            }
        }
    }
    let paths = children(base);
    for suffix in [".default-release", ".default", ""] {
        if let Some(p) = paths.iter().find(|p| {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            name.ends_with(suffix)
                && !name.ends_with("-backup")
                && name != "Crash Reports"
                && valid(p)
        }) {
            return Some(p.clone());
        }
    }
    None
}

fn chromium_profile(base: &Path) -> Option<PathBuf> {
    let last_used = fs::read_to_string(base.join("Local State"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["profile"]["last_used"].as_str().map(String::from));
    let mut candidates = Vec::new();
    if let Some(last) = last_used {
        // Local State selects a directory within the browser's profile root.
        if Path::new(&last).components().count() == 1 {
            candidates.push(base.join(last));
        }
    }
    candidates.extend([base.join("Default"), base.join("Profile 1")]);
    candidates.extend(children(base).into_iter().filter(|p| {
        p.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("Profile "))
    }));
    candidates
        .into_iter()
        .find(|p| p.join("Cookies").is_file() || p.join("Network/Cookies").is_file())
}

fn profile_for(root: &Path, browser: &str) -> Option<(bool, PathBuf)> {
    let browser = if browser == "google-chrome" {
        "chrome"
    } else {
        browser
    };
    for (firefox, list) in [(true, FIREFOX), (false, CHROMIUM)] {
        if let Some((_, _, dirs)) = list.iter().find(|(id, _, _)| *id == browser) {
            for dir in *dirs {
                let base = root.join(dir);
                let profile = if firefox {
                    firefox_profile(&base)
                } else {
                    chromium_profile(&base)
                };
                if let Some(p) = profile {
                    return Some((firefox, p));
                }
            }
        }
    }
    None
}

fn default_browser() -> Option<&'static str> {
    let out = Command::new("timeout")
        .args(["5s", "xdg-settings", "get", "default-web-browser"])
        .output()
        .ok()?;
    let desktop = String::from_utf8_lossy(&out.stdout).trim().to_lowercase();
    let id = desktop.strip_suffix(".desktop").unwrap_or(&desktop);
    Some(match id {
        "zen" | "zen-browser" | "app.zen_browser.zen" => "zen",
        "librewolf" | "io.gitlab.librewolf-community" => "librewolf",
        "floorp" | "one.ablaze.floorp" => "floorp",
        "waterfox" => "waterfox",
        "firefox" | "firefox-esr" | "org.mozilla.firefox" => "firefox",
        "brave" | "brave-browser" | "com.brave.browser" => "brave",
        "google-chrome" | "com.google.chrome" => "chrome",
        "chromium" | "chromium-browser" | "org.chromium.chromium" => "chromium",
        "vivaldi" | "vivaldi-stable" | "com.vivaldi.vivaldi" => "vivaldi",
        "microsoft-edge" | "com.microsoft.edge" => "edge",
        "opera" | "com.opera.opera" => "opera",
        "thorium" | "thorium-browser" => "thorium",
        _ => return None,
    })
}

pub fn detect() -> Value {
    let root = home();
    let browsers: Vec<_> = FIREFOX
        .iter()
        .chain(CHROMIUM)
        .filter_map(|(id, name, _)| {
            let (firefox, profile) = profile_for(&root, id)?;
            Some(
                json!({"id":id,"name":name,"kind":if firefox {"firefox"} else {"chromium"},
            "profile":if firefox {profile.to_string_lossy().into_owned()} else {String::new()}}),
            )
        })
        .collect();
    let default = default_browser().filter(|d| browsers.iter().any(|b| b["id"] == *d));
    json!({"browsers":browsers,"default":default})
}

struct PrivateDir(PathBuf);
impl PrivateDir {
    fn new(base: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..16 {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let p = base.join(format!(
                ".inir-yt-{}-{now:x}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Ok(Self(p)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("Could not create private account workspace".into())
    }
}
impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn firefox_snapshot(profile: &Path, dir: &Path) -> Result<()> {
    // yt-dlp copies Firefox's main DB but may miss its uncheckpointed WAL.
    // Merge the WAL on a private copy, never by opening the live browser DB.
    for name in ["cookies.sqlite", "cookies.sqlite-wal"] {
        let src = profile.join(name);
        if name.ends_with("-wal") && !src.exists() {
            continue;
        }
        fs::copy(src, dir.join(name)).map_err(|e| e.to_string())?;
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    let db = Connection::open(dir.join("cookies.sqlite")).map_err(|e| e.to_string())?;
    let busy: i64 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if busy != 0 {
        return Err("Could not finalize private Firefox snapshot".into());
    }
    Ok(())
}

fn trim_jar(src: &Path) -> Result<String> {
    let mut text = String::new();
    File::open(src)
        .and_then(|f| f.take(32 * 1024 * 1024 + 1).read_to_string(&mut text))
        .map_err(|e| e.to_string())?;
    if text.len() > 32 * 1024 * 1024 {
        return Err("Cookie file is too large".into());
    }
    let mut jar = String::from("# Netscape HTTP Cookie File\n");
    let mut names = HashSet::new();
    for raw in text.lines() {
        let line = raw.strip_prefix("#HttpOnly_").unwrap_or(raw);
        let p: Vec<_> = line.split('\t').collect();
        if p.len() != 7
            || !DOMAINS.contains(&p[0])
            || !COOKIE_NAMES.contains(&p[5])
            || p[6].is_empty()
        {
            continue;
        }
        names.insert(p[5].to_string());
        jar.push_str(line);
        jar.push('\n');
    }
    if !["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"]
        .iter()
        .any(|n| names.contains(*n))
    {
        return Err("No YouTube Music session found".into());
    }
    Ok(jar)
}

fn publish_jar(src: &Path, output: &Path) -> Result<()> {
    let data = trim_jar(src)?;
    let parent = output.parent().ok_or("Invalid account store")?;
    let tmp = PrivateDir::new(parent)?;
    let path = tmp.0.join("cookies.txt");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    file.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(path, output).map_err(|e| e.to_string())
}

fn run_bounded(cmd: &mut Command) -> Result<ExitStatus> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Browser connection timed out".into());
            }
        }
    }
}

pub fn import(src: &Path, output: &Path) -> Result<()> {
    publish_jar(src, output)
}

pub fn export(browser: &str, output: &Path) -> Result<()> {
    let root = home();
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".local/share"));
    let managed = data.join("inir/yt-dlp/yt-dlp");
    let program = if managed.is_file() {
        managed
    } else {
        PathBuf::from("yt-dlp")
    };
    export_for(&root, &program, browser, output)
}

fn export_for(root: &Path, program: &Path, browser: &str, output: &Path) -> Result<()> {
    let (firefox, profile) =
        profile_for(root, browser).ok_or("No supported browser profile found")?;
    let parent = output.parent().ok_or("Invalid account store")?;
    let tmp = PrivateDir::new(parent)?;
    let raw = tmp.0.join("export.txt");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&raw)
        .and_then(|mut f| f.write_all(b"# Netscape HTTP Cookie File\n"))
        .map_err(|e| e.to_string())?;
    let arg = if firefox {
        let snapshot = tmp.0.join("profile");
        DirBuilder::new()
            .mode(0o700)
            .create(&snapshot)
            .map_err(|e| e.to_string())?;
        firefox_snapshot(&profile, &snapshot)?;
        format!("firefox:{}::none", snapshot.display())
    } else {
        let kind = match browser {
            "google-chrome" => "chrome",
            "thorium" => "chromium",
            b => b,
        };
        format!("{kind}:{}", profile.display())
    };
    let mut cmd = Command::new(program);
    cmd.env("HOME", root);
    // Official local export mode, no URLs, no user configuration/plugins.
    // yt-dlp may return usage status 2 after saving the detached jar; accept
    // only a newly produced, valid scoped jar, never an existing session.
    cmd.args([
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-cache-dir",
        "--cookies-from-browser",
        &arg,
        "--cookies",
    ])
    .arg(&raw);
    let status = run_bounded(&mut cmd)?;
    if !status.success() && status.code() != Some(2) {
        return Err("Browser connection failed".into());
    }
    publish_jar(&raw, output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_priority_and_private_snapshot() {
        let tmp = PrivateDir::new(&std::env::temp_dir()).unwrap();
        let base = tmp.0.join(".zen");
        let profile = base.join("Default (release)");
        let other = base.join("old.default");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("cookies.sqlite"), "").unwrap();
        let live = profile.join("cookies.sqlite");
        let db = Connection::open(&live).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE fixture (v INTEGER); INSERT INTO fixture VALUES (42);").unwrap();
        fs::write(
            base.join("profiles.ini"),
            "[Profile0]\nPath=old.default\nDefault=1\n[InstallABC]\nDefault=Default (release)\n",
        )
        .unwrap();
        assert_eq!(profile_for(&tmp.0, "zen"), Some((true, profile.clone())));
        let before = fs::read(&live).unwrap();
        let snapshot = tmp.0.join("snapshot");
        fs::create_dir(&snapshot).unwrap();
        firefox_snapshot(&profile, &snapshot).unwrap();
        assert_eq!(
            Connection::open(snapshot.join("cookies.sqlite"))
                .unwrap()
                .query_row("SELECT v FROM fixture", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
        assert_eq!(fs::read(&live).unwrap(), before);
        let chromium = tmp.0.join(".config/google-chrome");
        let chosen = chromium.join("Profile 7");
        fs::create_dir_all(chosen.join("Network")).unwrap();
        fs::write(chosen.join("Network/Cookies"), "").unwrap();
        fs::write(
            chromium.join("Local State"),
            r#"{"profile":{"last_used":"Profile 7"}}"#,
        )
        .unwrap();
        assert_eq!(profile_for(&tmp.0, "chrome"), Some((false, chosen)));
    }

    #[test]
    fn explicit_local_export_fixture() {
        // Exercise the installed third-party program only when explicitly supplied.
        // This fixture contains synthetic data, not the developer's browser.
        let Some(program) = std::env::var_os("INIR_TEST_YTDLP") else {
            return;
        };
        let tmp = PrivateDir::new(&std::env::temp_dir()).unwrap();
        let profile = tmp.0.join(".mozilla/firefox/fixture.default");
        fs::create_dir_all(&profile).unwrap();
        let live = profile.join("cookies.sqlite");
        let db = Connection::open(&live).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE moz_cookies (host TEXT,path TEXT,isSecure INTEGER,expiry INTEGER,name TEXT,value TEXT,originAttributes TEXT);
            INSERT INTO moz_cookies VALUES
                ('.youtube.com','/',1,4102444800,'SAPISID','fixture-session',''),
                ('.youtube.com','/',1,4102444800,'LOGIN_INFO','fixture-login',''),
                ('example.invalid','/',1,4102444800,'SID','unrelated-fixture','');").unwrap();
        let before = fs::read(&live).unwrap();
        let out = tmp.0.join("session.txt");
        export_for(&tmp.0, Path::new(&program), "firefox", &out).unwrap();
        let jar = fs::read_to_string(&out).unwrap();
        assert!(
            jar.contains("fixture-session")
                && jar.contains("fixture-login")
                && !jar.contains("unrelated-fixture")
        );
        assert_eq!(fs::read(&live).unwrap(), before);
        assert_eq!(
            fs::metadata(&out).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn scoped_import_is_private_and_preserves_good_session() {
        let tmp = PrivateDir::new(&std::env::temp_dir()).unwrap();
        let src = tmp.0.join("manual.txt");
        let dest = tmp.0.join("session.txt");
        fs::write(&src,"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t4102444800\tSAPISID\tfixture\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t4102444800\tLOGIN_INFO\tfixture-login\nexample.invalid\tFALSE\t/\tTRUE\t0\tSID\tunrelated\n.youtube.com\tTRUE\t/\tTRUE\t0\tUNRELATED\tother\n").unwrap();
        import(&src, &dest).unwrap();
        let data = fs::read_to_string(&dest).unwrap();
        assert!(
            data.contains("fixture-login")
                && !data.contains("unrelated")
                && !data.contains("UNRELATED")
        );
        assert_eq!(
            fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&src, "invalid").unwrap();
        assert!(import(&src, &dest).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), data);
    }
}
