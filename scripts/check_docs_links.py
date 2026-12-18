#!/usr/bin/env python3
"""Check links in the assembled MkDocs site.

The unified SplitStream documentation site is assembled from three
repositories and built with MkDocs (``site/``). This checker runs over the
built HTML and verifies:

* every relative link and asset resolves to a file inside ``site/``;
* every internal ``#anchor`` exists as an ``id`` (or ``name``) in the target
  page — same-page anchors included;
* root-relative links match the site's configured base path (``site_url`` in
  ``mkdocs.yml``);
* with ``--external``, every external ``<a href>`` URL answers over HTTP.

External checks use retries with exponential backoff, honour ``Retry-After``,
fall back from ``HEAD`` to ``GET``, and treat a persistent ``429`` as a
rate-limit warning rather than a failure. Everything else (``404``, ``410``,
``5xx`` after retries, unreachable hosts) is a failure.

The checker is stdlib-only and vendored in this repository so pull requests
from forks do not need a new third-party tool. Known false positives are
allowlisted in ``.docs-link-allowlist``::

    <source-html-relative-to-site> <target>  # reason

Usage::

    python3 scripts/check_docs_links.py --site site
    python3 scripts/check_docs_links.py --site site --external
    python3 scripts/check_docs_links.py --site site --external \\
        --allowlist .docs-link-allowlist

Exit codes: 0 clean, 1 broken links, 2 usage or configuration error.
"""

from __future__ import annotations

import argparse
import posixpath
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import unquote, urlsplit
from urllib.request import Request, urlopen

USER_AGENT = (
    "splitstream-docs-link-check/1.0 "
    "(+https://github.com/SplitStream-Labs/splitstream-core)"
)
SKIP_SCHEMES = ("mailto:", "tel:", "javascript:", "data:", "irc:", "ftp:")
EXTERNAL_SCHEMES = ("http://", "https://")
RETRYABLE_STATUS = {408, 425, 429, 500, 502, 503, 504}
HEAD_FALLBACK_STATUS = {403, 405, 429, 501}


@dataclass(frozen=True)
class AllowEntry:
    source: str
    target: str
    reason: str
    line: int


@dataclass(frozen=True)
class Link:
    line: int
    tag: str
    target: str


@dataclass
class Page:
    links: list[Link]
    ids: set[str]


@dataclass(frozen=True)
class Failure:
    source: str
    line: int
    target: str
    detail: str


@dataclass(frozen=True)
class ExternalResult:
    url: str
    outcome: str  # "ok", "broken", "rate-limited"
    detail: str


class PageParser(HTMLParser):
    """Collect ``href``/``src`` targets and anchor ids from one HTML page."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.links: list[Link] = []
        self.ids: set[str] = set()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = {name: value for name, value in attrs if value is not None}
        for key in ("id", "name"):
            value = attr_map.get(key)
            if value:
                self.ids.add(value)
        if tag == "a":
            href = attr_map.get("href")
            if href is not None:
                self.links.append(Link(self.getpos()[0], tag, href))
        elif tag == "img":
            src = attr_map.get("src")
            if src is not None:
                self.links.append(Link(self.getpos()[0], tag, src))
        elif tag == "script":
            src = attr_map.get("src")
            if src is not None:
                self.links.append(Link(self.getpos()[0], tag, src))
        elif tag == "link":
            href = attr_map.get("href")
            if href is not None:
                self.links.append(Link(self.getpos()[0], tag, href))


def parse_page(text: str) -> Page:
    parser = PageParser()
    parser.feed(text)
    parser.close()
    return Page(parser.links, parser.ids)


def parse_allowlist(path: Path) -> tuple[list[AllowEntry], list[str]]:
    """Parse ``source target  # reason`` lines.

    Returns ``(entries, errors)``.
    """
    entries: list[AllowEntry] = []
    errors: list[str] = []
    if not path.is_file():
        return entries, errors
    for number, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if "#" not in raw:
            errors.append(
                f"{path.name}:{number}: allowlist entry needs a reason after '#'"
            )
            continue
        body, reason = raw.split("#", 1)
        reason = reason.strip()
        if not reason:
            errors.append(f"{path.name}:{number}: allowlist entry needs a reason")
            continue
        parts = body.split()
        if len(parts) != 2:
            errors.append(
                f"{path.name}:{number}: expected '<source> <target>  # reason'"
            )
            continue
        entries.append(AllowEntry(parts[0], parts[1], reason, number))
    return entries, errors


def find_allow_entry(
    entries: list[AllowEntry], source: str, target: str
) -> AllowEntry | None:
    for entry in entries:
        if entry.target == target and entry.source in (source, "*"):
            return entry
    return None


def derive_base_path(site_dir: Path) -> str:
    """Read the URL path of ``site_url`` from the sibling ``mkdocs.yml``."""
    config = site_dir.parent / "mkdocs.yml"
    if not config.is_file():
        return ""
    for line in config.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("site_url:"):
            value = stripped.split(":", 1)[1].strip().strip("\"'")
            if value:
                return urlsplit(value).path.rstrip("/")
            return ""
    return ""


def _classify_target(target: str) -> tuple[str, object]:
    """Classify a raw href/src value.

    Returns one of ``("skip", None)``, ``("external", url)`` or
    ``("internal", (path, fragment))``.
    """
    raw = target.strip()
    if not raw:
        return "skip", None
    if raw.startswith("#"):
        fragment = unquote(raw[1:])
        if not fragment:
            return "skip", None
        return "internal", ("", fragment)
    lowered = raw.lower()
    if lowered.startswith(SKIP_SCHEMES):
        return "skip", None
    if lowered.startswith(EXTERNAL_SCHEMES):
        return "external", raw
    if raw.startswith("//"):
        return "external", "https:" + raw
    parts = urlsplit(raw)
    if parts.scheme:
        # Unknown scheme (e.g. ``news:``) — not a file in this site.
        return "skip", None
    path = unquote(parts.path)
    fragment = unquote(parts.fragment)
    return "internal", (path, fragment)


def resolve_internal(
    source_rel: str, url_path: str, base_path: str, site_dir: Path
) -> tuple[str | None, str]:
    """Resolve one relative link to a file inside ``site_dir``.

    Returns ``(target_rel, detail)``; ``target_rel`` is ``None`` when the
    target does not exist.
    """
    if url_path.startswith("/"):
        path = url_path
        if base_path:
            base = base_path.rstrip("/")
            if path == base or path.startswith(base + "/"):
                path = path[len(base):]
            else:
                return None, (
                    f"root-relative link is outside site base path '{base}'"
                )
        path = path.lstrip("/")
        candidate = posixpath.normpath(path) if path else ""
    else:
        base_dir = posixpath.dirname(source_rel)
        candidate = posixpath.normpath(
            posixpath.join(base_dir, url_path) if url_path else (base_dir or ".")
        )
    if candidate == ".":
        candidate = ""
    if candidate == ".." or candidate.startswith("../"):
        return None, "link escapes the site root"
    full = site_dir / candidate if candidate else site_dir
    if full.is_dir():
        full = full / "index.html"
    if not full.is_file():
        shown = candidate or "."
        return None, f"file not found in site ({shown})"
    try:
        return full.relative_to(site_dir).as_posix(), ""
    except ValueError:
        return None, "link escapes the site root"


def check_site_internal(
    site_dir: Path, base_path: str
) -> tuple[list[Failure], dict[str, list[tuple[str, int, str]]], int, int]:
    """Check all internal links and anchors.

    Returns ``(failures, external_occurrences, page_count, internal_link_count)``.
    ``external_occurrences`` maps request URL -> ``[(source, line, raw_target)]``.
    """
    html_files = sorted(site_dir.rglob("*.html"))
    pages: dict[str, Page] = {}
    for html in html_files:
        rel = html.relative_to(site_dir).as_posix()
        pages[rel] = parse_page(html.read_text(encoding="utf-8", errors="replace"))

    failures: list[Failure] = []
    external: dict[str, list[tuple[str, int, str]]] = {}
    internal_count = 0
    for source_rel, page in pages.items():
        for link in page.links:
            raw = link.target.strip()
            kind, payload = _classify_target(raw)
            if kind == "skip":
                continue
            if kind == "external":
                if link.tag != "a":
                    continue  # theme fonts/styles are not content links
                request_url = str(payload)
                external.setdefault(request_url, []).append(
                    (source_rel, link.line, raw)
                )
                continue
            url_path, fragment = payload  # type: ignore[misc]
            internal_count += 1
            target_rel, detail = resolve_internal(
                source_rel, str(url_path), base_path, site_dir
            )
            if target_rel is None:
                failures.append(Failure(source_rel, link.line, raw, detail))
                continue
            if fragment:
                target_page = pages.get(target_rel)
                if target_page is None:
                    if target_rel.endswith(".html"):
                        target_page = parse_page(
                            (site_dir / target_rel).read_text(
                                encoding="utf-8", errors="replace"
                            )
                        )
                        pages[target_rel] = target_page
                if target_page is not None and fragment not in target_page.ids:
                    failures.append(
                        Failure(
                            source_rel,
                            link.line,
                            raw,
                            f"anchor '#{fragment}' not found in {target_rel}",
                        )
                    )
    return failures, external, len(pages), internal_count


def _request_once(
    url: str, method: str, timeout: float
) -> tuple[int | None, dict[str, str], str]:
    request = Request(
        url,
        method=method,
        headers={"User-Agent": USER_AGENT, "Accept": "*/*"},
    )
    try:
        with urlopen(request, timeout=timeout) as response:
            return response.status, {}, ""
    except HTTPError as exc:
        headers = {key.lower(): value for key, value in exc.headers.items()}
        return exc.code, headers, ""
    except (URLError, TimeoutError, OSError) as exc:
        return None, {}, str(exc)


def _retry_delay(
    attempt: int, status: int | None, headers: dict[str, str], backoff: float,
    max_delay: float,
) -> float:
    delay = backoff * (2 ** attempt)
    if status == 429:
        retry_after = headers.get("retry-after")
        if retry_after:
            try:
                delay = float(retry_after)
            except ValueError:
                pass
    return max(0.0, min(delay, max_delay)) if max_delay else 0.0


def check_external_url(
    url: str,
    *,
    timeout: float = 10.0,
    retries: int = 3,
    backoff: float = 1.0,
    max_delay: float = 20.0,
    sleep=time.sleep,
) -> ExternalResult:
    """Check one external URL with retries, backoff and HEAD->GET fallback."""
    attempts = max(1, retries + 1)
    status: int | None = None
    headers: dict[str, str] = {}
    error = ""
    attempts_used = 0
    for attempt in range(attempts):
        attempts_used = attempt + 1
        status, headers, error = _request_once(url, "HEAD", timeout)
        if status in HEAD_FALLBACK_STATUS:
            status, headers, error = _request_once(url, "GET", timeout)
        if status is not None and 200 <= status < 400:
            return ExternalResult(url, "ok", f"HTTP {status}")
        retryable = status is None or status in RETRYABLE_STATUS or status >= 500
        if not retryable:
            break
        if attempt + 1 < attempts:
            sleep(
                _retry_delay(
                    attempt, status, headers, backoff, max_delay
                )
            )
            continue
        break
    suffix = (
        f" after {attempts_used} attempt(s)" if attempts_used > 1 else ""
    )
    if status is None:
        return ExternalResult(url, "broken", f"request failed{suffix}: {error}")
    if status == 429:
        return ExternalResult(
            url, "rate-limited", f"HTTP 429{suffix}"
        )
    if 200 <= status < 400:
        return ExternalResult(url, "ok", f"HTTP {status}")
    return ExternalResult(url, "broken", f"HTTP {status}{suffix}")


def check_external_urls(
    urls: list[str],
    *,
    timeout: float = 10.0,
    retries: int = 3,
    backoff: float = 1.0,
    max_delay: float = 20.0,
    workers: int = 8,
    sleep=time.sleep,
) -> dict[str, ExternalResult]:
    results: dict[str, ExternalResult] = {}

    def run(url: str) -> ExternalResult:
        return check_external_url(
            url,
            timeout=timeout,
            retries=retries,
            backoff=backoff,
            max_delay=max_delay,
            sleep=sleep,
        )

    if not urls:
        return results
    with ThreadPoolExecutor(max_workers=max(1, workers)) as pool:
        for result in pool.map(run, urls):
            results[result.url] = result
    return results


def main(argv: list[str] | None = None) -> int:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--site",
        default=None,
        help="built MkDocs site directory (default: <root>/site)",
    )
    parser.add_argument(
        "--allowlist",
        default=None,
        help="allowlist file (default: <root>/.docs-link-allowlist if present)",
    )
    parser.add_argument(
        "--base-path",
        default=None,
        help="URL path prefix the site is served under (default: from mkdocs.yml site_url)",
    )
    parser.add_argument(
        "--external",
        action="store_true",
        help="also check external http(s) links (retries, backoff, 429 tolerant)",
    )
    parser.add_argument("--timeout", type=float, default=10.0, help="external request timeout seconds")
    parser.add_argument("--retries", type=int, default=3, help="external retries after the first attempt")
    parser.add_argument("--backoff", type=float, default=1.0, help="initial retry backoff seconds")
    parser.add_argument("--workers", type=int, default=8, help="parallel external checks")
    args = parser.parse_args(argv)

    site_arg = Path(args.site) if args.site else root / "site"
    site_dir = (site_arg if site_arg.is_absolute() else root / site_arg).resolve()
    if not site_dir.is_dir():
        print(f"docs-link-check: site directory not found: {site_dir}", file=sys.stderr)
        return 2

    if args.allowlist:
        allow_arg = Path(args.allowlist)
        allowlist_path = (
            allow_arg if allow_arg.is_absolute() else root / allow_arg
        ).resolve()
        entries, allow_errors = parse_allowlist(allowlist_path)
    else:
        allowlist_path = root / ".docs-link-allowlist"
        entries, allow_errors = parse_allowlist(allowlist_path)
    if allow_errors:
        for error in allow_errors:
            print(f"docs-link-check: allowlist error: {error}", file=sys.stderr)
        return 2

    base_path = (
        args.base_path.rstrip("/") if args.base_path is not None else derive_base_path(site_dir)
    )
    failures, external, page_count, internal_count = check_site_internal(
        site_dir, base_path
    )

    all_external_failures: list[Failure] = []
    warnings: list[str] = []
    if args.external:
        results = check_external_urls(
            sorted(external),
            timeout=args.timeout,
            retries=args.retries,
            backoff=args.backoff,
            workers=args.workers,
        )
        for url in sorted(external):
            result = results[url]
            if result.outcome == "ok":
                continue
            for source, line, raw in external[url]:
                if result.outcome == "broken":
                    all_external_failures.append(
                        Failure(source, line, raw, result.detail)
                    )
                else:
                    warnings.append(
                        f"{source}:{line}: external link '{raw}' was rate-limited "
                        f"({result.detail}); skipped"
                    )
    failures.extend(all_external_failures)

    allowed: list[tuple[Failure, AllowEntry]] = []
    unallowed: list[Failure] = []
    for failure in failures:
        entry = find_allow_entry(entries, failure.source, failure.target)
        if entry is not None:
            allowed.append((failure, entry))
        else:
            unallowed.append(failure)

    print(
        f"docs-link-check: site={site_dir.name}, {page_count} HTML page(s), "
        f"{internal_count} internal link(s), "
        f"{len(external)} external URL(s) "
        f"({len(external) if args.external else 0} checked)"
    )
    for line in warnings:
        print(f"docs-link-check: WARN {line}")
    unique_allowed: dict[int, AllowEntry] = {}
    for _failure, entry in allowed:
        unique_allowed[id(entry)] = entry
    for entry in unique_allowed.values():
        print(
            f"docs-link-check: allowlisted {entry.source} -> {entry.target} "
            f"({allowlist_path.name}:{entry.line}: {entry.reason})"
        )
    for failure in unallowed:
        print(
            f"docs-link-check: FAIL {failure.source}:{failure.line}: "
            f"broken link '{failure.target}' ({failure.detail})"
        )
    allowed_summary = (
        f"{len(allowed)} link(s) in {len(unique_allowed)} allowlist entr"
        f"{'y' if len(unique_allowed) == 1 else 'ies'}"
    )
    if unallowed:
        print(
            f"docs-link-check: {len(unallowed)} failure(s), "
            f"{allowed_summary}, {len(warnings)} warning(s)"
        )
        return 1
    print(
        f"docs-link-check: OK (0 failures, {allowed_summary}, "
        f"{len(warnings)} warning(s))"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
