#!/usr/bin/env python3
"""Tests for scripts/check_docs_links.py."""

from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_docs_links as links  # noqa: E402


def write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


class InternalLinkTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.site = Path(self._tmp.name) / "site"
        self.site.mkdir(parents=True)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_parse_page_collects_links_and_anchor_ids(self) -> None:
        page = links.parse_page(
            '<a href="a.html#sec">x</a><img src="img.png">'
            '<h2 id="sec">S</h2><a name="legacy"></a>'
            '<link rel="stylesheet" href="style.css"><script src="app.js"></script>'
        )
        targets = [(link.tag, link.target) for link in page.links]
        self.assertEqual(
            targets,
            [
                ("a", "a.html#sec"),
                ("img", "img.png"),
                ("link", "style.css"),
                ("script", "app.js"),
            ],
        )
        self.assertEqual(page.ids, {"sec", "legacy"})

    def test_valid_relative_links_and_anchors_pass(self) -> None:
        write(
            self.site / "core" / "a" / "index.html",
            '<a href="../b/">b</a>'
            '<a href="../b/#section">b sec</a>'
            '<a href="#local">local</a>'
            '<a href="../../">home</a>'
            '<img src="../../assets/pic.svg">'
            '<h2 id="local">Local</h2>',
        )
        write(
            self.site / "core" / "b" / "index.html",
            '<h2 id="section">Section</h2>',
        )
        write(self.site / "index.html", "<p>home</p>")
        write(self.site / "assets" / "pic.svg", "<svg/>")
        failures, external, pages, internal = links.check_site_internal(
            self.site, ""
        )
        self.assertEqual(failures, [])
        self.assertEqual(external, {})
        self.assertEqual(pages, 3)
        self.assertEqual(internal, 5)

    def test_missing_file_names_source_and_target(self) -> None:
        write(
            self.site / "core" / "a" / "index.html",
            '<a href="../missing/">gone</a>',
        )
        failures, _ext, _pages, _internal = links.check_site_internal(
            self.site, ""
        )
        self.assertEqual(len(failures), 1)
        failure = failures[0]
        self.assertEqual(failure.source, "core/a/index.html")
        self.assertEqual(failure.target, "../missing/")
        self.assertIn("file not found", failure.detail)
        self.assertIn("core/missing", failure.detail)

    def test_missing_anchor_is_reported(self) -> None:
        write(
            self.site / "index.html",
            '<a href="other/#nope">x</a><a href="#missing-local">y</a>',
        )
        write(self.site / "other" / "index.html", '<h2 id="yes">Yes</h2>')
        failures, _ext, _pages, _internal = links.check_site_internal(
            self.site, ""
        )
        self.assertEqual(len(failures), 2)
        details = sorted(f.detail for f in failures)
        self.assertIn("anchor '#nope' not found in other/index.html", details)
        self.assertIn(
            "anchor '#missing-local' not found in index.html", details
        )

    def test_root_relative_link_uses_base_path(self) -> None:
        write(
            self.site / "404.html",
            '<a href="/project/">home</a>'
            '<a href="/project/page/#sec">page</a>'
            '<link rel="icon" href="/project/assets/favicon.png">',
        )
        write(self.site / "index.html", "<p>home</p>")
        write(self.site / "page" / "index.html", '<h2 id="sec">S</h2>')
        write(self.site / "assets" / "favicon.png", "png")
        failures, _ext, _pages, _internal = links.check_site_internal(
            self.site, "/project"
        )
        self.assertEqual(failures, [])

    def test_root_relative_link_outside_base_path_fails(self) -> None:
        write(self.site / "index.html", '<a href="/elsewhere/">x</a>')
        failures, _ext, _pages, _internal = links.check_site_internal(
            self.site, "/project"
        )
        self.assertEqual(len(failures), 1)
        self.assertIn("outside site base path", failures[0].detail)

    def test_link_escaping_site_root_fails(self) -> None:
        write(self.site / "index.html", '<a href="../outside.md">x</a>')
        failures, _ext, _pages, _internal = links.check_site_internal(
            self.site, ""
        )
        self.assertEqual(len(failures), 1)
        self.assertIn("escapes the site root", failures[0].detail)

    def test_external_links_collected_only_from_anchors(self) -> None:
        write(
            self.site / "index.html",
            '<a href="https://example.com/a">a</a>'
            '<a href="//cdn.example.com/b">b</a>'
            '<a href="mailto:x@example.com">mail</a>'
            '<link rel="stylesheet" href="https://fonts.example.com/css">',
        )
        failures, external, _pages, _internal = links.check_site_internal(
            self.site, ""
        )
        self.assertEqual(failures, [])
        self.assertEqual(
            sorted(external),
            ["https://cdn.example.com/b", "https://example.com/a"],
        )
        self.assertEqual(external["https://example.com/a"][0][0], "index.html")


class AllowlistTests(unittest.TestCase):
    def test_parse_allowlist_and_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / ".docs-link-allowlist"
            write(
                path,
                "# comment\n"
                "\n"
                "core/a/index.html ../broken/  # reviewed upstream issue\n"
                "* https://example.com/old  # moved, tracked upstream\n"
                "missing-reason core/b/index.html\n"
                "core/c/index.html target.md # \n"
                "only-one-token\n",
            )
            entries, errors = links.parse_allowlist(path)
            self.assertEqual(
                [(e.source, e.target, e.reason) for e in entries],
                [
                    (
                        "core/a/index.html",
                        "../broken/",
                        "reviewed upstream issue",
                    ),
                    ("*", "https://example.com/old", "moved, tracked upstream"),
                ],
            )
            self.assertEqual(len(errors), 3)

    def test_allowlist_matches_source_and_target(self) -> None:
        entries = [
            links.AllowEntry("core/a/index.html", "../broken/", "why", 1),
            links.AllowEntry("*", "https://example.com/old", "global", 2),
        ]
        self.assertIsNotNone(
            links.find_allow_entry(entries, "core/a/index.html", "../broken/")
        )
        self.assertIsNone(
            links.find_allow_entry(entries, "core/b/index.html", "../broken/")
        )
        self.assertIsNotNone(
            links.find_allow_entry(entries, "any/page.html", "https://example.com/old")
        )

    def test_allowlist_turns_failure_into_success(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            site = root / "site"
            write(site / "core" / "a" / "index.html", '<a href="../gone/">x</a>')
            allow = root / "allow.txt"
            write(allow, "core/a/index.html ../gone/  # known upstream link\n")
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = links.main(
                    ["--site", str(site), "--allowlist", str(allow)]
                )
            self.assertEqual(code, 0, out.getvalue())
            self.assertIn("allowlisted", out.getvalue())

            write(allow, "core/other/index.html ../gone/  # does not match\n")
            with contextlib.redirect_stdout(io.StringIO()):
                code = links.main(
                    ["--site", str(site), "--allowlist", str(allow)]
                )
            self.assertEqual(code, 1)


class _Handler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args) -> None:  # noqa: A002
        return

    def _respond(self, method: str) -> None:
        state = self.server.state  # type: ignore[attr-defined]
        state["hits"].append(method)
        path = self.path
        if path == "/ok" or path == "/head403-ok":
            if path == "/head403-ok" and method == "HEAD":
                self.send_response(403)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            if method != "HEAD":
                self.wfile.write(b"ok")
            return
        if path == "/missing":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if path == "/rate-limit-then-ok":
            if len(state["hits"]) <= 2:
                self.send_response(429)
                self.send_header("Retry-After", "0")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            if method != "HEAD":
                self.wfile.write(b"ok")
            return
        if path == "/always-429":
            self.send_response(429)
            self.send_header("Retry-After", "0")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(500)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_HEAD(self) -> None:  # noqa: N802
        self._respond("HEAD")

    def do_GET(self) -> None:  # noqa: N802
        self._respond("GET")


class ExternalLinkTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
        cls.server.state = {"hits": []}  # type: ignore[attr-defined]
        cls.thread = threading.Thread(
            target=cls.server.serve_forever, daemon=True
        )
        cls.thread.start()
        cls.base = f"http://127.0.0.1:{cls.server.server_port}"

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def setUp(self) -> None:
        self.server.state = {"hits": []}  # type: ignore[attr-defined]

    def test_ok_url(self) -> None:
        result = links.check_external_url(
            self.base + "/ok", retries=1, backoff=0, max_delay=0, timeout=2
        )
        self.assertEqual(result.outcome, "ok")
        self.assertEqual(self.server.state["hits"], ["HEAD"])

    def test_head_403_falls_back_to_get(self) -> None:
        result = links.check_external_url(
            self.base + "/head403-ok",
            retries=1,
            backoff=0,
            max_delay=0,
            timeout=2,
        )
        self.assertEqual(result.outcome, "ok")
        self.assertEqual(self.server.state["hits"], ["HEAD", "GET"])

    def test_404_is_broken_without_retry(self) -> None:
        result = links.check_external_url(
            self.base + "/missing", retries=2, backoff=0, max_delay=0, timeout=2
        )
        self.assertEqual(result.outcome, "broken")
        self.assertIn("HTTP 404", result.detail)
        self.assertEqual(self.server.state["hits"], ["HEAD"])

    def test_429_retried_then_succeeds(self) -> None:
        sleeps: list[float] = []
        result = links.check_external_url(
            self.base + "/rate-limit-then-ok",
            retries=3,
            backoff=0.01,
            max_delay=0,
            timeout=2,
            sleep=sleeps.append,
        )
        self.assertEqual(result.outcome, "ok")
        # HEAD 429 falls back to GET, still 429, then one retried HEAD hits 200.
        self.assertEqual(
            self.server.state["hits"], ["HEAD", "GET", "HEAD"]
        )
        self.assertEqual(len(sleeps), 1)

    def test_persistent_429_is_rate_limited_warning(self) -> None:
        result = links.check_external_url(
            self.base + "/always-429",
            retries=1,
            backoff=0,
            max_delay=0,
            timeout=2,
        )
        self.assertEqual(result.outcome, "rate-limited")
        self.assertIn("HTTP 429", result.detail)
        # One initial attempt (HEAD + GET fallback) plus one retry attempt.
        self.assertEqual(len(self.server.state["hits"]), 4)

    def test_retry_after_controls_backoff(self) -> None:
        sleep_calls: list[float] = []

        class _Headers(dict):
            def items(self):  # type: ignore[override]
                return list(super().items())

        result_status, headers, _err = 429, _Headers({"retry-after": "7"}), ""
        delay = links._retry_delay(0, result_status, headers, 1.0, 20.0)
        self.assertEqual(delay, 7.0)
        delay_capped = links._retry_delay(0, result_status, headers, 1.0, 2.0)
        self.assertEqual(delay_capped, 2.0)
        self.assertEqual(sleep_calls, [])

    def test_check_external_urls_with_local_site(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            site = root / "site"
            write(
                site / "index.html",
                f'<a href="{self.base}/ok">ok</a>'
                f'<a href="{self.base}/missing">broken</a>'
                f'<a href="{self.base}/always-429">limited</a>',
            )
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = links.main(
                    [
                        "--site",
                        str(site),
                        "--allowlist",
                        str(root / "missing-allowlist"),
                        "--external",
                        "--retries",
                        "1",
                        "--backoff",
                        "0",
                        "--timeout",
                        "2",
                    ]
                )
            output = out.getvalue()
            self.assertEqual(code, 1, output)
            self.assertIn("broken link", output)
            self.assertIn("index.html", output)
            self.assertIn("/missing", output)
            self.assertIn("rate-limited", output)

            write(
                site / "index.html",
                f'<a href="{self.base}/ok">ok</a>'
                f'<a href="{self.base}/always-429">limited</a>',
            )
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = links.main(
                    [
                        "--site",
                        str(site),
                        "--allowlist",
                        str(root / "missing-allowlist"),
                        "--external",
                        "--retries",
                        "1",
                        "--backoff",
                        "0",
                        "--timeout",
                        "2",
                    ]
                )
            self.assertEqual(code, 0, out.getvalue())
            self.assertIn("rate-limited", out.getvalue())


if __name__ == "__main__":
    unittest.main()
