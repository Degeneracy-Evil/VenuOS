#!/usr/bin/env python3
"""Audit LTP case boundaries in a platform export or raw serial logs."""

import argparse
import re
from html.parser import HTMLParser
from pathlib import Path

from timing import logs

GROUP = re.compile(r"#### OS COMP TEST GROUP (START|END) ltp-(\S+) ####")
START = re.compile(r"RUN LTP CASE (\S+)")
EXIT = re.compile(r"FAIL LTP CASE (\S+) : (\d+)")
KEYS = ("passed", "failed", "broken", "skipped", "warnings")
FIELD = re.compile(r"(" + "|".join(KEYS) + r")\s+\d+")
MARKER = re.compile(r"^(?:RUN LTP CASE |FAIL LTP CASE |Summary:|#### OS COMP TEST GROUP |"
                    + "|".join(k + r"\s+" for k in KEYS) + r").*$", re.M)


class TextView(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []

    def handle_data(self, data):
        self.parts.append(data)


def audit(text, lists=None):
    """Return group counts and structural errors. An exit need not have a summary."""
    counts, errors = [], []
    group = active = None
    before = 0
    status = dict(re.findall(r"^@end (\S+) ltp_testcode.sh \S+ (\d+)$", text, re.M))
    if "超过1MB" in text:
        errors.append("platform truncated serial log")
    for n, line in enumerate(text.splitlines(), 1):
        boundary = GROUP.fullmatch(line)
        if boundary and boundary[1] == "START":
            if group:
                errors.append(f"{n} missing END for {group}")
            group, active = boundary[2], None
            names = (lists / f"{group}.lst").read_text().splitlines() if lists else None
            exits = summaries = without = 0
            index = stage = 0
            view = []
            continue
        if group is None:
            if boundary or START.fullmatch(line) or EXIT.fullmatch(line):
                errors.append(f"{n} missing group START")
            continue
        view.append(line)
        start, end = START.fullmatch(line), EXIT.fullmatch(line)
        field = FIELD.fullmatch(line)
        if (boundary or start or end or line == "Summary:") and stage:
            errors.append(f"{n} incomplete summary for {active}")
            stage = 0
        if boundary or start:
            if active:
                suffix = f" (group rc={status[group]})" if boundary and group in status else ""
                errors.append(f"{n} missing exit for {active}{suffix}")
            if boundary:
                if boundary[2] != group:
                    errors.append(f"{n} wrong group END for {group}")
                # Simulate embedding raw serial text in the platform's HTML.
                block = "\n".join(view)
                parser = TextView()
                parser.feed("<div>" + block + "</div>")
                parser.close()
                if MARKER.findall("".join(parser.parts)) != MARKER.findall(block):
                    errors.append(f"{group} HTML round trip changed markers")
                if not exits:
                    errors.append(f"{group} no exits")
                counts.append((group, exits, summaries, without))
                group = active = None
            else:
                active, before = start[1], summaries
                if names is not None:
                    if index >= len(names) or names[index] != active:
                        errors.append(f"{n} expected {names[index:index+1]}, got {active}")
                        if active in names[index:]:
                            index = names.index(active, index)
                    index += 1
        elif end:
            if end[1] != active:
                errors.append(f"{n} exit for {end[1]} while running {active}")
            elif end[2] == "0" and before == summaries:
                without += 1
            exits += 1
            active = None
        elif line == "Summary:":
            if not active:
                errors.append(f"{n} orphan summary")
            stage = 1
        elif field:
            if not stage or field[1] != KEYS[stage - 1]:
                errors.append(f"{n} unexpected {field[1]} for {active}")
                stage = 0
            elif stage == len(KEYS):
                summaries += 1
                stage = 0
            else:
                stage += 1
        elif line.startswith(("RUN LTP CASE", "FAIL LTP CASE", "Summary:")):
            errors.append(f"{n} malformed marker")
    if group:
        counts.append((group, exits, summaries, without))
        errors.append(f"missing END for {group}, active={active}")
    if not counts:
        errors.append("no LTP groups")
    return counts, errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--lists", type=Path, help="expected order under <arch>/<libc>.lst")
    parser.add_argument("--arch", choices=("rv", "la"), help="architecture for raw serial input")
    args = parser.parse_args()
    failed = False
    for path in args.files:
        for arch, text in logs(path.read_text()):
            if arch == "serial":
                arch = args.arch or arch
            if args.lists and arch == "serial":
                parser.error("--lists requires --arch for raw serial logs")
            counts, errors = audit(text, args.lists / arch if args.lists else None)
            for lib, exits, summaries, empty in counts:
                print(path.name, arch, lib, f"exits={exits} summaries={summaries} rc0_no_summary={empty}")
            for error in errors:
                print(path.name, arch, error)
            failed |= bool(errors)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
