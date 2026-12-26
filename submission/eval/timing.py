#!/usr/bin/env python3
"""Show guest uptime markers from a competition result page or serial log."""

import argparse
import html
import re
from pathlib import Path


def logs(text):
    blocks = re.findall(r'<div id="content(10[12])"[^>]*>(.*?)</div>', text, re.S)
    if not blocks:
        yield "serial", text
    for number, block in blocks:
        yield {"101": "rv", "102": "la"}[number], html.unescape(block)


def report(text):
    group = None
    for line in text.splitlines():
        fields = line.split()
        if not fields:
            continue
        if fields[0] == "@begin" and len(fields) == 4:
            _, libc, script, stamp = fields
            group = (libc, script)
            start = float(stamp)
            count, last, slow, late, current = 0, "-", [], [], "?"
        elif not group:
            continue
        elif line.startswith("RUN LTP CASE ") and len(fields) == 4:
            current = fields[3]
        elif fields[0] == "@ltp-late" and len(fields) == 7 and all(x.isdecimal() for x in fields[1:]):
            late.append((current, *fields[1:]))
        elif line.startswith("FAIL LTP CASE ") and len(fields) == 6:
            count += 1
            last = fields[3]
            current = "?"
        elif fields[0] == "@ltp" and len(fields) == 4:
            _, index, stamp, duration = fields
            if float(duration) >= 2:
                # Avoid attaching a duration to the wrong case after a lost marker.
                name = last if int(index) == count else "?"
                slow.append((float(duration), name, index, stamp))
        elif fields[0] == "@end" and tuple(fields[1:3]) == group and len(fields) == 5:
            yield from group_lines(*group, start, float(fields[3]), fields[4], count, last, slow, late)
            group = None
    if group:
        yield from group_lines(*group, start, None, "-", count, last, slow, late)


def group_lines(libc, script, start, end, rc, count, last, slow, late):
    duration = f"{end - start:.2f}s" if end is not None else "partial"
    yield f"{libc} {script} start={start:.2f} elapsed={duration} rc={rc}"
    if script == "ltp_testcode.sh":
        measured = sum(item[0] for item in slow)
        yield f"  exits={count} last={last} slow={len(slow)} slow_total={measured:.2f}s"
        for elapsed, name, index, stamp in sorted(slow, reverse=True):
            yield f"  {index:>4} {elapsed:>8.2f}s {name} end={stamp}"
        for name, start_ms, timeout, term, kill, reap, done in late:
            yield (f"  late {name} ms start={start_ms} timeout={timeout} term={term} "
                   f"kill={kill} reap={reap} done={done}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, nargs="+")
    for path in parser.parse_args().files:
        for arch, content in logs(path.read_text(errors="replace")):
            print(path.name, arch)
            if "超过1MB" in content:
                print("  truncated")
            for row in report(content):
                print(row)


if __name__ == "__main__":
    main()
