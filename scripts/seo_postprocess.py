#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Write each built book page's own SEO, Open Graph, JSON-LD, and CWV metadata.

Runs after `mdbook build`, before deploy, so served HTML needs no JavaScript:
* canonical, og:url and twitter:url carry each page's canonical URL
  (`introduction.html` shares canonical `/` with `index.html`);
* `<title>`, og:title and twitter:title are disambiguated and SERP-sized;
* one unique, substantive `<meta name="description">` per canonical page;
* per-page Schema.org JSON-LD `@graph` (homepage `Person`+`WebSite`+
  `SoftwareSourceCode`; chapters `TechArticle`+`BreadcrumbList` synchronized
  with `SUMMARY.md` and `sitemap.xml` per-page `<lastmod>` dates);
* `og:type="article"`, `article:section`, and `article:modified_time` on chapters;
* Core Web Vitals `decoding="async"` + `fetchpriority="high"` / `loading="lazy"`;
* `print.html` and `404.html` are `noindex` with no canonical or JSON-LD;
* standalone `reference/benchmark-dashboard.html` gets canonical + OG metadata.

Usage:
    python3 scripts/seo_postprocess.py book/book          # rewrite in place
    python3 scripts/seo_postprocess.py book/book --check  # verify, exit 1 on fault
"""

from __future__ import annotations

import argparse
import html
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MSRV_PLACEHOLDER = "__A2A_MSRV__"
NOINDEX = {"print.html", "404.html"}
SAME_AS = {"introduction.html": ""}
DESC_MIN, DESC_IDEAL_MIN, DESC_MAX, TITLE_MAX = 40, 90, 158, 64
SITE_NAME = "a2a-rust"
HOME_TITLE = "a2a-rust — Agent2Agent (A2A) Protocol SDK for Rust"
HOME_DESC = (
    "Rust SDK for the Agent2Agent (A2A) protocol v1.0.1 — JSON-RPC, REST, WebSocket, "
    "and gRPC transports, multi-agent delegation, fail-closed security, and OTLP."
)
AUTHOR = ("Tom F.", "https://github.com/tomtom215")
REPO_URL = "https://github.com/tomtom215/a2a-rust"
OG_IMAGE_PATH = "/og-image.png"
EXPERT_PREFIXES = (
    "deployment/horizontal-scaling", "deployment/security", "deployment/audit",
    "deployment/oversight", "deployment/provenance", "compliance/", "bindings/",
    "reference/swarm-extensions", "reference/conformance",
    "reference/mutation-history", "reference/qualification-matrix",
)
BEGINNER_PREFIXES = ("getting-started/", "introduction.html", "index.html")


@dataclass(frozen=True)
class ChapterMeta:
    title: str
    section: str
    ancestors: tuple[tuple[str, str], ...]


def site_origin() -> str:
    m = re.search(r'(?m)^site-url\s*=\s*"(https?://[^"/]+)/?"', (ROOT / "book" / "book.toml").read_text(encoding="utf-8"))
    if not m:
        sys.exit("error: book.toml has no site-url")
    return m.group(1)


def msrv() -> str:
    m = re.search(r'(?m)^rust-version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    if not m:
        sys.exit("error: the workspace Cargo.toml has no rust-version")
    return m.group(1)


def sdk_version() -> str | None:
    p = ROOT / "crates" / "a2a-protocol-sdk" / "Cargo.toml"
    if not p.is_file():
        return None
    m = re.search(r'(?m)^version\s*=\s*"([^"]+)"', p.read_text(encoding="utf-8"))
    return m.group(1) if m else None


def load_summary() -> dict[str, ChapterMeta]:
    summary = ROOT / "book" / "src" / "SUMMARY.md"
    if not summary.is_file():
        return {}
    link_re = re.compile(r"^(\s*)(?:[-*]\s+)?\[([^\]]+)\]\(\./([^)]+\.md)\)")
    header_re = re.compile(r"^#\s+(.*\S)\s*$")
    out: dict[str, ChapterMeta] = {}
    section, stack = "Documentation", []
    for line in summary.read_text(encoding="utf-8").splitlines():
        hm = header_re.match(line)
        if hm and hm.group(1).lower() != "summary":
            section, stack = hm.group(1).strip(), []
            continue
        lm = link_re.match(line)
        if not lm:
            continue
        depth, title, rel_html = len(lm.group(1)) // 4, lm.group(2).strip(), lm.group(3)[:-3] + ".html"
        while stack and stack[-1][0] >= depth:
            stack.pop()
        out[rel_html] = ChapterMeta(title, section, tuple((t, r) for _, t, r in stack))
        stack.append((depth, title, rel_html))
    return out


def load_sitemap_dates(origin: str) -> dict[str, str]:
    sitemap = ROOT / "book" / "static" / "sitemap.xml"
    if not sitemap.is_file():
        return {}
    out: dict[str, str] = {}
    for loc, date in re.findall(r"<loc>([^<]+)</loc><lastmod>(\d{4}-\d{2}-\d{2})</lastmod>", sitemap.read_text(encoding="utf-8")):
        out[origin + re.sub(r"^https?://[^/]+", "", loc)] = date
    return out


def page_url(origin: str, rel: str) -> str:
    rel = SAME_AS.get(rel, rel)
    return origin + "/" if rel in ("", "index.html") else f"{origin}/{rel}"


def strip_tags(raw: str) -> str:
    return re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", "", raw))).strip()


def trim_description(text: str) -> str:
    text = re.sub(r"\s+", " ", text).strip().rstrip(":")
    if len(text) <= DESC_MAX:
        return text
    return re.sub(r"\s+\S*$", "", text[: DESC_MAX - 1]).rstrip(".,;:-—") + "…"


def is_boilerplate(text: str) -> bool:
    low = text.lower()
    return len(text) < 25 or low.startswith(("part of ", "source:", "severity:", "not legal advice", "http://", "https://"))


def extract_description(page: str, rel: str, meta: ChapterMeta | None) -> str | None:
    if rel in ("index.html", "introduction.html"):
        return HOME_DESC
    parts = page.split("<main>", 1)
    if len(parts) < 2:
        return None
    main = parts[1].split("</main>", 1)[0]
    no_quotes = re.sub(r"<blockquote\b.*?</blockquote>", "", main, flags=re.S)
    substantive = [p for p in (strip_tags(m.group(1)) for m in re.finditer(r"<p\b[^>]*>(.*?)</p>", no_quotes, re.S)) if not is_boilerplate(p)]
    if not substantive:
        substantive = [p for p in (strip_tags(m.group(1)) for m in re.finditer(r"<p\b[^>]*>(.*?)</p>", main, re.S)) if len(p) >= DESC_MIN]
    if not substantive:
        return None
    chosen = substantive[0]
    if (len(chosen) < DESC_IDEAL_MIN or chosen.endswith(":")) and len(substantive) > 1:
        chosen = f"{chosen.rstrip(':') + '.' if chosen.endswith(':') else chosen} {substantive[1]}"
    elif chosen.endswith(":"):
        items = [strip_tags(m.group(1)) for m in re.finditer(r"<li\b[^>]*>(.*?)</li>", no_quotes, re.S)]
        if items:
            chosen = f"{chosen.rstrip(':')}: " + "; ".join(items[:3])
    if meta and meta.ancestors and rel.startswith(("deployment/dogfooding-bugs/", "reference/upgrading/")):
        if not chosen.lower().startswith(meta.title.lower()):
            chosen = f"{meta.title} ({meta.ancestors[-1][0]}): {chosen}"
    return trim_description(chosen)


def extract_h1(page: str) -> str | None:
    parts = page.split("<main>", 1)
    m = re.search(r"<h1\b[^>]*>(.*?)</h1>", parts[1], re.S) if len(parts) >= 2 else None
    return strip_tags(m.group(1)) if m else None


def build_title(raw_title: str, rel: str, meta: ChapterMeta | None) -> str:
    if rel in ("index.html", "introduction.html"):
        return HOME_TITLE
    base = re.sub(r"\s*[-—|]\s*a2a-rust\s*$", "", raw_title).strip()
    if not base:
        return HOME_TITLE
    if meta and (len(base) <= 18 or " " not in base):
        qualifier = meta.ancestors[-1][0] if meta.ancestors else meta.section
        if qualifier and qualifier.lower() not in base.lower() and base.lower() not in qualifier.lower():
            candidate = f"{base} — {qualifier} | {SITE_NAME}"
            if len(candidate) <= TITLE_MAX:
                return candidate
    return f"{base} — {SITE_NAME}"


def build_jsonld(
    rel: str, url: str, origin: str, headline: str, desc: str,
    msrv_ver: str, crate_ver: str | None, meta: ChapterMeta | None, date_mod: str | None,
) -> str:
    author_ref = {"@id": f"{origin}/#author"}
    if rel in ("index.html", "introduction.html"):
        software: dict[str, object] = {
            "@type": "SoftwareSourceCode", "@id": f"{origin}/#software", "name": SITE_NAME,
            "alternateName": "a2a-protocol-sdk", "description": desc, "url": f"{origin}/",
            "codeRepository": REPO_URL, "softwareHelp": {"@type": "CreativeWork", "url": f"{origin}/"},
            "programmingLanguage": {"@type": "ComputerLanguage", "name": "Rust"},
            "license": "https://opensource.org/licenses/Apache-2.0", "runtimePlatform": f"Rust {msrv_ver}+",
            "applicationCategory": "DeveloperApplication", "operatingSystem": "Linux, macOS, Windows",
            "author": author_ref,
            "sameAs": [REPO_URL, "https://crates.io/crates/a2a-protocol-sdk", "https://docs.rs/a2a-protocol-sdk"],
            "keywords": ["agent2agent", "agent-to-agent", "a2a-protocol", "rust", "sdk", "multi-agent", "agentic"],
        }
        if crate_ver:
            software["version"] = crate_ver
        graph = [
            {"@type": "Person", "@id": f"{origin}/#author", "name": AUTHOR[0], "url": AUTHOR[1]},
            {
                "@type": "WebSite", "@id": f"{origin}/#website", "name": SITE_NAME, "url": f"{origin}/",
                "description": desc, "inLanguage": "en", "author": author_ref, "about": {"@id": f"{origin}/#software"},
            },
            software,
        ]
    else:
        level = "Beginner" if rel.startswith(BEGINNER_PREFIXES) else ("Expert" if rel.startswith(EXPERT_PREFIXES) else "Intermediate")
        article: dict[str, object] = {
            "@type": "TechArticle", "@id": f"{url}#article", "headline": headline, "description": desc,
            "url": url, "mainEntityOfPage": {"@type": "WebPage", "@id": url}, "image": f"{origin}{OG_IMAGE_PATH}",
            "inLanguage": "en", "proficiencyLevel": level, "dependencies": f"Rust {msrv_ver}+",
            "author": {"@type": "Person", "@id": f"{origin}/#author", "name": AUTHOR[0], "url": AUTHOR[1]},
            "isPartOf": {"@id": f"{origin}/#website"}, "about": {"@id": f"{origin}/#software"},
        }
        if meta and meta.section:
            article["articleSection"] = meta.section
        if date_mod:
            article["dateModified"] = date_mod
        crumbs = [{"@type": "ListItem", "position": 1, "name": SITE_NAME, "item": f"{origin}/"}]
        for anc_title, anc_rel in (meta.ancestors if meta else ()):
            crumbs.append({"@type": "ListItem", "position": len(crumbs) + 1, "name": anc_title, "item": page_url(origin, anc_rel)})
        crumbs.append({"@type": "ListItem", "position": len(crumbs) + 1, "name": headline, "item": url})
        graph = [article, {"@type": "BreadcrumbList", "@id": f"{url}#breadcrumb", "itemListElement": crumbs}]
    return json.dumps({"@context": "https://schema.org", "@graph": graph}, ensure_ascii=False, separators=(",", ":")).replace("</", "<\\/")


def set_attr(page: str, elem_id: str, attr: str, value: str) -> str:
    pat = re.compile(r'(<[^>]*\bid="%s"[^>]*\b%s=")[^"]*(")' % (elem_id, attr))
    page, n = pat.subn(lambda m: m.group(1) + html.escape(value, quote=True) + m.group(2), page)
    if n != 1:
        raise ValueError(f"expected one #{elem_id}, found {n}")
    return page


def replace_jsonld(page: str, payload: str) -> str:
    pat = re.compile(r'(<script\b[^>]*\bid="a2a-jsonld"[^>]*>).*?(</script>)', re.S)
    page, n = pat.subn(lambda m: f"{m.group(1)}\n{payload}\n{m.group(2)}", page, count=1)
    if n != 1:
        raise ValueError(f"expected one #a2a-jsonld, found {n}")
    return page


def optimize_images(page: str, is_home: bool) -> str:
    parts = page.split("<main>", 1)
    if len(parts) < 2:
        return page
    main_part, sep, tail_part = parts[1].partition("</main>")
    seen_hero = False

    def patch(m: re.Match[str]) -> str:
        nonlocal seen_hero
        tag, add = m.group(0), []
        if "decoding=" not in tag:
            add.append('decoding="async"')
        if is_home and not seen_hero and "og-card-editorial" in tag:
            seen_hero = True
            if "fetchpriority=" not in tag:
                add.append('fetchpriority="high"')
        elif "loading=" not in tag:
            add.append('loading="lazy"')
        return tag[:-1] + " " + " ".join(add) + ">" if add else tag

    return parts[0] + "<main>" + re.sub(r"<img\b[^>]*>", patch, main_part) + sep + tail_part


def process(
    page: str, rel: str, origin: str, msrv_ver: str, crate_ver: str | None,
    summary: dict[str, ChapterMeta], dates: dict[str, str],
) -> str:
    page = page.replace(MSRV_PLACEHOLDER, msrv_ver)
    page = re.sub(r'\s*<meta name="description" content="[^"]*">', "", page)
    page = re.sub(r'\s*<meta property="article:(?:section|modified_time)"[^>]*>', "", page)
    if rel in NOINDEX:
        page = re.sub(r'\s*<meta name="(?:robots|googlebot)" content="index[^"]*">', "", page)
        if '<meta name="robots" content="noindex">' not in page:
            page = page.replace("</head>", '    <meta name="robots" content="noindex">\n</head>', 1)
        page = re.sub(r'\s*<link rel="canonical"[^>]*>', "", page)
        return re.sub(r'\s*<script type="application/ld\+json"[^>]*>.*?</script>', "", page, flags=re.S)

    is_home = rel in ("index.html", "introduction.html")
    url, meta = page_url(origin, rel), summary.get(rel)
    date_mod = dates.get(url)
    page = set_attr(page, "a2a-canonical", "href", url)
    page = set_attr(page, "a2a-og-url", "content", url)
    page = set_attr(page, "a2a-twitter-url", "content", url)
    page = set_attr(page, "a2a-og-type", "content", "website" if is_home else "article")

    title_m = re.search(r"<title>(.*?)</title>", page, re.S)
    raw_title = html.unescape(title_m.group(1)).strip() if title_m else SITE_NAME
    final_title = build_title(raw_title, rel, meta)
    if title_m:
        page = page[: title_m.start()] + f"<title>{html.escape(final_title)}</title>" + page[title_m.end() :]
    page = set_attr(page, "a2a-og-title", "content", final_title)
    page = set_attr(page, "a2a-tw-title", "content", final_title)

    desc = extract_description(page, rel, meta)
    if desc:
        for elem_id in ("a2a-desc", "a2a-og-desc", "a2a-tw-desc"):
            page = set_attr(page, elem_id, "content", desc)
    else:
        dm = re.search(r'id="a2a-desc"[^>]*content="([^"]*)"', page)
        desc = html.unescape(dm.group(1)) if dm else HOME_DESC

    if not is_home:
        extras = []
        if meta and meta.section:
            extras.append(f'    <meta property="article:section" content="{html.escape(meta.section, quote=True)}">')
        if date_mod:
            extras.append(f'    <meta property="article:modified_time" content="{date_mod}">')
        if extras:
            page = page.replace("</head>", "\n".join(extras) + "\n</head>", 1)

    headline = extract_h1(page) or (meta.title if meta else raw_title.removesuffix(" - a2a-rust"))
    page = replace_jsonld(page, build_jsonld(rel, url, origin, headline, desc, msrv_ver, crate_ver, meta, date_mod))
    return optimize_images(page, is_home)


def enrich_standalone_dashboard(site: Path, origin: str) -> None:
    dash = site / "reference" / "benchmark-dashboard.html"
    if not dash.is_file():
        return
    text = dash.read_text(encoding="utf-8", errors="replace")
    if 'rel="canonical"' in text:
        return
    url = f"{origin}/reference/benchmark-dashboard.html"
    desc = "Interactive Criterion benchmark dashboard for a2a-rust — throughput, latency, memory footprint, and cross-language A2A SDK comparisons."
    block = (
        f'\n<meta name="description" content="{desc}">'
        '\n<meta name="robots" content="index,follow,max-snippet:-1,max-image-preview:large">'
        f'\n<link rel="canonical" href="{url}">\n<meta property="og:type" content="website">'
        f'\n<meta property="og:title" content="Benchmark Dashboard — a2a-rust">\n<meta property="og:description" content="{desc}">'
        f'\n<meta property="og:url" content="{url}">\n<meta property="og:image" content="{origin}{OG_IMAGE_PATH}">'
        '\n<meta name="twitter:card" content="summary_large_image">'
    )
    dash.write_text(text.replace("</title>", "</title>" + block, 1), encoding="utf-8")


def check(page: str, rel: str, origin: str) -> list[str]:
    faults: list[str] = []
    if MSRV_PLACEHOLDER in page:
        faults.append("MSRV placeholder left in the page")
    canon = re.findall(r'<link rel="canonical"[^>]*href="([^"]*)"', page)
    descs = re.findall(r'<meta name="description"', page)
    robots = re.findall(r'<meta name="robots" content="([^"]*)"', page)
    if rel in NOINDEX:
        if canon:
            faults.append(f"noindex page declares canonical {canon}")
        if robots != ["noindex"]:
            faults.append(f"robots should be exactly ['noindex'], is {robots}")
        return faults
    want = page_url(origin, rel)
    if canon != [want]:
        faults.append(f"canonical {canon}, want [{want!r}]")
    if len(descs) != 1:
        faults.append(f"{len(descs)} meta descriptions, want 1")
    for elem_id in ("a2a-og-url", "a2a-twitter-url"):
        m = re.search(r'id="%s"[^>]*content="([^"]*)"' % elem_id, page)
        if not m or m.group(1) != want:
            faults.append(f"#{elem_id} is {m.group(1) if m else None!r}, want {want!r}")
    if len(robots) != 1 or not robots[0].startswith("index"):
        faults.append(f"robots {robots}, want one index,... tag")
    ld = re.search(r'<script\b[^>]*\bid="a2a-jsonld"[^>]*>(.*?)</script>', page, re.S)
    if not ld:
        faults.append("missing #a2a-jsonld structured data")
    else:
        try:
            graph = json.loads(ld.group(1)).get("@graph", [])
        except json.JSONDecodeError as e:
            faults.append(f"invalid JSON-LD: {e}")
        else:
            types = {n.get("@type") for n in graph if isinstance(n, dict)}
            if rel in ("index.html", "introduction.html"):
                if not {"WebSite", "SoftwareSourceCode"}.issubset(types):
                    faults.append(f"homepage JSON-LD missing WebSite/SoftwareSourceCode: {types}")
            else:
                if not {"TechArticle", "BreadcrumbList"}.issubset(types):
                    faults.append(f"chapter JSON-LD missing TechArticle/BreadcrumbList: {types}")
                for node in graph:
                    if isinstance(node, dict) and node.get("@type") == "BreadcrumbList":
                        items = node.get("itemListElement", [])
                        if len(items) < 2 or [it.get("position") for it in items] != list(range(1, len(items) + 1)) or items[-1].get("item") != want:
                            faults.append("invalid BreadcrumbList items/positions/canonical leaf")
    return faults


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    ap.add_argument("site", type=Path, help="mdbook build output, e.g. book/book")
    ap.add_argument("--check", action="store_true", help="verify only; exit 1 on a fault")
    args = ap.parse_args()
    origin, version, crate_ver = site_origin(), msrv(), sdk_version()
    summary, dates = load_summary(), load_sitemap_dates(origin)
    pages = sorted(p for p in args.site.rglob("*.html") if 'id="a2a-og-url"' in p.read_text(encoding="utf-8", errors="replace"))
    if not pages:
        print(f"error: no book pages under {args.site}", file=sys.stderr)
        return 1
    faults, seen_titles, seen_descs = 0, {}, {}
    for p in pages:
        rel, text = p.relative_to(args.site).as_posix(), p.read_text(encoding="utf-8")
        if args.check:
            for f in check(text, rel, origin):
                print(f"::error file={rel}::{f}")
                faults += 1
            if rel not in NOINDEX and rel not in SAME_AS:
                for label, pat, seen in (("title", r"<title>(.*?)</title>", seen_titles), ("description", r'id="a2a-desc"[^>]*content="([^"]*)"', seen_descs)):
                    m = re.search(pat, text, re.S)
                    if m:
                        val = html.unescape(m.group(1)).strip()
                        if val in seen:
                            print(f"::error file={rel}::duplicate {label} with {seen[val]}: {val!r}")
                            faults += 1
                        else:
                            seen[val] = rel
        else:
            try:
                p.write_text(process(text, rel, origin, version, crate_ver, summary, dates), encoding="utf-8")
            except ValueError as e:
                print(f"::error file={rel}::{e}")
                faults += 1
    if not args.check:
        enrich_standalone_dashboard(args.site, origin)
    print(f"seo_postprocess: {'checked' if args.check else 'wrote'} {len(pages)} pages, {faults} fault(s)")
    return 1 if faults else 0


if __name__ == "__main__":
    sys.exit(main())
