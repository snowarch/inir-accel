use serde_json::Value as Json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use toml_edit::{DocumentMut, InlineTable, Item, TableLike, Value};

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
    if !table.contains_key(key) {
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
        _ => return Err("Expected read or set <key> <value-json>".into()),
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
}
