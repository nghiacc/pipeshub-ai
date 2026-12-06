#!/usr/bin/env python3
"""Time the parse-pool CPU on synthetic files.

This is the workload for ``rust-anything profile``. It calls the functions a
parse worker runs for a large CSV, a plain-text log, and a markdown file.
It prints counts and seconds only.

A profile of this script (rust-anything 5.1.1) put
``convert_markdown_to_blocks`` at 78% of the run, most of that inside
markdown-it, and ``read_csv_tables`` at 16%, with ``get_table`` the largest
block of time in this repository. Those two calls are
``rust/markdown_blocks`` and ``rust/csv_tables``. Plain text was 2% and stays
in Python.

Run from ``backend/python``:

    PYTHONPATH=. python3 scripts/parse_hotpath_bench.py
"""

from __future__ import annotations

import time

from app.modules.parsers.csv.table_detection import read_csv_tables
from app.modules.parsers.markdown.markdown_to_blocks import convert_markdown_to_blocks
from app.modules.parsers.text.plain_text_parser import plain_text_to_blocks

# One dense sheet, then many small tables split by a blank line. Both shapes
# go through read_csv_tables, which is what the parse worker is sent.
_DENSE_ROWS = 40_000
_DENSE_COLS = 12
_TABLES = 80
_TABLE_ROWS = 120
_TABLE_COLS = 8
_LOG_LINES = 80_000
_MD_SECTIONS = 4_000
_PASSES = 3


def _dense_csv() -> bytes:
    header = ",".join(f"col{i}" for i in range(_DENSE_COLS))
    # A few non-ASCII cells, so a port is timed on the same indexing as the
    # pipeline, not on an ASCII-only special case.
    row = ",".join(f"v{i}" for i in range(_DENSE_COLS - 1)) + ",café"
    return (header + "\n" + (row + "\n") * _DENSE_ROWS).encode()


def _multi_csv() -> bytes:
    parts: list[str] = []
    row = ",".join(f"c{i}" for i in range(_TABLE_COLS))
    block = (row + "\n") * _TABLE_ROWS
    for index in range(_TABLES):
        parts.append(f"id,name\n{index},row\n")
        parts.append(block)
        parts.append("\n")
    return "".join(parts).encode()


def _log_text() -> str:
    line = "2026-12-06T00:00:00Z level=info msg=indexed record=rec bytes=4096\n"
    return line * _LOG_LINES


def _markdown() -> str:
    section = (
        "## Section\n\n"
        "A paragraph about the indexed record, with a [link](https://example.com/doc) "
        "and a list.\n\n"
        "- alpha\n- beta\n- café\n\n"
        "| id | name |\n| --- | --- |\n| 1 | ada |\n\n"
    )
    return section * _MD_SECTIONS


def main() -> None:
    dense = _dense_csv()
    multi = _multi_csv()
    log_text = _log_text()
    markdown = _markdown()
    tables = 0
    rows = 0
    blocks = 0
    md_blocks = 0
    started = time.perf_counter()
    for _ in range(_PASSES):
        for content in (dense, multi):
            found = read_csv_tables(content)
            tables += len(found or [])
            rows += sum(len(table["raw_rows"]) for table in found or [])
        blocks += len(plain_text_to_blocks(log_text).blocks)
        md_blocks += len(convert_markdown_to_blocks(markdown).blocks)
    elapsed = time.perf_counter() - started
    print(
        f"passes={_PASSES} tables={tables} rows={rows} "
        f"text_blocks={blocks} markdown_blocks={md_blocks} seconds={elapsed:.2f}"
    )


if __name__ == "__main__":
    main()
