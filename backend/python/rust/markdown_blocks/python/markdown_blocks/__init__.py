"""Rust markdown block model."""

import json

from markdown_blocks._native import block_model as _block_model

__all__ = ["block_model"]


def block_model(markdown: str, caption_map: dict[str, str] | None = None) -> str:
    """The block model as a JSON string."""
    return _block_model(markdown, caption_map)


def parsed(markdown: str, caption_map: dict[str, str] | None = None) -> dict:
    return json.loads(block_model(markdown, caption_map))
