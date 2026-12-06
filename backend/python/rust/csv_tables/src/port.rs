//! The Rust port of `read_csv_tables` (`app/modules/parsers/csv/table_detection.py`).
//!
//! `read_raw_rows`, `get_table` and `find_tables` stay in Python: a file object cannot
//! cross the bridge, and the in-process path already holds its rows. The parse worker
//! sends one file to `read_csv_tables`, which is the call this port replaces.
//!
//! Return `Err` where the source raises. `rust-anything diff` checks the result.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};

use crate::js::utf16_string;

/// Python's `csv.field_size_limit()` default. A larger field raises, as `_csv` does.
const FIELD_LIMIT: usize = 131_072;

const CP1252_80: [u32; 32] = [
    0x20AC, 0xFFFD, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0xFFFD, 0x017D, 0xFFFD, 0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0xFFFD, 0x017E, 0x0178,
];

/// Port of `read_csv_tables` (`app/modules/parsers/csv/table_detection.py`).
///
/// `delimiter` defaults to `","` in the source.
///
/// `quotechar` defaults to `'"'` in the source. `None` here is that default: the binding
/// omits the argument as `None`.
pub fn read_csv_tables(
    content: Value,
    delimiter: String,
    quotechar: Option<String>,
) -> Result<Option<Vec<Value>>, String> {
    let delimiter = one_char("delimiter", &delimiter)?;
    let quotechar = match quotechar {
        Some(text) => one_char("quotechar", &text)?,
        None => '"',
    };
    let text = decode_text(&content)?;
    let rows = read_rows(&text, delimiter, quotechar)?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(find_tables(&rows)))
}

fn delimited(message: &str) -> String {
    // The bridge loads this file as the top-level module `table_detection`
    // (its folder has no `__init__.py`), and raises `Kind: text` from that class.
    format!("table_detection.DelimitedReadError: {message}")
}

fn one_char(name: &str, text: &str) -> Result<char, String> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(c),
        _ => Err(delimited(&format!(
            "\"{name}\" must be a 1-character string"
        ))),
    }
}

/// `decode_text` with `html=False`: a `str` loses one leading BOM, bytes follow the BOM,
/// strict UTF-8, then the lenient-UTF-8 versus Windows-1252 choice.
fn decode_text(content: &Value) -> Result<Vec<u32>, String> {
    match content {
        Value::String(text) => Ok(strip_leading_bom(text.chars().map(|c| c as u32).collect())),
        Value::Object(map) => {
            if let Some(units) = map.get("$utf16") {
                return Ok(strip_leading_bom(points_of_utf16(units)?));
            }
            if let Some(bytes) = map.get("$bytes") {
                return Ok(decode_bytes(&byte_list(bytes)?));
            }
            Err(delimited("'dict' object has no attribute 'startswith'"))
        }
        Value::Null => Err(delimited("'NoneType' object has no attribute 'startswith'")),
        Value::Bool(_) => Err(delimited("'bool' object has no attribute 'startswith'")),
        Value::Number(n) if n.is_f64() => {
            Err(delimited("'float' object has no attribute 'startswith'"))
        }
        Value::Number(_) => Err(delimited("'int' object has no attribute 'startswith'")),
        Value::Array(_) => Err(delimited("'list' object has no attribute 'startswith'")),
    }
}

fn strip_leading_bom(mut points: Vec<u32>) -> Vec<u32> {
    if points.first() == Some(&0xFEFF) {
        points.remove(0);
    }
    points
}

fn byte_list(value: &Value) -> Result<Vec<u8>, String> {
    let Some(items) = value.as_array() else {
        return Err(delimited("bytes"));
    };
    items
        .iter()
        .map(|item| {
            item.as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or_else(|| delimited("bytes"))
        })
        .collect()
}

fn points_of_utf16(value: &Value) -> Result<Vec<u32>, String> {
    let Some(items) = value.as_array() else {
        return Err(delimited("utf16"));
    };
    let units: Vec<u16> = items
        .iter()
        .map(|item| {
            item.as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .ok_or_else(|| delimited("utf16"))
        })
        .collect::<Result<_, _>>()?;
    Ok(utf16_points(&units))
}

fn utf16_points(units: &[u16]) -> Vec<u32> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        if (0xD800..0xDC00).contains(&unit)
            && let Some(low) = units.get(i + 1)
            && (0xDC00..0xE000).contains(low)
        {
            let high = (unit - 0xD800) as u32;
            let low = (*low - 0xDC00) as u32;
            out.push(0x1_0000 + ((high << 10) | low));
            i += 2;
            continue;
        }
        out.push(unit as u32);
        i += 1;
    }
    out
}

fn decode_bytes(content: &[u8]) -> Vec<u32> {
    // UTF-32 LE before UTF-16 LE: its BOM starts with the same two bytes.
    type Decode = fn(&[u8]) -> Vec<u32>;
    const BOMS: &[(&[u8], Decode)] = &[
        (&[0xFF, 0xFE, 0x00, 0x00], decode_utf32_le),
        (&[0x00, 0x00, 0xFE, 0xFF], decode_utf32_be),
        (&[0xEF, 0xBB, 0xBF], decode_utf8_replace),
        (&[0xFF, 0xFE], decode_utf16_le),
        (&[0xFE, 0xFF], decode_utf16_be),
    ];
    for (bom, decode) in BOMS {
        if let Some(rest) = content.strip_prefix(*bom) {
            return decode(rest);
        }
    }
    if let Ok(text) = std::str::from_utf8(content) {
        return text.chars().map(|c| c as u32).collect();
    }
    let lenient = String::from_utf8_lossy(content);
    let broken = lenient.chars().filter(|c| *c == '\u{FFFD}').count();
    let valid_non_ascii = lenient.chars().filter(|c| (*c as u32) > 0x7F).count() - broken;
    if valid_non_ascii > broken {
        return lenient.chars().map(|c| c as u32).collect();
    }
    decode_cp1252(content)
}

fn decode_utf8_replace(bytes: &[u8]) -> Vec<u32> {
    // The BOM branch decodes with `errors="replace"`, so a bad sequence is U+FFFD.
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| c as u32)
        .collect()
}

fn decode_utf16_le(bytes: &[u8]) -> Vec<u32> {
    decode_utf16(bytes, false)
}

fn decode_utf16_be(bytes: &[u8]) -> Vec<u32> {
    decode_utf16(bytes, true)
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> Vec<u32> {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let unit = if big_endian {
            u16::from_be_bytes([bytes[i], bytes[i + 1]])
        } else {
            u16::from_le_bytes([bytes[i], bytes[i + 1]])
        };
        units.push(unit);
        i += 2;
    }
    // A trailing byte is one U+FFFD, as Python's `errors="replace"` writes it.
    let mut points = utf16_points(&units);
    if i < bytes.len() {
        points.push(0xFFFD);
    }
    points
}

fn decode_utf32_le(bytes: &[u8]) -> Vec<u32> {
    decode_utf32(bytes, false)
}

fn decode_utf32_be(bytes: &[u8]) -> Vec<u32> {
    decode_utf32(bytes, true)
}

fn decode_utf32(bytes: &[u8], big_endian: bool) -> Vec<u32> {
    let mut out = Vec::with_capacity(bytes.len() / 4);
    let mut i = 0;
    while i + 3 < bytes.len() {
        let raw = if big_endian {
            u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
        } else {
            u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
        };
        i += 4;
        // Python keeps a surrogate and replaces a value past Unicode.
        if raw <= 0x10_FFFF {
            out.push(raw);
        } else {
            out.push(0xFFFD);
        }
    }
    if i < bytes.len() {
        out.push(0xFFFD);
    }
    out
}

fn decode_cp1252(bytes: &[u8]) -> Vec<u32> {
    bytes
        .iter()
        .map(|byte| match *byte {
            0x80..=0x9F => CP1252_80[(*byte - 0x80) as usize],
            other => other as u32,
        })
        .collect()
}

/// Python's `csv.reader` on the excel dialect, `strict=False`, field limit 131072.
/// A bare `\r` that is not a line ending raises the same `_csv.Error` text the source wraps.
fn read_rows(text: &[u32], delimiter: char, quotechar: char) -> Result<Vec<Vec<Vec<u32>>>, String> {
    let delimiter = delimiter as u32;
    let quotechar = quotechar as u32;
    let mut rows = Vec::new();
    let mut row: Vec<Vec<u32>> = Vec::new();
    let mut field: Vec<u32> = Vec::new();
    let mut quoted = false;
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        if quoted {
            if c == quotechar {
                if text.get(i + 1) == Some(&quotechar) {
                    push_field(&mut field, quotechar)?;
                    i += 2;
                    continue;
                }
                quoted = false;
                i += 1;
                continue;
            }
            push_field(&mut field, c)?;
            i += 1;
            continue;
        }
        if field.is_empty() && c == quotechar {
            quoted = true;
            i += 1;
            continue;
        }
        if c == delimiter {
            row.push(std::mem::take(&mut field));
            i += 1;
            continue;
        }
        if c == u32::from('\n') {
            end_row(&mut rows, &mut row, &mut field);
            i += 1;
            continue;
        }
        if c == u32::from('\r') {
            if text.get(i + 1) == Some(&u32::from('\n')) {
                end_row(&mut rows, &mut row, &mut field);
                i += 2;
                continue;
            }
            if i + 1 < text.len() {
                return Err(delimited(
                    "new-line character seen in unquoted field - do you need to open the file with newline=''?",
                ));
            }
            end_row(&mut rows, &mut row, &mut field);
            break;
        }
        push_field(&mut field, c)?;
        i += 1;
    }
    if quoted || !field.is_empty() || !row.is_empty() {
        end_row(&mut rows, &mut row, &mut field);
    }
    Ok(rows)
}

fn push_field(field: &mut Vec<u32>, c: u32) -> Result<(), String> {
    if field.len() >= FIELD_LIMIT {
        return Err(delimited(&format!(
            "field larger than field limit ({FIELD_LIMIT})"
        )));
    }
    field.push(c);
    Ok(())
}

fn end_row(rows: &mut Vec<Vec<Vec<u32>>>, row: &mut Vec<Vec<u32>>, field: &mut Vec<u32>) {
    row.push(std::mem::take(field));
    rows.push(std::mem::take(row));
}

fn py_isspace(cp: u32) -> bool {
    // Python's `str.isspace` includes the C1 separators Rust's `is_whitespace` leaves out.
    matches!(cp, 0x1C..=0x1F) || char::from_u32(cp).is_some_and(|c| c.is_whitespace())
}

fn stripped(cell: &[u32]) -> &[u32] {
    let mut start = 0;
    let mut end = cell.len();
    while start < end && py_isspace(cell[start]) {
        start += 1;
    }
    while end > start && py_isspace(cell[end - 1]) {
        end -= 1;
    }
    &cell[start..end]
}

fn cell(rows: &[Vec<Vec<u32>>], row: usize, col: usize) -> Option<&[u32]> {
    rows.get(row)
        .and_then(|cells| cells.get(col).map(Vec::as_slice))
}

/// `find_tables` / `get_table`, on rows this reader just produced.
///
/// The row immediately under a table's first row does not end it: the source's
/// `row != start_row + 1` guard. One blank line is therefore inside the table,
/// and the blank cells are the `"null"` placeholder.
fn find_tables(all_rows: &[Vec<Vec<u32>>]) -> Vec<Value> {
    if all_rows.is_empty() {
        return Vec::new();
    }
    let max_cols = all_rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut visited = vec![false; all_rows.len().saturating_mul(max_cols)];
    let mut tables = Vec::new();
    for row_idx in 0..all_rows.len() {
        for col_idx in 0..max_cols {
            let at = row_idx * max_cols + col_idx;
            if visited.get(at).copied().unwrap_or(true) {
                continue;
            }
            if cell(all_rows, row_idx, col_idx).is_some_and(|value| !stripped(value).is_empty()) {
                tables.push(get_table(
                    all_rows,
                    row_idx,
                    col_idx,
                    &mut visited,
                    max_cols,
                ));
            }
        }
    }
    tables
}

fn visited_index(row: usize, col: usize, max_cols: usize) -> usize {
    row * max_cols + col
}

fn get_table(
    all_rows: &[Vec<Vec<u32>>],
    start_row: usize,
    start_col: usize,
    visited: &mut [bool],
    max_cols: usize,
) -> Value {
    let max_row_in_file = all_rows.len() - 1;
    let mut max_col = start_col;
    for col in start_col..max_cols {
        let mut has_data = false;
        for row in start_row..=max_row_in_file {
            if let Some(value) = cell(all_rows, row, col)
                && !stripped(value).is_empty()
            {
                has_data = true;
                max_col = col;
                break;
            }
        }
        if !has_data {
            break;
        }
    }

    let mut max_row = start_row;
    for row in (start_row + 1)..=max_row_in_file {
        let mut has_data = false;
        for col in start_col..=max_col {
            if let Some(value) = cell(all_rows, row, col)
                && !stripped(value).is_empty()
            {
                has_data = true;
                max_row = row;
                break;
            }
        }
        if !has_data && row != start_row + 1 {
            break;
        }
    }

    let mut raw_rows = Vec::with_capacity(max_row - start_row + 1);
    for row_idx in start_row..=max_row {
        let mut row_data = Vec::with_capacity(max_col - start_col + 1);
        for col in start_col..=max_col {
            match cell(all_rows, row_idx, col).map(stripped) {
                Some(value) if !value.is_empty() => {
                    row_data.push(points_to_json(value));
                    let at = visited_index(row_idx, col, max_cols);
                    if let Some(slot) = visited.get_mut(at) {
                        *slot = true;
                    }
                }
                _ => row_data.push(Value::String("null".to_string())),
            }
        }
        raw_rows.push(Value::Array(row_data));
    }

    let mut object = Map::new();
    object.insert("raw_rows".to_string(), Value::Array(raw_rows));
    object.insert("start_row".to_string(), Value::from(start_row + 1));
    object.insert("end_row".to_string(), Value::from(max_row + 1));
    object.insert("start_col".to_string(), Value::from(start_col));
    Value::Object(object)
}

fn points_to_json(points: &[u32]) -> Value {
    let mut units = Vec::with_capacity(points.len());
    for point in points {
        let point = *point;
        if point <= 0xFFFF {
            units.push(point as u16);
        } else {
            let shifted = point - 0x1_0000;
            units.push(0xD800 + (shifted >> 10) as u16);
            units.push(0xDC00 + (shifted & 0x3FF) as u16);
        }
    }
    utf16_string(&units)
}
