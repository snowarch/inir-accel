use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub(crate) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!("nonregular theme file {path:?}")));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

pub(crate) fn unchanged(path: &Path, old: &Option<Vec<u8>>) -> io::Result<()> {
    if &read(path)? != old {
        return Err(io::Error::other(format!("theme file changed during update: {path:?}")));
    }
    Ok(())
}

pub(crate) fn write(path: &Path, old: &Option<Vec<u8>>, data: &[u8]) -> io::Result<bool> {
    if old.as_deref() == Some(data) {
        unchanged(path, old)?;
        return Ok(false);
    }
    fs::create_dir_all(path.parent().ok_or_else(|| io::Error::other("missing parent"))?)?;
    super::atomic_write_checked(path, data, || unchanged(path, old))?;
    Ok(true)
}

pub(crate) fn put(path: &Path, data: &[u8]) -> io::Result<bool> {
    write(path, &read(path)?, data)
}

pub(super) fn generated(path: &Path, data: &[u8]) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            let target = fs::read_link(path)?;
            super::atomic_write_checked_links(
                path,
                data,
                || {
                    let now = fs::symlink_metadata(path)?;
                    if now.dev() != meta.dev() || now.ino() != meta.ino() || fs::read_link(path)? != target {
                        return Err(io::Error::other("generated theme link changed during update"));
                    }
                    Ok(())
                },
                true,
            )?;
            return Ok(true);
        }
    }
    put(path, data)
}

pub(crate) fn remove(path: &Path, old: &Option<Vec<u8>>) -> io::Result<()> {
    unchanged(path, old)?;
    if old.is_some() {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn json_object(bytes: &[u8]) -> io::Result<serde_json::Value> {
    let clean = crate::vscode::strip_jsonc_comments(&crate::vscode::strip_jsonc_comments(bytes));
    let value: serde_json::Value = serde_json::from_slice(&clean)?;
    if !value.is_object() {
        return Err(io::Error::other("expected a JSON object"));
    }
    Ok(value)
}

pub(super) fn render_template(mut text: &str, values: &std::collections::BTreeMap<String, String>) -> io::Result<String> {
    let mut out = String::with_capacity(text.len());
    while let Some(start) = text.find("${") {
        out.push_str(&text[..start]);
        let rest = &text[start + 2..];
        let end = rest.find('}').ok_or_else(|| io::Error::other("unterminated template field"))?;
        let key = &rest[..end];
        let value = values
            .get(key)
            .ok_or_else(|| io::Error::other(format!("unresolved template field {key}")))?;
        out.push_str(value);
        text = &rest[end + 1..];
    }
    out.push_str(text);
    Ok(out)
}

pub(crate) fn value_set(root: &mut serde_json::Value, keys: &[&str], value: serde_json::Value) -> io::Result<()> {
    let Some((key, tail)) = keys.split_first() else {
        *root = value;
        return Ok(());
    };
    if root.is_null() {
        *root = serde_json::json!({});
    }
    let map = root
        .as_object_mut()
        .ok_or_else(|| io::Error::other(format!("expected object for {key}")))?;
    value_set(map.entry((*key).to_owned()).or_insert(serde_json::Value::Null), tail, value)
}

pub(crate) fn json_set(bytes: &[u8], key: &str, value: Option<&serde_json::Value>) -> io::Result<Vec<u8>> {
    let parsed = json_object(bytes)?;
    let mut masked = bytes.to_vec();
    let mut i = 0;
    let mut quoted = false;
    while i < masked.len() {
        if masked[i] == b'"' {
            quoted = !quoted;
        } else if quoted && masked[i] == b'\\' {
            i += 1;
        } else if !quoted && masked.get(i..i + 2) == Some(b"//") {
            while i < masked.len() && masked[i] != b'\n' {
                masked[i] = b' ';
                i += 1;
            }
            continue;
        } else if !quoted && masked.get(i..i + 2) == Some(b"/*") {
            masked[i..i + 2].fill(b' ');
            i += 2;
            while i + 1 < masked.len() && &masked[i..i + 2] != b"*/" {
                masked[i] = b' ';
                i += 1;
            }
            if i + 1 >= masked.len() {
                return Err(io::Error::other("unterminated JSON comment"));
            }
            masked[i..i + 2].fill(b' ');
            i += 2;
            continue;
        }
        i += 1;
    }
    let mut fields = Vec::new();
    let mut pos = masked.iter().position(|b| *b == b'{').unwrap() + 1;
    loop {
        while masked.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        if masked.get(pos) == Some(&b'}') {
            break;
        }
        let start = pos;
        pos += 1;
        while pos < masked.len() {
            if masked[pos] == b'\\' {
                pos += 2;
                continue;
            }
            if masked[pos] == b'"' {
                pos += 1;
                break;
            }
            pos += 1;
        }
        let name: String = serde_json::from_slice(&masked[start..pos])?;
        while masked.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        pos += 1;
        while masked.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        let value_start = pos;
        let mut depth = 0;
        let mut quoted = false;
        while pos < masked.len() {
            let b = masked[pos];
            if quoted {
                if b == b'\\' {
                    pos += 2;
                    continue;
                }
                if b == b'"' {
                    quoted = false;
                }
            } else {
                match b {
                    b'"' => quoted = true,
                    b'[' | b'{' => depth += 1,
                    b']' => depth -= 1,
                    b'}' if depth > 0 => depth -= 1,
                    b',' | b'}' if depth == 0 => break,
                    _ => {}
                }
            }
            pos += 1;
        }
        let mut end = pos;
        while end > value_start && masked[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let comma = masked.get(pos) == Some(&b',');
        fields.push((name, start, value_start, end, pos, comma));
        if !comma {
            break;
        }
        pos += 1;
    }
    let matches: Vec<_> = fields.iter().enumerate().filter(|(_, f)| f.0 == key).collect();
    if matches.len() > 1 {
        return Err(io::Error::other(format!("duplicate JSON key {key}")));
    }
    if parsed.get(key) == value {
        return Ok(bytes.to_vec());
    }
    let mut out = bytes.to_vec();
    if let Some((index, field)) = matches.first() {
        if let Some(value) = value {
            out.splice(field.2..field.3, serde_json::to_vec(value)?);
        } else {
            let start = if !field.5 && *index > 0 { fields[index - 1].4 } else { field.1 };
            let end = if field.5 { field.4 + 1 } else { field.3 };
            out.drain(start..end);
        }
    } else if let Some(value) = value {
        let close = masked.iter().rposition(|b| *b == b'}').unwrap();
        let separator = if fields.last().is_some_and(|f| !f.5) { "," } else { "" };
        let addition = format!(
            "{separator}\n  {}: {}\n",
            serde_json::to_string(key)?,
            serde_json::to_string(value)?
        );
        out.splice(close..close, addition.bytes());
    }
    json_object(&out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn template_values_remain_literal() {
        let values = std::collections::BTreeMap::from([("FONT".into(), "A ${COLOR} & \\font".into()), ("COLOR".into(), "#abcdef".into())]);
        assert_eq!(
            render_template("${FONT}: ${COLOR}\n", &values).unwrap(),
            "A ${COLOR} & \\font: #abcdef\n"
        );
        assert!(render_template("${missing}", &values).is_err());
        assert!(render_template("${COLOR", &values).is_err());
    }

    #[test]
    fn json_edits_preserve_personal_text_and_comments() {
        let original = b"{\n // keep\n \"personal\": [1, /* keep */],\n \"theme\": \"old\",\n}\n";
        let changed = json_set(original, "theme", Some(&json!("new"))).unwrap();
        assert_eq!(changed, String::from_utf8_lossy(original).replace("\"old\"", "\"new\"").as_bytes());
        assert_eq!(json_set(&changed, "theme", Some(&json!("new"))).unwrap(), changed);
        let removed = json_set(&changed, "theme", None).unwrap();
        assert!(String::from_utf8_lossy(&removed).contains("// keep"));
        assert_eq!(json_object(&removed).unwrap(), json!({"personal":[1]}));
        let added = json_set(b"{\"a\":{\"url\":\"https://test\"}}", "theme", Some(&json!("new"))).unwrap();
        assert_eq!(json_object(&added).unwrap()["theme"], "new");
        assert!(json_set(b"{\"theme\":0,\"theme\":1}", "theme", Some(&json!(2))).is_err());
    }
}
