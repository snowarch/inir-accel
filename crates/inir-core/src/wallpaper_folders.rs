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
    }
}
