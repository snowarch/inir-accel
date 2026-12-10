use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct App {
    name: String,
    original_id: String,
    seconds: u64,
    hourly: [u64; 24],
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct History {
    total_seconds: u64,
    hourly: [u64; 24],
    apps: BTreeMap<String, App>,
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

fn add_hours(target: &mut [u64; 24], source: &Value) {
    if let Some(hours) = source.as_array().filter(|hours| hours.len() == 24) {
        for (total, seconds) in target.iter_mut().zip(hours) {
            *total = total.saturating_add(number(seconds));
        }
    }
}

impl History {
    fn add(&mut self, day: &Value) {
        let seconds = number(&day["totalSeconds"]);
        if seconds == 0 {
            return;
        }
        self.total_seconds = self.total_seconds.saturating_add(seconds);
        add_hours(&mut self.hourly, &day["hourly"]);
        let Some(apps) = day["apps"].as_object() else {
            return;
        };
        for (key, entry) in apps {
            if !entry.is_object() {
                continue;
            }
            let app = self.apps.entry(key.clone()).or_insert_with(|| App {
                name: entry["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(key)
                    .to_owned(),
                original_id: entry["originalId"].as_str().unwrap_or_default().to_owned(),
                ..Default::default()
            });
            app.seconds = app.seconds.saturating_add(number(&entry["seconds"]));
            add_hours(&mut app.hourly, &entry["hourly"]);
        }
    }
}

pub fn run_cli(paths: &[String]) -> i32 {
    let mut history = History::default();
    for path in paths {
        match fs::read(Path::new(path)) {
            Ok(bytes) => {
                if let Ok(day) = serde_json::from_slice::<Value>(&bytes) {
                    history.add(&day);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!("screen-time-history: {path}: {error}");
                return 1;
            }
        }
    }
    println!(
        "{}",
        serde_json::to_string(&history).expect("serializable history")
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sums_recent_first_and_preserves_legacy_identity() {
        let mut history = History::default();
        let mut hours = [0; 24];
        hours[12] = 20;
        history.add(&json!({"totalSeconds": 30, "hourly": hours, "apps": {
            "browser": {"name":"Browser", "originalId":"org.browser", "seconds":20, "hourly":hours},
            "editor": {"name":"Editor","seconds":10}
        }}));
        history.add(&json!({"totalSeconds":40,"hourly":hours,"apps":{
            "browser":{"name":"Old Browser","seconds":40,"hourly":hours}
        }}));
        history.add(&json!({"totalSeconds":0,"apps":{"bad":{"seconds":123}}}));
        assert_eq!(history.total_seconds, 70);
        assert_eq!(history.hourly[12], 40);
        assert_eq!(history.apps["browser"].seconds, 60);
        assert_eq!(history.apps["browser"].hourly[12], 40);
        assert_eq!(history.apps["browser"].name, "Browser");
        assert_eq!(history.apps["browser"].original_id, "org.browser");
        assert_eq!(history.apps["editor"].original_id, "");
        assert_eq!(history.apps["editor"].hourly, [0; 24]);
        assert_eq!(history.apps.len(), 2);
    }
}
