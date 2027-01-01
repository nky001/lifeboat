"""Builds the documentation site from the Markdown already in the repository.

    pip install -r site/requirements.txt
    python site/build.py            # writes site/_build

The Markdown files stay the only copy of the documentation. The build fails on a
link or heading anchor that does not exist, so a broken page cannot be published.
"""

from __future__ import annotations

import datetime
import html
import json
import posixpath
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

import markdown

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
OUTPUT = SITE / "_build"
REPOSITORY = "https://github.com/nky001/lifeboat"
SITE_URL = "https://lifeboat.niti.life"
TAGLINE = "Try an upgrade of a Docker Compose app on an isolated copy of your own data "           "before you run it for real."
HOME_TITLE = "Lifeboat: rehearse a Docker Compose upgrade on a copy of your data"
HOME_DESCRIPTION = (
    "Lifeboat is a free, open-source tool that rehearses a Docker Compose upgrade on an "
    "isolated copy of your data, shows what broke, and tells you if you can roll back."
)


@dataclass(frozen=True)
class Page:
    source: str
    slug: str
    title: str
    description: str


SECTIONS: list[tuple[str, list[Page]]] = [
    ("Start", [
        Page("docs/INSTALL.md", "install", "Install",
             "Install Lifeboat on Linux (x86-64 or ARM64): verified installer, .deb or .rpm, "
             "npm, PyPI, container image, release binary, or Cargo."),
        Page("examples/demo/README.md", "demo", "Five-minute demo",
             "Try Lifeboat in five minutes: rehearse a broken and a fixed upgrade of a small "
             "Docker Compose app, then see whether you could roll back."),
        Page("docs/CONFIGURATION.md", "configuration", "Configuration",
             "Every lifeboat.toml setting: services, checks, protected tables, rehearsal and "
             "resource limits, rollback mode, exit codes and the report format."),
    ]),
    ("Use it", [
        Page("docs/UPGRADE.md", "upgrade-postgresql", "Upgrading PostgreSQL",
             "Upgrade PostgreSQL in Docker Compose safely: rehearse the export and restore on a "
             "copy of your data, then run the script that passed."),
        Page("docs/ROLLBACK.md", "rollback", "Rehearsing the way back",
             "Find out before you upgrade whether you can go back. Lifeboat starts the old "
             "version on the upgraded data and reports rollback as safe, unsafe or unverified."),
        Page("docs/MCP.md", "mcp", "Using Lifeboat over MCP",
             "Connect an AI agent to Lifeboat over the Model Context Protocol: nine validated "
             "tools to inspect, plan, rehearse and read results, with explicit consent."),
        Page("docs/PRODUCTION.md", "production", "Running in production",
             "What a Lifeboat rehearsal costs your live system, where to run it, how to cancel and "
             "recover, a safe upgrade routine, and how to automate it."),
        Page("docs/TROUBLESHOOTING.md", "troubleshooting", "Troubleshooting",
             "Fix Lifeboat problems: start with doctor and plan, follow the next step each "
             "blocker gives, and remove everything a run left behind."),
        Page("docs/ADAPTERS.md", "adapters", "Adapters",
             "Adapters are TOML manifests that teach Lifeboat about an application: its built-in "
             "adapters, documented requirements, and how to write your own."),
        Page("docs/LIBRARY.md", "library", "Rust library",
             "Build Lifeboat's checks into your own tool: the Rust crates, what each is for, an "
             "example that asks if a deployment can be rehearsed, and what you take on."),
    ]),
    ("Understand it", [
        Page("docs/ARCHITECTURE.md", "architecture", "How it works",
             "How a Lifeboat run works, from snapshot to verdict, the design decisions behind it, "
             "and how to extend it, with production only ever read."),
        Page("docs/THREAT_MODEL.md", "threat-model", "Threat model",
             "What Lifeboat protects, what it trusts, the privileges it needs, its threats and "
             "controls, and its residual risks, before you point it at a system that matters."),
        Page("SECURITY.md", "security", "Reporting a vulnerability",
             "How to report a security problem in Lifeboat privately, what is in scope, and "
             "which versions receive fixes."),
        Page("CHANGELOG.md", "changelog", "Changelog",
             "What changed in each Lifeboat release, including security fixes, new features "
             "and report format changes."),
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


def page_url(slug: str) -> str:
    return f"{SITE_URL}/" if slug == "index" else f"{SITE_URL}/{slug}.html"


def layout(*, title: str, slug: str, content: str, template: str, description: str,
           jsonld: dict, version: str, robots: str | None = None) -> str:
    # "</" must not appear in a script element, whatever the data holds.
    data = json.dumps(jsonld, ensure_ascii=False, separators=(",", ":")).replace("</", "<\\/")
    values = {
        "title": html.escape(title),
        "description": html.escape(description, quote=True),
        "canonical": page_url(slug),
        "og_type": "website" if slug == "index" else "article",
        "site_url": SITE_URL,
        "jsonld": data,
        "nav": navigation(slug),
        "content": content,
        "kind": "home" if slug == "index" else "doc",
        "repository": REPOSITORY,
        "version": html.escape(version),
    }
    out = re.sub(r"\{\{(\w+)\}\}", lambda m: values[m.group(1)], template)
    if robots:
        out = re.sub(r'(<meta name="robots" content=")[^"]*', lambda m: m.group(1) + robots, out)
    return out


def plain_text(body: str) -> str:
    return " ".join(html.unescape(re.sub(r"<[^>]+>", " ", body)).split())


FAQ: list[tuple[str, str]] = [
    ("What is Lifeboat?",
     "Lifeboat is a free, open-source (Apache-2.0) command-line tool for Docker Compose. It "
     "rehearses an upgrade on an isolated copy of your own data, then reports whether the new "
     "version broke anything. Your live application is only read."),
    ("How do I test a Docker Compose upgrade before running it?",
     "Run lifeboat init to describe your stack, lifeboat plan --candidate app=image:tag to see "
     "what would happen, then lifeboat check --candidate app=image:tag. Lifeboat starts one copy "
     "on your current version and one on the new version, both on a copy of your data, and "
     "compares them."),
    ("Does Lifeboat change or stop my production application?",
     "No. Production volumes are mounted read-only and nothing is stopped, upgraded or "
     "reconfigured. The database is exported from its running container, which adds load, so "
     "read the production guide before the first run."),
    ("How do I upgrade PostgreSQL in Docker Compose without losing data?",
     "Run lifeboat upgrade db --to postgres:18. Lifeboat exports your databases, restores "
     "them into the new version in a sealed copy, compares every table and row count, and "
     "only if that passes writes a script that performs the same steps on your stack. The "
     "script never writes to the old data volume."),
    ("Can Lifeboat tell me whether I can roll back an upgrade?",
     "Yes. With --rollback, Lifeboat also starts your old version on the data the new version "
     "left behind and reports the rollback as safe, unsafe or unverified. With "
     "--rollback=require, an unsafe or unverified rollback fails the run."),
    ("Which databases and platforms does it support?",
     "PostgreSQL is rehearsed by dump and restore. MySQL, MariaDB and MongoDB are refused, and "
     "SQLite and Redis files are copied without consistency guarantees. Lifeboat runs on Linux "
     "(x86-64 and ARM64) with Docker Engine 28 or newer and the Compose plugin. Podman, "
     "Kubernetes and Windows hosts are not supported."),
    ("Can AI agents use Lifeboat?",
     "Yes. lifeboat mcp is a Model Context Protocol server with nine validated tools. Starting "
     "a rehearsal, the one step that reads production, requires explicit confirmation, and the "
     "run continues if the agent disconnects. It is listed in the official MCP Registry as "
     "io.github.nky001/lifeboat, and lifeboat report --format summary prints a compact JSON "
     "digest."),
    ("Does a PASS guarantee the upgrade is safe?",
     "No. A pass means the checks you chose, plus the built-in basics, passed on a copy of your "
     "data. Every report lists what was not verified. It does not replace a backup, and "
     "Lifeboat has not had an independent security audit."),
    ("How is this different from health checks or a staging environment?",
     "A health check says a process is answering, not that your data is intact. A staging "
     "environment drifts from production and may reach real services. Lifeboat uses a copy of "
     "your actual data in sealed networks with no route to the internet or the host, and it "
     "proves that before starting your application."),
    ("How do I install it?",
     "On Linux, run the checksum-verifying installer from the install page, install the .deb "
     "or .rpm package, use npm install -g lifeboat-cli or pipx install lifeboat-cli, run the ghcr.io/nky001/lifeboat container image, or use cargo install lifeboat --locked with Rust 1.92 or newer."),
]


def faq_html() -> str:
    items = "".join(
        f"<details><summary>{html.escape(q)}</summary><p>{html.escape(a)}</p></details>"
        for q, a in FAQ
    )
    return f'<div class="faq">{items}</div>'


def last_modified(source: str) -> str:
    """The date of the last commit that touched a file, or today when git is unavailable."""
    try:
        done = subprocess.run(["git", "log", "-1", "--format=%cs", "--", source], cwd=ROOT,
                              capture_output=True, text=True, check=True, timeout=20)
        if re.fullmatch(r"\d{4}-\d{2}-\d{2}", done.stdout.strip()):
            return done.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        pass
    return datetime.date.today().isoformat()


def breadcrumbs(page: Page | None) -> dict:
    items = [{"@type": "ListItem", "position": 1, "name": "Lifeboat", "item": f"{SITE_URL}/"}]
    if page is not None:
        items.append({"@type": "ListItem", "position": 2, "name": page.title,
                      "item": page_url(page.slug)})
    return {"@type": "BreadcrumbList", "itemListElement": items}


def site_graph(version: str) -> list[dict]:
    return [
        {"@type": "WebSite", "@id": f"{SITE_URL}/#website", "url": f"{SITE_URL}/",
         "name": "Lifeboat", "description": TAGLINE, "inLanguage": "en"},
        {"@type": "SoftwareApplication", "@id": f"{SITE_URL}/#software", "name": "Lifeboat",
         "alternateName": "lifeboat CLI",
         "description": HOME_DESCRIPTION,
         "url": f"{SITE_URL}/", "image": f"{SITE_URL}/assets/og.png",
         "applicationCategory": "DeveloperApplication",
         "applicationSubCategory": "Docker Compose upgrade testing",
         "operatingSystem": "Linux",
         "softwareVersion": version, "programmingLanguage": "Rust",
         "license": "https://www.apache.org/licenses/LICENSE-2.0",
         "isAccessibleForFree": True,
         "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
         "codeRepository": REPOSITORY,
         "downloadUrl": f"{REPOSITORY}/releases/latest",
         "installUrl": f"{SITE_URL}/install.html",
         "softwareHelp": {"@type": "WebPage", "url": f"{SITE_URL}/install.html"},
         "featureList": [
             "Rehearses a Docker Compose upgrade on an isolated copy of your data",
             "Reports what the upgrade broke, with evidence",
             "Rollback rehearsal: tells you whether you can go back",
             "PostgreSQL upgrades with a script that has already passed on a copy",
             "Model Context Protocol server for AI agents",
             "Terminal, JSON, HTML and JUnit reports",
         ],
         "sameAs": [REPOSITORY, "https://crates.io/crates/lifeboat"]},
        {"@type": "FAQPage", "@id": f"{SITE_URL}/#faq", "mainEntity": [
            {"@type": "Question", "name": q,
             "acceptedAnswer": {"@type": "Answer", "text": a}} for q, a in FAQ]},
    ]


def page_graph(page: Page, modified: str, version: str) -> list[dict]:
    return [
        {"@type": "TechArticle", "@id": f"{page_url(page.slug)}#article",
         "headline": page.title, "description": page.description,
         "url": page_url(page.slug), "inLanguage": "en", "dateModified": modified,
         "isPartOf": {"@id": f"{SITE_URL}/#website"},
         "about": {"@id": f"{SITE_URL}/#software"},
         "image": f"{SITE_URL}/assets/og.png",
         "mainEntityOfPage": page_url(page.slug)},
        breadcrumbs(page),
    ]


def sitemap(entries: list[tuple[str, str]]) -> str:
    rows = "".join(f"<url><loc>{html.escape(url)}</loc><lastmod>{day}</lastmod></url>"
                   for url, day in entries)
    return ('<?xml version="1.0" encoding="UTF-8"?>\n'
            '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
            f"{rows}</urlset>\n")


def llms_index(version: str) -> str:
    lines = ["# Lifeboat", "", f"> {HOME_DESCRIPTION}", "",
             "Lifeboat is a command-line tool written in Rust, licensed Apache-2.0, for Linux "
             "(x86-64 and ARM64) with Docker Engine 28 or newer and the Compose plugin. It copies "
             "a running Docker Compose application's PostgreSQL data and files, starts one copy "
             "on the current version and one on the candidate version in isolated networks, "
             "and for PostgreSQL upgrades writes a script that repeats the steps that passed, "
             "compares them, and reports PASS, FAIL, INCONCLUSIVE, BLOCKED or CANCELLED with "
             "evidence. With --rollback it also checks whether the old version still works on "
             "the upgraded data. Production is only read. A pass is not a guarantee and does not "
             "replace a backup.", "",
             f"Current version: {version}. Source: {REPOSITORY}. Package: "
             "https://crates.io/crates/lifeboat", ""]
    for section, pages in SECTIONS:
        lines += [f"## {section}", ""]
        lines += [f"- [{p.title}]({page_url(p.slug)}): {p.description}" for p in pages]
        lines.append("")
    lines += ["## Optional", "",
              f"- [Full documentation as one text file]({SITE_URL}/llms-full.txt): every page "
              "above in Markdown",
              f"- [Releases]({REPOSITORY}/releases): binaries and checksums", ""]
    return "\n".join(lines)


def llms_full(version: str) -> str:
    parts = [f"# Lifeboat {version}: full documentation", "", f"> {HOME_DESCRIPTION}", "",
             f"Home: {SITE_URL}/", ""]
    for page in PAGES:
        text = (ROOT / page.source).read_text(encoding="utf-8").strip()
        parts += ["", "---", "", f"Source: {page_url(page.slug)}", "", text, ""]
    return "\n".join(parts)


def security_txt() -> str:
    expires = (datetime.datetime.now(datetime.timezone.utc)
               + datetime.timedelta(days=365)).strftime("%Y-%m-%dT00:00:00Z")
    return (f"Contact: {REPOSITORY}/security/advisories/new\n"
            f"Expires: {expires}\n"
            "Preferred-Languages: en\n"
            f"Policy: {page_url('security')}\n"
            f"Canonical: {SITE_URL}/.well-known/security.txt\n")


def not_found(template: str, version: str) -> str:
    content = ('<section class="hero"><h1>That page does not exist</h1>'
               '<p class="lede">It may have moved. Try the <a href="/index.html">home page</a>, '
               'the <a href="/install.html">install guide</a>, or search the docs above.</p>'
               "</section>")
    page = layout(title="Page not found · Lifeboat", slug="404", content=content,
                  template=template, description="This page does not exist.",
                  jsonld={"@context": "https://schema.org", "@graph": []}, version=version,
                  robots="noindex, follow")
    # Served from any path, so every relative link must be anchored at the root.
    page = page.replace("<head>", '<head>\n<base href="/">', 1)
    return page.replace(f'href="{SITE_URL}/404.html"', f'href="{SITE_URL}/"')


def check_metadata(problems: list[str]) -> None:
    """Fails the build on metadata that search engines or readers would trip over."""
    titles: dict[str, str] = {}
    for path in sorted(OUTPUT.glob("*.html")):
        text = path.read_text(encoding="utf-8")
        if path.name == "404.html":
            continue
        title = re.search(r"<title>(.*?)</title>", text, re.S)
        desc = re.search(r'<meta name="description" content="([^"]*)"', text)
        if not title or not desc:
            problems.append(f"{path.name}: missing title or description")
            continue
        if title.group(1) in titles:
            problems.append(f"{path.name}: same title as {titles[title.group(1)]}")
        titles[title.group(1)] = path.name
        if len(html.unescape(title.group(1))) > 70:
            problems.append(f"{path.name}: title is over 70 characters")
        length = len(html.unescape(desc.group(1)))
        if not 70 <= length <= 175:
            problems.append(f"{path.name}: description is {length} characters")
        if len(re.findall(r"<h1[ >]", text)) != 1:
            problems.append(f"{path.name}: needs exactly one h1")
        for block in re.findall(r'<script type="application/ld\+json">(.*?)</script>', text, re.S):
            try:
                json.loads(block)
            except ValueError:
                problems.append(f"{path.name}: structured data is not valid JSON")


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
    entries: list[tuple[str, str]] = []
    for page in PAGES:
        body, headings = rendered[page.source]
        body = rewrite_links(body, page.source, anchors, problems)
        body = re.sub(r"<table>.*?</table>", r'<div class="scroll">\g<0></div>', body,
                      flags=re.DOTALL)
        edit = f'<p class="source"><a href="{REPOSITORY}/blob/main/{page.source}">' \
               "Edit this page on GitHub</a></p>"
        modified = last_modified(page.source)
        entries.append((page_url(page.slug), modified))
        graph = page_graph(page, modified, version)
        (OUTPUT / f"{page.slug}.html").write_text(
            layout(title=f"{page.title} · Lifeboat", slug=page.slug,
                   content=f"<article>{body}{edit}</article>", template=template,
                   description=page.description, version=version,
                   jsonld={"@context": "https://schema.org", "@graph": graph}),
            encoding="utf-8")
        search.append({"url": f"{page.slug}.html", "title": page.title,
                       "headings": headings, "text": plain_text(body)})

    home = (SITE / "home.html").read_text(encoding="utf-8")
    home = home.replace("{{version}}", version).replace("{{faq}}", faq_html())
    for target in re.findall(r'href="([^":#]+)\.html', home):
        if target not in {p.slug for p in PAGES}:
            problems.append(f"home.html: broken link {target}.html")
    home_modified = max([last_modified("site/home.html")] + [d for _, d in entries])
    entries.insert(0, (f"{SITE_URL}/", home_modified))
    (OUTPUT / "index.html").write_text(
        layout(title=HOME_TITLE, slug="index", content=home, template=template,
               description=HOME_DESCRIPTION, version=version,
               jsonld={"@context": "https://schema.org",
                       "@graph": site_graph(version) + [breadcrumbs(None)]}),
        encoding="utf-8")

    (OUTPUT / "404.html").write_text(not_found(template, version), encoding="utf-8")
    (OUTPUT / "search.json").write_text(json.dumps(search), encoding="utf-8")
    (OUTPUT / "sitemap.xml").write_text(sitemap(entries), encoding="utf-8")
    (OUTPUT / "robots.txt").write_text(
        f"User-agent: *\nAllow: /\n\nSitemap: {SITE_URL}/sitemap.xml\n", encoding="utf-8")
    (OUTPUT / "llms.txt").write_text(llms_index(version), encoding="utf-8")
    (OUTPUT / "llms-full.txt").write_text(llms_full(version), encoding="utf-8")
    (OUTPUT / "site.webmanifest").write_text(json.dumps({
        "name": "Lifeboat", "short_name": "Lifeboat", "description": TAGLINE,
        "start_url": "/", "display": "browser", "background_color": "#f3f7f8",
        "theme_color": "#e4520f",
        "icons": [{"src": "assets/apple-touch-icon.png", "sizes": "180x180",
                   "type": "image/png"},
                  {"src": "assets/icon.svg", "sizes": "any", "type": "image/svg+xml"}],
    }, indent=2), encoding="utf-8")
    well_known = OUTPUT / ".well-known"
    well_known.mkdir()
    (well_known / "security.txt").write_text(security_txt(), encoding="utf-8")
    (OUTPUT / ".nojekyll").write_text("", encoding="utf-8")

    check_metadata(problems)
    for problem in problems:
        print(problem, file=sys.stderr)
    print(f"built {len(PAGES) + 2} pages into {OUTPUT.relative_to(ROOT)}"
          f" ({len(problems)} problems)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(build())
