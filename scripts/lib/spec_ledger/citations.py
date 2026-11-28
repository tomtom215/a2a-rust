# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""The forms a ledger citation must take, and the check that each still holds.

Until 2026-10-23 the checker read a citation's file name and, at most, looked
for its symbol anywhere in the file: 1,145 of 1,313 `impl_evidence` entries
were a bare `path:line`, so an edit above a cited line moved the citation
silently, and 419 had pointed at a comment, a blank line or a brace from the
day they were written. Every citation now names what it points at, and the
line has to be where that thing is:

* **Rust implementation evidence** is `path:line Symbol`. `Symbol` is a named
  item (fn, struct, enum, union, trait, type, const, static, mod or
  macro_rules!) defined in that file, and `line` is the line of its head: the
  one with the keyword and the name. Attribute and doc-comment lines above it
  are not the definition. A method or associated item is cited `Type::name`,
  where `Type` is its impl's type or its trait (or `module::name` for an item
  in an inline module); a free item by its bare name.
* **Other implementation evidence** (Markdown, TOML, YAML, JSON, proto) is
  `path:line "fragment"`, and the fragment must appear on that line. A
  Markdown file may instead be cited `path "fragment"`, with no line: the
  fragment (a heading, say) must occur on exactly one line of the file,
  found when the check runs, so an edit above it moves nothing. This is the
  form for a file that grows at the top, such as `CHANGELOG.md` under
  `[Unreleased]` (FND-02). A directory may be cited whole as `path/`.
* **Test evidence** is `path:line name`, optionally followed by a
  parenthesised remark, and the cited line must hold `fn name`: the `fn` line
  itself, not the `#[test]`-family attribute above it. A doctest's `fn` in a
  doc comment counts, as text. Non-Rust test evidence (a CI step, a script) is
  `path:line "fragment"` as above.

**With no line** (FND-07, 2026-11-28): `path Symbol` for Rust implementation
evidence (`path Symbol#n` for the n-th of several definitions of one name in
the file, in order: the two directions of a `TryFrom`, say), `path name` for test evidence, and `path "fragment"` for any other
file. The target must then be found exactly once in the file when the check
runs, so an edit elsewhere in the file moves nothing; a symbol, test or
fragment found more than once keeps a line, which picks one.
`to_symbols` rewrites every citation whose target is unique into that form.

`fix_lines` moves a citation's line number to where its symbol, `fn` or
fragment now is when it is found exactly once in the file, and reports the
rest for a person: a citation whose target is gone or ambiguous is a question
about the evidence, not about a line number.
"""

from __future__ import annotations

import re
from pathlib import Path

from spec_ledger import rust_items

RUST_IMPL = re.compile(r"(?P<path>[\w./+-]+\.rs):(?P<line>\d+) (?P<sym>[A-Za-z_][\w]*(?:::[A-Za-z_]\w*)*)")
QUOTED = re.compile(r'(?P<path>[\w./+-]+):(?P<line>\d+) "(?P<frag>.+)"')
ANCHORED = re.compile(r'(?P<path>[\w./+-]+) "(?P<frag>.+)"')
RUST_BARE = re.compile(
    r"(?P<path>[\w./+-]+\.rs) (?P<sym>[A-Za-z_][\w]*(?:::[A-Za-z_]\w*)*)(?:#(?P<nth>[1-9]\d*))?"
)
TEST_BARE = re.compile(r"(?P<path>[\w./+-]+\.rs) (?P<name>[A-Za-z_]\w*)(?P<remark> \(.*\))?")
DIRECTORY = re.compile(r"(?P<path>[\w./+-]+)/")
TEST = re.compile(
    r"(?P<path>[\w./+-]+\.rs):(?P<line>\d+) (?P<name>[A-Za-z_]\w*)(?P<remark> \(.*\))?"
)


def _lines(path: Path) -> list[str]:
    return path.read_text(encoding="utf-8", errors="replace").split("\n")


def _fn_lines(path: Path, name: str) -> list[int]:
    rx = re.compile(r"\bfn\s+" + re.escape(name) + r"\b")
    return [n for n, text in enumerate(_lines(path), 1) if rx.search(text)]


def _fragment_lines(path: Path, frag: str) -> list[int]:
    return [n for n, text in enumerate(_lines(path), 1) if frag in text]


def _symbol_lines(path: Path, sym: str) -> list[int]:
    return [it.line for it in rust_items.find(path, sym)]


def _defines(path: Path, line: int, sym: str) -> bool:
    return any(rust_items.matches(it, sym) for it in rust_items.defined_at(path, line))


def check_impl(root: Path, ev: str) -> str | None:
    """Why `ev` is not a valid implementation citation, or None."""
    m = RUST_IMPL.fullmatch(ev)
    if m:
        path = root / m["path"]
        if not path.is_file():
            return "no such file"
        n, sym = int(m["line"]), m["sym"]
        if _defines(path, n, sym):
            return None
        where = _symbol_lines(path, sym)
        if not where:
            return f"{sym!r} is not defined in {m['path']}"
        return f"line {n} is not where {sym!r} is defined (it is at {', '.join(map(str, where))})"
    m = RUST_BARE.fullmatch(ev)
    if m:
        path = root / m["path"]
        if not path.is_file():
            return "no such file"
        where = _symbol_lines(path, m["sym"])
        if m["nth"]:
            # `Symbol#n`: the n-th of several definitions, in file order.
            n = int(m["nth"])
            if len(where) < 2:
                return f"{m['sym']!r} is defined {len(where)} time(s) in {m['path']}: #{n} names none of several"
            return None if n <= len(where) else f"{m['sym']!r} has {len(where)} definitions in {m['path']}, not {n}"
        return _once(where, f"{m['sym']!r} is", f"defined in {m['path']}")
    m = QUOTED.fullmatch(ev)
    if m and not m["path"].endswith(".rs"):
        return _check_fragment(root, m)
    m = ANCHORED.fullmatch(ev)
    if m and not m["path"].endswith(".rs"):
        return _check_anchored(root, m)
    m = DIRECTORY.fullmatch(ev)
    if m and (root / m["path"]).is_dir():
        return None
    if re.match(r"[\w./+-]+\.rs\b", ev):
        return "not `path:line Symbol` or `path Symbol`, the forms a Rust citation takes"
    return 'not `path:line "fragment"` (or `dir/`), the form a non-Rust citation takes'


def _check_fragment(root: Path, m: re.Match[str]) -> str | None:
    path = root / m["path"]
    if not path.is_file():
        return "no such file"
    lines = _lines(path)
    n = int(m["line"])
    if 1 <= n <= len(lines) and m["frag"] in lines[n - 1]:
        return None
    where = _fragment_lines(path, m["frag"])
    found = f" (it is on {', '.join(map(str, where))})" if where else " (nor anywhere in the file)"
    return f"line {n} does not contain {m['frag']!r}{found}"


def _once(where: list[int], what: str, place: str) -> str | None:
    """None when `where` holds one line; else why a citation with no line
    cannot name it."""
    if len(where) == 1:
        return None
    if not where:
        return f"{what} not {place}"
    return (f"{what} {place} {len(where)} times ({', '.join(map(str, where))}); "
            "a citation with no line needs a target found once: give the line")


def _check_anchored(root: Path, m: re.Match[str]) -> str | None:
    path = root / m["path"]
    if not path.is_file():
        return "no such file"
    where = _fragment_lines(path, m["frag"])
    if len(where) == 1:
        return None
    if not where:
        return f"{m['frag']!r} is not in {m['path']}"
    return (f"{m['frag']!r} is on {len(where)} lines of {m['path']} ({', '.join(map(str, where))}); "
            "a citation with no line needs a fragment that occurs once")


def check_test(root: Path, ev: str) -> str | None:
    """Why `ev` is not a valid test citation, or None."""
    m = TEST.fullmatch(ev)
    if m:
        path = root / m["path"]
        if not path.is_file():
            return "no such file"
        where = _fn_lines(path, m["name"])
        if not where:
            # The wording is load-bearing: prove_gates_fail.sh greps it.
            return f"no `fn {m['name']}` in {m['path']}"
        if int(m["line"]) in where:
            return None
        return f"line {m['line']} is not the `fn {m['name']}` line (it is at {', '.join(map(str, where))})"
    m = TEST_BARE.fullmatch(ev)
    if m:
        path = root / m["path"]
        if not path.is_file():
            return "no such file"
        where = _fn_lines(path, m["name"])
        if not where:
            # The wording is load-bearing: prove_gates_fail.sh greps it.
            return f"no `fn {m['name']}` in {m['path']}"
        return _once(where, f"`fn {m['name']}` is", f"in {m['path']}")
    m = QUOTED.fullmatch(ev)
    if m and not m["path"].endswith(".rs"):
        return _check_fragment(root, m)
    m = ANCHORED.fullmatch(ev)
    if m and not m["path"].endswith(".rs"):
        return _check_anchored(root, m)
    return ("not `path:line fn_name` or `path fn_name` (Rust), or `path:line \"fragment\"` "
            "or `path \"fragment\"` (anything else)")


def _relocate(root: Path, ev: str, test: bool) -> tuple[str | None, str]:
    """`ev` with its line number moved to its target, or None and why not."""
    for rx, kind in ((TEST if test else RUST_IMPL, "rust"), (QUOTED, "quoted")):
        m = rx.fullmatch(ev)
        if not m or (kind == "quoted" and m["path"].endswith(".rs")):
            continue
        path = root / m["path"]
        if not path.is_file():
            return None, "no such file"
        if kind == "quoted":
            where = _fragment_lines(path, m["frag"])
        elif test:
            where = _fn_lines(path, m["name"])
        else:
            where = _symbol_lines(path, m["sym"])
        if len(where) != 1:
            hint = ("; cite a line whose text is unique instead (a heading above "
                    "it), which this can move on its own") if len(where) > 1 else ""
            return None, f"found {len(where)} times{hint}"
        start, end = m.span("line")
        return ev[:start] + str(where[0]) + ev[end:], ""
    return None, "not in a citation form"


def fix_lines(root: Path, entries: list[dict]) -> tuple[int, list[str]]:
    """Rewrites stale line numbers in place; returns (fixed, unfixable)."""
    fixed, left = 0, []
    for e in entries:
        for key, check, test in (("impl_evidence", check_impl, False), ("test_evidence", check_test, True)):
            out = []
            for ev in e.get(key, []):
                if check(root, ev) is None:
                    out.append(ev)
                    continue
                new, why = _relocate(root, ev, test)
                if new is not None and check(root, new) is None:
                    out.append(new)
                    fixed += 1
                else:
                    out.append(ev)
                    left.append(f"{e.get('source', 'after_release')}:{e.get('spec_line', e.get('section'))} "
                                f"{ev!r}: {why or check(root, ev)}")
            e[key] = out
    return fixed, left


def _bare(ev: str, test: bool) -> str | None:
    """`ev` without its line number, or None when it has none to drop."""
    m = (TEST if test else RUST_IMPL).fullmatch(ev)
    if m:
        return ev[: m.start("line") - 1] + ev[m.end("line"):]
    m = QUOTED.fullmatch(ev)
    if m and not m["path"].endswith(".rs"):
        return f'{m["path"]} "{m["frag"]}"'
    return None


def _nth(root: Path, ev: str) -> str | None:
    """`path Symbol#n` for a valid line citation of one of several
    definitions of its symbol, or None."""
    m = RUST_IMPL.fullmatch(ev)
    if not m:
        return None
    where = _symbol_lines(root / m["path"], m["sym"])
    line = int(m["line"])
    if len(where) < 2 or line not in where:
        return None
    return f"{m['path']} {m['sym']}#{sorted(where).index(line) + 1}"


def to_symbols(root: Path, entries: list[dict]) -> tuple[int, list[str]]:
    """Rewrites each valid citation whose target is found once into the
    form with no line (FND-07); returns (converted, kept with their line
    and why). A citation that is not valid now is left for `fix_lines` or a
    person, and listed."""
    converted, kept = 0, []
    for e in entries:
        for key, check, test in (("impl_evidence", check_impl, False), ("test_evidence", check_test, True)):
            out = []
            for ev in e.get(key, []):
                bare = _bare(ev, test)
                if bare is None:
                    out.append(ev)
                    continue
                why_now = check(root, ev)
                why_bare = check(root, bare) if why_now is None else None
                if why_now is None and why_bare is not None and not test:
                    nth = _nth(root, ev)
                    if nth is not None:
                        bare, why_bare = nth, check(root, nth)
                if why_now is None and why_bare is None:
                    out.append(bare)
                    converted += 1
                else:
                    out.append(ev)
                    kept.append(f"{e.get('source', 'after_release')}:{e.get('spec_line', e.get('section'))} "
                                f"{ev!r}: {why_now or why_bare}")
            e[key] = out
    return converted, kept
