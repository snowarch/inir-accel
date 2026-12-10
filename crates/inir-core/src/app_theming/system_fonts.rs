use super::{Paths, command_path, config, files, lock_for, targets::Target};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn checked(command: &mut Command) -> io::Result<()> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{:?}: {status}",
            command.get_program()
        )))
    }
}

fn bundled_fonts(p: &Paths) -> io::Result<()> {
    let payload = p
        .colors
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| io::Error::other("missing shell root"))?;
    if ["INIR_NO_CLI", "INIR_INTEGRATION_LEGACY"]
        .into_iter()
        .all(|key| env::var_os(key).is_none_or(|v| v.is_empty()))
    {
        let candidates = env::var_os("INIR_CLI")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .into_iter()
            .chain([
                p.data.join("inir/cli/inir"),
                PathBuf::from("/usr/local/lib/inir/inir"),
                PathBuf::from("/usr/lib/inir/inir"),
            ]);
        for cli in candidates {
            let probe = Command::new(&cli)
                .args(["cli", "integration", "--probe"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            if probe.is_ok_and(|o| o.status.success() && o.stdout == b"integration-v1\n") {
                return checked(
                    Command::new(cli)
                        .args(["cli", "integration", "bundled-fonts"])
                        .arg(payload),
                );
            }
        }
    }
    let fallback = if p.native_payload() {
        payload.join("scripts/lib/link-bundled-fonts.sh")
    } else {
        p.colors.join("link-bundled-fonts.sh")
    };
    checked(&mut Command::new(fallback))
}

fn replace_lines(text: &str, prefix: &str, value: &str, gtk: bool) -> String {
    let mut output = String::with_capacity(text.len() + value.len());
    let mut found = false;
    for line in text.split_inclusive('\n') {
        if line.starts_with(prefix) {
            found = true;
            output.push_str(prefix);
            output.push_str(value);
            if line.ends_with("\r\n") {
                output.push_str("\r\n");
            } else if line.ends_with('\n') {
                output.push('\n');
            }
        } else {
            output.push_str(line);
        }
    }
    if found {
        return output;
    }
    if gtk {
        return crate::inifile::set(text, "Settings", "gtk-font-name", value);
    }
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(prefix);
    output.push_str(value);
    output.push('\n');
    output
}

fn edit(
    path: &Path,
    prefix: &str,
    value: &str,
    gtk: bool,
    pending: Option<&Path>,
) -> io::Result<()> {
    let old = files::read(path)?;
    let Some(data) = old.as_deref() else {
        return Ok(());
    };
    let text = std::str::from_utf8(data).map_err(io::Error::other)?;
    let output = replace_lines(text, prefix, value, gtk);
    if output.as_bytes() != data {
        if let Some(pending) = pending {
            files::put(pending, b"pending\n")?;
        }
    }
    files::write(path, &old, output.as_bytes())?;
    Ok(())
}

fn quoted_variant(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn record(failed: &mut bool, result: io::Result<()>) {
    if let Err(err) = result {
        *failed = true;
        eprintln!("sync-system-fonts: {err}");
    }
}

fn run(p: &Paths, main: &str, mono: &str, size: u32) -> io::Result<()> {
    fs::create_dir_all(&p.generated)?;
    let _guard = lock_for(&p.generated.join("app-theme.lock"), Duration::from_secs(15))?;
    let mut failed = false;
    record(&mut failed, bundled_fonts(p));

    let main_font = format!("{main} {size}");
    let mono_font = format!("{mono} {size}");
    if let Some(bin) = command_path("gsettings") {
        for (key, value) in [
            ("font-name", &main_font),
            ("monospace-font-name", &mono_font),
        ] {
            record(
                &mut failed,
                checked(Command::new(&bin).args([
                    "set",
                    "org.gnome.desktop.interface",
                    key,
                    &quoted_variant(value),
                ])),
            );
        }
    }

    let pending = p.generated.join("font-theme.pending");
    record(
        &mut failed,
        edit(
            &p.config.join("gtk-3.0/settings.ini"),
            "gtk-font-name=",
            &main_font,
            true,
            Some(&pending),
        ),
    );
    record(
        &mut failed,
        edit(
            &p.config.join("gtk-4.0/settings.ini"),
            "gtk-font-name=",
            &main_font,
            true,
            None,
        ),
    );
    let escaped = main.replace('\\', "\\\\").replace('"', "\\\"");
    record(
        &mut failed,
        edit(
            &p.config.join("xsettingsd/xsettingsd.conf"),
            "Gtk/FontName ",
            &format!("\"{escaped},  {size}\""),
            false,
            None,
        ),
    );

    if let Some(bin) = command_path("kwriteconfig6") {
        let main = format!("{main},{size},-1,5,50,0,0,0,0,0");
        let mono = format!("{mono},{size},-1,5,50,0,0,0,0,0");
        for (key, value) in [
            ("font", &main),
            ("menuFont", &main),
            ("toolBarFont", &main),
            ("fixed", &mono),
        ] {
            record(
                &mut failed,
                checked(Command::new(&bin).args([
                    "--file",
                    "kdeglobals",
                    "--group",
                    "General",
                    "--key",
                    key,
                    value,
                ])),
            );
        }
    }

    let old = files::read(&pending)?;
    if old.is_some() {
        let cfg = config(&p.config_file)?;
        let mut media_failed = false;
        for target in [Target::Steam, Target::Pear, Target::Spicetify] {
            record(&mut media_failed, target.run(p, &cfg));
        }
        if !failed && !media_failed {
            files::remove(&pending, &old)?;
        }
        failed |= media_failed;
    }
    if failed {
        Err(io::Error::other("one or more font updates failed"))
    } else {
        Ok(())
    }
}

pub(super) fn run_cli(args: &[String]) -> i32 {
    if args == ["--capability"] {
        println!("sync-system-fonts-native-v1");
        return 0;
    }
    let [root, main, mono, size] = args else {
        return 2;
    };
    let Ok(size) = size.parse::<u32>() else {
        return 2;
    };
    if size == 0
        || [main, mono]
            .into_iter()
            .any(|font| font.is_empty() || font.chars().any(char::is_control))
    {
        return 2;
    }
    match Paths::new(PathBuf::from(root)).and_then(|p| run(&p, main, mono, size)) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("sync-system-fonts: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{quoted_variant, replace_lines};

    #[test]
    fn preserves_other_settings_and_noop_bytes() {
        let input = "[Settings]\r\n# personal\r\ngtk-font-name=Inter 11\r\n\r\n";
        assert_eq!(
            replace_lines(input, "gtk-font-name=", "Inter 11", true),
            input
        );
        assert_eq!(
            replace_lines(input, "gtk-font-name=", "Geist 12", true),
            input.replace("Inter 11", "Geist 12")
        );
        assert_eq!(
            replace_lines(
                "[Settings]\n# mine\n[Other]\nA=1\n",
                "gtk-font-name=",
                "Inter 11",
                true
            ),
            "[Settings]\n# mine\ngtk-font-name=Inter 11\n[Other]\nA=1\n"
        );
        assert_eq!(
            replace_lines(
                "Gtk/FontName \"Old,  11\"\nGtk/FontName \"Old,  11\"",
                "Gtk/FontName ",
                "\"New,  12\"",
                false
            ),
            "Gtk/FontName \"New,  12\"\nGtk/FontName \"New,  12\""
        );
        assert_eq!(quoted_variant("O'Neil\\Sans 11"), "'O\\'Neil\\\\Sans 11'");
    }
}
