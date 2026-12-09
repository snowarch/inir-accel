use super::files::{read as regular, remove as remove_owned, write as write_changed};
use super::targets::{Target, binary_identity};
use super::{Paths, command_path, config, content, lock_for, log};
use crate::region::script::sha1_hex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io};

pub(super) fn toggle(cfg: &Value, key: &str, default: bool) -> io::Result<bool> {
    let path = format!("/appearance/wallpaperTheming/{key}");
    match cfg.pointer(&path) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(on)) => Ok(*on),
        _ => Err(io::Error::other(format!("invalid boolean {key}"))),
    }
}

pub(super) fn file_ready(path: &Path, nonempty: bool) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(!nonempty || m.len() > 0),
        Ok(_) => Err(io::Error::other(format!("nonregular input {path:?}"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn path_str(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| io::Error::other("non-UTF-8 generator input path"))
}

pub(super) fn zed(p: &Paths, cfg: &Value) -> io::Result<()> {
    let scss = p.generated.join("material_colors.scss");
    if !toggle(cfg, "enableZed", true)? || !Target::Zed.installed(p) || !file_ready(&scss, false)? {
        return Ok(());
    }
    let mut colors = p.generated.join("app-palette.json");
    if !file_ready(&colors, false)? {
        colors = p.generated.join("palette.json");
    }
    if !file_ready(&colors, false)? {
        colors = p.generated.join("colors.json");
    }
    let terminal = p.generated.join("terminal.json");
    let template = p.colors.join("../../defaults/matugen/templates/zed-colors.json");
    let output = p.home.join(".config/zed/themes/ii-theme.json");
    let receipt = p.generated.join(".zed-themegen-input.sig");
    let _guard = lock_for(&p.generated.join(".zed-themegen.lock"), Duration::from_secs(15))?;
    let old = regular(&output)?;
    let old_receipt = regular(&receipt)?;
    for path in [&colors, &terminal] {
        if file_ready(path, false)? && !config(path)?.is_object() {
            return Err(io::Error::other(format!("invalid palette {path:?}")));
        }
    }
    let mut inputs = vec![binary_identity()?];
    for path in [&scss, &colors, &terminal, &template] {
        content(&mut inputs, path)?;
    }
    let input_sig = sha1_hex(inputs.join("\n").as_bytes());
    let signature = |bytes: &[u8]| format!("native-v1:{input_sig}:{}\n", sha1_hex(bytes));
    if let Some(bytes) = &old {
        if old_receipt.as_deref() == Some(signature(bytes).as_bytes()) {
            return Ok(());
        }
    }
    let text = crate::zed::render_theme(path_str(&scss)?, path_str(&colors)?, path_str(&terminal)?, path_str(&template)?);
    if let Some(bytes) = &old {
        if bytes != text.as_bytes()
            && !serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v["name"] == "iNiR Material" && v["author"] == "iNiR Theme System")
        {
            return Err(io::Error::other("refusing to replace a foreign Zed theme"));
        }
    }
    write_changed(&output, &old, text.as_bytes())?;
    write_changed(&receipt, &old_receipt, signature(text.as_bytes()).as_bytes())?;
    Ok(())
}

const CLAUDE_FILES: [&str; 4] = ["inir.json", "inir-soft.json", "inir-monokai.json", "inir-monokai-soft.json"];

pub(super) fn claude_dir(p: &Paths) -> PathBuf {
    env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| p.home.join(".claude"))
}

pub(super) fn claude(p: &Paths, cfg: &Value) -> io::Result<()> {
    let on = toggle(cfg, "enableClaudeCode", false)?;
    let dir = claude_dir(p).join("themes");
    let receipt = p.generated.join("claude-code-theme.files");
    let hashes_path = p.generated.join("claude-code-theme.hashes");
    let _guard = lock_for(&p.generated.join(".claude-code-theme.lock"), Duration::from_secs(15))?;
    let old_receipt = regular(&receipt)?;
    let old_hashes = regular(&hashes_path)?;
    let hashes: Option<Value> = old_hashes.as_deref().map(serde_json::from_slice).transpose()?;
    if hashes
        .as_ref()
        .is_some_and(|h| !h.is_object() || !h["files"].is_object() || !h["directory"].is_string())
    {
        return Err(io::Error::other("invalid Claude theme ownership receipt"));
    }
    let owned: Vec<&str> = match &old_receipt {
        Some(bytes) => std::str::from_utf8(bytes).map_err(io::Error::other)?.lines().collect(),
        None => Vec::new(),
    };
    let owns = |name: &str, bytes: &Option<Vec<u8>>| {
        owned.contains(&name)
            && hashes.as_ref().is_none_or(|h| {
                h["directory"] == serde_json::json!(dir)
                    && bytes
                        .as_ref()
                        .is_none_or(|b| h["files"][name].as_str() == Some(sha1_hex(b).as_str()))
            })
    };
    if !on {
        let mut outputs = Vec::new();
        for name in CLAUDE_FILES.into_iter().filter(|n| owned.contains(n)) {
            let path = dir.join(name);
            let old = regular(&path)?;
            if owns(name, &old) {
                outputs.push((path, old));
            }
        }
        for (path, old) in outputs {
            remove_owned(&path, &old)?;
        }
        remove_owned(&receipt, &old_receipt)?;
        remove_owned(&hashes_path, &old_hashes)?;
        return Ok(());
    }
    let terminal = p.generated.join("terminal.json");
    let palette = p.generated.join("palette.json");
    if !Target::Claude.installed(p) || !file_ready(&terminal, true)? || !file_ready(&palette, true)? {
        return Ok(());
    }
    let meta = config(&p.generated.join("theme-meta.json"))?;
    let mode = if meta["mode"] == "light" { "light" } else { "dark" };
    let files =
        crate::claude_theme::render_themes(&terminal, &palette, mode).map_err(|e| io::Error::other(format!("{}: {}", e.ty, e.msg)))?;
    let mut outputs = Vec::new();
    for (name, text) in files {
        let path = dir.join(name);
        let old = regular(&path)?;
        if old.as_deref().is_some_and(|bytes| bytes != text.as_bytes()) && !owns(name, &old) {
            return Err(io::Error::other(format!("refusing to replace unowned Claude theme {path:?}")));
        }
        outputs.push((path, old, text));
    }
    let mut hashes = serde_json::Map::new();
    for (path, old, text) in outputs {
        write_changed(&path, &old, text.as_bytes())?;
        hashes.insert(
            path.file_name().unwrap().to_string_lossy().into_owned(),
            serde_json::json!(sha1_hex(text.as_bytes())),
        );
    }
    let stamp = format!("{}\n", CLAUDE_FILES.join("\n"));
    write_changed(&receipt, &old_receipt, stamp.as_bytes())?;
    write_changed(
        &hashes_path,
        &old_hashes,
        &serde_json::to_vec(&serde_json::json!({"directory":dir,"files":hashes}))?,
    )?;
    log(p, "claude-code: themes current");
    Ok(())
}

const NEOVIM_PLUGIN: &str = r###"-- neovim.lua — auto-generated by iNiR. Use 99-inir-user.lua for overrides.
return {
  {
    "yukazakiri/inir.nvim",
    priority = 1000,
    opts = {},
  },
  {
    "LazyVim/LazyVim",
    opts = {
      colorscheme = "inir",
    },
  },
}
"###;

const OMARCHY_PLUGIN: &str = r###"-- zz-inir-omarchy.lua — auto-generated by iNiR.
-- Keep iNiR authoritative while Neovim wallpaper theming is enabled.
return {
  {
    "bjarneo/aether.nvim",
    enabled = false,
  },
  {
    name = "theme-hotreload",
    dir = vim.fn.stdpath("config"),
    enabled = false,
  },
  {
    "LazyVim/LazyVim",
    opts = {
      colorscheme = "inir",
    },
  },
}
"###;

fn owned_neovim(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    [
        "auto-generated by iNiR",
        "name = \"inir-neovim\"",
        "\"yukazakiri/inir.nvim\"",
        "\"bjarneo/aether.nvim\"",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

fn neovim(p: &Paths, enabled: bool) -> io::Result<()> {
    let dir = p.config.join("nvim");
    let plugins = dir.join("lua/plugins");
    let omarchy = fs::read_link(plugins.join("theme.lua"))
        .ok()
        .is_some_and(|path| path.ends_with("omarchy/current/theme/neovim.lua"));
    let on = enabled && (dir.is_dir() || command_path("nvim").is_some());
    for (name, desired) in [
        ("neovim.lua", on.then_some(NEOVIM_PLUGIN)),
        ("zz-inir-omarchy.lua", (on && omarchy).then_some(OMARCHY_PLUGIN)),
    ] {
        let path = plugins.join(name);
        let old = regular(&path)?;
        if let Some(text) = desired {
            if old.as_deref().is_some_and(|bytes| bytes != text.as_bytes() && !owned_neovim(bytes)) {
                return Err(io::Error::other(format!("foreign Neovim plugin {path:?}")));
            }
            write_changed(&path, &old, text.as_bytes())?;
        } else if old.as_deref().is_some_and(owned_neovim) {
            remove_owned(&path, &old)?;
        }
    }
    if on {
        for path in [
            plugins.join("inir-colorscheme.lua"),
            plugins.join("inir_theme.lua"),
            dir.join("colors/inir.lua"),
        ] {
            let old = regular(&path)?;
            if old.as_deref().is_some_and(owned_neovim) {
                remove_owned(&path, &old)?;
            }
        }
    }
    Ok(())
}

pub(super) fn editors(p: &Paths, cfg: &Value) -> io::Result<()> {
    let scss = p.generated.join("material_colors.scss");
    if !file_ready(&scss, false)? {
        return Ok(());
    }
    let _guard = lock_for(&p.generated.join(".editors-theme.lock"), Duration::from_secs(15))?;
    let path = ["app-palette.json", "palette.json", "colors.json"]
        .into_iter()
        .map(|name| p.generated.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| io::Error::other("no editor palette"))?;
    let colors = crate::gotheme::read_string_map_json(path_str(&path)?).map_err(io::Error::other)?;
    let scss_colors = crate::gotheme::parse_scss(path_str(&scss)?).map_err(io::Error::other)?;
    let terminal_path = p.generated.join("terminal.json");
    let terminal = if terminal_path.is_file() {
        crate::gotheme::read_string_map_json(path_str(&terminal_path)?).map_err(io::Error::other)?
    } else {
        Default::default()
    };
    neovim(p, toggle(cfg, "enableNeovim", false)?)?;
    crate::vscode::apply_native(
        &p.home,
        &p.config,
        &cfg["appearance"]["wallpaperTheming"],
        &colors,
        &crate::gotheme::merge(&scss_colors, &[&terminal]),
    )?;
    if toggle(cfg, "enableOpenCode", false)? && command_path("opencode").is_some() {
        let text = crate::opencode::render(&crate::gotheme::merge(&scss_colors, &[&colors, &terminal]));
        let output = p.home.join(".config/opencode/themes/inir.json");
        let old = regular(&output)?;
        if let Some(bytes) = &old {
            let value = super::files::json_object(bytes)?;
            if value["$schema"] != "https://opencode.ai/theme.json" || !value["defs"].is_object() {
                return Err(io::Error::other("foreign OpenCode theme"));
            }
        }
        write_changed(&output, &old, text.as_bytes())?;
    }
    Ok(())
}
