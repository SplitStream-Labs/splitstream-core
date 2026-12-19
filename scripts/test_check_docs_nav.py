#!/usr/bin/env python3
"""Tests for scripts/check_docs_nav.py."""

from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_docs_nav as nav  # noqa: E402


def write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def make_repo(root: Path, *, mkdocs_nav: str, summary: str) -> None:
    write(
        root / "mkdocs.yml",
        "site_name: Test\nnav:\n" + mkdocs_nav,
    )
    write(root / "docs" / "SUMMARY.md", summary)
    write(root / "docs" / "index.md", "# Index\n")
    write(root / "docs" / "guide.md", "# Guide\n")
    write(root / "docs" / "adr" / "0001-choice.md", "# Choice\n")
    write(root / "docs-hub" / "index.md", "# Hub\n")
    write(root / "docs-hub" / "architecture.md", "# Architecture\n")


DEFAULT_NAV = """\
  - Overview:
      - Home: index.md
      - Architecture: architecture.md
  - splitstream-core:
      - Index: core/index.md
      - Guide: core/guide.md
      - Decisions:
          - Choice (ADR 0001): core/adr/0001-choice.md
"""

DEFAULT_SUMMARY = """\
# docs

1. [Index](index.md)
2. [Guide](guide.md)
3. Decisions:
    - [Choice (ADR 0001)](adr/0001-choice.md)
"""


def run_check(root: Path, siblings: Path | None = None) -> tuple[list[str], list[str]]:
    return nav.check_navigation(
        root=root,
        core_docs=root / "docs",
        hub_docs=root / "docs-hub",
        mkdocs_file=root / "mkdocs.yml",
        summary_file=root / "docs" / "SUMMARY.md",
        siblings_root=siblings,
    )


class ParseTests(unittest.TestCase):
    def test_parse_mkdocs_nav_nested_sections_and_urls(self) -> None:
        text = (
            "site_name: Test\n"
            "nav:\n"
            "  - Home: index.md\n"
            "  - Section:\n"
            "      - Guide: core/guide.md\n"
            "      - \"Quoted label\": core/quoted.md\n"
            "      - External: https://example.com/docs\n"
            "  - 'single quoted': core/single.md  # inline comment\n"
            "theme:\n"
            "  name: material\n"
        )
        entries = nav.parse_mkdocs_nav(text)
        self.assertEqual(
            [target for _line, target in entries],
            [
                "index.md",
                "core/guide.md",
                "core/quoted.md",
                "https://example.com/docs",
                "core/single.md",
            ],
        )
        self.assertEqual(entries[0][0], 3)
        self.assertEqual(entries[-1][0], 8)

    def test_parse_summary_skips_external_images_and_code_fences(self) -> None:
        text = (
            "# Summary\n"
            "\n"
            "1. [Local](local.md) — note\n"
            "2. [Web](https://example.com/x)\n"
            "3. [Anchor](#only-anchor)\n"
            "![image](assets/logo.png)\n"
            "```\n"
            "[Fenced](fenced.md)\n"
            "```\n"
            "4. [Nested](adr/0001.md#decision)\n"
        )
        links = nav.parse_summary(text)
        self.assertEqual(
            [target for _line, target in links],
            ["local.md", "adr/0001.md#decision"],
        )
        self.assertEqual(links[0][0], 3)


class CheckNavigationTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.siblings = self.root / "siblings"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_passes_when_every_page_is_in_both_navs(self) -> None:
        make_repo(self.root, mkdocs_nav=DEFAULT_NAV, summary=DEFAULT_SUMMARY)
        problems, notes = run_check(self.root, self.siblings)
        self.assertEqual(problems, [])
        self.assertTrue(any("mkdocs nav entry" in note for note in notes))

    def test_missing_from_summary_reports_the_page(self) -> None:
        make_repo(
            self.root,
            mkdocs_nav=DEFAULT_NAV,
            summary="1. [Index](index.md)\n2. [Choice](adr/0001-choice.md)\n",
        )
        problems, _notes = run_check(self.root, self.siblings)
        self.assertTrue(
            any(
                "docs/guide.md: missing from docs/SUMMARY.md" in p
                for p in problems
            ),
            problems,
        )

    def test_missing_from_mkdocs_nav_reports_the_page(self) -> None:
        nav_text = """\
  - Overview:
      - Home: index.md
      - Architecture: architecture.md
  - splitstream-core:
      - Index: core/index.md
      - Decisions:
          - Choice (ADR 0001): core/adr/0001-choice.md
"""
        make_repo(self.root, mkdocs_nav=nav_text, summary=DEFAULT_SUMMARY)
        problems, _notes = run_check(self.root, self.siblings)
        self.assertTrue(
            any(
                "docs/guide.md: missing from mkdocs.yml nav" in p
                for p in problems
            ),
            problems,
        )

    def test_dead_mkdocs_nav_entry_reports_the_missing_file(self) -> None:
        nav_text = DEFAULT_NAV + "      - Gone: core/gone.md\n"
        make_repo(self.root, mkdocs_nav=nav_text, summary=DEFAULT_SUMMARY)
        problems, _notes = run_check(self.root, self.siblings)
        self.assertTrue(
            any(
                "mkdocs.yml:" in p
                and "core/gone.md" in p
                and "missing file" in p
                and "docs/gone.md" in p
                for p in problems
            ),
            problems,
        )

    def test_dead_summary_entry_reports_the_missing_file(self) -> None:
        summary = DEFAULT_SUMMARY + "4. [Gone](gone.md)\n"
        make_repo(self.root, mkdocs_nav=DEFAULT_NAV, summary=summary)
        problems, _notes = run_check(self.root, self.siblings)
        self.assertTrue(
            any(
                "docs/SUMMARY.md:" in p
                and "gone.md" in p
                and "missing file" in p
                and "docs/gone.md" in p
                for p in problems
            ),
            problems,
        )

    def test_hub_page_missing_from_mkdocs_nav(self) -> None:
        nav_text = """\
  - Overview:
      - Home: index.md
  - splitstream-core:
      - Index: core/index.md
      - Guide: core/guide.md
      - Decisions:
          - Choice (ADR 0001): core/adr/0001-choice.md
"""
        make_repo(self.root, mkdocs_nav=nav_text, summary=DEFAULT_SUMMARY)
        problems, _notes = run_check(self.root, self.siblings)
        self.assertTrue(
            any("docs-hub/architecture.md: missing from mkdocs.yml nav" in p for p in problems),
            problems,
        )

    def test_sibling_entries_skipped_when_not_checked_out(self) -> None:
        nav_text = DEFAULT_NAV + "  - splitstream-actions:\n      - Intro: actions/intro.md\n"
        make_repo(self.root, mkdocs_nav=nav_text, summary=DEFAULT_SUMMARY)
        problems, notes = run_check(self.root, self.siblings)
        self.assertEqual(problems, [])
        self.assertTrue(any("skipped actions/ nav checks" in note for note in notes))

    def test_sibling_entries_checked_when_checked_out(self) -> None:
        nav_text = DEFAULT_NAV + "  - splitstream-actions:\n      - Intro: actions/intro.md\n"
        make_repo(self.root, mkdocs_nav=nav_text, summary=DEFAULT_SUMMARY)
        sibling_docs = self.siblings / "splitstream-actions" / "docs"
        write(sibling_docs / "intro.md", "# Actions\n")
        problems, notes = run_check(self.root, self.siblings)
        self.assertEqual(problems, [])
        self.assertFalse(any("skipped actions/" in note for note in notes))

        write(sibling_docs / "intro.md", "# Actions\n")
        (sibling_docs / "intro.md").unlink()
        problems, _notes = run_check(self.root, self.siblings)
        self.assertTrue(
            any("actions/intro.md" in p and "missing file" in p for p in problems),
            problems,
        )

    def test_main_exit_codes_for_temp_repo(self) -> None:
        make_repo(self.root, mkdocs_nav=DEFAULT_NAV, summary=DEFAULT_SUMMARY)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = nav.main(
                [
                    "--root",
                    str(self.root),
                    "--siblings-root",
                    str(self.siblings),
                ]
            )
        self.assertEqual(code, 0, out.getvalue())
        write(self.root / "docs" / "extra.md", "# Extra\n")
        with contextlib.redirect_stdout(io.StringIO()):
            code = nav.main(
                [
                    "--root",
                    str(self.root),
                    "--siblings-root",
                    str(self.siblings),
                ]
            )
        self.assertEqual(code, 1)


class RepositoryNavigationTest(unittest.TestCase):
    def test_repository_pages_are_covered_by_both_navs(self) -> None:
        root = Path(__file__).resolve().parent.parent
        if not (root / "mkdocs.yml").is_file():
            self.skipTest("repository layout not available")
        problems, _notes = nav.check_navigation(
            root=root,
            core_docs=root / "docs",
            hub_docs=root / "docs-hub",
            mkdocs_file=root / "mkdocs.yml",
            summary_file=root / "docs" / "SUMMARY.md",
            siblings_root=root / "siblings",
        )
        self.assertEqual(problems, [])


if __name__ == "__main__":
    unittest.main()
