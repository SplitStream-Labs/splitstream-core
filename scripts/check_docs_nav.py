#!/usr/bin/env python3
"""Check that the documentation navigation covers every docs page.

Two navigation sources describe the SplitStream documentation:

* ``mkdocs.yml`` ``nav:`` — drives the unified MkDocs site. Paths are relative
  to the assembled ``docs_dir``: core pages live under ``core/``, the hub pages
  (``index.md``, ``architecture.md``) at the root, and the sibling repositories
  under ``actions/`` and ``sdk-cli/``.
* ``docs/SUMMARY.md`` — the GitBook table of contents for this repository's
  ``docs/`` directory. Paths are relative to ``docs/``.

The check fails when:

* a markdown page under ``docs/`` (other than ``SUMMARY.md``) is missing from
  either navigation source;
* a markdown page under ``docs-hub/`` is missing from the MkDocs nav;
* a navigation entry points at a file that does not exist.

Sibling pages (``actions/``, ``sdk-cli/``) are verified when the sibling
repositories are checked out under ``siblings/`` (as they are in the docs
workflow); otherwise those entries are reported as skipped.

Usage::

    python3 scripts/check_docs_nav.py
    python3 scripts/check_docs_nav.py --root . --siblings-root siblings

Exit codes: 0 clean, 1 problems found, 2 usage or configuration error.
"""

from __future__ import annotations

import argparse
import posixpath
import re
import sys
from pathlib import Path
from urllib.parse import unquote

# GitBook markdown link: [label](target) or [label](target "title").
# Images (![alt](src)) are not navigation entries.
SUMMARY_LINK = re.compile(
    r"(?<!!)\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+[\"'][^)]*[\"'])?\s*\)"
)

EXTERNAL_PREFIXES = ("http://", "https://", "mailto:", "tel:", "ftp://")

# Assembled-site prefix -> sibling repository name (docs/ directory inside it).
SIBLING_PREFIXES = {
    "actions": "splitstream-actions",
    "sdk-cli": "splitstream-sdk-cli",
}


def _strip_yaml_comment(text: str) -> str:
    """Remove a trailing YAML comment that is outside quotes."""
    in_single = False
    in_double = False
    for index, char in enumerate(text):
        if char == "'" and not in_double:
            in_single = not in_single
        elif char == '"' and not in_single:
            in_double = not in_double
        elif (
            char == "#"
            and not in_single
            and not in_double
            and (index == 0 or text[index - 1].isspace())
        ):
            return text[:index].rstrip()
    return text.strip()


def _unquote_yaml_scalar(value: str) -> str:
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
        return value[1:-1]
    return value


def parse_mkdocs_nav(text: str) -> list[tuple[int, str]]:
    """Return ``(line_number, target)`` for every file/URL entry in ``nav:``.

    The parser supports the subset of YAML used by ``mkdocs.yml``: nested
    ``- Section:`` mappings, ``- Label: path`` entries and plain ``- path``
    items. Section headers have no target and are skipped.
    """
    entries: list[tuple[int, str]] = []
    lines = text.splitlines()
    in_nav = False
    nav_indent = 0
    for number, raw in enumerate(lines, 1):
        stripped = raw.strip()
        if not in_nav:
            if re.match(r"^nav:\s*(#.*)?$", stripped):
                in_nav = True
                nav_indent = len(raw) - len(raw.lstrip(" "))
            continue
        if not stripped or stripped.startswith("#"):
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        if indent <= nav_indent:
            break
        if not stripped.startswith("-"):
            continue
        item = _strip_yaml_comment(stripped[1:].strip())
        if not item:
            continue
        if ":" in item:
            _label, _sep, value = item.partition(":")
            value = value.strip()
            if not value:
                # Section header (``- Overview:``).
                continue
            target = _unquote_yaml_scalar(value)
        else:
            target = _unquote_yaml_scalar(item)
        if target:
            entries.append((number, target))
    return entries


def parse_summary(text: str) -> list[tuple[int, str]]:
    """Return ``(line_number, raw_target)`` for local links in SUMMARY.md."""
    links: list[tuple[int, str]] = []
    in_fence = False
    fence = ""
    for number, line in enumerate(text.splitlines(), 1):
        stripped = line.strip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            marker = stripped[:3]
            if not in_fence:
                in_fence, fence = True, marker
            elif marker == fence:
                in_fence = False
            continue
        if in_fence:
            continue
        for match in SUMMARY_LINK.finditer(line):
            target = match.group(1).strip()
            if not target or target.startswith("#"):
                continue
            if target.lower().startswith(EXTERNAL_PREFIXES):
                continue
            links.append((number, target))
    return links


def _strip_anchor_and_query(target: str) -> str:
    target = target.split("#", 1)[0]
    target = target.split("?", 1)[0]
    return unquote(target).strip()


def _is_external(target: str) -> bool:
    return target.lower().startswith(EXTERNAL_PREFIXES)


def resolve_mkdocs_target(
    target: str,
    *,
    core_docs: Path,
    hub_docs: Path,
    siblings_root: Path | None,
) -> tuple[Path | None, str, str]:
    """Map one MkDocs nav target to a path on disk.

    Returns ``(path, namespace, note)``. ``path`` is ``None`` when the
    namespace belongs to a sibling repository that is not checked out.
    """
    raw = _strip_anchor_and_query(target).replace("\\", "/")
    while raw.startswith("./"):
        raw = raw[2:]
    raw = raw.lstrip("/")
    if raw.startswith("core/"):
        return core_docs / raw[len("core/"):], "core", ""
    if raw.startswith("actions/"):
        rel = raw[len("actions/"):]
        ns = "actions"
    elif raw.startswith("sdk-cli/"):
        rel = raw[len("sdk-cli/"):]
        ns = "sdk-cli"
    else:
        return hub_docs / raw, "hub", ""
    repo = SIBLING_PREFIXES[ns]
    if siblings_root is None:
        return None, ns, f"siblings/{repo}/docs not found"
    docs = siblings_root / repo / "docs"
    if not docs.is_dir():
        return None, ns, f"siblings/{repo}/docs not found"
    return docs / rel, ns, ""


def check_navigation(
    *,
    root: Path,
    core_docs: Path,
    hub_docs: Path,
    mkdocs_file: Path,
    summary_file: Path,
    siblings_root: Path | None,
) -> tuple[list[str], list[str]]:
    """Run the navigation check.

    Returns ``(problems, notes)``.
    """
    problems: list[str] = []
    notes: list[str] = []

    if not mkdocs_file.is_file():
        raise FileNotFoundError(f"mkdocs config not found: {mkdocs_file}")
    if not summary_file.is_file():
        raise FileNotFoundError(f"SUMMARY.md not found: {summary_file}")
    if not core_docs.is_dir():
        raise FileNotFoundError(f"core docs directory not found: {core_docs}")

    nav_entries = parse_mkdocs_nav(mkdocs_file.read_text(encoding="utf-8"))
    summary_entries = parse_summary(summary_file.read_text(encoding="utf-8"))

    def rel(path: Path) -> str:
        try:
            return path.resolve().relative_to(root.resolve()).as_posix()
        except ValueError:
            return path.as_posix()

    # 1. Every MkDocs nav entry must point at an existing file.
    mkdocs_core_pages: set[str] = set()
    mkdocs_hub_pages: set[str] = set()
    skipped: dict[str, int] = {}
    for line, target in nav_entries:
        if _is_external(target):
            continue
        path, namespace, note = resolve_mkdocs_target(
            target,
            core_docs=core_docs,
            hub_docs=hub_docs,
            siblings_root=siblings_root,
        )
        if path is None:
            skipped[namespace] = skipped.get(namespace, 0) + 1
            if skipped[namespace] == 1:
                notes.append(f"skipped {namespace}/ nav checks ({note})")
            continue
        if not path.is_file():
            problems.append(
                f"mkdocs.yml:{line}: nav entry '{target}' points at a missing file ({rel(path)})"
            )
            continue
        if namespace == "core":
            try:
                rel_core = path.resolve().relative_to(core_docs.resolve()).as_posix()
            except ValueError:
                rel_core = path.name
            mkdocs_core_pages.add(rel_core)
        elif namespace == "hub":
            try:
                rel_hub = path.resolve().relative_to(hub_docs.resolve()).as_posix()
            except ValueError:
                rel_hub = path.name
            mkdocs_hub_pages.add(rel_hub)

    # 2. Every docs/SUMMARY.md link must point at an existing file.
    summary_pages: set[str] = set()
    docs_dir = summary_file.parent
    for line, raw_target in summary_entries:
        local = _strip_anchor_and_query(raw_target)
        if not local:
            continue
        normalized = posixpath.normpath(local)
        candidate = docs_dir / normalized
        if not candidate.is_file():
            problems.append(
                f"{rel(summary_file)}:{line}: nav entry '{raw_target}' points at a "
                f"missing file ({rel(candidate)})"
            )
            continue
        if normalized.endswith(".md"):
            try:
                summary_pages.add(
                    candidate.resolve().relative_to(docs_dir.resolve()).as_posix()
                )
            except ValueError:
                # A page outside docs/ cannot cover a docs/ page.
                pass

    # 3. Every page under docs/ (except SUMMARY.md) must be in both navs.
    docs_pages = {
        path.relative_to(core_docs).as_posix()
        for path in core_docs.rglob("*.md")
        if path.is_file() and path.name != "SUMMARY.md"
    }
    for page in sorted(docs_pages):
        if page not in mkdocs_core_pages:
            problems.append(
                f"{rel(core_docs / page)}: missing from mkdocs.yml nav "
                f"(expected 'core/{page}')"
            )
        if page not in summary_pages:
            problems.append(
                f"{rel(core_docs / page)}: missing from {rel(summary_file)}"
            )

    # 4. Every page under docs-hub/ must be in the MkDocs nav.
    hub_pages = (
        {
            path.relative_to(hub_docs).as_posix()
            for path in hub_docs.rglob("*.md")
            if path.is_file()
        }
        if hub_docs.is_dir()
        else set()
    )
    for page in sorted(hub_pages):
        if page not in mkdocs_hub_pages:
            problems.append(
                f"{rel(hub_docs / page)}: missing from mkdocs.yml nav "
                f"(expected '{page}')"
            )

    notes.insert(
        0,
        f"{len(docs_pages)} page(s) under {rel(core_docs)}, "
        f"{len(hub_pages)} hub page(s), "
        f"{len(nav_entries)} mkdocs nav entry/entries, "
        f"{len(summary_entries)} SUMMARY entry/entries",
    )
    return problems, notes


def main(argv: list[str] | None = None) -> int:
    default_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--root",
        default=str(default_root),
        help="repository root (default: parent of scripts/)",
    )
    parser.add_argument("--core-docs", default=None, help="core docs dir (default: <root>/docs)")
    parser.add_argument("--hub-docs", default=None, help="hub docs dir (default: <root>/docs-hub)")
    parser.add_argument("--mkdocs", default=None, help="mkdocs.yml path (default: <root>/mkdocs.yml)")
    parser.add_argument("--summary", default=None, help="SUMMARY.md path (default: <root>/docs/SUMMARY.md)")
    parser.add_argument(
        "--siblings-root",
        default=None,
        help="directory containing sibling repositories (default: <root>/siblings)",
    )
    args = parser.parse_args(argv)

    root = Path(args.root).resolve()
    core_docs = Path(args.core_docs).resolve() if args.core_docs else root / "docs"
    hub_docs = Path(args.hub_docs).resolve() if args.hub_docs else root / "docs-hub"
    mkdocs_file = Path(args.mkdocs).resolve() if args.mkdocs else root / "mkdocs.yml"
    summary_file = (
        Path(args.summary).resolve() if args.summary else core_docs / "SUMMARY.md"
    )
    if args.siblings_root:
        siblings_arg = Path(args.siblings_root)
        siblings_root = (
            siblings_arg if siblings_arg.is_absolute() else root / siblings_arg
        ).resolve()
    else:
        siblings_root = root / "siblings"

    try:
        problems, notes = check_navigation(
            root=root,
            core_docs=core_docs,
            hub_docs=hub_docs,
            mkdocs_file=mkdocs_file,
            summary_file=summary_file,
            siblings_root=siblings_root,
        )
    except (OSError, ValueError) as exc:
        print(f"check_docs_nav: {exc}", file=sys.stderr)
        return 2

    for note in notes:
        print(f"check_docs_nav: {note}")
    for problem in problems:
        print(f"check_docs_nav: FAIL {problem}")
    if problems:
        print(f"check_docs_nav: {len(problems)} problem(s) found")
        return 1
    print(
        "check_docs_nav: OK — every page is in both navigation sources and "
        "every nav entry exists"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
