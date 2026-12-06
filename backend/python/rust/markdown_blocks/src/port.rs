//! CommonMark (plus tables) to the block model the markdown walker emits.
//!
//! Spans come from pulldown-cmark. The text of a heading, paragraph, list item
//! and quote is the source those spans cover, because that is what
//! `markdown_to_blocks` keeps: the inline source, not a re-rendered tree.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde_json::{Map, Value, json};

pub fn convert(markdown: &str, captions: &[(String, String)]) -> Value {
    let nodes = parse(markdown);
    let merged = merge_headings(nodes);
    emit(markdown, &merged, captions)
}

#[derive(Debug)]
enum Node {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    Code {
        language: Option<String>,
        content: String,
    },
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Quote {
        text: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Html {
        text: String,
    },
    Rule,
}

fn parse(markdown: &str) -> Vec<Node> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    let parser = Parser::new_ext(markdown, options).into_offset_iter();
    let mut out = Vec::new();
    // Depth of list items. Nested items stay inside the outer item's source.
    let mut item_depth: u32 = 0;
    let mut quote_depth: u32 = 0;
    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut in_header = false;
    let mut cell_at = 0..0;
    let mut skip_until: Option<TagEnd> = None;

    for (event, range) in parser {
        if let Some(end) = skip_until {
            if matches!(&event, Event::End(tag) if *tag == end) {
                skip_until = None;
            }
            continue;
        }
        // Inside a list item or quote the outer source already holds the
        // children, which is the walker's suppressed-emission rule. Tables
        // nested there are part of that source too.
        if item_depth > 0 || quote_depth > 0 {
            match &event {
                Event::Start(Tag::Item) => item_depth += 1,
                Event::End(TagEnd::Item) => item_depth = item_depth.saturating_sub(1),
                Event::Start(Tag::BlockQuote(_)) => quote_depth += 1,
                Event::End(TagEnd::BlockQuote(_)) => quote_depth = quote_depth.saturating_sub(1),
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                out.push(Node::Heading {
                    level: heading_level(level),
                    text: heading_text(markdown, range),
                });
                skip_until = Some(TagEnd::Heading(level));
            }
            Event::Start(Tag::Paragraph) => {
                out.push(Node::Paragraph {
                    text: slice_block(markdown, range),
                });
                skip_until = Some(TagEnd::Paragraph);
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let language = match kind {
                    CodeBlockKind::Fenced(lang) => {
                        let lang = lang.trim();
                        if lang.is_empty() {
                            None
                        } else {
                            Some(lang.to_string())
                        }
                    }
                    CodeBlockKind::Indented => None,
                };
                out.push(Node::Code {
                    language,
                    content: String::new(),
                });
            }
            Event::Text(text) => {
                if let Some(Node::Code { content, .. }) = out.last_mut() {
                    content.push_str(&text);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(Node::Code { content, .. }) = out.last_mut() {
                    while content.ends_with('\n') {
                        content.pop();
                    }
                }
            }
            Event::Start(Tag::List(start)) => {
                out.push(Node::List {
                    ordered: start.is_some(),
                    items: Vec::new(),
                });
            }
            Event::Start(Tag::Item) => {
                if let Some(Node::List { items, .. }) = out.last_mut() {
                    items.push(strip_marker(&slice_block(markdown, range.clone())));
                }
                item_depth = 1;
                skip_until = None;
                // Children are skipped by item_depth, but the Item end must
                // drop the depth. Don't skip the whole item: the depth check
                // consumes it. The start already happened.
            }
            Event::End(TagEnd::List(_)) => {}
            Event::Start(Tag::BlockQuote(_)) => {
                out.push(Node::Quote {
                    text: slice_block(markdown, range),
                });
                quote_depth = 1;
            }
            Event::Start(Tag::Table(_)) => {
                headers.clear();
                rows.clear();
            }
            Event::Start(Tag::TableHead) => {
                in_header = true;
                row.clear();
            }
            Event::End(TagEnd::TableHead) => {
                headers = std::mem::take(&mut row);
                in_header = false;
            }
            Event::Start(Tag::TableRow) => row.clear(),
            Event::Start(Tag::TableCell) => cell_at = range,
            Event::End(TagEnd::TableCell) => {
                row.push(slice_block(markdown, cell_at.clone()).trim().to_string());
            }
            Event::End(TagEnd::TableRow) => {
                if row.is_empty() {
                    continue;
                }
                if in_header {
                    headers = row.clone();
                } else {
                    rows.push(row.clone());
                }
                row.clear();
            }
            Event::End(TagEnd::Table) => {
                out.push(Node::Table {
                    headers: headers.clone(),
                    rows: rows.clone(),
                });
            }
            Event::Start(Tag::HtmlBlock) => {
                out.push(Node::Html {
                    text: slice_block(markdown, range),
                });
                skip_until = Some(TagEnd::HtmlBlock);
            }
            Event::Rule => out.push(Node::Rule),
            _ => {}
        }
    }
    out
}

fn heading_level(level: HeadingLevel) -> u8 {
    level as u8
}

fn heading_text(markdown: &str, range: std::ops::Range<usize>) -> String {
    let raw = slice_block(markdown, range);
    let trimmed = raw.trim();
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    trimmed[hashes.min(trimmed.len())..].trim().to_string()
}

fn slice_block(markdown: &str, range: std::ops::Range<usize>) -> String {
    let end = range.end.min(markdown.len());
    let start = range.start.min(end);
    let mut text = markdown[start..end].to_string();
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}

fn strip_marker(raw: &str) -> String {
    let Some(first) = raw.split_once('\n') else {
        return strip_one_marker(raw);
    };
    let rest = first.1;
    format!("{}\n{}", strip_one_marker(first.0), rest)
}

fn strip_one_marker(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && matches!(bytes[i], b'-' | b'*' | b'+') {
        i += 1;
    } else {
        let digits = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits || i >= bytes.len() || !matches!(bytes[i], b'.' | b')') {
            return line.to_string();
        }
        i += 1;
    }
    if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i += 1;
        }
        return line[i..].to_string();
    }
    line[start..].to_string()
}

fn merge_headings(nodes: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::with_capacity(nodes.len());
    let mut pending: Option<(u8, String)> = None;
    for node in nodes {
        if let Some((level, text)) = pending.take() {
            if let Node::Paragraph { text: para } = node {
                let merged = if text.is_empty() {
                    para
                } else if para.is_empty() {
                    format!("{} {}", "#".repeat(level as usize), text)
                } else {
                    format!("{} {}\n{}", "#".repeat(level as usize), text, para)
                };
                out.push(Node::Paragraph { text: merged });
                continue;
            }
            out.push(Node::Heading { level, text });
        }
        match node {
            Node::Heading { level, text } => pending = Some((level, text)),
            Node::Rule => {}
            other => out.push(other),
        }
    }
    if let Some((level, text)) = pending {
        out.push(Node::Heading { level, text });
    }
    out
}

fn emit(_markdown: &str, nodes: &[Node], captions: &[(String, String)]) -> Value {
    let mut blocks = Vec::new();
    let mut groups = Vec::new();
    for node in nodes {
        match node {
            Node::Heading { text, .. } => {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                blocks.push(block(
                    "text",
                    Some("heading"),
                    "markdown",
                    json!(text),
                    None,
                    None,
                ));
            }
            Node::Paragraph { text } => {
                push_flow(&mut blocks, text, "paragraph", None, false, captions);
            }
            Node::Code { language, content } => {
                if content.is_empty() {
                    continue;
                }
                let group_index = groups.len();
                groups.push(group("code", None, None, vec![blocks.len()], vec![]));
                let mut entry = block(
                    "text",
                    Some("code"),
                    "code",
                    json!(content),
                    Some(group_index),
                    None,
                );
                entry["code_language"] = json!(language);
                blocks.push(entry);
            }
            Node::List { ordered, items } => {
                let group_index = groups.len();
                let mut children = Vec::new();
                groups.push(Value::Null);
                for item in items {
                    let before = blocks.len();
                    push_flow(
                        &mut blocks,
                        item,
                        "list_item",
                        Some(group_index),
                        true,
                        captions,
                    );
                    if blocks.len() > before {
                        children.push(before);
                    }
                }
                groups[group_index] = group(
                    if *ordered { "ordered_list" } else { "list" },
                    None,
                    None,
                    children,
                    vec![],
                );
            }
            Node::Quote { text } => {
                let group_index = groups.len();
                let before = blocks.len();
                groups.push(Value::Null);
                push_flow(
                    &mut blocks,
                    text,
                    "quote",
                    Some(group_index),
                    true,
                    captions,
                );
                if blocks.len() == before {
                    groups.pop();
                    continue;
                }
                groups[group_index] =
                    group("text_section", Some("quote"), None, vec![before], vec![]);
            }
            Node::Html { text } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let group_index = groups.len();
                groups.push(group(
                    "text_section",
                    None,
                    None,
                    vec![blocks.len()],
                    vec![],
                ));
                blocks.push(block(
                    "text",
                    Some("paragraph"),
                    "html",
                    json!(trimmed),
                    Some(group_index),
                    None,
                ));
            }
            Node::Table { headers, rows } => {
                let group_index = groups.len();
                let labels: Vec<String> = headers
                    .iter()
                    .map(|cell| cell_without_images(cell))
                    .collect();
                let mut children = Vec::new();
                for (offset, row_cells) in rows.iter().enumerate() {
                    children.push(blocks.len());
                    push_table_row(
                        &mut blocks,
                        group_index,
                        offset + 1,
                        &labels,
                        row_cells,
                        captions,
                    );
                }
                let cols = if !headers.is_empty() {
                    headers.len()
                } else if let Some(first) = rows.first() {
                    first.len()
                } else {
                    0
                };
                let cells = if !headers.is_empty() {
                    rows.len() * headers.len()
                } else {
                    rows.iter().map(|row| row.len()).sum()
                };
                let mut entry = group("table", None, None, children, vec![]);
                entry["table"] = json!({
                    "num_of_rows": rows.len(),
                    "num_of_cols": cols,
                    "num_of_cells": cells,
                    "has_header": !headers.is_empty(),
                    "column_headers": labels,
                });
                groups.push(entry);
            }
            Node::Rule => {}
        }
    }
    json!({ "blocks": blocks, "groups": groups })
}

enum Piece {
    Text(String),
    Image(String),
}

fn push_flow(
    blocks: &mut Vec<Value>,
    text: &str,
    sub_type: &str,
    parent_group: Option<usize>,
    container: bool,
    captions: &[(String, String)],
) {
    let pieces = split_segments(text);
    let has_image = pieces.iter().any(|piece| matches!(piece, Piece::Image(_)));
    if !has_image {
        let shown = if container || has_markup(text) {
            text.trim().to_string()
        } else {
            text.replace("  \n", "\n")
                .replace("\\\n", "\n")
                .trim()
                .to_string()
        };
        if shown.is_empty() {
            return;
        }
        blocks.push(block(
            "text",
            Some(sub_type),
            "markdown",
            json!(shown),
            parent_group,
            None,
        ));
        return;
    }
    if container {
        if let [Piece::Image(alt)] = pieces.as_slice()
            && let Some(uri) = caption_uri(captions, alt)
        {
            blocks.push(image_block(alt, uri, Some(sub_type), parent_group, None));
            return;
        }
        let holder = blocks.len();
        blocks.push(block(
            "text",
            Some(sub_type),
            "markdown",
            json!(""),
            parent_group,
            None,
        ));
        for piece in pieces {
            push_piece(blocks, piece, None, None, Some(holder), captions);
        }
        return;
    }
    for piece in pieces {
        push_piece(blocks, piece, Some(sub_type), parent_group, None, captions);
    }
}

fn push_piece(
    blocks: &mut Vec<Value>,
    piece: Piece,
    sub_type: Option<&str>,
    parent_group: Option<usize>,
    parent_block: Option<usize>,
    captions: &[(String, String)],
) {
    match piece {
        Piece::Text(text) => {
            if text.trim().is_empty() {
                return;
            }
            blocks.push(block(
                "text",
                sub_type,
                "markdown",
                json!(text),
                parent_group,
                parent_block,
            ));
        }
        Piece::Image(alt) => {
            if let Some(uri) = caption_uri(captions, &alt) {
                blocks.push(image_block(&alt, uri, sub_type, parent_group, parent_block));
            }
        }
    }
}

fn image_block(
    alt: &str,
    uri: &str,
    sub_type: Option<&str>,
    parent_group: Option<usize>,
    parent_block: Option<usize>,
) -> Value {
    let mut entry = block(
        "image",
        sub_type,
        "base64",
        json!({ "uri": uri }),
        parent_group,
        parent_block,
    );
    entry["image_alt"] = json!(alt);
    entry["image_format"] = json!(image_format(uri));
    entry
}

fn image_format(uri: &str) -> Option<String> {
    let header = uri.split(',').next().unwrap_or("");
    if !header.starts_with("data:") {
        return None;
    }
    let mime = header
        .trim_start_matches("data:")
        .split(';')
        .next()
        .unwrap_or("");
    mime.split('/')
        .nth(1)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
}

fn caption_uri<'a>(captions: &'a [(String, String)], alt: &str) -> Option<&'a str> {
    captions
        .iter()
        .find(|(key, _)| key == alt)
        .map(|(_, uri)| uri.as_str())
        .filter(|uri| !uri.is_empty())
}

fn has_markup(text: &str) -> bool {
    text.contains(['*', '_', '`', '['])
}

fn split_segments(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < text.len() {
        if let Some((alt, end)) = image_at(text, index) {
            if index > start {
                pieces.push(Piece::Text(text[start..index].to_string()));
            }
            pieces.push(Piece::Image(alt));
            index = end;
            start = end;
            continue;
        }
        index += text[index..].chars().next().map_or(1, char::len_utf8);
    }
    if start < text.len() {
        pieces.push(Piece::Text(text[start..].to_string()));
    }
    pieces
}

fn image_at(text: &str, index: usize) -> Option<(String, usize)> {
    let rest = text.get(index..)?;
    if let Some(body) = rest.strip_prefix("![") {
        let close = body.find("](")?;
        let alt = body[..close].to_string();
        let mut depth = 1;
        let dest = &body.as_bytes()[close + 2..];
        let mut offset = 0;
        while offset < dest.len() {
            match dest[offset] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((alt, index + 2 + close + 2 + offset + 1));
                    }
                }
                _ => {}
            }
            offset += 1;
        }
        return None;
    }
    // Byte length, not `rest[..4]`: a multibyte character can sit inside those four bytes.
    if rest.len() >= 4 && rest.as_bytes()[..4].eq_ignore_ascii_case(b"<img") {
        let lower = rest.to_ascii_lowercase();
        let alt_at = lower.find("alt=\"").or_else(|| lower.find("alt='"))?;
        let quote = rest.as_bytes()[alt_at + 4] as char;
        let value_at = alt_at + 5;
        let end_quote = rest[value_at..].find(quote)?;
        let alt = rest[value_at..value_at + end_quote].to_string();
        let after = value_at + end_quote + 1;
        let gt = rest[after..].find('>')?;
        return Some((alt, index + after + gt + 1));
    }
    None
}

fn cell_without_images(cell: &str) -> String {
    let pieces = split_segments(cell);
    if !pieces.iter().any(|piece| matches!(piece, Piece::Image(_))) {
        return cell.trim().to_string();
    }
    pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Text(text) if !text.trim().is_empty() => Some(text.trim()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn row_has_image(cells: &[String]) -> bool {
    cells.iter().any(|cell| {
        split_segments(cell)
            .iter()
            .any(|piece| matches!(piece, Piece::Image(_)))
    })
}

fn push_table_row(
    blocks: &mut Vec<Value>,
    group_index: usize,
    row_number: usize,
    labels: &[String],
    row_cells: &[String],
    captions: &[(String, String)],
) {
    if !row_has_image(row_cells) {
        let text = format_row(labels, row_cells);
        blocks.push(block(
            "table_row",
            None,
            "json",
            json!({
                "row_natural_language_text": text,
                "row_number": row_number,
                "cells": row_cells,
            }),
            Some(group_index),
            None,
        ));
        return;
    }
    let row_index = blocks.len();
    blocks.push(block(
        "table_row",
        None,
        "json",
        json!({ "row_number": row_number }),
        Some(group_index),
        None,
    ));
    let mut pending: Vec<(String, String)> = Vec::new();
    let flush = |blocks: &mut Vec<Value>, pending: &mut Vec<(String, String)>| {
        if pending.is_empty() {
            return;
        }
        let headers: Vec<String> = pending.iter().map(|(header, _)| header.clone()).collect();
        let values: Vec<String> = pending.iter().map(|(_, value)| value.clone()).collect();
        let text = format_row(&headers, &values);
        if !text.trim().is_empty() {
            blocks.push(block(
                "text",
                None,
                "markdown",
                json!(text),
                None,
                Some(row_index),
            ));
        }
        pending.clear();
    };
    for (column, cell) in row_cells.iter().enumerate() {
        let header = labels
            .get(column)
            .map_or_else(|| format!("Column {}", column + 1), Clone::clone);
        let pieces = split_segments(cell);
        if !pieces.iter().any(|piece| matches!(piece, Piece::Image(_))) {
            let value = cell.trim();
            if !value.is_empty() {
                pending.push((header, value.to_string()));
            }
            continue;
        }
        for piece in pieces {
            match piece {
                Piece::Text(text) => {
                    let value = text.trim();
                    if !value.is_empty() {
                        pending.push((header.clone(), value.to_string()));
                    }
                }
                Piece::Image(alt) => {
                    flush(blocks, &mut pending);
                    if let Some(uri) = caption_uri(captions, &alt) {
                        blocks.push(image_block(&alt, uri, None, None, Some(row_index)));
                    }
                }
            }
        }
    }
    flush(blocks, &mut pending);
}

fn format_row(headers: &[String], cells: &[String]) -> String {
    if headers.is_empty() {
        return cells.join(", ");
    }
    cells
        .iter()
        .enumerate()
        .map(|(index, cell)| {
            let header = headers
                .get(index)
                .map_or_else(|| format!("Column {}", index + 1), Clone::clone);
            format!("{header}: {cell}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn block(
    kind: &str,
    sub_type: Option<&str>,
    format: &str,
    data: Value,
    parent_group: Option<usize>,
    parent_block: Option<usize>,
) -> Value {
    let mut map = Map::new();
    map.insert("type".to_string(), json!(kind));
    map.insert(
        "sub_type".to_string(),
        sub_type.map(|value| json!(value)).unwrap_or(Value::Null),
    );
    map.insert("format".to_string(), json!(format));
    map.insert("data".to_string(), data);
    map.insert(
        "parent_group".to_string(),
        parent_group
            .map(|index| json!(index))
            .unwrap_or(Value::Null),
    );
    map.insert(
        "parent_block".to_string(),
        parent_block
            .map(|index| json!(index))
            .unwrap_or(Value::Null),
    );
    Value::Object(map)
}

fn group(
    kind: &str,
    sub_type: Option<&str>,
    parent_group: Option<usize>,
    child_blocks: Vec<usize>,
    child_groups: Vec<usize>,
) -> Value {
    json!({
        "type": kind,
        "sub_type": sub_type,
        "parent_group": parent_group,
        "child_blocks": child_blocks,
        "child_groups": child_groups,
        "table": Value::Null,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heading_merges_into_the_following_paragraph() {
        let section = "## Section\n\nSome text.\n";
        let value = convert(section, &[]);
        assert_eq!(value["blocks"][0]["data"], "## Section\nSome text.");
        assert!(value["groups"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_table_cell_image_splits_the_row_and_a_header_image_is_dropped() {
        let header = "| Label | ![Image_1](https://example.com/logo.png) |\n| --- | --- |\n| Value | cell |\n";
        let captions = [(
            "Image_1".to_string(),
            "data:image/png;base64,IMG".to_string(),
        )];
        let value = convert(header, &captions);
        assert_eq!(
            value["groups"][0]["table"]["column_headers"],
            json!(["Label", ""])
        );
        assert_eq!(value["blocks"][0]["type"], "table_row");
        assert!(value["blocks"].as_array().unwrap().len() == 1);

        let row = "| col1 | col2 | col3 |\n| --- | --- | --- |\n| text1 | Text2 ![Image_1](https://example.com/img.png) Text3 | text4 |\n";
        let value = convert(row, &captions);
        let blocks = value["blocks"].as_array().unwrap();
        assert_eq!(blocks[0]["data"], json!({ "row_number": 1 }));
        assert_eq!(blocks[1]["data"], "col1: text1, col2: Text2");
        assert_eq!(blocks[2]["type"], "image");
        assert_eq!(blocks[3]["data"], "col2: Text3, col3: text4");
        assert_eq!(value["groups"][0]["child_blocks"], json!([0]));
    }

    #[test]
    fn a_multibyte_list_item_is_kept() {
        let value = convert("- café\n", &[]);
        assert_eq!(value["blocks"][0]["data"], "café");
    }
}
