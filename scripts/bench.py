#!/usr/bin/env python3
"""Measure only the release CLI against repeated synthetic fixtures on Linux."""
import json
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

root = Path(__file__).resolve().parents[1]
binary = root / "target/release/ai-monitor"
fixture = (root / "tests/fixtures/synthetic.jsonl").read_bytes()
if not binary.is_file():
    raise SystemExit("Build first: cargo build --locked --release")

print(f"binary_bytes={binary.stat().st_size}")
print("Synthetic repeated records; 3 runs per size; startup included; warm filesystem cache.")
with tempfile.TemporaryDirectory(prefix="ai-monitor-bench-") as directory:
    data = Path(directory) / "synthetic.jsonl"
    rss_file = Path(directory) / "rss.txt"
    for repeats in (10_000, 100_000):
        with data.open("wb") as output:
            chunk = fixture * 1_000
            for _ in range(repeats // 1_000):
                output.write(chunk)
        elapsed, rss = [], []
        for _ in range(3):
            start = time.perf_counter()
            result = subprocess.run(
                ["/usr/bin/time", "-f", "%M", "-o", str(rss_file),
                 str(binary), "ingest", str(data)],
                capture_output=True, text=True, check=True,
            )
            elapsed.append(time.perf_counter() - start)
            assert not result.stderr, result.stderr
            assert json.loads(result.stdout) == {
                "records": fixture.count(b"\n") * repeats,
                "bytes": len(fixture) * repeats,
            }
            rss.append(int(rss_file.read_text()))
        print(json.dumps({
            "records": fixture.count(b"\n") * repeats,
            "bytes": data.stat().st_size,
            "elapsed_seconds": [round(s, 6) for s in elapsed],
            "median_seconds": round(statistics.median(elapsed), 6),
            "peak_rss_kib": rss,
        }))
