use super::{Paths, command_path, config, editor_targets, firefox};
use serde_json::Value;
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(super) enum Target {
    Chrome,
    Spicetify,
    Gtk,
    Cava,
    Umbriel,
    Rin,
    Hyprland,
    Pear,
    Limusic,
    Steam,
    Sddm,
    Terminals,
    Editors,
    Zed,
    Claude,
    Firefox,
}

impl Target {
    const ALL: [Self; 16] = [
        Self::Chrome,
        Self::Spicetify,
        Self::Gtk,
        Self::Cava,
        Self::Umbriel,
        Self::Rin,
        Self::Hyprland,
        Self::Pear,
        Self::Limusic,
        Self::Steam,
        Self::Sddm,
        Self::Terminals,
        Self::Editors,
        Self::Zed,
        Self::Claude,
        Self::Firefox,
    ];

    pub(super) fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|target| target.id() == id)
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Spicetify => "spicetify",
            Self::Gtk => "gtk-kde",
            Self::Cava => "cava",
            Self::Umbriel => "umbriel",
            Self::Rin => "rin",
            Self::Hyprland => "hyprland",
            Self::Pear => "pear-desktop",
            Self::Limusic => "limusic",
            Self::Steam => "steam",
            Self::Sddm => "sddm",
            Self::Terminals => "terminals",
            Self::Editors => "editors",
            Self::Zed => "zed",
            Self::Claude => "claude-code",
            Self::Firefox => "firefox",
        }
    }

    fn module(self) -> &'static str {
        match self {
            Self::Chrome => "40-chrome.sh",
            Self::Spicetify => "50-spicetify.sh",
            Self::Gtk => "20-gtk-kde.sh",
            Self::Cava => "90-cava.sh",
            Self::Umbriel => "15-umbriel.sh",
            Self::Rin => "16-rin.sh",
            Self::Hyprland => "17-hyprland.sh",
            Self::Pear => "80-pear-desktop.sh",
            Self::Limusic => "85-limusic.sh",
            Self::Steam => "70-steam.sh",
            Self::Sddm => "60-sddm.sh",
            Self::Terminals => "10-terminals.sh",
            Self::Editors => "30-editors.sh",
            Self::Zed => "31-zed.sh",
            Self::Claude => "95-claude-code.sh",
            Self::Firefox => "45-firefox.sh",
        }
    }

    fn manifest(self, p: &Paths) -> PathBuf {
        p.colors.join("targets").join(format!("{}.json", self.id()))
    }

    pub(super) fn installed(self, p: &Paths) -> bool {
        match self {
            Self::Chrome => !super::chrome_target::browsers(p).is_empty(),
            Self::Spicetify => command_path("spicetify").is_some(),
            Self::Gtk => true,
            Self::Cava => command_path("cava").is_some(),
            Self::Umbriel => super::compositor_targets::managed(&p.config.join("umbriel/config.toml"), "# iNiR — Umbriel configuration"),
            Self::Hyprland => super::compositor_targets::managed(&p.config.join("hypr/hyprland.lua"), "-- iNiR — Hyprland configuration"),
            Self::Rin => env::var_os("RIN_SOCKET").is_some_and(|s| !s.is_empty()) && command_path("rin").is_some(),
            Self::Pear => {
                p.config.join("YouTube Music").is_dir() || command_path("pear-desktop").is_some() || command_path("youtube-music").is_some()
            }
            Self::Limusic => {
                p.config.join("limusic").is_dir()
                    || p.config.join("com.limusic.desktop").is_dir()
                    || p.data.join("com.limusic.desktop").is_dir()
                    || command_path("limusic").is_some()
                    || command_path("limusic-app").is_some()
            }
            Self::Steam => super::media_targets::steam_installed(p),
            Self::Sddm => Path::new("/usr/share/sddm/themes/ii-pixel").is_dir(),
            Self::Terminals => true,
            Self::Editors => {
                crate::vscode::native_installed(&p.config)
                    || p.config.join("nvim").is_dir()
                    || command_path("nvim").is_some()
                    || command_path("opencode").is_some()
            }
            Self::Zed => command_path("zed").is_some() || command_path("zeditor").is_some(),
            Self::Claude => editor_targets::claude_dir(p).is_dir() || command_path("claude").is_some(),
            Self::Firefox => !super::firefox_profiles(p).is_empty(),
        }
    }

    pub(super) fn run(self, p: &Paths, cfg: &Value) -> io::Result<()> {
        match self {
            Self::Chrome => super::chrome_target::run(p, cfg),
            Self::Spicetify => super::spicetify_target::run(p, cfg, &[]),
            Self::Gtk => super::gtk_target::run(p, cfg, &[]),
            Self::Cava => super::cava_target::run(p, cfg),
            Self::Umbriel => super::compositor_targets::umbriel(p, cfg, None),
            Self::Rin => super::compositor_targets::rin(p),
            Self::Hyprland => super::compositor_targets::hyprland(p),
            Self::Pear => super::media_targets::pear(p, cfg),
            Self::Limusic => super::media_targets::limusic(p, cfg),
            Self::Steam => super::media_targets::steam(p, cfg),
            Self::Sddm => crate::sddm::apply_native(&p.home, &p.generated, cfg, &p.colors.join("../..")),
            Self::Terminals => super::terminal_target::run(p, cfg),
            Self::Editors => editor_targets::editors(p, cfg),
            Self::Zed => editor_targets::zed(p, cfg),
            Self::Claude => editor_targets::claude(p, cfg),
            Self::Firefox => firefox::run_with_config(p, cfg),
        }
    }
}

pub(super) fn declared(p: &Paths, path: &Path, manifest: &Value) -> Option<Target> {
    if !p.native_payload() && env::var_os("INIR_APP_TARGETS_LEGACY").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let target = Target::parse(manifest["native"].as_str()?)?;
    (path == target.manifest(p)
        && manifest["id"].as_str() == Some(target.id())
        && (p.native_payload()
            || (manifest["module"].as_str() == Some(target.module())
                && fs::symlink_metadata(p.colors.join("modules").join(target.module())).is_ok_and(|m| m.is_file())))
        && fs::symlink_metadata(path).is_ok_and(|m| m.is_file()))
    .then_some(target)
}

pub(super) fn binary_identity() -> io::Result<String> {
    let m = fs::metadata(env::current_exe()?)?;
    Ok(format!("{}:{}:{}:{}:{}", m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()))
}

pub(super) fn fingerprint(p: &Paths, rows: &mut Vec<String>) -> io::Result<()> {
    let mut any = false;
    for target in Target::ALL {
        let path = target.manifest(p);
        if config(&path).is_ok_and(|m| declared(p, &path, &m).is_some()) {
            rows.push(format!("app-target:{}:{}", target.id(), target.installed(p)));
            any = true;
        }
    }
    if any {
        rows.push(format!(
            "app-target-native-v1:{}:{:?}:{:?}:{:?}",
            binary_identity()?,
            p.home,
            p.config,
            editor_targets::claude_dir(p)
        ));
        crate::vscode::native_fingerprint(&p.config, rows);
        super::terminal_target::fingerprint(rows);
    }
    Ok(())
}
