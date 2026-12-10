# Validation — 2026-12-09

Fedora 44 x86_64; rustc 1.99.1, Cargo 1.99.1. Dependencies resolved from the
existing local cache; no downloads required. `Cargo.lock` records exact versions.

Passed:

```sh
cargo fmt --check
cargo test --offline --locked
cargo clippy --offline --locked --all-targets -- -D warnings
cargo build --offline --locked --release
python3 scripts/bench.py
```

Twelve tests cover file/stdin ingestion, counts, unknown fields, duplicate records,
empty input, CRLF, final lines without newlines, malformed/truncated JSON, blank
lines, non-object values, invalid UTF-8, BOM, multiple values per line, exact line
limits, bounded oversized reads, 20,000-level nesting, read/output failure, invalid
arguments and missing/directory inputs. Errors do not echo fixture payloads, and
invalid input produces no partial success summary. A separate temporary FIFO
check confirmed that non-regular input is rejected without waiting for a writer.

## Synthetic benchmark

Default Cargo release profile; binary size **491,976 bytes**. Each workload repeats
the checked-in 398-byte, three-record fixture. Three separate CLI processes per
size; files are freshly written and likely in the filesystem cache. Timing includes
process startup and the GNU time wrapper; peak RSS comes from `/usr/bin/time`.
Input generation is outside the timed interval; temporary files are cleaned up.

| Records | Input bytes | Elapsed seconds (3 runs) | Median seconds | Peak RSS KiB (3 runs) |
| ---: | ---: | --- | ---: | --- |
| 30,000 | 3,980,000 | 0.010488, 0.009656, 0.009103 | 0.009656 | 2108, 1940, 2304 |
| 300,000 | 39,800,000 | 0.068667, 0.067293, 0.066292 | 0.067293 | 2152, 2136, 2200 |

RSS did not grow proportionally with this tenfold increase in record count.
This is a local baseline, not a throughput guarantee or a worst-case memory bound.
Repeated small records do not represent real Claude sessions, cold disk I/O,
concurrent writers, near-limit payloads or adversarial nesting. The line limit
bounds retained input independently of file length; it is not a 1 MiB total-RSS
promise. Input files must remain stable during a scan; no atomic snapshot,
rotation handling or resumable ingestion is implemented.

No real session contents were used. Desktop Code storage mapping and schema
remain unverified; SQLite and Git/session correlation remain future milestones.

## v1 checks — 2026-12-10

The measurements above are for the initial ingestion milestone. The v1 CLI
passed 27 tests, including transaction rollback, event and message deduplication,
schema checks, and bounded Git evidence. A synthetic CLI smoke test imported
two events, reimported both as duplicates, listed the session, produced a report
with Git evidence, and scanned fixture metadata. Installed Claude Desktop
compatibility is pending validation with an authorized disposable Local session.

## Claude Desktop Local Code check — 2026-12-10

Validated one explicitly authorized disposable session in the documented local
Claude Code transcript directory.
The release CLI read 47 JSONL records (352,623 bytes), imported one user and
two assistant records, and skipped 44 records outside the supported event
types. A repeat import inserted zero records and reported three duplicates.
The session report included Git evidence for the disposable checkout.
Only aggregate counts were surfaced. The temporary database was removed.
This verifies the v1 workflow on this installation for the tested Local session.
