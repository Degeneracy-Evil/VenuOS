#!/usr/bin/env python3
"""Extract submission scores from the platform's HTML evaluation result.

The platform exports a result page such as ``评测结果.txt``.  This script
reads the page with the Python standard library, renders the score table as
Markdown/CSV/JSON, and can save a run report plus generated history files in
a record directory.
"""

from __future__ import annotations

import argparse
import csv
import io
import json
import re
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from html.parser import HTMLParser
from pathlib import Path
from typing import Iterable


SCORE_COLUMNS = ("glibc-la", "glibc-rv", "musl-la", "musl-rv")
TOTAL_COLUMN = "总分"
HISTORY_FIELDS = (
    "commit_time",
    "revision",
    "status",
    "start_time",
    "end_time",
    "duration_seconds",
    "total",
    "glibc_la",
    "glibc_rv",
    "musl_la",
    "musl_rv",
    "report",
)


@dataclass
class Evaluation:
    source_name: str
    commit_time: str
    status: str
    start_time: str
    end_time: str
    total: str
    headers: list[str]
    rows: list[list[str]]

    @property
    def columns(self) -> list[str]:
        return self.headers[1:]

    @property
    def subtotal(self) -> dict[str, str]:
        for row in self.rows:
            if row and row[0] == TOTAL_COLUMN:
                return dict(zip(self.headers[1:], row[1:]))
        return {}

    @property
    def duration_seconds(self) -> float | None:
        try:
            start = datetime.fromisoformat(self.start_time)
            end = datetime.fromisoformat(self.end_time)
        except ValueError:
            return None
        return (end - start).total_seconds()


class _TableParser(HTMLParser):
    """Collect rows from the outermost table in a small HTML fragment."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.rows: list[list[str]] = []
        self._table_depth = 0
        self._row: list[str] | None = None
        self._cell: list[str] | None = None

    def handle_starttag(self, tag: str, attrs) -> None:
        if tag == "table":
            self._table_depth += 1
        elif self._table_depth == 1 and tag == "tr":
            self._row = []
        elif self._table_depth == 1 and tag in ("th", "td"):
            self._cell = []

    def handle_endtag(self, tag: str) -> None:
        if tag == "table":
            if self._table_depth == 1 and self._cell is not None:
                self._finish_cell()
            self._table_depth -= 1
        elif self._table_depth == 1 and tag in ("th", "td"):
            self._finish_cell()
        elif self._table_depth == 1 and tag == "tr":
            if self._row:
                self.rows.append(self._row)
            self._row = None

    def handle_data(self, data: str) -> None:
        if self._cell is not None:
            self._cell.append(data)

    def _finish_cell(self) -> None:
        if self._row is not None and self._cell is not None:
            self._row.append(_clean_text("".join(self._cell)))
        self._cell = None


def _clean_text(text: str) -> str:
    return re.sub(r"\s+", " ", text.replace("\xa0", " ")).strip()


def _search(pattern: str, text: str, what: str) -> str:
    match = re.search(pattern, text, re.S)
    if match is None:
        raise ValueError(f"cannot find {what} in the evaluation result")
    return _clean_text(match.group(1))


def _find_score_table(text: str) -> list[list[str]]:
    heading = text.find("得分详情")
    section = text[heading:] if heading >= 0 else text
    match = re.search(r"<table\b[^>]*>(.*?)</table>", section, re.S | re.I)
    if match is None:
        raise ValueError("cannot find the score table in the evaluation result")

    parser = _TableParser()
    parser.feed(match.group(0))
    parser.close()
    if not parser.rows:
        raise ValueError("the score table is empty")
    return parser.rows


def parse_result(path: Path) -> Evaluation:
    text = path.read_text(encoding="utf-8", errors="replace")
    commit_time = _search(r"最后一次提交时间：\s*([^<\n]+)", text, "commit time")
    status = _search(
        r"最后一次提交时间：.*?</p>\s*<p[^>]*>(.*?)</p>", text, "submission status"
    )
    start_time = _search(r"开始时间：\s*([^<\n]+)", text, "evaluation start time")
    end_time = _search(r"结束时间：\s*([^<\n]+)", text, "evaluation end time")
    total = _search(r"总分：\s*([^<\n]+)", text, "total score")

    table = _find_score_table(text)
    headers = table[0]
    rows = table[1:]
    expected = ["测试点", *SCORE_COLUMNS, TOTAL_COLUMN]
    if headers != expected:
        raise ValueError(
            f"unexpected score table headers: {headers!r} (expected {expected!r})"
        )
    for row in rows:
        if len(row) != len(headers):
            raise ValueError(f"score row has wrong number of cells: {row!r}")

    return Evaluation(
        source_name=path.name,
        commit_time=commit_time,
        status=status,
        start_time=start_time,
        end_time=end_time,
        total=total,
        headers=headers,
        rows=rows,
    )


def _format_duration(seconds: float | None) -> str:
    if seconds is None:
        return "-"
    seconds = int(round(seconds))
    hours, remainder = divmod(seconds, 3600)
    minutes, seconds = divmod(remainder, 60)
    if hours:
        return f"{hours}h {minutes:02d}m {seconds:02d}s"
    if minutes:
        return f"{minutes}m {seconds:02d}s"
    return f"{seconds}s"


def render_markdown(evaluation: Evaluation, revision: str | None = None) -> str:
    lines = [
        "# 评测记录",
        "",
        f"- 原始结果：`{evaluation.source_name}`",
        f"- 提交版本：`{revision or '-'}`",
        f"- 平台最后提交时间：{evaluation.commit_time}",
        f"- 平台状态：{evaluation.status}",
        f"- 评测开始：{evaluation.start_time}",
        f"- 评测结束：{evaluation.end_time}",
        f"- 评测耗时：{_format_duration(evaluation.duration_seconds)}",
        f"- 平台总分：**{evaluation.total}**",
        "",
        "## 测试点得分",
        "",
    ]
    lines.append("| " + " | ".join(evaluation.headers) + " |")
    lines.append("| " + " | ".join(["---"] + ["---:"] * (len(evaluation.headers) - 1)) + " |")
    for row in evaluation.rows:
        cells = [cell.replace("|", "\\|") for cell in row]
        lines.append("| " + " | ".join(cells) + " |")
    lines.extend(
        [
            "",
            "表中的分数取自评测页面；最后一行为平台给出的列合计。"
            "页首总分是平台最终总分，脚本不重新计算评分规则。",
            "",
        ]
    )
    return "\n".join(lines)


def render_csv(evaluation: Evaluation) -> str:
    output = io.StringIO()
    writer = csv.writer(output, lineterminator="\n")
    writer.writerow(evaluation.headers)
    writer.writerows(evaluation.rows)
    return output.getvalue()


def render_json(evaluation: Evaluation, revision: str | None = None) -> str:
    payload = {
        "source": evaluation.source_name,
        "revision": revision,
        "commit_time": evaluation.commit_time,
        "status": evaluation.status,
        "start_time": evaluation.start_time,
        "end_time": evaluation.end_time,
        "duration_seconds": evaluation.duration_seconds,
        "total": evaluation.total,
        "columns": evaluation.columns,
        "rows": [
            {"name": row[0], "scores": dict(zip(evaluation.columns, row[1:]))}
            for row in evaluation.rows
        ],
    }
    return json.dumps(payload, ensure_ascii=False, indent=2) + "\n"


def _load_history(record_dir: Path) -> list[dict[str, str]]:
    """Return the existing history records, with the new result merged in."""

    history_path = record_dir / "history.csv"
    existing: list[dict[str, str]] = []
    if history_path.exists():
        with history_path.open(newline="", encoding="utf-8") as handle:
            for row in csv.DictReader(handle):
                if row.get("commit_time") and row.get("start_time"):
                    existing.append({key: row.get(key, "") for key in HISTORY_FIELDS})
    return existing


def _history_record(
    evaluation: Evaluation,
    revision: str | None,
    report: str,
) -> dict[str, str]:
    subtotal = evaluation.subtotal
    duration = evaluation.duration_seconds
    return {
        "commit_time": evaluation.commit_time,
        "revision": revision or "-",
        "status": evaluation.status,
        "start_time": evaluation.start_time,
        "end_time": evaluation.end_time,
        "duration_seconds": f"{duration:.3f}" if duration is not None else "",
        "total": evaluation.total,
        "glibc_la": subtotal.get("glibc-la", ""),
        "glibc_rv": subtotal.get("glibc-rv", ""),
        "musl_la": subtotal.get("musl-la", ""),
        "musl_rv": subtotal.get("musl-rv", ""),
        "report": report,
    }


def _write_history(records: Iterable[dict[str, str]], record_dir: Path) -> None:
    records = list(records)

    def sort_key(record: dict[str, str]) -> datetime:
        try:
            return datetime.fromisoformat(record["start_time"])
        except ValueError:
            return datetime.min.replace(tzinfo=timezone.utc)

    records.sort(key=sort_key, reverse=True)
    history_csv = record_dir / "history.csv"
    with history_csv.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=HISTORY_FIELDS, lineterminator="\n")
        writer.writeheader()
        writer.writerows(records)

    lines = [
        "# 评测分数记录",
        "",
        "由 `collect_scores.py --record` 生成，按评测开始时间倒序排列。",
        "平台总分取自结果页页首；各 libc/架构列为结果页测试点表格的列合计。",
        "",
        "| 评测开始 | 提交 | 提交时间 | 状态 | 平台总分 | glibc-la | glibc-rv | musl-la | musl-rv | 详情 |",
        "| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | --- |",
    ]
    for record in records:
        lines.append(
            "| "
            + " | ".join(
                [
                    record["start_time"],
                    f"`{record['revision']}`",
                    record["commit_time"],
                    record["status"],
                    record["total"],
                    record["glibc_la"],
                    record["glibc_rv"],
                    record["musl_la"],
                    record["musl_rv"],
                    f"[详情]({record['report']})",
                ]
            )
            + " |"
        )
    lines.append("")
    (record_dir / "history.md").write_text("\n".join(lines), encoding="utf-8")


def record_result(evaluation: Evaluation, revision: str | None, record_dir: Path) -> Path:
    record_dir.mkdir(parents=True, exist_ok=True)
    try:
        start = datetime.fromisoformat(evaluation.start_time)
        stem = start.strftime("%Y-%m-%d-%H%M%S")
    except ValueError:
        stem = datetime.now().strftime("run-%Y-%m-%d-%H%M%S")
    if revision:
        stem += f"-{revision}"
    relative_report = f"runs/{stem}.md"
    report_path = record_dir / relative_report
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(render_markdown(evaluation, revision), encoding="utf-8")

    records = [
        record
        for record in _load_history(record_dir)
        if (record["commit_time"], record["start_time"])
        not in {(evaluation.commit_time, evaluation.start_time)}
    ]
    records.append(_history_record(evaluation, revision, relative_report))
    _write_history(records, record_dir)
    return report_path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("result", type=Path, help="platform result HTML file")
    parser.add_argument("--revision", help="commit hash/label to record")
    parser.add_argument(
        "--format",
        choices=("markdown", "csv", "json"),
        default="markdown",
        help="standalone output format (default: markdown)",
    )
    parser.add_argument(
        "--output", type=Path, help="write standalone output to this file"
    )
    parser.add_argument(
        "--record",
        type=Path,
        metavar="DIR",
        help="write a run report and update history files in DIR",
    )
    args = parser.parse_args()

    if args.record and args.output:
        parser.error("--record and --output cannot be used together")

    try:
        evaluation = parse_result(args.result)
        if args.record:
            report = record_result(evaluation, args.revision, args.record)
            print(f"recorded {report}")
        else:
            if args.format == "markdown":
                output = render_markdown(evaluation, args.revision)
            elif args.format == "csv":
                output = render_csv(evaluation)
            else:
                output = render_json(evaluation, args.revision)
            if args.output:
                args.output.write_text(output, encoding="utf-8")
                print(f"wrote {args.output}")
            else:
                sys.stdout.write(output)
    except (OSError, ValueError) as exc:
        parser.exit(1, f"error: {exc}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
