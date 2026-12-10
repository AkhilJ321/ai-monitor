use serde_json::{Value, json};
use std::{fs, io, path::Path};

const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: u64 = 100_000;

#[derive(Default)]
struct Counts {
    files: u64,
    bytes: u64,
    directories: u64,
    entries: u64,
    symlinks: u64,
}

/// Inspect names and metadata only. The directory tree must remain stable.
pub fn scan(root: &Path) -> io::Result<Value> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "discovery root must be a directory, not a symlink",
        ));
    }
    let mut counts = Counts::default();
    walk(root, 0, &mut counts)?;
    Ok(json!({
        "jsonl_files": counts.files,
        "bytes": counts.bytes,
        "directories": counts.directories,
        "entries_examined": counts.entries,
        "symlinks_skipped": counts.symlinks,
        "metadata_only": true,
    }))
}

fn walk(directory: &Path, depth: usize, counts: &mut Counts) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(io::Error::other(
            "discovery exceeds the 32-directory depth limit",
        ));
    }
    counts.directories += 1;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if counts.entries == MAX_ENTRIES {
            return Err(io::Error::other("discovery exceeds the 100000-entry limit"));
        }
        counts.entries += 1;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            counts.symlinks += 1;
        } else if kind.is_dir() {
            walk(&entry.path(), depth + 1, counts)?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "jsonl") {
            counts.files += 1;
            counts.bytes = counts
                .bytes
                .checked_add(entry.metadata()?.len())
                .ok_or_else(|| {
                    io::Error::other("discovery byte count exceeds the supported range")
                })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ai-monitor-discover-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn counts_metadata_without_reading_or_reporting_file_contents() {
        let root = Directory::new();
        fs::create_dir(root.0.join("nested")).unwrap();
        fs::write(root.0.join("one.jsonl"), b"not even JSON").unwrap();
        fs::write(root.0.join("nested/two.jsonl"), b"private payload").unwrap();
        fs::write(root.0.join("ignored.txt"), b"ignored").unwrap();
        let result = scan(&root.0).unwrap();
        assert_eq!(result["jsonl_files"], 2);
        assert_eq!(result["bytes"], 28);
        assert_eq!(result["directories"], 2);
        assert!(!result.to_string().contains("one.jsonl"));
        assert!(!result.to_string().contains("private payload"));
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinks_and_rejects_a_symlink_root() {
        use std::os::unix::fs::symlink;
        let root = Directory::new();
        let outside = Directory::new();
        fs::write(outside.0.join("private.jsonl"), b"outside").unwrap();
        symlink(&outside.0, root.0.join("directory-link")).unwrap();
        symlink(outside.0.join("private.jsonl"), root.0.join("file.jsonl")).unwrap();
        let result = scan(&root.0).unwrap();
        assert_eq!(result["jsonl_files"], 0);
        assert_eq!(result["symlinks_skipped"], 2);
        assert_eq!(
            scan(&root.0.join("directory-link")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn rejects_excessive_depth_and_entry_work() {
        let root = Directory::new();
        let mut path = root.0.clone();
        for _ in 0..=MAX_DEPTH {
            path = path.join("d");
            fs::create_dir(&path).unwrap();
        }
        assert!(
            scan(&root.0)
                .unwrap_err()
                .to_string()
                .contains("depth limit")
        );
        let mut counts = Counts {
            entries: MAX_ENTRIES,
            ..Counts::default()
        };
        assert!(
            walk(&root.0, 0, &mut counts)
                .unwrap_err()
                .to_string()
                .contains("entry limit")
        );
    }

    #[test]
    fn missing_roots_and_files_fail() {
        let root = Directory::new();
        fs::write(root.0.join("file"), b"data").unwrap();
        assert!(scan(&root.0.join("missing")).is_err());
        assert!(scan(&root.0.join("file")).is_err());
    }
}
