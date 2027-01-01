#!/usr/bin/env python3
"""检查用户文档的 en / ja 译文与中文源的结构一致性。

用法：
    py scripts/data/i18n_docs_check.py
    py scripts/data/i18n_docs_check.py --strict
    py scripts/data/i18n_docs_check.py --json

口径（与 docs/i18n.md「用户文档多语言」一致）：
    - 中文源为唯一权威，译文与源同目录，文件名加 .en / .ja 后缀；
    - 每篇首行标题下放三语语言条；
    - 围栏代码块、标题层级、相对/外部链接、行内技术 token、表格行列数与源一致；
    - 示例代码本身（命令、参数、路径等）与源一致，行尾 / 整行注释按行翻译（有注释的位置与源一一对应）；
    - 中文 UI 词与含中文的行内代码示例允许按译文语言改写。
只做静态检查，不修改文件；--strict 时有缺口或结构漂移返回 1。
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections import Counter
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
LOCALES = ("en", "ja")
SOURCES = (
    "README.md",
    "gui/README.md",
    "cli/README.md",
    "docs/fare-sources.md",
)

FENCE_RE = re.compile(r"^[ \t]*(`{3,}|~{3,})(.*)$")
HEADING_RE = re.compile(r"^(#{1,6}) +")
LINK_RE = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
INLINE_CODE_RE = re.compile(r"`([^`\n]+)`")
CJK_RE = re.compile(r"[\u3400-\u9fff\uf900-\ufaff\u3040-\u30ff]")
TABLE_LINE_RE = re.compile(r"^\s*\|.*\|\s*$")


def locale_name(locale: str) -> str:
    return {"en": "English", "ja": "日本語"}[locale]


def translation_for(source: str, locale: str) -> str:
    return source[:-3] + f".{locale}.md"


def expected_lang_bar(source: str) -> str:
    stem = Path(source).stem
    return (
        f"[中文]({stem}.md) · "
        f"[English]({stem}.en.md) · "
        f"[日本語]({stem}.ja.md)"
    )


def strip_lang_bar(lines: list[str]) -> list[str]:
    """去掉标题下的语言条，避免它干扰链接一致性比较。"""
    stem_line = "[中文]("
    return [line for line in lines if not line.lstrip().startswith(stem_line)]


def fenced_blocks(lines: list[str]) -> tuple[list[tuple[str, tuple[str, ...]]], list[bool]]:
    """返回围栏代码块列表（语言标记 + 内容）与每行是否处于代码块内的掩码。"""
    blocks: list[tuple[str, tuple[str, ...]]] = []
    in_block = [False] * len(lines)
    marker = ""
    info = ""
    body: list[str] = []
    for index, line in enumerate(lines):
        match = FENCE_RE.match(line)
        if not marker:
            if match:
                marker = match.group(1)[0] * 3
                info = match.group(2).strip()
                body = []
                in_block[index] = True
            continue
        in_block[index] = True
        if match and match.group(1)[0] == marker[0] and len(match.group(1)) >= 3:
            blocks.append((info, tuple(body)))
            marker = ""
        else:
            body.append(line)
    return blocks, in_block


def split_comment(line: str) -> tuple[str, str]:
    """把 shell / PowerShell 示例行拆成（代码, 注释）；# 在行首或空白后视为注释起点。"""
    for index, ch in enumerate(line):
        if ch == "#" and (index == 0 or line[index - 1].isspace()):
            return line[:index].rstrip(), line[index:]
    return line.rstrip(), ""


def blocks_match(
    source: list[tuple[str, tuple[str, ...]]],
    current: list[tuple[str, tuple[str, ...]]],
) -> bool:
    """代码与围栏标记必须一致；注释可以翻译，但有无注释的位置必须一一对应。"""
    if len(source) != len(current):
        return False
    for (source_info, source_body), (current_info, current_body) in zip(source, current):
        if source_info != current_info or len(source_body) != len(current_body):
            return False
        for source_line, current_line in zip(source_body, current_body):
            source_code, source_comment = split_comment(source_line)
            current_code, current_comment = split_comment(current_line)
            if source_code != current_code or bool(source_comment) != bool(current_comment):
                return False
    return True


def headings(lines: list[str], in_block: list[bool]) -> list[int]:
    return [
        len(match.group(1))
        for line, inside in zip(lines, in_block)
        if not inside and (match := HEADING_RE.match(line))
    ]


def links(lines: list[str], in_block: list[bool]) -> list[str]:
    return [
        target
        for line, inside in zip(lines, in_block)
        if not inside
        for target in LINK_RE.findall(line)
    ]


def technical_tokens(lines: list[str], in_block: list[bool]) -> Counter[str]:
    """只比较不含中日韩字符的行内代码，避免把中文 UI 标签当成技术锚点。"""
    tokens: Counter[str] = Counter()
    for line, inside in zip(lines, in_block):
        if inside:
            continue
        for token in INLINE_CODE_RE.findall(line):
            if not CJK_RE.search(token) and any(ch.isascii() and ch.isalnum() for ch in token):
                tokens[token] += 1
    return tokens


def table_shapes(lines: list[str], in_block: list[bool]) -> list[tuple[int, ...]]:
    """每张表格的每行管道符数量序列，防止参数表漏行漏列。"""
    shapes: list[tuple[int, ...]] = []
    current: list[int] = []
    for line, inside in zip(lines, in_block):
        if not inside and TABLE_LINE_RE.match(line):
            current.append(line.count("|"))
        elif current:
            shapes.append(tuple(current))
            current = []
    if current:
        shapes.append(tuple(current))
    return shapes


def check_doc(source: str, errors: list[str]) -> None:
    source_path = REPO_ROOT / source
    if not source_path.is_file():
        errors.append(f"缺少中文源：{source}")
        return
    source_lines = source_path.read_text(encoding="utf-8").splitlines()
    source_blocks, source_in_block = fenced_blocks(source_lines)
    source_headings = headings(source_lines, source_in_block)
    source_links = links(strip_lang_bar(source_lines), source_in_block)
    source_tokens = technical_tokens(source_lines, source_in_block)
    source_tables = table_shapes(source_lines, source_in_block)
    bar = expected_lang_bar(source)

    if bar not in source_lines[:5]:
        errors.append(f"{source}: 缺少三语语言条（应为 {bar}）")

    for locale in LOCALES:
        rel = translation_for(source, locale)
        path = REPO_ROOT / rel
        if not path.is_file():
            errors.append(f"缺少译文：{rel}")
            continue
        lines = path.read_text(encoding="utf-8").splitlines()
        blocks, in_block = fenced_blocks(lines)
        current_headings = headings(lines, in_block)
        current_links = links(strip_lang_bar(lines), in_block)
        current_tokens = technical_tokens(lines, in_block)
        current_tables = table_shapes(lines, in_block)

        if bar not in lines[:5]:
            errors.append(f"{rel}: 缺少三语语言条（应为 {bar}）")
        if current_headings != source_headings:
            errors.append(
                f"{rel}: 标题层级不一致（源 {source_headings}，译文 {current_headings}）"
            )
        if not blocks_match(source_blocks, blocks):
            errors.append(f"{rel}: 围栏代码块与源不一致（代码须一致，注释可译但不能增删）")
        if current_links != source_links:
            errors.append(f"{rel}: 链接列表与源不一致")
        for target in current_links:
            if "#" in target:
                errors.append(f"{rel}: 禁止标题锚点链接：{target}")
            elif not target.startswith(("http://", "https://", "mailto:")):
                resolved = (path.parent / target.split("?", 1)[0]).resolve()
                if not resolved.exists():
                    errors.append(f"{rel}: 失效链接：{target}")
        if current_tokens != source_tokens:
            missing = list((source_tokens - current_tokens).elements())
            extra = list((current_tokens - source_tokens).elements())
            errors.append(f"{rel}: 行内技术 token 与源不一致（缺 {missing}，多 {extra}）")
        if current_tables != source_tables:
            errors.append(f"{rel}: 表格行列结构与源不一致")


def configure_stdio() -> None:
    """固定 UTF-8 输出，避免 Windows 上旧版 Python 重定向时按本地代码页编码报错。"""
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")


def main() -> int:
    configure_stdio()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true", help="输出 JSON")
    parser.add_argument("--strict", action="store_true", help="有缺口时返回 1")
    args = parser.parse_args()

    errors: list[str] = []
    for source in SOURCES:
        check_doc(source, errors)

    total = len(SOURCES) * len(LOCALES)
    present = sum(
        (REPO_ROOT / translation_for(source, locale)).is_file()
        for source in SOURCES
        for locale in LOCALES
    )
    if args.json:
        print(json.dumps({"present": present, "total": total, "errors": errors}, ensure_ascii=False, indent=2))
    else:
        print(f"用户文档译文 {present}/{total}")
        for error in errors:
            print(f"  ! {error}")
        if not errors:
            print("结论: 三语文案与中文源结构一致。")
        else:
            print(f"结论: 发现 {len(errors)} 处缺口或漂移。")
    return 1 if args.strict and errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
