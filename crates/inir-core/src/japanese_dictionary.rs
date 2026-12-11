//! Local Yomitan dictionary index. Keep the existing SQLite schema and JSON contract.
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS dictionaries (
            id INTEGER PRIMARY KEY,
            title TEXT NOT NULL UNIQUE,
            revision TEXT NOT NULL DEFAULT '',
            format INTEGER,
            source_path TEXT NOT NULL DEFAULT '',
            imported_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS terms (
            id INTEGER PRIMARY KEY,
            dictionary_id INTEGER NOT NULL REFERENCES dictionaries(id) ON DELETE CASCADE,
            expression TEXT NOT NULL,
            reading TEXT NOT NULL DEFAULT '',
            definition_tags TEXT NOT NULL DEFAULT '',
            rules TEXT NOT NULL DEFAULT '',
            score REAL NOT NULL DEFAULT 0,
            glossary_json TEXT NOT NULL,
            sequence INTEGER NOT NULL DEFAULT -1,
            term_tags TEXT NOT NULL DEFAULT ''
        );
        CREATE INDEX IF NOT EXISTS terms_expression_idx ON terms(expression);
        CREATE INDEX IF NOT EXISTS terms_reading_idx ON terms(reading);
        CREATE TABLE IF NOT EXISTS term_meta (
            id INTEGER PRIMARY KEY,
            dictionary_id INTEGER NOT NULL REFERENCES dictionaries(id) ON DELETE CASCADE,
            expression TEXT NOT NULL,
            meta_type TEXT NOT NULL,
            data_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS term_meta_expression_idx ON term_meta(expression, meta_type);
        CREATE TABLE IF NOT EXISTS kanji (
            id INTEGER PRIMARY KEY,
            dictionary_id INTEGER NOT NULL REFERENCES dictionaries(id) ON DELETE CASCADE,
            character TEXT NOT NULL,
            onyomi TEXT NOT NULL DEFAULT '',
            kunyomi TEXT NOT NULL DEFAULT '',
            tags TEXT NOT NULL DEFAULT '',
            meanings_json TEXT NOT NULL,
            stats_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS kanji_character_idx ON kanji(character);
"#;
const KANA: &[(&str, &str)] = &[
    ("あ", "a"),
    ("い", "i"),
    ("う", "u"),
    ("え", "e"),
    ("お", "o"),
    ("か", "ka"),
    ("き", "ki"),
    ("く", "ku"),
    ("け", "ke"),
    ("こ", "ko"),
    ("さ", "sa"),
    ("し", "shi"),
    ("す", "su"),
    ("せ", "se"),
    ("そ", "so"),
    ("た", "ta"),
    ("ち", "chi"),
    ("つ", "tsu"),
    ("て", "te"),
    ("と", "to"),
    ("な", "na"),
    ("に", "ni"),
    ("ぬ", "nu"),
    ("ね", "ne"),
    ("の", "no"),
    ("は", "ha"),
    ("ひ", "hi"),
    ("ふ", "fu"),
    ("へ", "he"),
    ("ほ", "ho"),
    ("ま", "ma"),
    ("み", "mi"),
    ("む", "mu"),
    ("め", "me"),
    ("も", "mo"),
    ("や", "ya"),
    ("ゆ", "yu"),
    ("よ", "yo"),
    ("ら", "ra"),
    ("り", "ri"),
    ("る", "ru"),
    ("れ", "re"),
    ("ろ", "ro"),
    ("わ", "wa"),
    ("を", "o"),
    ("ん", "n"),
    ("が", "ga"),
    ("ぎ", "gi"),
    ("ぐ", "gu"),
    ("げ", "ge"),
    ("ご", "go"),
    ("ざ", "za"),
    ("じ", "ji"),
    ("ず", "zu"),
    ("ぜ", "ze"),
    ("ぞ", "zo"),
    ("だ", "da"),
    ("ぢ", "ji"),
    ("づ", "zu"),
    ("で", "de"),
    ("ど", "do"),
    ("ば", "ba"),
    ("び", "bi"),
    ("ぶ", "bu"),
    ("べ", "be"),
    ("ぼ", "bo"),
    ("ぱ", "pa"),
    ("ぴ", "pi"),
    ("ぷ", "pu"),
    ("ぺ", "pe"),
    ("ぽ", "po"),
    ("きゃ", "kya"),
    ("きゅ", "kyu"),
    ("きょ", "kyo"),
    ("しゃ", "sha"),
    ("しゅ", "shu"),
    ("しょ", "sho"),
    ("ちゃ", "cha"),
    ("ちゅ", "chu"),
    ("ちょ", "cho"),
    ("にゃ", "nya"),
    ("にゅ", "nyu"),
    ("にょ", "nyo"),
    ("ひゃ", "hya"),
    ("ひゅ", "hyu"),
    ("ひょ", "hyo"),
    ("みゃ", "mya"),
    ("みゅ", "myu"),
    ("みょ", "myo"),
    ("りゃ", "rya"),
    ("りゅ", "ryu"),
    ("りょ", "ryo"),
    ("ぎゃ", "gya"),
    ("ぎゅ", "gyu"),
    ("ぎょ", "gyo"),
    ("じゃ", "ja"),
    ("じゅ", "ju"),
    ("じょ", "jo"),
    ("びゃ", "bya"),
    ("びゅ", "byu"),
    ("びょ", "byo"),
    ("ぴゃ", "pya"),
    ("ぴゅ", "pyu"),
    ("ぴょ", "pyo"),
];
const INFLECTIONS: &[(&str, &str, &str, &str)] = &[
    ("ませんでした", "る", "polite negative past", "v1"),
    ("ません", "る", "polite negative", "v1"),
    ("ました", "る", "polite past", "v1"),
    ("ます", "る", "polite", "v1"),
    ("なかった", "る", "negative past", "v1"),
    ("ない", "る", "negative", "v1"),
    ("られた", "る", "potential/passive past", "v1"),
    ("られる", "る", "potential/passive", "v1"),
    ("させた", "る", "causative past", "v1"),
    ("させる", "る", "causative", "v1"),
    ("て", "る", "te-form", "v1"),
    ("た", "る", "past", "v1"),
    ("くなかった", "い", "negative past", "adj-i"),
    ("くない", "い", "negative", "adj-i"),
    ("かった", "い", "past", "adj-i"),
    ("いました", "う", "polite", "v5"),
    ("きました", "く", "polite", "v5"),
    ("ぎました", "ぐ", "polite", "v5"),
    ("しました", "す", "polite", "v5"),
    ("ちました", "つ", "polite", "v5"),
    ("にました", "ぬ", "polite", "v5"),
    ("びました", "ぶ", "polite", "v5"),
    ("みました", "む", "polite", "v5"),
    ("りました", "る", "polite", "v5"),
    ("います", "う", "polite", "v5"),
    ("きます", "く", "polite", "v5"),
    ("ぎます", "ぐ", "polite", "v5"),
    ("します", "す", "polite", "v5"),
    ("ちます", "つ", "polite", "v5"),
    ("にます", "ぬ", "polite", "v5"),
    ("びます", "ぶ", "polite", "v5"),
    ("みます", "む", "polite", "v5"),
    ("ります", "る", "polite", "v5"),
    ("わなかった", "う", "negative", "v5"),
    ("かなかった", "く", "negative", "v5"),
    ("がなかった", "ぐ", "negative", "v5"),
    ("さなかった", "す", "negative", "v5"),
    ("たなかった", "つ", "negative", "v5"),
    ("ななかった", "ぬ", "negative", "v5"),
    ("ばなかった", "ぶ", "negative", "v5"),
    ("まなかった", "む", "negative", "v5"),
    ("らなかった", "る", "negative", "v5"),
    ("わない", "う", "negative", "v5"),
    ("かない", "く", "negative", "v5"),
    ("がない", "ぐ", "negative", "v5"),
    ("さない", "す", "negative", "v5"),
    ("たない", "つ", "negative", "v5"),
    ("なない", "ぬ", "negative", "v5"),
    ("ばない", "ぶ", "negative", "v5"),
    ("まない", "む", "negative", "v5"),
    ("らない", "る", "negative", "v5"),
    ("った", "う", "past/te-form", "v5"),
    ("った", "つ", "past/te-form", "v5"),
    ("った", "る", "past/te-form", "v5"),
    ("いた", "く", "past/te-form", "v5"),
    ("いだ", "ぐ", "past/te-form", "v5"),
    ("した", "す", "past/te-form", "v5"),
    ("んだ", "ぬ", "past/te-form", "v5"),
    ("んだ", "ぶ", "past/te-form", "v5"),
    ("んだ", "む", "past/te-form", "v5"),
    ("って", "う", "past/te-form", "v5"),
    ("って", "つ", "past/te-form", "v5"),
    ("って", "る", "past/te-form", "v5"),
    ("いて", "く", "past/te-form", "v5"),
    ("いで", "ぐ", "past/te-form", "v5"),
    ("して", "す", "past/te-form", "v5"),
    ("んで", "ぬ", "past/te-form", "v5"),
    ("んで", "ぶ", "past/te-form", "v5"),
    ("んで", "む", "past/te-form", "v5"),
];
const IRREGULAR: &[(&str, &str)] = &[
    ("しました", "する"),
    ("します", "する"),
    ("して", "する"),
    ("した", "する"),
    ("しない", "する"),
    ("しなかった", "する"),
    ("きました", "来る"),
    ("きます", "来る"),
    ("きた", "来る"),
    ("きて", "来る"),
    ("こない", "来る"),
    ("来ました", "来る"),
    ("来ます", "来る"),
    ("来た", "来る"),
    ("来て", "来る"),
    ("来ない", "来る"),
];

fn home_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback)
        })
}
fn connect(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    db.execute_batch(SCHEMA)?;
    Ok(db)
}
fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    }
}
fn decoded(s: String, fallback: Value) -> Value {
    serde_json::from_str(&s).unwrap_or(fallback)
}
fn words(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}
fn array(v: &Value, min: usize) -> Result<&Vec<Value>> {
    v.as_array()
        .filter(|a| a.len() >= min)
        .ok_or_else(|| "malformed dictionary entry".into())
}
fn read_bank(archive: &mut zip::ZipArchive<File>, name: &str) -> Result<Value> {
    let mut entry = archive.by_name(name)?;
    // Bound a single bank, not the dictionary size. Never unpack arbitrary paths.
    const MAX: u64 = 256 * 1024 * 1024;
    if entry.size() > MAX {
        return Err(format!("dictionary bank too large: {name}").into());
    }
    let mut bytes = Vec::new();
    entry.by_ref().take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err(format!("dictionary bank too large: {name}").into());
    }
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
    )?)
}
fn import_dictionary(db: &mut Connection, path: &Path) -> Result<Value> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    let mut names: Vec<String> = archive
        .file_names()
        .map(|name| name.map(|s| s.into_owned()))
        .collect::<std::result::Result<_, _>>()?;
    names.sort_by_key(|n| (n.matches('/').count(), n.len(), n.clone()));
    let index_name = names
        .iter()
        .find(|n| n.as_str() == "index.json" || n.ends_with("/index.json"))
        .ok_or("not a Yomitan dictionary: index.json is missing")?
        .clone();
    let index = read_bank(&mut archive, &index_name)?;
    let title = text(&index["title"]).trim().to_owned();
    if title.is_empty() {
        return Err("dictionary index has no title".into());
    }
    let revision = text(&index["revision"]);
    let format = index
        .get("format")
        .or_else(|| index.get("version"))
        .and_then(Value::as_i64);
    let mut banks: Vec<(usize, u64, String)> = Vec::new();
    for name in names {
        let leaf = name.rsplit('/').next().unwrap_or(&name);
        for (kind, prefix) in ["term_bank_", "term_meta_bank_", "kanji_bank_"]
            .into_iter()
            .enumerate()
        {
            if let Some(n) = leaf
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                banks.push((kind, n, name.clone()));
            }
        }
    }
    if banks.is_empty() {
        return Err("dictionary archive contains no supported Yomitan banks".into());
    }
    banks.sort();
    let tx = db.transaction()?;
    tx.execute("DELETE FROM dictionaries WHERE title = ?", [&title])?;
    tx.execute("INSERT INTO dictionaries(title,revision,format,source_path,imported_at) VALUES (?,?,?,?,strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
        params![title,revision,format,fs::canonicalize(path)?.to_string_lossy()])?;
    let id = tx.last_insert_rowid();
    let mut counts = [0usize; 3];
    for (kind, _, name) in banks {
        let bank = read_bank(&mut archive, &name)?;
        for raw in array(&bank, 0)? {
            match kind {
                0 => {
                    let a = array(raw, 8)?;
                    let expression = a[0].as_str().ok_or("invalid term expression")?;
                    let reading = a[1].as_str().ok_or("invalid term reading")?;
                    if !a[5].is_array() {
                        return Err("invalid term glossary".into());
                    }
                    let score = a[4]
                        .as_f64()
                        .or_else(|| a[4].as_str().and_then(|s| s.parse().ok()))
                        .unwrap_or(0.0);
                    tx.prepare_cached("INSERT INTO terms(dictionary_id,expression,reading,definition_tags,rules,score,glossary_json,sequence,term_tags) VALUES (?,?,?,?,?,?,?,?,?)")?
                        .execute(params![id,expression,reading,text(&a[2]),text(&a[3]),score,a[5].to_string(),a[6].as_i64().unwrap_or(-1),text(&a[7])])?;
                }
                1 => {
                    let a = array(raw, 3)?;
                    let Some(expression) = a[0].as_str() else {
                        continue;
                    };
                    let Some(meta @ ("freq" | "pitch" | "ipa")) = a[1].as_str() else {
                        continue;
                    };
                    tx.prepare_cached("INSERT INTO term_meta(dictionary_id,expression,meta_type,data_json) VALUES (?,?,?,?)")?
                        .execute(params![id,expression,meta,a[2].to_string()])?;
                }
                _ => {
                    let a = array(raw, 6)?;
                    let character = a[0].as_str().ok_or("invalid kanji character")?;
                    if !a[4].is_array() || !a[5].is_object() {
                        return Err("invalid kanji entry".into());
                    }
                    tx.prepare_cached("INSERT INTO kanji(dictionary_id,character,onyomi,kunyomi,tags,meanings_json,stats_json) VALUES (?,?,?,?,?,?,?)")?
                        .execute(params![id,character,text(&a[1]),text(&a[2]),text(&a[3]),a[4].to_string(),a[5].to_string()])?;
                }
            }
            counts[kind] += 1;
        }
    }
    tx.commit()?;
    Ok(
        json!({"ok":true,"title":title,"revision":revision,"terms":counts[0],"metadata":counts[1],"kanji":counts[2]}),
    )
}

fn romanize_kana(s: &str) -> String {
    let chars: Vec<char> = s
        .chars()
        .map(|c| {
            if ('ァ'..='ヶ').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect();
    let mut out = String::new();
    let mut geminate = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == 'っ' {
            geminate = true;
            i += 1;
            continue;
        }
        let pair: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        let mut roma = c.to_string();
        if i + 1 < chars.len()
            && let Some((_, r)) = KANA.iter().find(|(k, _)| *k == pair)
        {
            roma = (*r).to_owned();
            i += 2;
        } else {
            if let Some((_, r)) = KANA.iter().find(|(k, _)| *k == roma) {
                roma = (*r).to_owned();
            }
            i += 1;
        }
        if geminate && let Some(first) = roma.chars().next().filter(|c| c.is_alphabetic()) {
            out.push(first);
            geminate = false;
        }
        out.push_str(&roma);
    }
    out
}
fn deinflect(s: &str) -> Vec<(String, &'static str, &'static str)> {
    let mut out = vec![(s.to_owned(), "", "")];
    let mut seen = HashSet::from([s.to_owned()]);
    for (old, new, reason, expected) in INFLECTIONS {
        if let Some(stem) = s.strip_suffix(old).filter(|s| !s.is_empty()) {
            let base = format!("{stem}{new}");
            if seen.insert(base.clone()) {
                out.push((base, *reason, *expected));
            }
        }
    }
    if let Some((_, base)) = IRREGULAR.iter().find(|(k, _)| *k == s)
        && seen.insert((*base).to_owned())
    {
        out.push(((*base).to_owned(), "irregular", ""));
    }
    out
}
fn structured_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_owned(),
        Value::Array(a) => a
            .iter()
            .map(structured_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        Value::Object(_) if v["tag"] != "rt" => structured_text(&v["content"]),
        Value::Object(_) => String::new(),
        _ => v.to_string(),
    }
}
fn by_role<'a>(v: &'a Value, role: &str, out: &mut Vec<&'a Value>) {
    if let Some(a) = v.as_array() {
        for item in a {
            by_role(item, role, out);
        }
    } else if v.is_object() {
        if v["data"]["content"] == role {
            out.push(&v["content"]);
        } else {
            by_role(&v["content"], role, out);
        }
    }
}
fn display_definitions(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |s: String| {
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        let s = s
            .trim_matches(|c: char| c.is_whitespace() || c == '·' || c == '•')
            .to_owned();
        if !s.is_empty() && seen.insert(s.clone()) && out.len() < 8 {
            out.push(s);
        }
    };
    let entries = v
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(v));
    for e in entries {
        if e["type"] == "structured-content" {
            let mut nodes = Vec::new();
            by_role(&e["content"], "glossary", &mut nodes);
            for n in nodes {
                add(structured_text(n));
            }
            let mut literals = Vec::new();
            by_role(&e["content"], "info-gloss-content", &mut literals);
            if let Some(literal) = literals
                .first()
                .map(|v| structured_text(v))
                .filter(|s| !s.is_empty())
            {
                add(format!("Literally: {literal}"));
            }
        } else {
            add(structured_text(e));
        }
    }
    out
}
fn empty_metadata() -> Value {
    json!({"pitch":[],"frequency":[],"ipa":[]})
}
fn metadata(db: &Connection, expression: &str) -> Result<Value> {
    let mut out = empty_metadata();
    let mut stmt = db.prepare_cached("SELECT m.meta_type,m.data_json,d.title FROM term_meta m JOIN dictionaries d ON d.id=m.dictionary_id WHERE m.expression=?")?;
    let mut rows = stmt.query([expression])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let key = if kind == "freq" { "frequency" } else { &kind };
        if let Some(list) = out[key].as_array_mut() {
            list.push(json!({"dictionary":row.get::<_,String>(2)?,"data":decoded(row.get(1)?,Value::Null)}));
        }
    }
    Ok(out)
}
fn terms(db: &Connection, expression: &str, limit: usize, reading_too: bool) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(if reading_too {
        "SELECT t.expression,t.reading,t.definition_tags,t.rules,t.score,t.glossary_json,t.sequence,t.term_tags,d.title FROM terms t JOIN dictionaries d ON d.id=t.dictionary_id WHERE t.expression=?1 OR t.reading=?1 ORDER BY CASE WHEN t.expression=?1 THEN 0 ELSE 1 END,t.score DESC,t.id LIMIT ?2"
    } else {
        "SELECT t.expression,t.reading,t.definition_tags,t.rules,t.score,t.glossary_json,t.sequence,t.term_tags,d.title FROM terms t JOIN dictionaries d ON d.id=t.dictionary_id WHERE t.expression=?1 ORDER BY t.score DESC,t.id LIMIT ?2"
    })?;
    let mut rows = stmt.query(params![expression, limit as i64])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let e: String = r.get(0)?;
        let reading: String = r.get(1)?;
        let definitions = decoded(r.get(5)?, json!([]));
        let seq: i64 = r.get(6)?;
        out.push(json!({"expression":e,"reading":if reading.is_empty(){&e}else{&reading},
            "definitionTags":words(&r.get::<_,String>(2)?),"rules":words(&r.get::<_,String>(3)?),
            "score":r.get::<_,f64>(4)?,"definitions":definitions,"displayDefinitions":display_definitions(&definitions),
            "sequence":if seq<0 {None}else{Some(seq)},"termTags":words(&r.get::<_,String>(7)?),"dictionary":r.get::<_,String>(8)?}));
    }
    Ok(out)
}
fn kanji(db: &Connection, s: &str) -> Result<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut stmt = db.prepare_cached("SELECT k.character,k.onyomi,k.kunyomi,k.tags,k.meanings_json,k.stats_json,d.title FROM kanji k JOIN dictionaries d ON d.id=k.dictionary_id WHERE k.character=? ORDER BY k.id")?;
    for c in s.chars().filter(|c| seen.insert(*c)) {
        let mut rows = stmt.query([c.to_string()])?;
        while let Some(r) = rows.next()? {
            out.push(json!({"character":r.get::<_,String>(0)?,"onyomi":words(&r.get::<_,String>(1)?),
                "kunyomi":words(&r.get::<_,String>(2)?),"tags":words(&r.get::<_,String>(3)?),
                "meanings":decoded(r.get(4)?,json!([])),"stats":decoded(r.get(5)?,json!({})),"dictionary":r.get::<_,String>(6)?}));
        }
    }
    Ok(out)
}
fn is_japanese(c: char) -> bool {
    matches!(c,'ぁ'..='ゖ'|'ァ'..='ヺ'|'一'..='龯'|'ー'|'々'|'〆')
}
fn smart_scan(db: &Connection, input: &str, limit: usize, max_chars: usize) -> Result<Value> {
    // Collapse horizontal whitespace within Japanese runs without joining lines.
    let chars: Vec<char> = input.chars().collect();
    let mut normalized = String::new();
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], ' ' | '\t') && i > 0 && is_japanese(chars[i - 1]) {
            let start = i;
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            if i < chars.len() && is_japanese(chars[i]) {
                continue;
            }
            normalized.extend(&chars[start..i]);
        } else {
            normalized.push(chars[i]);
            i += 1;
        }
    }
    let mut runs: Vec<&str> = normalized
        .split(|c| !is_japanese(c))
        .filter(|s| !s.is_empty())
        .collect();
    if runs.is_empty() {
        let fallback = input
            .trim_start_matches(|c: char| {
                c.is_whitespace() || "、。！？!?「」『』（）()【】".contains(c)
            })
            .trim_end();
        if !fallback.is_empty() {
            runs.push(fallback);
        }
    }
    let mut single = None;
    for run in runs {
        let chars: Vec<char> = run.chars().take(max_chars).collect();
        for start in 0..chars.len() {
            let mut found = None;
            'sizes: for size in (1..=chars.len() - start).rev() {
                // Earlier one-character hits outrank every later one-character hit.
                if size == 1 && single.is_some() {
                    break;
                }
                let surface: String = chars[start..start + size].iter().collect();
                for (base, reason, expected) in deinflect(&surface) {
                    let mut accepted = terms(db, &base, limit, true)?;
                    if !expected.is_empty() {
                        accepted.retain(|v| {
                            v["rules"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|r| r == expected))
                        });
                    }
                    accepted.sort_by(|a, b| {
                        b["score"]
                            .as_f64()
                            .unwrap_or(0.0)
                            .total_cmp(&a["score"].as_f64().unwrap_or(0.0))
                    });
                    if !accepted.is_empty() {
                        found = Some((surface, base, reason, accepted, size));
                        break 'sizes;
                    }
                }
            }
            if let Some((surface, base, reason, accepted, size)) = found {
                let reading = accepted[0]["reading"].as_str().unwrap_or(&base);
                let payload = json!({"query":input,"surface":surface,"matched":base,"consumed":size,"deinflection":reason,
                    "reading":reading,"romaji":romanize_kana(reading),"terms":accepted,"metadata":metadata(db,&base)?,
                    "kanji":kanji(db,&base)?,"segment":chars.iter().collect::<String>(),"segmentOffset":start});
                // Length>1, earlier run, earlier position, then longest match is
                // exactly the old rank order. No need to query the rest after a winner.
                if size > 1 {
                    return Ok(payload);
                }
                single = Some(payload);
            }
        }
    }
    Ok(single.unwrap_or_else(|| json!({"query":input,"surface":"","matched":"","consumed":0,"deinflection":"","reading":"","romaji":"","terms":[],"metadata":empty_metadata(),"kanji":[]})))
}
fn list(db: &Connection) -> Result<Value> {
    let mut stmt = db.prepare("SELECT d.id,d.title,d.revision,d.format,d.source_path,d.imported_at,(SELECT COUNT(*) FROM terms WHERE dictionary_id=d.id),(SELECT COUNT(*) FROM term_meta WHERE dictionary_id=d.id),(SELECT COUNT(*) FROM kanji WHERE dictionary_id=d.id) FROM dictionaries d ORDER BY d.title COLLATE NOCASE")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(json!({"id":r.get::<_,i64>(0)?,"title":r.get::<_,String>(1)?,"revision":r.get::<_,String>(2)?,
            "format":r.get::<_,Option<i64>>(3)?,"source_path":r.get::<_,String>(4)?,"imported_at":r.get::<_,String>(5)?,
            "terms":r.get::<_,i64>(6)?,"metadata":r.get::<_,i64>(7)?,"kanji":r.get::<_,i64>(8)?}));
    }
    Ok(json!({"dictionaries":out}))
}

fn install_recommended(db: &mut Connection) -> Result<Value> {
    use std::os::unix::fs::DirBuilderExt;
    let cache = home_dir("XDG_CACHE_HOME", ".cache").join("inir/japanese-dictionary");
    fs::create_dir_all(&cache)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let scratch = cache.join(format!("jitendex-{}-{nanos:x}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&scratch)?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(scratch.clone());
    let dest = scratch.join("jitendex.zip");
    let url = std::env::var("INIR_JITENDEX_URL").unwrap_or_else(|_| "https://github.com/stephenmk/stephenmk.github.io/releases/latest/download/jitendex-yomitan.zip".into());
    let mut download = Err(String::new());
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        download = crate::net::download(&url, &[], &dest, 15.0);
        if download.is_ok() {
            break;
        }
    }
    download?;
    import_dictionary(db, &dest)
}

fn anki_request(endpoint: &str, action: &str, params: Value) -> Result<Value> {
    let body = json!({"action":action,"version":6,"params":params}).to_string();
    let response = crate::net::request(
        endpoint,
        &[("Content-Type", "application/json")],
        crate::net::Body::Text(&body),
        3.0,
    )
    .map_err(|e| format!("AnkiConnect unavailable: {e}"))?;
    if response.status >= 400 {
        return Err(format!("AnkiConnect HTTP {}", response.status).into());
    }
    let data: Value = serde_json::from_slice(&response.body)?;
    if !data["error"].is_null() && data["error"] != "" {
        return Err(text(&data["error"]).into());
    }
    if !data.is_object() || data.get("result").is_none() {
        return Err("Invalid AnkiConnect response".into());
    }
    Ok(data["result"].clone())
}
fn anki_launcher() -> Vec<String> {
    if let Some(p) = crate::pyrt::which("anki") {
        return vec![p.to_string_lossy().into_owned()];
    }
    if let Some(p) = crate::pyrt::which("flatpak")
        && let Ok(mut child) = Command::new(&p)
            .args(["info", "net.ankiweb.Anki"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    return vec![
                        p.to_string_lossy().into_owned(),
                        "run".into(),
                        "net.ankiweb.Anki".into(),
                    ];
                }
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
    Vec::new()
}
fn anki_running() -> bool {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_digit())
        })
        .any(|e| {
            let p = e.path();
            let comm = fs::read_to_string(p.join("comm"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            if comm == "anki" {
                return true;
            }
            fs::read_link(p.join("exe"))
                .ok()
                .and_then(|p| p.file_name().map(|s| s.to_string_lossy().to_lowercase()))
                .is_some_and(|s| s == "anki" || s.starts_with("anki-"))
                || fs::read(p.join("cmdline"))
                    .ok()
                    .and_then(|b| {
                        let first = b.split(|b| *b == 0).next()?;
                        Path::new(std::str::from_utf8(first).ok()?)
                            .file_name()
                            .map(|s| s.to_string_lossy().to_lowercase())
                    })
                    .is_some_and(|s| s == "anki")
        })
}
fn anki_status(endpoint: &str) -> Value {
    let installed = !anki_launcher().is_empty();
    let running = anki_running();
    match anki_request(endpoint, "version", json!({})) {
        Ok(v) => {
            json!({"ok":true,"available":true,"state":"connected","version":v,"installed":installed||running,"running":true})
        }
        Err(e) => {
            json!({"ok":true,"available":false,"state":if running {"connect_unavailable"} else if installed {"app_closed"} else {"not_installed"},"installed":installed,"running":running,"error":e.to_string()})
        }
    }
}
fn anki_launch() -> Result<Value> {
    let launch = anki_launcher();
    if launch.is_empty() {
        return Ok(
            json!({"ok":false,"error":"Anki desktop is not installed","state":"not_installed"}),
        );
    }
    Command::new(&launch[0])
        .args(&launch[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(json!({"ok":true,"launched":true}))
}
fn html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn run(args: &[String]) -> Result<(Value, bool)> {
    let mut path =
        home_dir("XDG_DATA_HOME", ".local/share").join("inir/japanese-dictionaries.sqlite3");
    let mut options = std::collections::HashMap::<&str, &str>::new();
    let mut positional = Vec::new();
    let mut pretty = false;
    let mut literal = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !literal && a == "--" {
            literal = true;
        } else if !literal && a == "--pretty" {
            pretty = true;
        } else if !literal && a.starts_with("--") {
            let (key, value) = if let Some((k, v)) = a.split_once('=') {
                (k, v)
            } else {
                i += 1;
                (
                    a,
                    args.get(i)
                        .ok_or_else(|| format!("missing value for {a}"))?
                        .as_str(),
                )
            };
            match key {
                "--db" => path = PathBuf::from(value),
                "--limit" | "--max-chars" | "--endpoint" | "--deck" | "--model"
                | "--front-field" | "--back-field" => {
                    options.insert(key, value);
                }
                _ => return Err(format!("unknown option: {key}").into()),
            }
        } else {
            positional.push(a);
        }
        i += 1;
    }
    let opt = |key, default| options.get(key).copied().unwrap_or(default);
    let endpoint = opt("--endpoint", "http://127.0.0.1:8765");
    let limit = opt("--limit", "16").parse::<i64>()?.clamp(1, 100) as usize;
    let max_chars = opt("--max-chars", "32").parse::<i64>()?.clamp(1, 128) as usize;
    let value = match positional.as_slice() {
        ["anki-status"] => anki_status(endpoint),
        ["anki-launch"] => anki_launch()?,
        ["anki-add",expression,reading,definitions] => {
            let mut front=html_text(expression);
            if !reading.is_empty() && reading!=expression { front+=&format!("<br><small>{}</small>",html_text(reading)); }
            let note=json!({"deckName":opt("--deck","Default"),"modelName":opt("--model","Basic"),
                "fields":{(opt("--front-field","Front")):front,(opt("--back-field","Back")):html_text(definitions)},
                "options":{"allowDuplicate":false},"tags":["inir","japanese-ocr"]});
            json!({"ok":true,"noteId":anki_request(endpoint,"addNote",json!({"note":note}))?})
        }
        ["import",file] => import_dictionary(&mut connect(&path)?,Path::new(file))?,
        ["install-recommended"] => install_recommended(&mut connect(&path)?)?,
        ["list"] => list(&connect(&path)?)?,
        ["lookup",query] => {
            let db=connect(&path)?;
            json!({"query":query,"terms":terms(&db,query,limit,true)?,"metadata":metadata(&db,query)?})
        }
        ["scan",query] => {
            let db=connect(&path)?;
            let chars: Vec<char>=query.trim().chars().take(max_chars).collect();
            let mut matched=String::new();
            let mut found=Vec::new();
            for n in (1..=chars.len()).rev() {
                let prefix: String=chars[..n].iter().collect();
                found=terms(&db,&prefix,limit,false)?;
                if !found.is_empty() { matched=prefix; break; }
            }
            json!({"query":query,"matched":matched,"consumed":matched.chars().count(),"terms":found,
                "metadata":if matched.is_empty(){empty_metadata()}else{metadata(&db,&matched)?}})
        }
        ["scan-smart",query] => smart_scan(&connect(&path)?,query,limit,max_chars)?,
        ["kanji",query] => json!({"query":query,"kanji":kanji(&connect(&path)?,query)?}),
        ["remove",title] => {
            let removed=connect(&path)?.execute("DELETE FROM dictionaries WHERE title=?",[title])?>0;
            json!({"ok":removed,"removed":if removed {*title}else{""}})
        }
        _ => return Err("usage: japanese-dictionary [--db PATH] [--pretty] import|install-recommended|list|lookup|scan|scan-smart|kanji|remove|anki-status|anki-launch|anki-add".into()),
    };
    Ok((value, pretty))
}
pub fn run_cli(args: &[String]) -> i32 {
    match run(args) {
        Ok((value, pretty)) => {
            if pretty {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else {
                println!("{value}");
            }
            0
        }
        Err(e) => {
            println!("{}", json!({"ok":false,"error":e.to_string()}));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    const FIXTURE: &[(&str, &str)] = &[
        (
            "index.json",
            r#"{"title":"iNiR Test","revision":"1","format":3}"#,
        ),
        (
            "term_bank_1.json",
            r#"[["食べる","たべる","v1","v1",10,["to eat"],1,"common"],["高い","たかい","adj-i","adj-i",8,[{"type":"structured-content","content":{"tag":"ul","data":{"content":"glossary"},"content":{"tag":"li","content":"high; expensive"}}}],2,"common"],["またね","またね","","",200,["bye; see you later"],3,"common"],["ま","ま","","",97,["just; now"],4,""],["幾ら","いくら","","",200,["how much"],5,"common"],["いくら","いくら","","",99,["salted salmon roe"],6,""],["何処","どこ","","",200,["where"],7,"common"]]"#,
        ),
        (
            "term_meta_bank_1.json",
            r#"[["食べる","pitch",{"reading":"たべる","pitches":[{"position":2}]}]]"#,
        ),
        (
            "kanji_bank_1.json",
            r#"[["食","ショク","た.べる","",["eat"],{}]]"#,
        ),
    ];
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "inir-jp-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn archive(path: &Path, banks: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in banks {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    #[test]
    fn yomitan_ocr_and_atomic_replacement() {
        let dir = Scratch::new();
        let file = dir.0.join("dictionary.zip");
        archive(&file, FIXTURE);
        let path = dir.0.join("dictionary.sqlite3");
        let mut db = connect(&path).unwrap();
        assert_eq!(import_dictionary(&mut db, &file).unwrap()["terms"], 7);
        let lookup = |s| smart_scan(&db, s, 16, 32).unwrap();
        let polite = lookup("食べました");
        assert_eq!(polite["matched"], "食べる");
        assert_eq!(polite["surface"], "食べました");
        assert_eq!(polite["reading"], "たべる");
        assert_eq!(polite["romaji"], "taberu");
        assert_eq!(
            polite["metadata"]["pitch"][0]["data"]["pitches"][0]["position"],
            2
        );
        assert_eq!(
            lookup("高かった")["terms"][0]["displayDefinitions"],
            json!(["high; expensive"])
        );
        for phrase in [
            "• またね (Mata ne) — See you later",
            "• ま た ね (Mata ne) — See you later",
        ] {
            assert_eq!(lookup(phrase)["surface"], "またね");
            assert!(
                lookup(phrase)["terms"][0]["displayDefinitions"][0]
                    .as_str()
                    .unwrap()
                    .starts_with("bye")
            );
        }
        assert_eq!(
            lookup("いくらですか (Ikura desu ka)")["terms"][0]["expression"],
            "幾ら"
        );
        assert_eq!(lookup("どこですか")["terms"][0]["expression"], "何処");
        assert_eq!(lookup("ま。食べる")["matched"], "食べる");
        assert_eq!(lookup("unrelated")["terms"], json!([]));
        assert_eq!(kanji(&db, "食食").unwrap()[0]["meanings"], json!(["eat"]));
        let prefix = run(&[
            "--db".into(),
            path.to_string_lossy().into_owned(),
            "scan".into(),
            "食べる猫".into(),
        ])
        .unwrap()
        .0;
        assert_eq!(prefix["matched"], "食べる");
        assert_eq!(prefix["consumed"], 3);
        let before = list(&db).unwrap();
        let bad = dir.0.join("broken.zip");
        archive(
            &bad,
            &[
                ("index.json", r#"{"title":"iNiR Test","revision":"broken"}"#),
                ("term_bank_1.json", r#"[["bad"]]"#),
            ],
        );
        assert!(import_dictionary(&mut db, &bad).is_err());
        assert_eq!(list(&db).unwrap(), before);
        assert_eq!(import_dictionary(&mut db, &file).unwrap()["terms"], 7);
        assert_eq!(list(&db).unwrap()["dictionaries"][0]["terms"], 7);
        assert_eq!(
            db.execute("DELETE FROM dictionaries WHERE title=?", ["iNiR Test"])
                .unwrap(),
            1
        );
        assert!(terms(&db, "食べる", 16, true).unwrap().is_empty());
        assert_eq!(metadata(&db, "食べる").unwrap(), empty_metadata());
        assert!(kanji(&db, "食").unwrap().is_empty());
    }
    #[test]
    fn anki_note_contract() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        if crate::pyrt::which("curl").is_none() {
            return;
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((key, val)) = line.split_once(':') {
                    if key.eq_ignore_ascii_case("content-length") {
                        length = val.trim().parse::<usize>().unwrap();
                    }
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let payload: Value = serde_json::from_slice(&body).unwrap();
            let response = r#"{"result":12345,"error":null}"#;
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
            payload
        });
        let args = [
            "anki-add",
            "--endpoint",
            &endpoint,
            "--deck",
            "Study",
            "--model",
            "Basic",
            "--front-field",
            "Word",
            "--back-field",
            "Meaning",
            "食べる",
            "たべる",
            "<eat & drink>",
        ]
        .map(str::to_owned);
        assert_eq!(run(&args).unwrap().0["noteId"], 12345);
        let note = server.join().unwrap()["params"]["note"].clone();
        assert_eq!(note["deckName"], "Study");
        assert_eq!(note["fields"]["Word"], "食べる<br><small>たべる</small>");
        assert_eq!(note["fields"]["Meaning"], "&lt;eat &amp; drink&gt;");
        assert_eq!(note["options"]["allowDuplicate"], false);
    }
}
