use serde_json::Value as Json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

fn scalar(json: Json) -> Result<Value, String> {
    match json {
        Json::Bool(v) => Ok(v.into()),
        Json::String(v) => Ok(v.into()),
        Json::Number(v) => {
            if let Some(n) = v.as_i64() { Ok(n.into()) }
            else if let Some(n) = v.as_f64().filter(|n| n.is_finite()) { Ok(n.into()) }
            else { Err("Invalid number".into()) }
        }
        _ => Err("Expected a scalar setting".into()),
    }
}

fn put(table: &mut dyn TableLike, keys: &[&str], mut value: Value) -> Result<(), String> {
    let (key, rest) = keys.split_first().ok_or("Empty key")?;
    if rest.is_empty() {
        if let Some(old) = table.get(key) {
            let old = old.as_value().filter(|v| !v.is_array() && !v.is_inline_table()).ok_or("Setting is not a scalar")?;
            *value.decor_mut() = old.decor().clone();
        }
        table.insert(key, Item::Value(value));
        return Ok(());
    }
    // Choosing a layout by name takes the place of a keymap written out as XKB text.
    let written_out = *key == "keymap" && rest[0] == "rmlvo" && table.get(key).is_some_and(Item::is_str);
    if written_out || !table.contains_key(key) {
        table.insert(key, Item::Value(Value::InlineTable(InlineTable::new())));
    }
    let child = table.get_mut(key).and_then(Item::as_table_like_mut).ok_or("Setting parent is not a table")?;
    put(child, rest, value)
}

fn edit(text: &str, key: &str, json: Json) -> Result<String, String> {
    let keys: Vec<_> = key.split('.').collect();
    if keys.iter().any(|k| k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
        return Err("Invalid setting path".into());
    }
    let mut doc = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    put(doc.as_table_mut(), &keys, scalar(json)?)?;
    let result = doc.to_string();
    result.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    Ok(result)
}

fn output_fields<'a>(key: &'a str, value: &str) -> Result<Vec<(Vec<&'a str>, Value)>, String> {
    let invalid = || "Invalid Jay output setting".to_string();
    match key {
        "tearing" | "vrr" if matches!(value, "never" | "always" | "variant1" | "variant2" | "variant3") => Ok(vec![(vec![key, "mode"], value.into())]),
        "scale" => {
            let scale = value.parse::<f64>().map_err(|_| invalid())?;
            if !scale.is_finite() || scale <= 0.0 { return Err(invalid()); }
            Ok(vec![(vec![key], scale.into())])
        }
        "transform" if matches!(value, "none" | "rotate-90" | "rotate-180" | "rotate-270" | "flip" | "flip-rotate-90" | "flip-rotate-180" | "flip-rotate-270") => Ok(vec![(vec![key], value.into())]),
        "mode" => {
            let (size, rate) = value.split_once('@').ok_or_else(invalid)?;
            let (width, height) = size.split_once('x').ok_or_else(invalid)?;
            let width = width.parse::<u32>().map_err(|_| invalid())?;
            let height = height.parse::<u32>().map_err(|_| invalid())?;
            let rate = rate.parse::<f64>().map_err(|_| invalid())?;
            if width == 0 || height == 0 || !rate.is_finite() || rate <= 0.0 { return Err(invalid()); }
            Ok(vec![(vec![key, "width"], i64::from(width).into()), (vec![key, "height"], i64::from(height).into()), (vec![key, "refresh-rate"], rate.into())])
        }
        _ => Err(invalid()),
    }
}

fn edit_output(text: &str, connector: &str, serial: &str, policy: &str, mode: &str) -> Result<String, String> {
    if connector.is_empty() { return Err("Missing Jay output connector".into()); }
    let fields = output_fields(policy, mode)?;
    let (field, identity) = if serial.is_empty() { ("connector", connector) } else { ("serial-number", serial) };
    let matches = |rule: &dyn TableLike| rule.get("match").and_then(Item::as_table_like).is_some_and(|m| m.len() == 1 && m.get(field).and_then(Item::as_str) == Some(identity));
    let mut matcher = InlineTable::new();
    matcher.insert(field, identity.into());
    let mut doc = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    if !doc.as_table().contains_key("outputs") {
        doc["outputs"] = Item::ArrayOfTables(ArrayOfTables::new());
    }
    let outputs = &mut doc["outputs"];
    if let Some(tables) = outputs.as_array_of_tables_mut() {
        if !tables.iter().last().is_some_and(|rule| matches(rule)) {
            let mut rule = Table::new();
            rule.insert("match", Item::Value(Value::InlineTable(matcher)));
            tables.push(rule);
        }
        let index = tables.len() - 1;
        let rule = tables.get_mut(index).unwrap();
        for (path, value) in fields { put(rule, &path, value)?; }
    } else if let Some(array) = outputs.as_array_mut() {
        if !array.iter().last().and_then(Value::as_inline_table).is_some_and(|rule| matches(rule)) {
            let mut rule = InlineTable::new();
            rule.insert("match", Value::InlineTable(matcher));
            array.push(Value::InlineTable(rule));
        }
        let index = array.len() - 1;
        let rule = array.get_mut(index).and_then(Value::as_inline_table_mut).ok_or("Invalid output rule")?;
        for (path, value) in fields { put(rule, &path, value)?; }
    } else {
        return Err("Jay outputs must be an array of rules".into());
    }
    let next = doc.to_string();
    next.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    Ok(next)
}

fn write(path: &Path, original: &str, next: &str) -> Result<(), String> {
    if original == next { return Ok(()); }
    let mode = fs::metadata(path).map_err(|e| e.to_string())?.permissions().mode() & 0o777;
    let tmp = path.with_file_name(format!(".inir-jay-config-{}", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(next.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
        if fs::read_to_string(path).map_err(|e| e.to_string())? != original {
            return Err("Jay's configuration changed while editing; try again".into());
        }
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result
}

fn execute(args: &[String]) -> Result<(), String> {
    let [command, file, rest @ ..] = args else { return Err("Expected read or set and a config file".into()); };
    let path = fs::canonicalize(file).map_err(|e| e.to_string())?;
    let original = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let next = match (command.as_str(), rest) {
        ("read", []) => original,
        ("set", [key, json]) => {
            let next = edit(&original, key, serde_json::from_str(json).map_err(|e| e.to_string())?)?;
            write(&path, &original, &next)?;
            next
        }
        ("set-output", [connector, serial, policy, mode]) => {
            let next = edit_output(&original, connector, serial, policy, mode)?;
            write(&path, &original, &next)?;
            next
        }
        _ => return Err("Expected read, set <key> <value-json> or set-output <connector> <serial> <policy> <mode>".into()),
    };
    let table = next.parse::<toml::Table>().map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string(&table).map_err(|e| e.to_string())?);
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    match execute(args) {
        Ok(()) => 0,
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_unrelated_config_and_inline_comments() {
        let original = "# personal\nshow-bar = false\nrepeat-rate = { rate = 50, delay = 250 }\n\n[theme]\nborder-width = 25 # space\n\n[[windows]]\nmatch.app-id = 'firefox'\n";
        let next = edit(original, "theme.border-width", 12.into()).unwrap();
        assert_eq!(next, original.replace("25 # space", "12 # space"));
        let next = edit(&next, "repeat-rate.rate", 40.into()).unwrap();
        assert!(next.contains("repeat-rate = { rate = 40, delay = 250 }"));
        assert!(next.contains("[[windows]]\nmatch.app-id = 'firefox'"));
    }

    #[test]
    fn creates_missing_nested_keys_and_rejects_invalid_parents() {
        let next = edit("show-bar = false\n", "theme.container-borders", "full".into()).unwrap();
        let table = next.parse::<toml::Table>().unwrap();
        assert_eq!(table["theme"]["container-borders"].as_str(), Some("full"));
        assert!(edit("theme = false\n", "theme.border-width", 2.into()).is_err());
        assert!(edit("[theme\n", "theme.border-width", 2.into()).is_err());
    }

    #[test]
    fn a_layout_replaces_a_written_out_keymap() {
        let next = edit("keymap = \"\"\"\nxkb_keymap {}\n\"\"\"\nauto-reload = true\n", "keymap.rmlvo.layout", "us,es".into()).unwrap();
        assert_eq!(next, "keymap = { rmlvo = { layout = \"us,es\" } }\nauto-reload = true\n");
        let next = edit(&next, "keymap.rmlvo.options", "grp:alt_shift_toggle".into()).unwrap();
        assert!(next.contains("layout = \"us,es\"") && next.contains("options = \"grp:alt_shift_toggle\""));
    }

    #[test]
    fn output_policies_preserve_other_rules() {
        for original in ["show-bar = false\n", "outputs = [{ match.connector = 'DP-1', scale = 1.25 }]\n", "[[outputs]]\nmatch.manufacturer = 'GSM'\ntearing.mode = 'always' # broad\n"] {
            let next = edit_output(original, "HDMI-A-2", "monitor-123", "tearing", "never").unwrap();
            let next = edit_output(&next, "HDMI-A-2", "monitor-123", "vrr", "always").unwrap();
            let next = edit_output(&next, "HDMI-A-2", "monitor-123", "tearing", "variant3").unwrap();
            let table = next.parse::<toml::Table>().unwrap();
            let rules = table["outputs"].as_array().unwrap();
            assert_eq!(rules.len(), if original.contains("outputs") { 2 } else { 1 });
            let rule = rules.last().unwrap();
            assert_eq!(rule["match"]["serial-number"].as_str(), Some("monitor-123"));
            assert_eq!(rule["tearing"]["mode"].as_str(), Some("variant3"));
            assert_eq!(rule["vrr"]["mode"].as_str(), Some("always"));
        }
        assert!(edit_output("", "HDMI-A-2", "", "tearing", "invalid").is_err());
    }

    #[test]
    fn geometry_preserves_rules_and_exact_refresh_rate() {
        for original in ["[[outputs]]\nmatch.connector = 'DP-1'\nscale = 2.0 # other display\n", "outputs = [{ match.connector = 'DP-1', scale = 2.0 }]\n"] {
            let next = edit_output(original, "HDMI-A-2", "serial", "mode", "1920x1080@74.973").unwrap();
            let next = edit_output(&next, "HDMI-A-2", "serial", "scale", "1.25").unwrap();
            let next = edit_output(&next, "HDMI-A-2", "serial", "transform", "flip-rotate-90").unwrap();
            let table = next.parse::<toml::Table>().unwrap();
            let rules = table["outputs"].as_array().unwrap();
            assert_eq!(rules.len(), 2);
            assert_eq!(rules[0]["scale"].as_float(), Some(2.0));
            assert_eq!(rules[1]["mode"]["width"].as_integer(), Some(1920));
            assert_eq!(rules[1]["mode"]["refresh-rate"].as_float(), Some(74.973));
            assert_eq!(rules[1]["scale"].as_float(), Some(1.25));
            assert_eq!(rules[1]["transform"].as_str(), Some("flip-rotate-90"));
        }
        for (key, value) in [("mode", "0x1080@60"), ("mode", "1920x1080@NaN"), ("scale", "0"), ("scale", "inf"), ("transform", "invalid")] {
            assert!(edit_output("", "DP-1", "", key, value).is_err());
        }
    }
}
