use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const OUTPUT_LIMIT: u64 = 1024 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bounded_output(
    command: &mut Command,
    limit: u64,
    timeout: Duration,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    thread::scope(|scope| {
        let mut child = ChildGuard(command.spawn()?);
        let stdout = child
            .0
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing Git output pipe"))?;
        // A reader thread avoids pipe deadlock while the parent enforces the deadline.
        let reader = scope.spawn(move || {
            let mut output = Vec::new();
            stdout
                .take(limit + 1)
                .read_to_end(&mut output)
                .map(|_| output)
        });
        let deadline = Instant::now() + timeout;
        while !reader.is_finished() {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Git inspection exceeded its command deadline",
                ));
            }
            thread::sleep(Duration::from_millis(5));
        }
        let output = reader
            .join()
            .map_err(|_| io::Error::other("Git output reader failed"))??;
        if output.len() as u64 > limit {
            return Err(io::Error::other(
                "Git inspection exceeds the 1 MiB output limit",
            ));
        }
        loop {
            if let Some(status) = child.0.try_wait()? {
                return Ok((status, output));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Git inspection exceeded its command deadline",
                ));
            }
            thread::sleep(Duration::from_millis(5));
        }
    })
}

fn command(repo: &Path, filters: &[String], args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["--no-pager", "--no-replace-objects", "-C"])
        .arg(repo);
    for setting in [
        "core.fsmonitor=false",
        "core.hooksPath=/dev/null",
        "core.untrackedCache=false",
        "core.attributesFile=/dev/null",
        "submodule.recurse=false",
        "protocol.allow=never",
        "maintenance.auto=false",
        "diff.relative=false",
        "color.ui=false",
    ] {
        command.args(["-c", setting]);
    }
    for filter in filters {
        command.args(["-c", filter]);
    }
    command.args(args);
    command
}

fn run(repo: &Path, filters: &[String], args: &[&str], allow_missing: bool) -> io::Result<Vec<u8>> {
    let (status, output) = bounded_output(
        &mut command(repo, filters, args),
        OUTPUT_LIMIT,
        COMMAND_TIMEOUT,
    )?;
    if status.success() || (allow_missing && status.code() == Some(1)) {
        Ok(output)
    } else {
        Err(io::Error::other(format!(
            "Git {} failed; verify the repository and local objects",
            args[0]
        )))
    }
}

fn text(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Git inspection requires UTF-8 paths and configuration keys",
        )
    })
}

/// Capture current working-tree evidence, not proof of agent attribution.
pub fn inspect(repo: &Path) -> io::Result<Value> {
    let repo = repo.canonicalize()?;
    let root = run(&repo, &[], &["rev-parse", "--show-toplevel"], false)?;
    let root = text(&root)?
        .strip_suffix('\n')
        .ok_or_else(|| io::Error::other("invalid Git root output"))?;
    let repo = Path::new(root);
    let filter_keys = run(
        repo,
        &[],
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            "^filter\\..*\\.(clean|smudge|process|required)$",
        ],
        true,
    )?;
    let mut filters = Vec::new();
    for key in filter_keys.split(|b| *b == 0).filter(|key| !key.is_empty()) {
        if filters.len() == 256 {
            return Err(io::Error::other(
                "Git repository has too many configured filters",
            ));
        }
        let key = text(key)?;
        filters.push(format!(
            "{key}={}",
            if key.ends_with(".required") {
                "false"
            } else {
                ""
            }
        ));
    }
    let head = run(
        repo,
        &filters,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
        true,
    )?;
    let head = text(&head)?.trim_end_matches('\n');
    if !head.is_empty()
        && !((head.len() == 40 || head.len() == 64) && head.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(io::Error::other("invalid Git HEAD output"));
    }
    let status = parse_status(&run(
        repo,
        &filters,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
            "--no-renames",
        ],
        false,
    )?)?;
    let mut diffs = Vec::new();
    for staged in [false, true] {
        let mut args = vec![
            "diff",
            "--numstat",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--ignore-submodules=all",
            "--no-relative",
        ];
        if staged {
            args.push("--cached");
        }
        args.push("--");
        diffs.push(parse_numstat(&run(repo, &filters, &args, false)?)?);
    }
    Ok(json!({
        "repository": root,
        "head": if head.is_empty() { None } else { Some(head) },
        "captured_unix_seconds": SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_secs(),
        "status": status,
        "unstaged_diff": diffs[0],
        "staged_diff": diffs[1],
        "atomic_snapshot": false,
        "submodules": "excluded",
        "attribution": "not established",
    }))
}

fn parse_status(output: &[u8]) -> io::Result<Value> {
    let mut entries = Vec::new();
    let (mut staged, mut unstaged, mut untracked, mut conflicted) = (0, 0, 0, 0);
    for record in output.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if record.len() < 4 || record[2] != b' ' {
            return Err(io::Error::other("invalid Git status output"));
        }
        let code = text(&record[..2])?;
        if code == "??" {
            untracked += 1;
        } else if code.contains('U') || code == "AA" || code == "DD" {
            conflicted += 1;
        } else {
            staged += usize::from(record[0] != b' ');
            unstaged += usize::from(record[1] != b' ');
        }
        entries.push(json!({"path": text(&record[3..])?, "status": code}));
    }
    Ok(
        json!({"entries": entries, "staged": staged, "unstaged": unstaged, "untracked": untracked, "conflicted": conflicted}),
    )
}

fn parse_numstat(output: &[u8]) -> io::Result<Value> {
    let mut entries = Vec::new();
    let (mut added, mut deleted, mut binary_files) = (0u64, 0u64, 0usize);
    for record in output.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let fields: Vec<_> = record.splitn(3, |b| *b == b'\t').collect();
        if fields.len() != 3 || fields[2].is_empty() {
            return Err(io::Error::other("invalid Git numstat output"));
        }
        let binary = fields[0] == b"-" && fields[1] == b"-";
        let counts = if binary {
            binary_files += 1;
            None
        } else {
            let a = text(fields[0])?.parse::<u64>().map_err(io::Error::other)?;
            let d = text(fields[1])?.parse::<u64>().map_err(io::Error::other)?;
            added = added
                .checked_add(a)
                .ok_or_else(|| io::Error::other("Git line count overflow"))?;
            deleted = deleted
                .checked_add(d)
                .ok_or_else(|| io::Error::other("Git line count overflow"))?;
            Some((a, d))
        };
        entries.push(json!({"path": text(fields[2])?, "added": counts.map(|c| c.0), "deleted": counts.map(|c| c.1)}));
    }
    Ok(
        json!({"entries": entries, "added_lines": added, "deleted_lines": deleted, "binary_files": binary_files}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct Repository(PathBuf);

    impl Repository {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ai-monitor-git-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            let repository = Self(path);
            repository.git(&["init", "--initial-branch=main"]);
            repository
        }

        fn git(&self, args: &[&str]) {
            let status = command(&self.0, &[], args)
                .env("GIT_AUTHOR_NAME", "Synthetic Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
                .env("GIT_COMMITTER_NAME", "Synthetic Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "test Git command failed: {args:?}");
        }
    }

    impl Drop for Repository {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn captures_unborn_staged_unstaged_and_untracked_evidence_without_patches() {
        let repo = Repository::new();
        assert!(inspect(&repo.0).unwrap()["head"].is_null());
        fs::write(repo.0.join("tracked.txt"), "first\n").unwrap();
        repo.git(&["add", "tracked.txt"]);
        let unborn = inspect(&repo.0).unwrap();
        assert_eq!(unborn["status"]["staged"], 1);
        assert_eq!(unborn["staged_diff"]["added_lines"], 1);
        repo.git(&["commit", "-m", "synthetic baseline"]);
        fs::write(repo.0.join("tracked.txt"), "first\nprivate-new-line\n").unwrap();
        fs::write(repo.0.join("space\tand\nnewline.txt"), "untracked\n").unwrap();
        let index = fs::read(repo.0.join(".git/index")).unwrap();
        let result = inspect(&repo.0).unwrap();
        assert_eq!(result["head"].as_str().unwrap().len(), 40);
        assert_eq!(result["status"]["unstaged"], 1);
        assert_eq!(result["status"]["untracked"], 1);
        assert_eq!(result["unstaged_diff"]["added_lines"], 1);
        assert!(!result.to_string().contains("private-new-line"));
        assert_eq!(fs::read(repo.0.join(".git/index")).unwrap(), index);
    }

    #[test]
    fn does_not_execute_repository_filters_or_fsmonitor() {
        let repo = Repository::new();
        fs::write(repo.0.join("tracked.txt"), "first\n").unwrap();
        repo.git(&["add", "tracked.txt"]);
        repo.git(&["commit", "-m", "synthetic baseline"]);
        fs::write(
            repo.0.join(".gitattributes"),
            "*.txt filter=unsafe diff=unsafe\n",
        )
        .unwrap();
        fs::write(repo.0.join("tracked.txt"), "changed\n").unwrap();
        for key in [
            "core.fsmonitor",
            "filter.unsafe.clean",
            "filter.unsafe.process",
            "diff.unsafe.command",
            "diff.unsafe.textconv",
        ] {
            repo.git(&["config", key, "touch executed; cat"]);
        }
        repo.git(&["config", "filter.unsafe.required", "true"]);
        let result = inspect(&repo.0).unwrap();
        assert_eq!(result["status"]["unstaged"], 1);
        assert!(!repo.0.join("executed").exists());
    }

    #[test]
    fn bounds_output_and_reaps_timed_out_processes() {
        let error = bounded_output(
            &mut Command::new("/usr/bin/yes"),
            64,
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(error.to_string().contains("output limit"));
        let error = bounded_output(
            Command::new("/usr/bin/sleep").arg("5"),
            64,
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn parses_binary_and_unmerged_records_and_rejects_bad_encodings() {
        let diff = parse_numstat(b"-\t-\tbinary.bin\0").unwrap();
        assert_eq!(diff["binary_files"], 1);
        assert!(diff["entries"][0]["added"].is_null());
        assert_eq!(parse_status(b"UU conflict\0").unwrap()["conflicted"], 1);
        assert!(parse_status(b" M \xff\0").is_err());
        assert!(parse_numstat(b"bad\0").is_err());
    }
}
