#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Assemble the versioned documentation site, and check it.

The site at the book's `site-url` used to be the book built from `main`, so a
reader on the latest release was shown the next release's unreleased, and
sometimes breaking, changes. The layout this builds:

  /            the latest release's book, built from its tag: the only copy
               search engines index, with that release's canonical URLs
  /vX.Y/       up to the last four prior release lines, each at its latest patch
               (the latest release lives at / only, with a tiny /vX.Y/ redirect)
  /dev/        the book built from main, with rustdoc for main at /dev/api/
  /api/        a redirect to docs.rs at the latest release (old deep links
               to /api/<crate>/... are mapped there by the 404 page)

Every page except the root release's is `noindex`, without a canonical link,
so a search lands on the version a reader most likely uses. Every mdBook page
gets the version selector (`book/versioning/`), which reads `versions.json`.

Release tags are `vMAJOR.MINOR.PATCH` with no suffix; a line's latest patch
represents it, bounded to the newest `MAX_RELEASE_LINES` minor lines so the
published site stays compact. Each tag's book is built from the tag's own
`book/` with the mdBook binary this runs.

Usage:
    scripts/build_docs_site.py build --dev book/book --out site [--mdbook PATH] [--max-versions N]
    scripts/build_docs_site.py check site
    scripts/build_docs_site.py --self-test
"""

import argparse
import html
import io
import json
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "book" / "versioning"
ASSET_NAMES = ("version-switcher.js", "version-switcher.css")
TAG = re.compile(r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
MSRV_PLACEHOLDER = "__A2A_MSRV__"
NOINDEX = '<meta name="robots" content="noindex">'
DOCS_RS = "https://docs.rs"
API_CRATES = (
    "a2a_protocol_types",
    "a2a_protocol_extensions",
    "a2a_protocol_net",
    "a2a_protocol_telemetry",
    "a2a_protocol_client",
    "a2a_protocol_server",
    "a2a_audit",
    "a2a_swarm",
    "a2a_tool_loop",
    "a2a_skills",
    "a2a_protocol_sdk",
)
# Maximum number of minor release lines published (latest at / plus up to
# MAX_RELEASE_LINES - 1 archived /vX.Y/ lines, alongside /dev/).
MAX_RELEASE_LINES = 5
# Files under book/static/ that belong in git only, never in the deployed webroot.
WEBROOT_EXCLUDED_STATIC = (
    "brand/sources",
    "brand/README.md",
    "vendor/README.md",
)
# Root-only files: crawlers read them at the host root and nowhere else.
ROOT_ONLY = ("robots.txt", "sitemap.xml")
# Root-only AI discovery files: served at host root from the latest release
# tag only (never copied from dev), and never duplicated under /vX.Y/ or /dev/.
ROOT_ONLY_OPTIONAL = ("llms.txt", "llms-full.txt")
API_404_MARKER = "a2a-api-redirect"
# Identifiers this project mints on its own domain, each with the chapter
# that specifies it (preferred path first, plus fallback paths for older
# release tags before a chapter moved), so dereferencing any URI reaches its
# specification.
PERMALINKS: dict[str, tuple[str, ...]] = {
    "bindings/websocket/v1": ("bindings/websocket.html",),
    "extensions/approval/v1": ("compliance/oversight.html", "deployment/oversight.html"),
    "extensions/budget/v1": ("reference/swarm-extensions.html",),
    "extensions/cancel/v1": ("reference/swarm-extensions.html",),
    "extensions/failure/v1": ("client/failure-classes.html",),
    "extensions/idempotency/v1": ("client/idempotency.html",),
    "extensions/lease/v1": ("reference/swarm-extensions.html",),
    "extensions/lease/v1/group": ("reference/swarm-extensions.html",),
    "extensions/lease/v1/renewal-only": ("reference/swarm-extensions.html",),
    "extensions/lineage/v1": ("reference/swarm-extensions.html",),
    "extensions/provenance/v1": ("compliance/provenance.html", "deployment/provenance.html"),
    "extensions/steering/v1": ("building-agents/steering.html",),
    "extensions/trace-context/v1": (
        "deployment/observability/spans.html",
        "deployment/observability/trace-context.html",
    ),
    "attestations/acts-conformance/v1": ("reference/conformance-statement.html",),
}


def is_mdbook_page(text: str) -> bool:
    """True for HTML pages emitted by mdBook 0.4 (`menu-bar`) or 0.5 (`mdbook-menu-bar`)."""
    return 'id="menu-bar"' in text or 'id="mdbook-menu-bar"' in text


def copy_static_to_webroot(static: Path, dest: Path) -> None:
    """Copy `book/static/` into `dest`, omitting repo-only source/README files."""
    if not static.is_dir():
        return
    shutil.copytree(static, dest, dirs_exist_ok=True)
    for rel in WEBROOT_EXCLUDED_STATIC:
        p = dest / rel
        if p.is_dir():
            shutil.rmtree(p)
        elif p.exists():
            p.unlink()


@dataclass(frozen=True)
class Line:
    """One release line: `label` is MAJOR.MINOR, `release` its latest patch."""

    label: str
    release: str
    tag: str


def release_lines(tags: list[str]) -> list[Line]:
    """Each MAJOR.MINOR's latest patch release, newest line first."""
    best: dict[tuple[int, int], int] = {}
    for tag in tags:
        m = TAG.match(tag)
        if m:
            major, minor, patch = (int(g) for g in m.groups())
            best[(major, minor)] = max(patch, best.get((major, minor), -1))
    return [
        Line(f"{a}.{b}", f"{a}.{b}.{p}", f"v{a}.{b}.{p}")
        for (a, b), p in sorted(best.items(), reverse=True)
    ]


def git(*args: str) -> bytes:
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True).stdout


def export(tag: str, dest: Path, paths: list[str]) -> None:
    """Extracts `paths` as they are at `tag` into `dest`."""
    archive = git("archive", "--format=tar", tag, "--", *paths)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(dest, filter="data")


def has_path(tag: str, path: str) -> bool:
    return subprocess.run(["git", "cat-file", "-e", f"{tag}:{path}"], cwd=ROOT).returncode == 0


def msrv(cargo_toml: Path) -> str | None:
    m = re.search(r'(?m)^rust-version\s*=\s*"([^"]+)"', cargo_toml.read_text(encoding="utf-8"))
    return m.group(1) if m else None


def build_line(line: Line, work: Path, mdbook: str, latest: bool) -> Path:
    """Builds one release's book from its tag; returns the built site."""
    src = work / line.tag
    paths = ["book", "Cargo.toml"]
    if has_path(line.tag, "itk"):
        paths.append("itk")
    if latest:
        # The root carries real SEO metadata, written by the release's own
        # script against the release's own template.
        if not has_path(line.tag, "scripts/seo_postprocess.py"):
            sys.exit(f"error: {line.tag} has no scripts/seo_postprocess.py for the root")
        paths.append("scripts/seo_postprocess.py")
        # Export every workspace crate manifest at the release tag so
        # `gen_llms_txt.py` can read the SDK version and each crate's
        # `publish = false` flag directly instead of guessing.
        crate_tree = git("ls-tree", "-r", "--name-only", line.tag, "--", "crates").decode()
        for rel in crate_tree.splitlines():
            if rel.endswith("/Cargo.toml") and rel.count("/") == 2:
                paths.append(rel)
    export(line.tag, src, paths)
    subprocess.run([mdbook, "build", "book"], cwd=src, check=True, capture_output=True)
    built = src / "book" / "book"
    copy_static_to_webroot(src / "book" / "static", built)
    if latest:
        seo = src / "scripts" / "seo_postprocess.py"
        if (built / "toc.html").is_file():
            seo_text = seo.read_text(encoding="utf-8")
            if "toc.html" not in seo_text:
                # mdBook 0.5+ emits toc.html with noindex; patch older tags'
                # exported seo_postprocess.py so they recognize it cleanly.
                patched = re.sub(
                    r'(NOINDEX\s*=\s*\{[^}]+)\}',
                    r'\1, "toc.html"}',
                    seo_text,
                    count=1,
                )
                seo.write_text(patched, encoding="utf-8")
        for extra in ([], ["--check"]):
            subprocess.run([sys.executable, str(seo), str(built), *extra], check=True)
        # Build llms.txt / llms-full.txt from the latest release tag's own
        # book and Cargo manifests — never copy unreleased dev/llms.txt to `/`.
        gen_llms = ROOT / "scripts" / "gen_llms_txt.py"
        if gen_llms.is_file():
            if not (built / "llms.txt").is_file():
                subprocess.run(
                    [
                        sys.executable,
                        str(gen_llms),
                        "--root",
                        str(src),
                        "--out",
                        str(built / "llms.txt"),
                    ],
                    check=True,
                )
            subprocess.run(
                [
                    sys.executable,
                    str(gen_llms),
                    "--root",
                    str(src),
                    "--full",
                    str(built / "llms-full.txt"),
                ],
                check=True,
            )
    version = msrv(src / "Cargo.toml")
    if version:
        for page in built.rglob("*.html"):
            text = page.read_text(encoding="utf-8")
            if MSRV_PLACEHOLDER in text:
                page.write_text(text.replace(MSRV_PLACEHOLDER, version), encoding="utf-8")
    return built


def make_noindex(page: str) -> str:
    page = re.sub(r'\s*<link rel="canonical"[^>]*>', "", page)
    page = re.sub(r'\s*<meta name="(?:robots|googlebot)" content="[^"]*">', "", page)
    if "</head>" in page:
        return page.replace("</head>", f"    {NOINDEX}\n</head>", 1)
    # A page whose head is implied, such as the /api/ redirect docs.yml
    # writes: the tag goes after the doctype, where the parser still reads
    # it as part of the head. Matching only "</head>" left that page with
    # neither tag, and deployed it indexable.
    doctype = re.match(r"\s*<!doctype[^>]*>\n?", page, re.IGNORECASE)
    at = doctype.end() if doctype else 0
    return f"{page[:at]}{NOINDEX}\n{page[at:]}"


def switcher_tags(label: str, root: str, page: str) -> str:
    def q(value: str) -> str:
        return html.escape(value, quote=True)

    return (
        f'    <link rel="stylesheet" href="{q(root)}version-switcher.css">\n'
        f'    <script defer src="{q(root)}version-switcher.js" data-a2a-version="{q(label)}" '
        f'data-a2a-root="{q(root)}" data-a2a-page="{q(page)}"></script>\n'
    )


def redirect_page(url: str, title: str = "a2a-rust documentation") -> str:
    u = html.escape(url, quote=True)
    t = html.escape(title)
    return (
        f'<!doctype html>\n<meta charset="utf-8">\n<title>{t}</title>\n'
        f'{NOINDEX}\n<meta http-equiv="refresh" content="0; url={u}">\n'
        f'<p>Redirecting to <a href="{u}">{u}</a>.</p>\n'
    )


def api_404_script(release: str, latest_label: str = "") -> str:
    crates = "|".join(API_CRATES)
    latest_rule = ""
    if latest_label:
        escaped_label = re.escape(latest_label)
        latest_rule = (
            f'  var v = location.pathname.match(/^\\/v{escaped_label}\\/(.*)$/);\n'
            f'  if (v) {{\n'
            f'    var va = v[1].match(/^api\\/({crates})\\/(.*)$/);\n'
            f'    if (va) location.replace("{DOCS_RS}/" + va[1].replace(/_/g, "-") + "/{release}/" +\n'
            f'      va[1] + "/" + va[2] + location.hash);\n'
            f'    else location.replace("/" + v[1] + location.search + location.hash);\n'
            f'    return;\n'
            f'  }}\n'
        )
    return (
        f'<script id="{API_404_MARKER}">(function () {{\n'
        f'{latest_rule}'
        f'  var m = location.pathname.match(/^\\/api\\/({crates})\\/(.*)$/);\n'
        f'  if (m) location.replace("{DOCS_RS}/" + m[1].replace(/_/g, "-") + "/{release}/" +\n'
        '    m[1] + "/" + m[2] + location.hash);\n'
        "})();</script>\n"
    )


def sdk_docs(release: str) -> str:
    return f"{DOCS_RS}/a2a-protocol-sdk/{release}/a2a_protocol_sdk/"


def assemble(dev: Path, builds: list[tuple[Line, Path]], out: Path) -> None:
    """Lays `builds` (newest first) and `dev` out as the site at `out`."""
    if out.exists():
        shutil.rmtree(out)
    latest = builds[0][0]
    shutil.copytree(builds[0][1], out)
    roles: dict[str, str] = {"dev": "dev"}
    # Serve the latest release at `/` only (no duplicate book tree under /vX.Y/).
    # Archived prior lines live under /vX.Y/.
    for line, built in builds[1:]:
        shutil.copytree(built, out / f"v{line.label}")
        roles[f"v{line.label}"] = line.label
    shutil.copytree(dev, out / "dev")
    for sub in ("", *roles):
        base = out / sub if sub else out
        for rel in WEBROOT_EXCLUDED_STATIC:
            p = base / rel
            if p.is_dir():
                shutil.rmtree(p)
            elif p.exists():
                p.unlink()
    for sub in roles:
        for name in (*ROOT_ONLY, *ROOT_ONLY_OPTIONAL):
            (out / sub / name).unlink(missing_ok=True)

    for page in sorted(out.rglob("*.html")):
        rel = page.relative_to(out)
        top = rel.parts[0] if len(rel.parts) > 1 else ""
        label = roles.get(top, latest.label)
        within = rel.relative_to(top).as_posix() if top in roles else rel.as_posix()
        root = "../" * (len(rel.parts) - 1)
        text = page.read_text(encoding="utf-8")
        if top in roles:
            text = make_noindex(text)
        if is_mdbook_page(text):
            text = text.replace("</head>", switcher_tags(label, root, within) + "</head>", 1)
        page.write_text(text, encoding="utf-8")

    for name in ASSET_NAMES:
        shutil.copyfile(ASSETS / name, out / name)
    (out / "api").mkdir(exist_ok=True)
    (out / "api" / "index.html").write_text(
        redirect_page(sdk_docs(latest.release), title="a2a-rust API documentation"),
        encoding="utf-8",
    )
    # Tiny redirect for /v<latest>/ -> / (and /v<latest>/api/ -> docs.rs) so old
    # bookmarks still resolve without duplicating the root book tree.
    latest_alias = out / f"v{latest.label}"
    latest_alias.mkdir(exist_ok=True)
    (latest_alias / "index.html").write_text(redirect_page("../"), encoding="utf-8")
    (latest_alias / "api").mkdir(exist_ok=True)
    (latest_alias / "api" / "index.html").write_text(
        redirect_page(sdk_docs(latest.release), title="a2a-rust API documentation"),
        encoding="utf-8",
    )
    for line, _ in builds[1:]:
        api = out / f"v{line.label}" / "api"
        api.mkdir(exist_ok=True)
        (api / "index.html").write_text(
            redirect_page(sdk_docs(line.release), title="a2a-rust API documentation"),
            encoding="utf-8",
        )
    for uri, candidates in PERMALINKS.items():
        # Prefer the latest release's chapter where it has one, else dev's.
        target = next((c for c in candidates if (out / c).is_file()), None)
        if target is None:
            target = next((f"dev/{c}" for c in candidates if (out / "dev" / c).is_file()), None)
        if target is None:
            sys.exit(f"error: {candidates} is in neither the latest release nor dev, for /{uri}")
        (out / uri).mkdir(parents=True, exist_ok=True)
        up = "../" * len(Path(uri).parts)
        (out / uri / "index.html").write_text(redirect_page(up + target), encoding="utf-8")
    not_found = out / "404.html"
    text = not_found.read_text(encoding="utf-8")
    not_found.write_text(
        text.replace("</head>", api_404_script(latest.release, latest.label) + "</head>", 1),
        encoding="utf-8",
    )

    index = {
        "latest": latest.label,
        "versions": [
            {"label": line.label, "release": line.release, "path": "" if i == 0 else f"v{line.label}/"}
            for i, (line, _) in enumerate(builds)
        ],
        "dev": {"label": "dev", "path": "dev/"},
    }
    (out / "versions.json").write_text(json.dumps(index, indent=2) + "\n", encoding="utf-8")


def check(site: Path, max_versions: int = MAX_RELEASE_LINES) -> list[str]:
    """Every invariant the layout promises; returns the faults found."""
    faults: list[str] = []
    try:
        index = json.loads((site / "versions.json").read_text(encoding="utf-8"))
        versions, dev = index["versions"], index["dev"]
    except (OSError, ValueError, KeyError, TypeError) as e:
        return [f"versions.json unreadable: {e}"]
    if not versions or index.get("latest") != versions[0]["label"] or versions[0]["path"] != "":
        faults.append("versions.json: the first version must be the latest, served at the root")
    if len(versions) > max_versions:
        faults.append(f"versions.json lists {len(versions)} release lines, exceeding max {max_versions}")
    latest_label = versions[0]["label"] if versions else ""
    if latest_label:
        if list((site / f"v{latest_label}").glob("searchindex*.js")):
            faults.append(f"/v{latest_label}/ duplicates the root book tree (latest must live at / only)")
        alias_idx = site / f"v{latest_label}" / "index.html"
        if not alias_idx.is_file():
            faults.append(f"/v{latest_label}/index.html redirect is missing")
        else:
            alias_text = alias_idx.read_text(encoding="utf-8")
            if 'url=../"' not in alias_text or NOINDEX not in alias_text:
                faults.append(f"/v{latest_label}/index.html must be a noindex redirect to ../")
    roles = {f"v{v['label']}": v["label"] for v in versions if v["path"]}
    roles["dev"] = "dev"
    for sub in [*roles, ""]:
        if not (site / sub / "index.html").is_file():
            faults.append(f"/{sub}/index.html is missing" if sub else "/index.html is missing")
    for sub in ("", *roles):
        base = site / sub if sub else site
        for rel in WEBROOT_EXCLUDED_STATIC:
            if (base / rel).exists():
                prefix = f"/{sub}" if sub else ""
                faults.append(f"{prefix}/{rel} must not be deployed into webroot")
    for name in ROOT_ONLY:
        if not (site / name).is_file():
            faults.append(f"/{name} is missing")
        for sub in roles:
            if (site / sub / name).exists():
                faults.append(f"/{sub}/{name} exists; crawlers read it only at the root")
    for name in ROOT_ONLY_OPTIONAL:
        for sub in roles:
            if (site / sub / name).exists():
                faults.append(f"/{sub}/{name} exists; crawlers read it only at the root")
    latest_release = versions[0]["release"] if versions else ""
    llms_path = site / "llms.txt"
    if llms_path.is_file() and latest_release:
        llms_text = llms_path.read_text(encoding="utf-8")
        if f"`a2a-protocol-sdk` `{latest_release}`" not in llms_text:
            faults.append(
                f"/llms.txt does not match latest release {latest_release} "
                "(must be generated from the latest release tag, never dev)"
            )
    llms_full_path = site / "llms-full.txt"
    if llms_full_path.is_file() and latest_release:
        first_line = llms_full_path.read_text(encoding="utf-8").splitlines()[:1]
        if not first_line or f"(v{latest_release}," not in first_line[0]:
            faults.append(
                f"/llms-full.txt does not match latest release {latest_release} "
                "(must be generated from the latest release tag, never dev)"
            )
    for name in ASSET_NAMES:
        if not (site / name).is_file():
            faults.append(f"/{name} is missing")
    for v in versions:
        api = (site / "" if v["path"] == "" else site / f"v{v['label']}") / "api" / "index.html"
        if not api.is_file() or sdk_docs(v["release"]) not in api.read_text(encoding="utf-8"):
            faults.append(f"{api.relative_to(site)} does not redirect to docs.rs at {v['release']}")
    for uri in PERMALINKS:
        page = site / uri / "index.html"
        m = re.search(r'url=([^"]+)"', page.read_text(encoding="utf-8")) if page.is_file() else None
        target_rel = html.unescape(m.group(1)).split("#", 1)[0] if m else ""
        if not target_rel or not (page.parent / target_rel).resolve().is_file():
            faults.append(f"/{uri} does not lead to its chapter")
    try:
        if API_404_MARKER not in (site / "404.html").read_text(encoding="utf-8"):
            faults.append("/404.html does not map /api/ deep links to docs.rs")
    except OSError:
        faults.append("/404.html is missing")

    pages = 0
    for page in sorted(site.rglob("*.html")):
        rel = page.relative_to(site)
        top = rel.parts[0] if len(rel.parts) > 1 else ""
        text = page.read_text(encoding="utf-8")
        canon = re.findall(r'<link rel="canonical"[^>]*>', text)
        robots = re.findall(r'<meta name="robots" content="([^"]*)"', text)
        if top in roles:
            if canon or robots != ["noindex"]:
                faults.append(f"{rel}: a non-root page must be noindex with no canonical")
        elif is_mdbook_page(text) and rel.name not in ("print.html", "404.html", "toc.html"):
            if len(canon) != 1 or len(robots) != 1 or not robots[0].startswith("index"):
                faults.append(f"{rel}: a root page needs one canonical and an index robots tag")
        if not is_mdbook_page(text):
            continue
        pages += 1
        want = roles.get(top, versions[0]["label"] if versions else "")
        tags = re.findall(r'<script defer src="([^"]*)version-switcher\.js" data-a2a-version="([^"]*)"', text)
        root = "../" * (len(rel.parts) - 1)
        if tags != [(root, want)]:
            faults.append(f"{rel}: switcher {tags}, want [({root!r}, {want!r})]")
    if pages == 0:
        faults.append("no mdBook pages in the site")
    print(f"build_docs_site: {len(versions)} release line(s), latest {latest_release}; "
          f"{pages} book pages checked, {len(faults)} fault(s)")
    return faults


def self_test() -> None:
    """Unit checks for release-line selection, 404 redirects, and bounded site assembly."""
    lines = release_lines(["v0.16.0", "v0.15.0", "v0.14.1", "v0.14.0", "v0.13.0", "v0.12.1", "v0.11.0"])
    assert [ln.tag for ln in lines[:MAX_RELEASE_LINES]] == [
        "v0.16.0",
        "v0.15.0",
        "v0.14.1",
        "v0.13.0",
        "v0.12.1",
    ]
    script = api_404_script("0.17.0", "0.17")
    for crate in ("a2a_protocol_sdk", "a2a_audit", "a2a_swarm", "a2a_tool_loop", "a2a_skills"):
        assert crate in script, f"missing {crate} in api_404_script"
    assert r"\/v0\.17\/" in script, f"missing latest-line 404 redirect in {script}"
    assert "<title>a2a-rust documentation</title>" in redirect_page("../")
    assert "<title>a2a-rust API documentation</title>" in redirect_page(
        sdk_docs("0.17.0"), title="a2a-rust API documentation"
    )
    assert make_noindex('<head><link rel="canonical" href="x"><meta name="robots" content="index"></head>').count(
        "noindex"
    ) == 1
    assert is_mdbook_page('<div id="menu-bar">')
    assert is_mdbook_page('<div id="mdbook-menu-bar">')
    assert not is_mdbook_page("<html><body>redirect</body></html>")
    print("build_docs_site --self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    ap.add_argument("--self-test", action="store_true", help="run built-in unit checks")
    sub = ap.add_subparsers(dest="cmd")
    b = sub.add_parser("build", help="build bounded release lines and assemble the site")
    b.add_argument("--dev", type=Path, required=True, help="the book built from main, with api/")
    b.add_argument("--out", type=Path, required=True)
    b.add_argument("--mdbook", default="mdbook")
    b.add_argument(
        "--max-versions",
        type=int,
        default=MAX_RELEASE_LINES,
        help=f"maximum minor release lines to publish including root (default: {MAX_RELEASE_LINES})",
    )
    c = sub.add_parser("check", help="verify an assembled site")
    c.add_argument("site", type=Path)
    c.add_argument("--max-versions", type=int, default=MAX_RELEASE_LINES)
    args = ap.parse_args()

    if args.self_test:
        self_test()
        return 0
    if not args.cmd:
        ap.error("choose 'build', 'check', or '--self-test'")

    if args.cmd == "check":
        faults = check(args.site, max_versions=args.max_versions)
        for f in faults:
            print(f"::error::{f}")
        return 1 if faults else 0

    all_lines = release_lines(git("tag", "--list", "v*").decode().split())
    if not all_lines:
        print("error: no release tags; fetch with full history (fetch-depth: 0)", file=sys.stderr)
        return 1
    lines = all_lines[: max(1, args.max_versions)]
    with tempfile.TemporaryDirectory() as tmp:
        builds = [(line, build_line(line, Path(tmp), args.mdbook, i == 0)) for i, line in enumerate(lines)]
        assemble(args.dev, builds, args.out)
    print(f"build_docs_site: assembled {len(lines)} release line(s) (of {len(all_lines)}) and dev into {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
