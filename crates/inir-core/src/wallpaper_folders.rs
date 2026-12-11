//! One level of folder covers/counts for the shared wallpaper picker.
//! No recursion, sorting of entire directories, or subprocess per child.
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
struct FolderInfo {
    count: usize,
    cover: String,
}

fn visible_name(entry: &fs::DirEntry) -> bool {
    entry
        .file_name()
        .to_str()
        .is_some_and(|name| !name.starts_with('.'))
}

fn scan(directory: &Path, extensions: &[String]) -> BTreeMap<String, FolderInfo> {
    let mut folders = BTreeMap::new();
    let Ok(entries) = fs::read_dir(directory) else {
        return folders;
    };
    for entry in entries.flatten() {
        if !visible_name(&entry) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let Some(key) = path.to_str() else { continue };
        let mut info = FolderInfo::default();
        if let Ok(files) = fs::read_dir(&path) {
            for file in files.flatten() {
                if !visible_name(&file) || !file.file_type().is_ok_and(|kind| kind.is_file()) {
                    continue;
                }
                let file_path = file.path();
                let Some(ext) = file_path.extension().and_then(|ext| ext.to_str()) else {
                    continue;
                };
                if !extensions
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(ext))
                {
                    continue;
                }
                let Some(name) = file_path.to_str() else {
                    continue;
                };
                info.count += 1;
                if info.cover.is_empty() || name < info.cover.as_str() {
                    info.cover = name.to_owned();
                }
            }
        }
        folders.insert(key.to_owned(), info);
    }
    folders
}

pub fn run_cli(args: &[String]) -> i32 {
    let Some(directory) = args.first() else {
        return 2;
    };
    if args.len() < 2 || directory.is_empty() {
        return 2;
    }
    println!(
        "{}",
        serde_json::json!({
            "folders": scan(Path::new(directory), &args[1..])
        })
    );
    0
}

fn first_picture(directories: &[String]) -> Option<String> {
    for directory in directories {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        let first = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| {
                let path = entry.path();
                let extension = path.extension()?.to_str()?;
                if ["png", "jpg", "jpeg", "webp"]
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(extension))
                {
                    path.to_str().map(str::to_owned)
                } else {
                    None
                }
            })
            .min();
        if first.is_some() {
            return first;
        }
    }
    None
}

/// Filesystem checks for the wallpaper watcher and folder picker. JSON preserves
/// names containing whitespace or newlines; directory priority stays intact.
pub fn run_paths(args: &[String]) -> i32 {
    let Some((mode, paths)) = args.split_first() else {
        return 2;
    };
    match mode.as_str() {
        "missing" => {
            let missing: Vec<_> = paths
                .iter()
                .filter(|path| !fs::metadata(path).is_ok_and(|meta| meta.len() > 0))
                .collect();
            println!("{}", serde_json::json!(missing));
        }
        "directories" => {
            let directories: Vec<_> = paths
                .iter()
                .filter(|path| Path::new(path).is_dir())
                .collect();
            println!("{}", serde_json::json!(directories));
        }
        "type" if paths.len() == 1 => {
            return match fs::metadata(&paths[0]) {
                Ok(meta) if meta.is_dir() => 0,
                Ok(meta) if meta.is_file() => 1,
                _ => 2,
            };
        }
        "first" => {
            if let Some(path) = first_picture(paths) {
                println!("{}", serde_json::json!(path));
            } else {
                return 1;
            }
        }
        _ => return 2,
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn counts_only_direct_visible_regular_media_and_preserves_paths() {
        let root =
            std::env::temp_dir().join(format!("inir-wallpaper-folders-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let folder = root.join("a\tb\n雪");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(folder.join("nested")).unwrap();
        fs::create_dir(root.join("empty")).unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        for file in [
            "z.JPG",
            "a\ncover.png",
            ".secret.jpg",
            "notes.txt",
            "nested/inner.jpg",
        ] {
            fs::write(folder.join(file), []).unwrap();
        }
        symlink(folder.join("z.JPG"), folder.join("0-link.jpg")).unwrap();
        symlink(&folder, root.join("linked")).unwrap();
        let result = scan(&root, &["jpg".into(), "png".into()]);
        assert_eq!(result.len(), 2);
        assert_eq!(
            result[folder.to_str().unwrap()],
            FolderInfo {
                count: 2,
                cover: folder.join("a\ncover.png").to_str().unwrap().into(),
            }
        );
        assert_eq!(
            result[root.join("empty").to_str().unwrap()],
            FolderInfo::default()
        );
        assert!(scan(&root.join("missing"), &["jpg".into()]).is_empty());
        let paths = [root.join("missing"), folder.clone(), root.join("empty")]
            .iter()
            .map(|path| path.to_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            first_picture(&paths),
            Some(folder.join(".secret.jpg").to_str().unwrap().to_owned())
        );
        assert_eq!(
            run_paths(&["type".into(), folder.to_str().unwrap().into()]),
            0
        );
        assert_eq!(
            run_paths(&["type".into(), folder.join("z.JPG").to_str().unwrap().into()]),
            1
        );
        assert_eq!(
            run_paths(&["type".into(), root.join("missing").to_str().unwrap().into()]),
            2
        );
    }
}
