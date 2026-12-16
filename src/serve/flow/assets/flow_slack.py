"""Parse Slack message pages and extract readable text from Slack blocks and attachments."""

from __future__ import annotations

import html
import re
from typing import Any


def slack_message_page(
    data: dict[str, Any], source: str
) -> tuple[list[dict[str, Any]], str | None]:
    error = data.get("error")
    if error is not None and error != "":
        if not isinstance(error, str) or not re.fullmatch(r"[a-zA-Z0-9_-]{1,100}", error):
            raise RuntimeError(f"Slack {source} returned an invalid error code")
        raise RuntimeError(f"Slack {source} error: {error}")
    if data.get("ok", True) is not True:
        raise RuntimeError(f"Slack {source} did not report success")

    messages = data.get("messages")
    if not isinstance(messages, list):
        raise RuntimeError(f"Slack {source} returned no messages list")
    if not all(isinstance(message, dict) for message in messages):
        raise RuntimeError(f"Slack {source} returned an invalid message")

    meta = data.get("response_metadata")
    if meta is not None and not isinstance(meta, dict):
        raise RuntimeError(f"Slack {source} returned invalid response_metadata")
    cursor = (meta or {}).get("next_cursor")
    if cursor is not None and not isinstance(cursor, str):
        raise RuntimeError(f"Slack {source} returned an invalid next_cursor")
    cursor = (cursor or "").strip() or None

    has_more = data.get("has_more", False)
    if not isinstance(has_more, bool):
        raise RuntimeError(f"Slack {source} returned an invalid has_more flag")
    if has_more and not cursor:
        raise RuntimeError(f"Slack {source} has more messages but no next_cursor")
    return messages, cursor


def _append_unique_line(lines: list[str], seen: set[str], raw: Any) -> None:
    if not isinstance(raw, str):
        return
    cleaned = html.unescape(raw).strip()
    if cleaned and cleaned not in seen:
        seen.add(cleaned)
        lines.append(cleaned)


def _format_rich_leaf(node: dict[str, Any]) -> str:
    kind = node.get("type")
    if kind == "link":
        url = str(node.get("url") or "").strip()
        label = str(node.get("text") or "").strip()
        if url and label and label != url:
            return f"{label} ({url})"
        return url or label

    if kind == "text":
        return str(node.get("text") or "")
    if kind == "user" and node.get("user_id"):
        return f"<@{node['user_id']}>"
    if kind == "channel" and node.get("channel_id"):
        return f"<#{node['channel_id']}>"
    if kind == "emoji" and node.get("name"):
        return f":{node['name']}:"
    return ""


def _collect_rich_text_lines(node: Any, out: list[str]) -> None:
    if isinstance(node, list):
        for item in node:
            _collect_rich_text_lines(item, out)
        return
    if not isinstance(node, dict):
        return

    kind = node.get("type")
    if kind in {"rich_text_section", "rich_text_quote", "rich_text_preformatted"}:
        parts = [
            _format_rich_leaf(el)
            for el in (node.get("elements") or [])
            if isinstance(el, dict)
        ]
        line = "".join(parts).strip()
        if line:
            out.append(line)
        return

    if "elements" in node:
        _collect_rich_text_lines(node["elements"], out)


def _extract_blocks(blocks: Any, lines: list[str], seen: set[str]) -> None:
    if not isinstance(blocks, list):
        return

    for block in blocks:
        if not isinstance(block, dict):
            continue

        btype = block.get("type")
        if btype in {"header", "section"}:
            text_obj = block.get("text")
            if isinstance(text_obj, dict):
                _append_unique_line(lines, seen, text_obj.get("text"))

            for field in block.get("fields") or []:
                if isinstance(field, dict):
                    _append_unique_line(lines, seen, field.get("text"))
        elif btype == "markdown":
            _append_unique_line(lines, seen, block.get("text"))
        elif btype == "context":
            for elem in block.get("elements") or []:
                if isinstance(elem, dict):
                    _append_unique_line(lines, seen, elem.get("text"))
        elif btype == "rich_text":
            rich_lines: list[str] = []
            _collect_rich_text_lines(block.get("elements"), rich_lines)
            for line in rich_lines:
                _append_unique_line(lines, seen, line)


def _extract_attachments(attachments: Any, lines: list[str], seen: set[str]) -> None:
    if not isinstance(attachments, list):
        return

    for att in attachments:
        if not isinstance(att, dict):
            continue

        _append_unique_line(lines, seen, att.get("pretext"))
        title = str(att.get("title") or "").strip()
        title_link = str(att.get("title_link") or "").strip()
        if title and title_link:
            _append_unique_line(lines, seen, f"{title} ({title_link})")
        elif title:
            _append_unique_line(lines, seen, title)

        _append_unique_line(lines, seen, att.get("text"))
        if not att.get("text"):
            _append_unique_line(lines, seen, att.get("fallback"))
        _extract_blocks(att.get("blocks"), lines, seen)

        for field in att.get("fields") or []:
            if not isinstance(field, dict):
                continue
            f_title = str(field.get("title") or "").strip()
            f_val = str(field.get("value") or "").strip()
            if f_title and f_val:
                _append_unique_line(lines, seen, f"{f_title}: {f_val}")
            elif f_val or f_title:
                _append_unique_line(lines, seen, f_val or f_title)


def extract_slack_message_text(msg: dict[str, Any]) -> str:
    """Extract readable text and links from a Slack message's text, blocks, and attachments."""
    lines: list[str] = []
    seen: set[str] = set()

    _append_unique_line(lines, seen, msg.get("text"))
    _extract_blocks(msg.get("blocks"), lines, seen)
    _extract_attachments(msg.get("attachments"), lines, seen)
    return "\n".join(lines)
