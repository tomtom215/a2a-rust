#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Fails when the client's and the server's copies of the outbound-HTTP code drift.

`a2a-protocol-client` and `a2a-protocol-server` each dial out over HTTP, and
share no crate that could hold the code both need: the proxy rules and the
connector that tunnels or forwards by them, and the loader of `SSL_CERT_FILE`
and `SSL_CERT_DIR`. They are written twice:

  * `crates/a2a-protocol-client/src/proxy.rs` and `crates/a2a-protocol-server/src/net/proxy.rs`
  * `crates/a2a-protocol-client/src/tls.rs`   and `crates/a2a-protocol-server/src/net/roots.rs`

Until 2026-10-31 the server's push sender, its JWKS and OIDC client and its
model client had neither, while the client had both (audit N-B-1): the two
crates were fixed two days apart, because a fix in one did not reach the other.
A copy whose functions differ is that fault waiting to recur, so the functions
below must stay token-identical: their visibility, whitespace and comments
ignored, and every literal compared whole (until 2026-12-03 all whitespace was
collapsed, string contents included, and braces were counted in literals and
comments: R-026).
Functions that differ for a stated reason (the client's `ProxyConnector::new`
takes a TCP connector, the server's `matcher` takes an injected environment,
and the server's `tunnel` and `tunnelled_tls` name its TCP connector type
`Tcp` = `HttpConnector<PinResolver>`, whose resolver can be told a host is a
set of checked addresses for an `https://` webhook, where the client's is
`HttpConnector`: audit D-13, SEC-13) are not listed.

Usage:
    python3 scripts/check_net_copies.py
    python3 scripts/check_net_copies.py --self-test

Exit codes: 0 the copies agree, 1 a function differs or is missing.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# (client file, server file, functions that must be identical)
PAIRS = [
    (
        "crates/a2a-protocol-client/src/proxy.rs",
        "crates/a2a-protocol-server/src/net/proxy.rs",
        [
            "unbracketed",
            "truthy",
            "no_proxy_rules",
            "names_a_port",
            "intercept",
            "unsupported",
            "connected",
            "poll_read",
            "poll_write",
            "poll_flush",
            "poll_shutdown",
            "poll_ready",
        ],
    ),
    (
        "crates/a2a-protocol-client/src/tls.rs",
        "crates/a2a-protocol-server/src/net/roots.rs",
        [
            "ring_provider",
            "config_with_roots",
            "default_tls_config",
            "root_cert_store",
            "env_roots",
            "read_env_roots",
        ],
    ),
]

IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
NUMBER = re.compile(r"[0-9][0-9A-Za-z_]*(?:\.[0-9][0-9A-Za-z_]*)?")
STRING_PREFIXES = {"r", "b", "br", "c", "cr"}


def _string_end(src, i, raw):
    """Index just past the string literal whose opening `"` or `#` is at `i`."""
    if raw:
        hashes = 0
        while src[i] == "#":
            hashes, i = hashes + 1, i + 1
        close = '"' + "#" * hashes
        return src.index(close, i + 1) + len(close)
    k = i + 1
    while src[k] != '"':
        k += 2 if src[k] == "\\" else 1
    return k + 1


def tokens(src):
    """Rust tokens of `src`, comments dropped and literals kept whole.

    A token is its exact text: the contents of a string or character literal
    are never normalised, so `"a b"` and `"a  b"` differ, and a brace inside a
    literal or a comment is not a brace (R-026).
    """
    out, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if c.isspace():
            i += 1
        elif src.startswith("//", i):
            nl = src.find("\n", i)
            i = n if nl < 0 else nl
        elif src.startswith("/*", i):
            depth, i = 1, i + 2
            while depth:
                if src.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif src.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
        elif c == '"':
            k = _string_end(src, i, raw=False)
            out.append(src[i:k])
            i = k
        elif c == "'":
            if src[i + 1] == "\\":
                k = src.index("'", i + 3) + 1
            elif i + 2 < n and src[i + 2] == "'":
                k = i + 3
            else:
                k = IDENT.match(src, i + 1).end()
            out.append(src[i:k])
            i = k
        elif IDENT.match(src, i):
            k = IDENT.match(src, i).end()
            word = src[i:k]
            if word in STRING_PREFIXES and k < n and src[k] in "\"#":
                raw = "r" in word
                if raw or src[k] == '"':
                    e = _string_end(src, k, raw)
                    out.append(src[i:e])
                    i = e
                    continue
            out.append(word)
            i = k
        elif NUMBER.match(src, i):
            k = NUMBER.match(src, i).end()
            out.append(src[i:k])
            i = k
        else:
            out.append(c)
            i += 1
    return out


QUALIFIERS = {"async", "const", "unsafe", "extern"}


def _item_start(toks, fn_at):
    """Where the item whose `fn` is at `fn_at` starts: its outer attributes
    and qualifiers, visibility excluded."""
    k = fn_at
    while k > 0 and (toks[k - 1] in QUALIFIERS or toks[k - 1].startswith('"')):
        k -= 1
    while k > 0 and toks[k - 1] == "]":
        depth, j = 0, k - 1
        while True:
            depth += {"]": 1, "[": -1}.get(toks[j], 0)
            if depth == 0:
                break
            j -= 1
        if j > 0 and toks[j - 1] == "#":
            k = j - 1
        else:
            break
    return k


def functions(source):
    """Name -> token list of each function, first occurrence of a name.

    The list runs from the function's outer attributes to its closing brace,
    with its visibility (`pub`, `pub(crate)`, ...) left out.
    """
    toks = tokens(source)
    found = {}
    for at, tok in enumerate(toks):
        if tok != "fn" or at + 1 >= len(toks) or not IDENT.fullmatch(toks[at + 1]):
            continue
        name = toks[at + 1]
        if name in found:
            continue
        k, nest = at + 2, 0
        while not (nest == 0 and toks[k] in "{;"):
            nest += {"(": 1, "[": 1, "<": 0, ")": -1, "]": -1}.get(toks[k], 0)
            k += 1
        if toks[k] == "{":
            depth = 0
            while True:
                depth += {"{": 1, "}": -1}.get(toks[k], 0)
                if depth == 0:
                    break
                k += 1
        found[name] = toks[_item_start(toks, at) : k + 1]
    return found


def check(client_src, server_src, names, label):
    problems = []
    client, server = functions(client_src), functions(server_src)
    for name in names:
        if name not in client or name not in server:
            where = "client" if name not in client else "server"
            problems.append(f"{label}: `{name}` is missing from the {where} copy")
        elif client[name] != server[name]:
            problems.append(
                f"{label}: `{name}` differs between the client's and the server's copy"
            )
    return problems


def run():
    problems = []
    for client_path, server_path, names in PAIRS:
        problems += check(
            (ROOT / client_path).read_text(encoding="utf-8"),
            (ROOT / server_path).read_text(encoding="utf-8"),
            names,
            f"{client_path} / {server_path}",
        )
    for p in problems:
        print(f"check_net_copies: {p}", file=sys.stderr)
    if problems:
        print(
            "check_net_copies: change both copies, or take the function off the "
            "list in scripts/check_net_copies.py with the reason it differs",
            file=sys.stderr,
        )
        return 1
    total = sum(len(names) for _, _, names in PAIRS)
    print(f"check_net_copies: {total} functions identical across {len(PAIRS)} file pairs")
    return 0


def self_test():
    a = "pub fn f(x: u8) -> u8 {\n    x + 1\n}\n"
    same = "pub(crate) fn f(x: u8)  -> u8 {\n  x + 1 }\n"
    other = "pub fn f(x: u8) -> u8 {\n    x + 2\n}\n"
    assert check(a, same, ["f"], "t") == [], "visibility and whitespace are ignored"
    assert len(check(a, other, ["f"], "t")) == 1, "a changed body is reported"
    assert "missing from the server" in check(a, "fn g() {}\n", ["f"], "t")[0]
    assert "missing from the client" in check("fn g() {}\n", a, ["f"], "t")[0]
    nested = "fn outer() {\n    if true { let _ = 1; }\n}\nfn f() {}\n"
    assert functions(nested)["f"] == ["fn", "f", "(", ")", "{", "}"], "braces nest"
    # R-026: what the whitespace-collapsing comparison took for equal.
    differ = [
        ('fn f() { g("a b") }', 'fn f() { g("a  b") }', "spaces inside a string"),
        ('fn f() { g("a\\tb") }', 'fn f() { g("a\\nb") }', "an escape inside a string"),
        ('fn f() { g(r#"a b"#) }', 'fn f() { g(r#"a  b"#) }', "a raw string"),
        ("fn f() { g(b\"x y\") }", "fn f() { g(b\"x  y\") }", "a byte string"),
        ("fn f() { g(' ') }", "fn f() { g('\\t') }", "a character"),
        ("#[cfg(unix)]\nfn f() {}", "#[cfg(windows)]\nfn f() {}", "an attribute"),
        ("fn f() {}", "async fn f() {}", "a qualifier"),
    ]
    for left, right, what in differ:
        assert len(check(left, right, ["f"], "t")) == 1, what
    same_with = [
        ('fn f() { g("}") }\nfn h() {}', 'fn f() { g("}") }', "a brace in a string"),
        ("fn f() { g('{') }", "fn f() {  g('{')  }", "a brace in a character"),
        ("fn f() { /* } */ g() }", "fn f() { g() }", "a brace in a comment"),
        ("fn f() { // }\n g() }", "fn f() { g() }", "a brace in a line comment"),
        ("fn f<'a>(x: &'a str) {}", "pub fn f<'a>(x: &'a str) {}", "lifetimes"),
        ('fn f() { g(r#"}"#) }', 'fn f() { g(r#"}"#) }', "a brace in a raw string"),
    ]
    for left, right, what in same_with:
        assert check(left, right, ["f"], "t") == [], what
    assert functions('fn f() { g("}") }\nfn h() {}')["h"] == ["fn", "h", "(", ")", "{", "}"]
    assert functions("trait T { fn f(&self); }\nfn f() {}")["f"][-1] == ";", "a body-less fn"
    print("check_net_copies: self-test passed")
    return 0


if __name__ == "__main__":
    sys.exit(self_test() if "--self-test" in sys.argv else run())
