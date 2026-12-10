# AI Monitor

A local-first Rust CLI for investigating AI-assisted code changes. Target:
Fedora Workstation, with Claude Desktop **Code** as the first integration.
Humans retain architectural ownership; claims about changes require Git evidence.

## Status

The v1 CLI passed synthetic tests and an
end-to-end check with one disposable Claude Desktop Local Code session on Fedora
44. Import, repeat-import deduplication, and reporting with Git evidence all
passed. See [validation results](docs/validation.md).

Read-only discovery found Fedora 44, Rust 1.99.1 and Claude Desktop packages.
Candidate session directories exist; their contents were not read or transferred.
See [discovery and next steps](docs/discovery.md).

## Run

```sh
cargo run --locked -- ingest tests/fixtures/synthetic.jsonl
printf '{}\n{}\n' | cargo run --locked -- ingest -
```

The command reads a regular file or stdin and prints one JSON summary:
`{"records":3,"bytes":...}`. It retains no events, creates no database, and makes
no network calls. Files should be closed/stable copies you are authorized to read.
Do not copy proprietary logs into this repository or share them in chat.

- One JSON object per line; unknown fields are accepted. No schema is inferred.
- LF, CRLF and a valid final record without a newline are accepted.
- Empty input yields zero counts. Blank lines, non-objects, invalid UTF-8/JSON,
  multiple values per line and incomplete records fail with a nonzero exit status.
- Each line is limited to **1 MiB including its line ending**. The reader consumes
  at most one extra byte to detect an oversized line; memory does not accumulate
  with the number of records. Large legitimate records need an explicit decision.
- Errors identify line/column where available, never payload content. A failed
  scan emits no success summary. Byte counts include whitespace and line endings.
- The `ingest` check counts duplicate records separately. Use `import` for
  persistent metadata and deduplication.

## Session reports

Build with `cargo build --locked --release`. The SQLite dependency bundles SQLite
and requires a C compiler. Start with the synthetic fixture:

```sh
mkdir -p local-data
target/release/ai-monitor import tests/fixtures/synthetic.jsonl --db local-data/monitor.db
target/release/ai-monitor sessions --db local-data/monitor.db
target/release/ai-monitor report synthetic-session --db local-data/monitor.db --repo .
```

Use `discover ROOT` to count candidate JSONL files without opening them. Pass only
transcripts you are authorized to inspect to `import`. Imports require complete,
newline-terminated records and roll back on error. Reimports deduplicate event
metadata. Session reports cover tool activity and reported usage, with incomplete
output token counts. Git evidence describes the explicitly supplied checkout at
report time. The [Claude contract](docs/claude-contract.md) describes the supported transcript fields and compatibility limits. Use `sessions --db DB --offset N` for later pages.

## Develop in Codex

Open this directory as the project; [AGENTS.md](AGENTS.md) is the implementation
contract. This is a local source handoff, not a claim that a chat or remote
repository was automatically migrated. Start with:

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
python3 scripts/bench.py
```

The benchmark uses temporary synthetic files, checks output, and reports elapsed
time, peak RSS and binary size. See [measured results](docs/validation.md).
Builds use Cargo's cache when available; add `--offline` to prevent downloads.

## Engineering contract

Write the simplest correct, maintainable code an experienced senior engineer
would accept. Keep scope strict; reuse existing logic; remove dead or redundant
code. No speculative features, abstractions, dependencies, concurrency or logging.
Preserve error handling and resource safety; measure before optimizing.

JSON validation uses `serde_json`. SQLite provides durable metadata storage and
deduplication. The lockfile pins both dependencies. Change claims require Git
evidence, and the reports distinguish observed changes from authorship.
