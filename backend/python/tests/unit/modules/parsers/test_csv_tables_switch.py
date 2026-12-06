"""The CSV worker entry stays a Python function, and calls Rust when the library loaded."""

from __future__ import annotations

import pickle

from app.modules.parsers.csv import table_detection

_CONTENT = b"id,name\n1,Ada\n2,Grace\n\n\nx,y\n9,8\n"


def test_read_csv_tables_stays_picklable_for_the_parse_worker() -> None:
    fn = pickle.loads(pickle.dumps(table_detection.read_csv_tables))

    assert fn.__module__ == "app.modules.parsers.csv.table_detection"
    assert fn(_CONTENT) == table_detection.read_csv_tables(_CONTENT)


def test_original_mode_keeps_the_python_reader(monkeypatch) -> None:
    rust_or_python = table_detection.read_csv_tables(_CONTENT)
    monkeypatch.setenv("RUST_ANYTHING_UNIT_CSV_TABLES", "original")

    assert table_detection.read_csv_tables(_CONTENT) == rust_or_python


def test_a_missing_library_leaves_the_python_reader(monkeypatch) -> None:
    monkeypatch.setattr(table_detection._CsvTablesRust, "fn", None)

    assert table_detection.read_csv_tables(b"") is None
    (table,) = table_detection.read_csv_tables(b"id\tname\n1\tAda\n", "\t")
    assert table["raw_rows"] == [["id", "name"], ["1", "Ada"]]
