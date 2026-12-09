use super::editor_targets::{path_str, toggle};
use super::{Paths, command_path, config, entries, files, lock_for};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const OUTPUTS: [(&str, &str); 12] = [
    ("kitty", ".config/kitty/theme.conf"),
    ("alacritty", ".config/alacritty/colors.toml"),
    ("foot", ".config/foot/inir-colors.ini"),
    ("wezterm", ".config/wezterm/colors.lua"),
    ("ghostty", ".config/ghostty/themes/ii-auto"),
    ("konsole", ".local/share/konsole/ii-auto.colorscheme"),
    ("starship", ".config/starship/ii-palette.toml"),
    ("omp", ".config/oh-my-posh/ii-auto.json"),
    ("btop", ".config/btop/themes/ii-auto.theme"),
    ("lazygit", ".config/lazygit/ii-theme.yml"),
    ("yazi", ".config/yazi/flavors/ii-auto.yazi/flavor.toml"),
    ("fuzzel", ".config/fuzzel/fuzzel_theme.ini"),
];

pub(super) fn fingerprint(rows: &mut Vec<String>) {
    for (name, _) in OUTPUTS {
        rows.push(format!(
            "terminal:{name}:{}",
            command_path(if name == "omp" { "oh-my-posh" } else { name }).is_some()
        ));
    }
}

pub(super) fn owned_process(p: &Paths, process: &Path) -> bool {
    if !fs::metadata(process).is_ok_and(|m| m.uid() == unsafe { libc::geteuid() }) {
        return false;
    }
    let Ok(env) = fs::read(process.join("environ")) else {
        return false;
    };
    let mut home = b"HOME=".to_vec();
    home.extend_from_slice(p.home.as_os_str().as_encoded_bytes());
    env.split(|b| *b == 0).any(|entry| entry == home)
}

fn terminal_ancestor(mut process: PathBuf) -> Option<String> {
    for _ in 0..20 {
        let name = fs::read_to_string(process.join("comm")).ok()?;
        let name = name.trim();
        if [
            "kitty",
            "alacritty",
            "foot",
            "footclient",
            "wezterm",
            "wezterm-gui",
            "ghostty",
            "konsole",
        ]
        .contains(&name)
        {
            return Some(
                match name {
                    "footclient" => "foot",
                    "wezterm-gui" => "wezterm",
                    _ => name,
                }
                .into(),
            );
        }
        let status = fs::read_to_string(process.join("status")).ok()?;
        let pid = status
            .lines()
            .find_map(|line| line.strip_prefix("PPid:"))?
            .trim()
            .parse::<u32>()
            .ok()?;
        if pid <= 1 {
            break;
        }
        process = PathBuf::from("/proc").join(pid.to_string());
    }
    None
}

fn opted_in(cfg: &Value, name: &str) -> bool {
    cfg.pointer(&format!("/appearance/wallpaperTheming/terminals/{name}")) != Some(&Value::Bool(false))
}

fn processes(p: &Paths) -> Vec<(PathBuf, String)> {
    entries(Path::new("/proc"))
        .into_iter()
        .filter_map(|path| {
            if !owned_process(p, &path) {
                return None;
            }
            let name = fs::read_to_string(path.join("comm")).ok()?;
            Some((path, name.trim().to_owned()))
        })
        .collect()
}

fn sequences(p: &Paths, cfg: &Value, snapshot: &std::cell::OnceCell<Vec<(PathBuf, String)>>) -> io::Result<()> {
    let template = p.colors.join("terminal/sequences.txt");
    let mut text = match fs::read_to_string(&template) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let terminal = p.generated.join("terminal.json");
    let values = if terminal.is_file() {
        config(&terminal)?
            .as_object()
            .ok_or_else(|| io::Error::other("invalid terminal palette"))?
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.into())))
            .collect()
    } else {
        crate::gotheme::parse_scss(path_str(&p.generated.join("material_colors.scss"))?).map_err(io::Error::other)?
    };
    for (key, value) in values {
        if value.starts_with('#') && value.len() == 7 && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
            text = text.replace(&format!("${key} #"), value.trim_start_matches('#'));
        }
    }
    text = text.replace("$alpha", "100");
    if !files::put(&p.generated.join("terminal/sequences.txt"), text.as_bytes())? {
        return Ok(());
    }
    let mut terminals = BTreeSet::new();
    for (process, name) in snapshot.get_or_init(|| processes(p)) {
        if !["fish", "bash", "zsh", "nu", "elvish", "xonsh"].contains(&name.as_str()) {
            continue;
        }
        if terminal_ancestor(process.clone()).is_some_and(|name| !opted_in(cfg, &name)) {
            continue;
        }
        let Ok(tty) = fs::read_link(process.join("fd/0")) else {
            continue;
        };
        if tty.parent() == Some(Path::new("/dev/pts"))
            && tty.file_name().is_some_and(|n| n.as_encoded_bytes().iter().all(u8::is_ascii_digit))
        {
            terminals.insert(tty);
        }
    }
    for tty in terminals {
        if let Ok(mut file) = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
            .open(tty)
        {
            let _ = file.write_all(text.as_bytes());
        }
    }
    Ok(())
}

fn reload(p: &Paths, name: &str, snapshot: &[(PathBuf, String)]) {
    let signal = match name {
        "kitty" | "foot" => Some(libc::SIGUSR1),
        "btop" => Some(libc::SIGUSR2),
        _ => None,
    };
    let mut running = false;
    for (process, current) in snapshot {
        if current != name {
            continue;
        }
        running = true;
        if let Some(signal) = signal {
            let Some(pid) = process.file_name().and_then(|s| s.to_str()).and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
            if fd >= 0 {
                if owned_process(p, &process) {
                    unsafe {
                        libc::syscall(libc::SYS_pidfd_send_signal, fd, signal, std::ptr::null::<libc::siginfo_t>(), 0);
                    }
                }
                unsafe {
                    libc::close(fd);
                }
            }
        }
    }
    if running
        && let Some(path) = match name {
            "alacritty" => Some(".config/alacritty/alacritty.toml"),
            "wezterm" => Some(".config/wezterm/wezterm.lua"),
            _ => None,
        }
    {
        if let Ok(file) = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(p.home.join(path))
        {
            let _ = file.set_modified(SystemTime::now());
        }
    }
    if name == "omp" && command_path("oh-my-posh").is_some() {
        let _ = Command::new("oh-my-posh")
            .args(["enable", "reload"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if name == "konsole" && running && command_path("qdbus6").is_some() {
        if let Ok(output) = Command::new("qdbus6").arg("org.kde.konsole").output() {
            for line in String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|s| s.trim().starts_with("/Sessions/"))
            {
                let _ = Command::new("qdbus6")
                    .args(["org.kde.konsole", line.trim(), "org.kde.konsole.Session.setProfile", "ii-auto"])
                    .output();
            }
        }
    }
}

pub(super) fn run(p: &Paths, cfg: &Value) -> io::Result<()> {
    if !toggle(cfg, "enableTerminal", true)? || !p.generated.join("material_colors.scss").is_file() {
        return Ok(());
    }
    let _guard = lock_for(&p.generated.join(".terminal-theme.lock"), Duration::from_secs(15))?;
    let snapshot = std::cell::OnceCell::new();
    let selected: Vec<_> = OUTPUTS
        .iter()
        .filter(|(name, _)| opted_in(cfg, name) && command_path(if *name == "omp" { "oh-my-posh" } else { name }).is_some())
        .collect();
    let before: Vec<_> = selected
        .iter()
        .map(|(_, path)| files::read(&p.home.join(path)))
        .collect::<io::Result<_>>()?;
    if !selected.is_empty() {
        let palette = ["app-palette.json", "palette.json"]
            .into_iter()
            .map(|n| p.generated.join(n))
            .find(|p| p.is_file())
            .ok_or_else(|| io::Error::other("no terminal palette"))?;
        crate::terminals::apply_native(
            path_str(&p.generated.join("material_colors.scss"))?,
            path_str(&palette)?,
            path_str(&p.generated.join("terminal.json"))?,
            &selected.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>(),
        )?;
        for ((name, path), old) in selected.into_iter().zip(before) {
            if files::read(&p.home.join(path))? != old {
                reload(p, name, snapshot.get_or_init(|| processes(p)));
            }
        }
    }
    sequences(p, cfg, &snapshot)
}
