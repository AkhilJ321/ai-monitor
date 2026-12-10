mod discover;
mod git;
mod ingest;
mod store;

use serde_json::value::RawValue;
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::ExitCode,
};

const MAX_LINE_BYTES: usize = 1024 * 1024;
const USAGE: &str = "Usage: ai-monitor ingest <FILE|->\nValidates JSONL objects and prints record/byte counts. Use - for stdin.\n       ai-monitor discover ROOT\n       ai-monitor import FILE --db DB\n       ai-monitor sessions --db DB [--offset N]\n       ai-monitor report SESSION --db DB [--repo REPO]\n       ai-monitor git REPO";

#[derive(Debug, Default, PartialEq)]
struct Summary {
    records: u64,
    bytes: u64,
}

fn ingest(mut reader: impl BufRead) -> io::Result<Summary> {
    let mut summary = Summary::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        // Limit the read itself: checking after an unbounded read is too late.
        let size = (&mut reader)
            .take((MAX_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(summary);
        }
        let line_number = summary.records + 1;
        if size > MAX_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line {line_number}: exceeds {MAX_LINE_BYTES} bytes"),
            ));
        }
        let value: &RawValue = serde_json::from_slice(&line).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "line {line_number}, column {}: invalid JSON",
                    error.column()
                ),
            )
        })?;
        if !value.get().starts_with('{') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line {line_number}: expected a JSON object"),
            ));
        }
        summary.records += 1;
        summary.bytes += size as u64;
    }
}

fn evidence(args: &[std::ffi::OsString]) -> io::Result<serde_json::Value> {
    use store::Store;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
    match args {
        [command, root] if command == "discover" => discover::scan(Path::new(root)),
        [command, repo] if command == "git" => git::inspect(Path::new(repo)),
        [command, source, flag, db] if command == "import" && flag == "--db" => {
            use std::os::unix::fs::MetadataExt;
            let metadata = std::fs::metadata(source)?;
            if !metadata.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a regular input file",
                ));
            }
            let input = File::open(source)?;
            let metadata = input.metadata()?;
            if std::fs::metadata(db)
                .is_ok_and(|other| other.dev() == metadata.dev() && other.ino() == metadata.ino())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "input and database must be different files",
                ));
            }
            Store::open(Path::new(db))?.import(BufReader::new(input))
        }
        [command, flag, db, rest @ ..] if command == "sessions" && flag == "--db" => {
            let offset = match rest {
                [] => 0,
                [flag, n] if flag == "--offset" => n
                    .to_str()
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(invalid)?,
                _ => return Err(invalid()),
            };
            Store::open_existing(Path::new(db))?.sessions(100, offset)
        }
        [command, session, flag, db, rest @ ..] if command == "report" && flag == "--db" => {
            let repo = match rest {
                [] => None,
                [flag, repo] if flag == "--repo" => Some(repo),
                _ => return Err(invalid()),
            };
            let mut report = Store::open_existing(Path::new(db))?
                .report(session.to_str().ok_or_else(invalid)?)?;
            if let Some(repo) = repo {
                report["git_evidence"] = git::inspect(Path::new(repo))?;
            }
            Ok(report)
        }
        _ => Err(invalid()),
    }
}

fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    if command
        .as_deref()
        .is_some_and(|s| s == "--help" || s == "-h")
        && args.next().is_none()
    {
        return writeln!(io::stdout().lock(), "{USAGE}");
    }
    if command.as_deref().is_some_and(|s| s != "ingest") {
        let args: Vec<_> = command.into_iter().chain(args.take(6)).collect();
        return writeln!(io::stdout().lock(), "{}", evidence(&args)?);
    }
    let input = args.next();
    let input = match (command, input, args.next()) {
        (Some(command), Some(input), None) if command == "ingest" => input,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
    };
    let summary = if input == "-" {
        ingest(io::stdin().lock())?
    } else {
        if !std::fs::metadata(&input)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "input must be a regular file; use - for a stream",
            ));
        }
        let file = File::open(input)?;
        ingest(BufReader::new(file))?
    };
    writeln!(
        io::stdout().lock(),
        "{{\"records\":{},\"bytes\":{}}}",
        summary.records,
        summary.bytes
    )
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "ai-monitor: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn accepts_empty_input_crlf_and_final_line_without_newline() {
        assert_eq!(ingest(&b""[..]).unwrap(), Summary::default());
        let input = b" {}\r\n{\"unknown\": [true, null, {\"nested\": 1}]}";
        assert_eq!(
            ingest(BufReader::with_capacity(1, &input[..])).unwrap(),
            Summary {
                records: 2,
                bytes: input.len() as u64
            }
        );
    }

    #[test]
    fn rejects_invalid_records_without_echoing_payloads() {
        for bad in [
            &b"\n"[..],
            b"[]\n",
            b"null\n",
            b"{} {}\n",
            b"{\"secret\":\"do-not-print\"",
            b"{\"invalid\":\"\xff\"}\n",
            b"\xef\xbb\xbf{}\n",
        ] {
            let input = [b"{}\n", bad].concat();
            let error = ingest(&input[..]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("line 2"));
            assert!(!error.to_string().contains("do-not-print"));
        }
    }

    #[test]
    fn enforces_limit_before_reading_the_rest_of_a_large_line() {
        let mut exact = vec![b' '; MAX_LINE_BYTES];
        exact[..2].copy_from_slice(b"{}");
        assert_eq!(ingest(&exact[..]).unwrap().records, 1);
        exact[MAX_LINE_BYTES - 1] = b'\n';
        assert_eq!(ingest(&exact[..]).unwrap().records, 1);

        let oversized = vec![b' '; MAX_LINE_BYTES * 4];
        let mut reader = Cursor::new(oversized);
        assert_eq!(
            ingest(&mut reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(reader.position(), (MAX_LINE_BYTES + 1) as u64);
    }

    #[test]
    fn propagates_read_failure() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("synthetic read failure"))
            }
        }
        let error = ingest(BufReader::new(FailingReader)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn handles_deep_nesting_within_the_line_bound() {
        let input = format!(
            "{{\"nested\":{}0{}}}",
            "[".repeat(20_000),
            "]".repeat(20_000)
        );
        assert_eq!(ingest(input.as_bytes()).unwrap().records, 1);
    }

    #[test]
    fn counts_duplicates_as_records_without_claiming_deduplication() {
        assert_eq!(
            ingest(&b"{\"uuid\":\"synthetic\"}\n{\"uuid\":\"synthetic\"}\n"[..])
                .unwrap()
                .records,
            2
        );
    }
}
