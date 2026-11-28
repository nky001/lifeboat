"""Builds the documentation site from the Markdown already in the repository.

    pip install -r site/requirements.txt
    python site/build.py            # writes site/_build

The Markdown files stay the only copy of the documentation. The build fails on a
link or heading anchor that does not exist, so a broken page cannot be published.
"""

from __future__ import annotations

import html
import json
import posixpath
import re
import shutil
import sys
from dataclasses import dataclass
from pathlib import Path

import markdown

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
OUTPUT = SITE / "_build"
REPOSITORY = "https://github.com/nky001/lifeboat"


@dataclass(frozen=True)
class Page:
    source: str
    slug: str
    title: str


SECTIONS: list[tuple[str, list[Page]]] = [
    ("Start", [
        Page("docs/INSTALL.md", "install", "Install"),
        Page("examples/demo/README.md", "demo", "Five-minute demo"),
        Page("docs/CONFIGURATION.md", "configuration", "Configuration"),
    ]),
    ("Use it", [
        Page("docs/PRODUCTION.md", "production", "Running in production"),
        Page("docs/TROUBLESHOOTING.md", "troubleshooting", "Troubleshooting"),
        Page("docs/ADAPTERS.md", "adapters", "Adapters"),
        Page("docs/LIBRARY.md", "library", "Rust library"),
    ]),
    ("Understand it", [
        Page("docs/ARCHITECTURE.md", "architecture", "How it works"),
        Page("docs/THREAT_MODEL.md", "threat-model", "Threat model"),
        Page("SECURITY.md", "security", "Reporting a vulnerability"),
        Page("CHANGELOG.md", "changelog", "Changelog"),
    ]),
]
PAGES = [page for _, pages in SECTIONS for page in pages]
BY_SOURCE = {page.source: page for page in PAGES}


def github_slug(value: str, _separator: str = "-") -> str:
    """Heading anchors as GitHub makes them, so one link works in both places."""
    kept = re.sub(r"[^\w\- ]", "", value.strip().lower())
    return kept.replace(" ", "-")


def render(source: str) -> tuple[str, list[dict[str, str]]]:
    converter = markdown.Markdown(
        extensions=["fenced_code", "tables", "toc", "sane_lists"],
        extension_configs={"toc": {"slugify": github_slug}},
    )
    body = converter.convert((ROOT / source).read_text(encoding="utf-8"))
    headings: list[dict[str, str]] = []

    def collect(tokens: list[dict]) -> None:
        for token in tokens:
            headings.append({"id": token["id"], "name": html.unescape(token["name"])})
            collect(token["children"])

    collect(converter.toc_tokens)
    return body, headings


def rewrite_links(body: str, source: str, anchors: dict[str, set[str]],
                  problems: list[str]) -> str:
    """Points links at site pages, or at the repository for other files."""

    def replace(match: re.Match[str]) -> str:
        target = html.unescape(match.group(1))
        if re.match(r"^[a-z]+:", target):
            return match.group(0)
        path, _, anchor = target.partition("#")
        resolved = posixpath.normpath(posixpath.join(posixpath.dirname(source), path)) \
            if path else source
        page = BY_SOURCE.get(resolved)
        if page is None:
            if not (ROOT / resolved).exists():
                problems.append(f"{source}: broken link {target}")
                return match.group(0)
            kind = "tree" if (ROOT / resolved).is_dir() else "blob"
            url = f"{REPOSITORY}/{kind}/main/{resolved}" + (f"#{anchor}" if anchor else "")
        else:
            if anchor and anchor not in anchors[page.source]:
                problems.append(f"{source}: no heading #{anchor} in {page.source}")
            url = (f"{page.slug}.html" if path else "") + (f"#{anchor}" if anchor else "")
        return f'href="{html.escape(url, quote=True)}"'

    return re.sub(r'href="([^"]*)"', replace, body)


def navigation(current: str) -> str:
    parts = []
    for section, pages in SECTIONS:
        items = "".join(
            f'<li><a href="{p.slug}.html"'
            f'{" aria-current=\"page\"" if p.slug == current else ""}>{p.title}</a></li>'
            for p in pages
        )
        parts.append(f"<p>{section}</p><ul>{items}</ul>")
    return "".join(parts)


def layout(*, title: str, slug: str, content: str, template: str) -> str:
    values = {
        "title": html.escape(title),
        "nav": navigation(slug),
        "content": content,
        "kind": "home" if slug == "index" else "doc",
        "repository": REPOSITORY,
    }
    return re.sub(r"\{\{(\w+)\}\}", lambda m: values[m.group(1)], template)


def plain_text(body: str) -> str:
    return " ".join(html.unescape(re.sub(r"<[^>]+>", " ", body)).split())


def build() -> int:
    version_match = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text("utf-8"),
                              re.MULTILINE)
    version = version_match.group(1) if version_match else ""
    rendered = {page.source: render(page.source) for page in PAGES}
    anchors = {source: {h["id"] for h in headings}
               for source, (_, headings) in rendered.items()}
    template = (SITE / "layout.html").read_text(encoding="utf-8")
    problems: list[str] = []

    if OUTPUT.exists():
        shutil.rmtree(OUTPUT)
    shutil.copytree(SITE / "assets", OUTPUT / "assets")

    search = []
    for page in PAGES:
        body, headings = rendered[page.source]
        body = rewrite_links(body, page.source, anchors, problems)
        body = re.sub(r"<table>.*?</table>", r'<div class="scroll">\g<0></div>', body,
                      flags=re.DOTALL)
        edit = f'<p class="source"><a href="{REPOSITORY}/blob/main/{page.source}">' \
               "Edit this page on GitHub</a></p>"
        (OUTPUT / f"{page.slug}.html").write_text(
            layout(title=f"{page.title} · Lifeboat", slug=page.slug,
                   content=body + edit, template=template), encoding="utf-8")
        search.append({"url": f"{page.slug}.html", "title": page.title,
                       "headings": headings, "text": plain_text(body)})

    home = (SITE / "home.html").read_text(encoding="utf-8").replace("{{version}}", version)
    for target in re.findall(r'href="([^":#]+)\.html', home):
        if target not in {p.slug for p in PAGES}:
            problems.append(f"home.html: broken link {target}.html")
    (OUTPUT / "index.html").write_text(
        layout(title="Lifeboat: try an upgrade on a copy first", slug="index",
               content=home, template=template), encoding="utf-8")
    (OUTPUT / "search.json").write_text(json.dumps(search), encoding="utf-8")
    (OUTPUT / ".nojekyll").write_text("", encoding="utf-8")

    for problem in problems:
        print(problem, file=sys.stderr)
    print(f"built {len(PAGES) + 1} pages into {OUTPUT.relative_to(ROOT)}"
          f" ({len(problems)} broken links)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(build())
