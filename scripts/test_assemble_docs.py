#!/usr/bin/env python3
"""Unit tests for assemble_docs.py link rewriting and document assembly."""

import shutil
import tempfile
import unittest
from pathlib import Path

from assemble_docs import rewrite_links, copy_markdown_tree


class TestRewriteLinks(unittest.TestCase):
    """Tests for the rewrite_links function."""

    def test_gitbook_bare_slug_becomes_introduction_md(self):
        """Bare GitBook slug without a page path should rewrite to introduction.md."""
        text = "See https://splitstream.gitbook.io/splitstream-core/"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=True, repo_slug=None)
        self.assertIn("../core/introduction.md", result)

    def test_gitbook_bare_slug_with_trailing_slash(self):
        """Bare GitBook slug with trailing slash should rewrite to introduction.md."""
        text = "Link: https://splitstream.gitbook.io/splitstream-actions"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=True, repo_slug=None)
        self.assertIn("../actions/introduction.md", result)

    def test_gitbook_nested_page_path(self):
        """GitBook links with nested paths should rewrite to relative markdown paths."""
        text = "Read https://splitstream.gitbook.io/splitstream-sdk-cli/for-maintainers"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=True, repo_slug=None)
        self.assertIn("../sdk-cli/for-maintainers.md", result)

    def test_gitbook_nested_page_with_slashes(self):
        """GitBook links with multi-level paths should preserve the structure."""
        text = "See https://splitstream.gitbook.io/splitstream-core/getting-started/installation"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=True, repo_slug=None)
        self.assertIn("../core/getting-started/installation.md", result)

    def test_gitbook_multiple_links(self):
        """Document with multiple GitBook links should rewrite all of them."""
        text = (
            "Start with https://splitstream.gitbook.io/splitstream-core/ "
            "then read https://splitstream.gitbook.io/splitstream-actions/for-maintainers"
        )
        result = rewrite_links(text, prefix="../", rewrite_gitbook=True, repo_slug=None)
        self.assertIn("../core/introduction.md", result)
        self.assertIn("../actions/for-maintainers.md", result)

    def test_root_file_link_contributing(self):
        """Root file links like ../CONTRIBUTING.md should rewrite to GitHub blob URLs."""
        text = "See [Contributing](../CONTRIBUTING.md) for guidelines."
        result = rewrite_links(
            text, prefix="../", rewrite_gitbook=False, repo_slug="splitstream-core"
        )
        self.assertIn(
            "https://github.com/SplitStream-Labs/splitstream-core/blob/main/CONTRIBUTING.md",
            result,
        )

    def test_root_file_link_security(self):
        """SECURITY.md root file links should rewrite correctly."""
        text = "Check [Security](../SECURITY.md) for details."
        result = rewrite_links(
            text, prefix="../", rewrite_gitbook=False, repo_slug="splitstream-actions"
        )
        self.assertIn(
            "https://github.com/SplitStream-Labs/splitstream-actions/blob/main/SECURITY.md",
            result,
        )

    def test_root_file_link_readme(self):
        """README.md root file links should rewrite correctly."""
        text = "See [README](../README.md) for overview."
        result = rewrite_links(
            text, prefix="../", rewrite_gitbook=False, repo_slug="splitstream-sdk-cli"
        )
        self.assertIn(
            "https://github.com/SplitStream-Labs/splitstream-sdk-cli/blob/main/README.md",
            result,
        )

    def test_root_file_link_multiple_slashes(self):
        """Root file links with multiple slashes like ../../CONTRIBUTING.md should work."""
        text = "See [Contributing](../../CONTRIBUTING.md)"
        result = rewrite_links(
            text, prefix="../", rewrite_gitbook=False, repo_slug="splitstream-core"
        )
        self.assertIn(
            "https://github.com/SplitStream-Labs/splitstream-core/blob/main/CONTRIBUTING.md",
            result,
        )

    def test_legacy_account_github_link(self):
        """Legacy GitHub personal account links should rewrite to org account."""
        text = "Original repo: https://github.com/Oyinkans0la12/my-project"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        self.assertIn("https://github.com/SplitStream-Labs/my-project", result)

    def test_legacy_account_with_trailing_slash(self):
        """Legacy account links with trailing slash should be rewritten."""
        text = "Check https://github.com/Oyinkans0la12/"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        self.assertIn("https://github.com/SplitStream-Labs/", result)

    def test_legacy_account_followed_by_space(self):
        """Legacy account links followed by space should be rewritten."""
        text = "See https://github.com/Oyinkans0la12 for more info"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        self.assertIn("https://github.com/SplitStream-Labs for more info", result)

    def test_legacy_account_followed_by_paren(self):
        """Legacy account links followed by closing paren should be rewritten."""
        text = "Check (https://github.com/Oyinkans0la12)"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        self.assertIn("https://github.com/SplitStream-Labs)", result)

    def test_legacy_account_followed_by_quote(self):
        """Legacy account links followed by quote should be rewritten."""
        text = 'URL: "https://github.com/Oyinkans0la12"'
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        self.assertIn("https://github.com/SplitStream-Labs", result)

    def test_root_file_without_repo_slug(self):
        """Root file links without repo_slug should not be rewritten."""
        text = "See [Contributing](../CONTRIBUTING.md)"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        # Should remain unchanged if repo_slug is None
        self.assertIn("../CONTRIBUTING.md", result)

    def test_gitbook_disabled(self):
        """GitBook links should not be rewritten when rewrite_gitbook=False."""
        text = "See https://splitstream.gitbook.io/splitstream-core/"
        result = rewrite_links(text, prefix="../", rewrite_gitbook=False, repo_slug=None)
        # Should remain unchanged
        self.assertIn("https://splitstream.gitbook.io/splitstream-core/", result)

    def test_prefix_hub_pages(self):
        """Hub pages at site root should use empty prefix."""
        text = "See https://splitstream.gitbook.io/splitstream-core/"
        result = rewrite_links(text, prefix="", rewrite_gitbook=True, repo_slug=None)
        self.assertIn("core/introduction.md", result)
        # Should not have ../
        self.assertNotIn("../core", result)

    def test_combined_rewrites(self):
        """Document with multiple link types should rewrite all correctly."""
        text = (
            "Start at https://splitstream.gitbook.io/splitstream-core/, "
            "then see [Contributing](../CONTRIBUTING.md) and "
            "check https://github.com/Oyinkans0la12/my-project"
        )
        result = rewrite_links(text, prefix="../", rewrite_gitbook=True, repo_slug="splitstream-core")
        self.assertIn("../core/introduction.md", result)
        self.assertIn(
            "https://github.com/SplitStream-Labs/splitstream-core/blob/main/CONTRIBUTING.md",
            result,
        )
        self.assertIn("https://github.com/SplitStream-Labs/my-project", result)


class TestCopyMarkdownTree(unittest.TestCase):
    """Tests for the copy_markdown_tree function."""

    def setUp(self):
        """Create temporary directories for testing."""
        self.test_dir = tempfile.mkdtemp()
        self.src_dir = Path(self.test_dir) / "src"
        self.dest_dir = Path(self.test_dir) / "dest"
        self.src_dir.mkdir()

    def tearDown(self):
        """Clean up temporary directories."""
        shutil.rmtree(self.test_dir)

    def test_summary_md_is_skipped(self):
        """SUMMARY.md should not be copied to destination."""
        summary_file = self.src_dir / "SUMMARY.md"
        summary_file.write_text("# Table of Contents\n")
        readme_file = self.src_dir / "README.md"
        readme_file.write_text("# README\n")

        count = copy_markdown_tree(
            self.src_dir,
            self.dest_dir,
            prefix="../",
            rewrite_gitbook=False,
        )

        # README should be copied, but SUMMARY should be skipped
        self.assertTrue((self.dest_dir / "README.md").exists())
        self.assertFalse((self.dest_dir / "SUMMARY.md").exists())
        # Count should be 1 (only README)
        self.assertEqual(count, 1)

    def test_markdown_files_rewritten(self):
        """Markdown files should be rewritten with links transformed."""
        md_file = self.src_dir / "test.md"
        md_file.write_text("See https://splitstream.gitbook.io/splitstream-core/")

        count = copy_markdown_tree(
            self.src_dir,
            self.dest_dir,
            prefix="../",
            rewrite_gitbook=True,
            repo_slug="splitstream-core",
        )

        self.assertTrue((self.dest_dir / "test.md").exists())
        content = (self.dest_dir / "test.md").read_text()
        self.assertIn("../core/introduction.md", content)
        self.assertEqual(count, 1)

    def test_non_markdown_files_copied(self):
        """Non-markdown files should be copied without modification."""
        img_file = self.src_dir / "image.png"
        img_file.write_bytes(b"fake image data")

        count = copy_markdown_tree(
            self.src_dir,
            self.dest_dir,
            prefix="../",
            rewrite_gitbook=False,
        )

        self.assertTrue((self.dest_dir / "image.png").exists())
        self.assertEqual((self.dest_dir / "image.png").read_bytes(), b"fake image data")
        self.assertEqual(count, 1)

    def test_nested_directories_created(self):
        """Nested directory structures should be preserved."""
        nested_dir = self.src_dir / "getting-started" / "installation"
        nested_dir.mkdir(parents=True)
        md_file = nested_dir / "index.md"
        md_file.write_text("# Installation\n")

        count = copy_markdown_tree(
            self.src_dir,
            self.dest_dir,
            prefix="../",
            rewrite_gitbook=False,
        )

        self.assertTrue((self.dest_dir / "getting-started" / "installation" / "index.md").exists())
        self.assertEqual(count, 1)

    def test_missing_source_directory_raises(self):
        """Calling with non-existent source directory should raise SystemExit."""
        missing_dir = Path(self.test_dir) / "missing"
        with self.assertRaises(SystemExit):
            copy_markdown_tree(
                missing_dir,
                self.dest_dir,
                prefix="../",
                rewrite_gitbook=False,
            )

    def test_root_files_rewritten_in_nested_docs(self):
        """Root file links should be rewritten in copied documents."""
        md_file = self.src_dir / "nested.md"
        md_file.write_text("See [Contributing](../CONTRIBUTING.md)")

        count = copy_markdown_tree(
            self.src_dir,
            self.dest_dir,
            prefix="../",
            rewrite_gitbook=False,
            repo_slug="splitstream-core",
        )

        content = (self.dest_dir / "nested.md").read_text()
        self.assertIn(
            "https://github.com/SplitStream-Labs/splitstream-core/blob/main/CONTRIBUTING.md",
            content,
        )
        self.assertEqual(count, 1)


if __name__ == "__main__":
    unittest.main()
