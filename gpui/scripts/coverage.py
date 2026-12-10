#!/usr/bin/env python3
"""Measure coverage of this crate without instrumenting its dependencies."""
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
SOURCES = ("src/main.rs", "src/museum.rs")
OUT = Path("target/coverage")


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def production_lines(lcov):
    # All unit tests live in trailing #[cfg(test)] mod tests blocks.
    cutoffs = {}
    for source in SOURCES:
        marker = Path(source).read_text().split("#[cfg(test)]\nmod tests {", 1)
        if len(marker) != 2:
            raise RuntimeError(f"Unit-test boundary not found in {source}")
        cutoffs[Path(source).resolve()] = marker[0].count("\n") + 1
    counts = {source: {} for source in cutoffs}
    source = None
    for entry in lcov.splitlines():
        if entry.startswith("SF:"):
            source = Path(entry[3:]).resolve()
        elif entry.startswith("DA:") and source in cutoffs:
            line, hits, *_ = entry[3:].split(",")
            if int(line) < cutoffs[source]:
                lines = counts[source]
                lines[int(line)] = max(int(hits), lines.get(int(line), 0))
    total_hit = total_lines = 0
    result = ["Production line coverage (unit-test bodies excluded)"]
    for source, lines in counts.items():
        hit, total = sum(hits > 0 for hits in lines.values()), len(lines)
        if not total:
            raise RuntimeError(f"Missing coverage data for {source}")
        total_hit += hit
        total_lines += total
        result.append(f"{source.relative_to(ROOT)}: {hit}/{total} ({hit / total:.2%})")
    result.append(f"TOTAL: {total_hit}/{total_lines} ({total_hit / total_lines:.2%})")
    return "\n".join(result) + "\n"


def main():
    os.chdir(ROOT)
    host = next(line[6:] for line in output("rustc", "-vV").splitlines() if line.startswith("host: "))
    llvm = Path(output("rustc", "--print", "sysroot")) / "lib" / "rustlib" / host / "bin"
    suffix = ".exe" if os.name == "nt" else ""
    cov, profdata = (str(llvm / (name + suffix)) for name in ("llvm-cov", "llvm-profdata"))
    if not all(Path(tool).is_file() for tool in (cov, profdata)):
        sys.exit("Install matching tools first: rustup component add llvm-tools")
    OUT.mkdir(parents=True, exist_ok=True)

    artifacts = output("cargo", "rustc", "--locked", "--profile", "test", "--bin",
                       "winampfy-gpui", "--message-format=json", "--", "-C", "instrument-coverage")
    binary, = (event["executable"] for row in artifacts.splitlines() if
               (event := json.loads(row)).get("executable") and event["profile"]["test"])
    raw, merged = OUT / "unit.profraw", OUT / "unit.profdata"
    raw.unlink(missing_ok=True)
    run(binary, env={**os.environ, "LLVM_PROFILE_FILE": str(raw.resolve())})
    run(profdata, "merge", "-sparse", raw, "-o", merged)
    inputs = [binary, f"-instr-profile={merged}"]
    lcov = output(cov, "export", "-format=lcov", *inputs, *SOURCES)
    (OUT / "lcov.info").write_text(lcov + "\n")
    run(cov, "show", "-format=html", f"-output-dir={OUT / 'html'}", *inputs, *SOURCES)
    report = production_lines(lcov)
    (OUT / "summary.txt").write_text(report)
    print(report, end="")
    print(f"Annotated source (includes test code): {OUT / 'html' / 'index.html'}")


if __name__ == "__main__":
    main()
