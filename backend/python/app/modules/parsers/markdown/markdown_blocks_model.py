"""Build a BlocksContainer from the Rust markdown block model.

The parse worker pickles ``convert_markdown_to_blocks``. The Rust function
stays behind that name: it returns the blocks and groups, and this module
mints the ids and the container the rest of indexing already expects. A
missing library leaves the Python walker in place.
"""

from __future__ import annotations

import json
import os
from typing import Any
from uuid import uuid4

from app.models.blocks import (
    Block,
    BlockGroup,
    BlockGroupChildren,
    BlocksContainer,
    BlockSubType,
    BlockType,
    CodeMetadata,
    DataFormat,
    GroupSubType,
    GroupType,
    ImageMetadata,
    TableMetadata,
)


class _Rust:
    """The extension's ``block_model``, or None when the library did not load."""

    model = None


def _rust_selected() -> bool:
    if os.environ.get("RUST_ANYTHING_MODE") == "old":
        return False
    if os.environ.get("RUST_ANYTHING_UNIT_MARKDOWN_BLOCKS") == "original":
        return False
    return _Rust.model is not None


def container_from_rust(
    markdown: str,
    caption_map: dict[str, str] | None,
    page_number: int | None,
) -> BlocksContainer | None:
    """The Rust container, or None when this process keeps the Python walker."""
    if not _rust_selected() or _Rust.model is None:
        return None
    raw = _Rust.model(markdown, caption_map)
    return _container(json.loads(raw), page_number)


def _container(model: dict[str, Any], page_number: int | None) -> BlocksContainer:
    pieces, first_index = _expand(model["blocks"], model["groups"])
    blocks = [_block(piece, index, first_index) for index, piece in enumerate(pieces)]
    groups = [
        _group(item, index, first_index) for index, item in enumerate(model["groups"])
    ]
    container = BlocksContainer(blocks=blocks, block_groups=groups)
    if page_number is not None:
        from app.modules.parsers.markdown.markdown_to_blocks import (
            _apply_page_number_to_container,
        )

        _apply_page_number_to_container(container, page_number)
    return container


def _expand(
    items: list[dict[str, Any]], groups: list[dict[str, Any]]
) -> tuple[list[dict[str, Any]], dict[int, int]]:
    """Expand text the way the Python walker does, and record where each block moved."""
    pieces: list[dict[str, Any]] = []
    first_index: dict[int, int] = {}
    for old, item in enumerate(items):
        expanded = _pieces(item, groups)
        if not expanded:
            continue
        first_index[old] = len(pieces)
        for piece in expanded:
            parent = (
                old
                if piece.get("parent_block") == "holder"
                else piece.get("parent_block")
            )
            pieces.append({**piece, "parent_block": parent})
    return pieces, first_index


def _pieces(item: dict[str, Any], groups: list[dict[str, Any]]) -> list[dict[str, Any]]:
    from app.modules.parsers.text_splitting import split_long_text
    from app.modules.transformers.block_container_validator import strip_base64_images

    data = item.get("data")
    if item.get("type") != "text" or not isinstance(data, str):
        return [item]
    # An empty string is a split container, not text that failed to strip.
    if not data.strip():
        return [item]
    cleaned = strip_base64_images(data)
    if item.get("sub_type") == "code" or "code_language" in item:
        return [{**item, "data": cleaned}]
    chunks = [chunk for chunk in split_long_text(cleaned) if chunk.strip()]
    if len(chunks) <= 1:
        shown = chunks[0] if chunks else cleaned
        if isinstance(shown, str) and not shown.strip():
            return []
        return [{**item, "data": shown}]
    if _splits_inside_group(item, groups):
        return [
            {**item, "data": ""},
            *[
                {
                    "type": "text",
                    "sub_type": None,
                    "format": item.get("format"),
                    "data": chunk,
                    "parent_group": None,
                    "parent_block": "holder",
                }
                for chunk in chunks
            ],
        ]
    return [{**item, "data": chunk} for chunk in chunks]


def _splits_inside_group(item: dict[str, Any], groups: list[dict[str, Any]]) -> bool:
    parent = item.get("parent_group")
    if parent is None or parent >= len(groups):
        return False
    group = groups[parent]
    if group.get("type") in {"list", "ordered_list"}:
        return True
    return group.get("type") == "text_section" and group.get("sub_type") == "quote"


def _block(item: dict[str, Any], index: int, first_index: dict[int, int]) -> Block:
    parent_block = item.get("parent_block")
    if isinstance(parent_block, int):
        parent_block = first_index.get(parent_block, parent_block)
    block = Block(
        id=str(uuid4()),
        index=index,
        type=BlockType(item["type"]),
        sub_type=_sub_type(item.get("sub_type")),
        format=DataFormat(item["format"]) if item.get("format") else None,
        data=item.get("data"),
        parent_index=item.get("parent_group"),
        parent_block_index=parent_block,
    )
    if "code_language" in item:
        block.code_metadata = CodeMetadata(language=item["code_language"])
    if item["type"] == "image":
        alt = item.get("image_alt") or ""
        block.image_metadata = ImageMetadata(
            captions=[alt] if alt else [],
            image_format=item.get("image_format"),
        )
    return block


def _group(item: dict[str, Any], index: int, first_index: dict[int, int]) -> BlockGroup:
    table = item.get("table")

    def moved(indices: list[int]) -> list[int]:
        return [first_index[child] for child in indices if child in first_index]

    group = BlockGroup(
        id=str(uuid4()),
        index=index,
        type=GroupType(item["type"]),
        sub_type=_group_sub_type(item.get("sub_type")),
        parent_index=item.get("parent_group"),
        children=BlockGroupChildren.from_indices(
            block_indices=moved(item.get("child_blocks") or []),
            block_group_indices=item.get("child_groups") or [],
        ),
    )
    if table:
        group.format = DataFormat.JSON
        group.data = {
            "table_summary": "",
            "column_headers": table.get("column_headers") or [],
        }
        group.table_metadata = TableMetadata(
            num_of_rows=table.get("num_of_rows"),
            num_of_cols=table.get("num_of_cols"),
            num_of_cells=table.get("num_of_cells"),
            has_header=bool(table.get("has_header")),
        )
    return group


def _sub_type(value: str | None) -> BlockSubType | None:
    return BlockSubType(value) if value else None


def _group_sub_type(value: str | None) -> GroupSubType | None:
    return GroupSubType(value) if value else None


def _load() -> None:
    import importlib
    import sys

    mode = os.environ.get("RUST_ANYTHING_MODE")
    if (
        mode == "old"
        or os.environ.get("RUST_ANYTHING_UNIT_MARKDOWN_BLOCKS") == "original"
    ):
        return

    def from_tree() -> object | None:
        here = os.path.dirname(os.path.abspath(__file__))
        folder = os.path.normpath(
            os.path.join(here, "../../../../rust/markdown_blocks/python")
        )
        if not os.path.isdir(folder):
            return None
        sys.path.insert(0, folder)
        try:
            return importlib.import_module("markdown_blocks")
        except ImportError:
            return None
        finally:
            sys.path.remove(folder)

    native = None
    try:
        native = importlib.import_module("markdown_blocks")
    except ImportError:
        native = from_tree()
    if native is None:
        if mode == "new":
            raise ImportError("markdown_blocks")
        return
    _Rust.model = native.block_model


_load()
