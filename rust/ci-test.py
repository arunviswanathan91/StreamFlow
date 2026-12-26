"""Run the whole test suite and, when something fails, show what failed on the run's summary page.

`cargo test` stops at the first test program with a failure, so one mistake hides the next; `--no-fail-fast`
runs them all. The failures are then repeated as GitHub annotations, which can be read without opening the log.

    python3 rust/ci-test.py            run the tests (from any folder)
    python3 rust/ci-test.py LOGFILE    only read a saved log
"""
import re
import subprocess
import sys
from pathlib import Path

CHUNK, MOST = 3500, 9  # characters in one annotation, annotations in one step (GitHub shows ten)


def problems(lines):
    """Compiler errors, then every failed test with what it printed."""
    out, keep, seen = [], 0, set()
    for line in lines:
        if re.match(r"error(\[E\d+\])?:", line):
            keep = 6
        if keep:
            out.append(line)
            keep -= 1
    block, name = [], None
    for line in lines + ["failures:"]:
        head = re.match(r"---- (.+) stdout ----$", line)
        if head or line == "failures:" or line.startswith("test result:"):
            if name and name not in seen:
                seen.add(name)
                text = [b for b in block if b.strip() and not b.startswith("note: run with")]
                out += [f"FAILED {name}"] + [b[:600] for b in text[:12]]
            block, name = [], head.group(1) if head else None
        elif name:
            block.append(line)
    return out


def annotate(out):
    chunks, now = [], ""
    for line in out:
        if now and len(now) + len(line) > CHUNK:
            chunks.append(now)
            now = ""
        now += line + "\n"
    chunks.append(now)
    if len(chunks) > MOST:
        print(f"{len(chunks) - MOST} more parts are only in the log")
    for k, c in enumerate(chunks[:MOST], 1):
        c = c.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
        print(f"::error title=Tests that failed, part {k} of {len(chunks)}::{c}", flush=True)


def main():
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if len(sys.argv) > 1:
        annotate(problems(Path(sys.argv[1]).read_text(encoding="utf-8", errors="replace").splitlines()))
        return 0
    cmd = ["cargo", "test", "--workspace", "--release", "--locked", "--no-fail-fast"]
    run = subprocess.Popen(cmd, cwd=Path(__file__).parent, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    lines = []
    for raw in run.stdout:
        line = raw.decode("utf-8", "replace").rstrip("\r\n")
        print(line, flush=True)
        lines.append(line)
    code = run.wait()
    if code:
        annotate(problems(lines) or ["The tests stopped without naming one:"] + lines[-30:])
    return code


sys.exit(main())
