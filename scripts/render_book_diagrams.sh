#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Renders the book's diagrams: each book/diagrams/<name>.mmd (Mermaid) to
# book/src/images/diagrams/<name>.light.svg and <name>.dark.svg. A page shows
# both through the `diagram` figure markup, and custom.css hides the one that
# does not match the reader's mdBook theme: an <img> cannot read the page's
# CSS variables, so one SVG cannot follow the theme.
#
# The SVGs are committed, so neither CI nor a reader needs Node or a browser.
# Re-run after editing a .mmd and commit both outputs:
#
#   scripts/render_book_diagrams.sh            # every diagram
#   scripts/render_book_diagrams.sh name ...   # just these
#
# Uses local Node 18+ and Chromium when available (CHROMIUM overrides the
# browser path; MERMAID_CLI pins the package). When no local Chromium is
# present, falls back to Docker with MERMAID_DOCKER_IMAGE
# (default: minlag/mermaid-cli:11.4.2).
set -euo pipefail

cd "$(dirname "$0")/.."
MERMAID_CLI="${MERMAID_CLI:-@mermaid-js/mermaid-cli@11.4.2}"
MERMAID_DOCKER_IMAGE="${MERMAID_DOCKER_IMAGE:-minlag/mermaid-cli:11.4.2}"
CHROMIUM="${CHROMIUM:-$(ls -d /opt/pw-browsers/chromium-*/chrome-linux64/chrome 2>/dev/null | head -1 || true)}"
SRC=book/diagrams
OUT=book/src/images/diagrams
mkdir -p "$OUT"

work="$(mktemp -d)"
chmod 755 "$work"
trap 'rm -rf "$work"' EXIT
# The book's palette (book/theme/custom.css: amber accents, warm neutrals)
# on Mermaid's `base` theme, one set per mdBook theme family. Matches the
# book's Space Grotesk / JetBrains Mono font stacks with clean system fallbacks
# when rendered inside an <img> without page web fonts.
common='"fontFamily":"Space Grotesk, Inter, Segoe UI, Helvetica, Arial, sans-serif","fontSize":"15px"'
cat > "$work/light.json" <<JSON
{"theme":"base","themeVariables":{$common,
 "background":"transparent","primaryColor":"#fff7ed","primaryBorderColor":"#D97706",
 "primaryTextColor":"#1c1917","secondaryColor":"#f5f5f4","secondaryBorderColor":"#a8a29e",
 "tertiaryColor":"#faf7f1","tertiaryBorderColor":"#d6d3d1","lineColor":"#57534e",
 "textColor":"#1c1917","noteBkgColor":"#fef3c7","noteBorderColor":"#D97706","noteTextColor":"#1c1917",
 "actorBkg":"#fff7ed","actorBorder":"#D97706","signalColor":"#44403c","signalTextColor":"#1c1917",
 "clusterBkg":"#faf7f1","clusterBorder":"#d6d3d1","edgeLabelBackground":"#faf7f1"},
 "flowchart":{"htmlLabels":false,"curve":"basis"},"sequence":{"mirrorActors":false}}
JSON
cat > "$work/dark.json" <<JSON
{"theme":"base","themeVariables":{$common,"darkMode":true,
 "background":"transparent","primaryColor":"#1f2630","primaryBorderColor":"#F0A93B",
 "primaryTextColor":"#e6e1cf","secondaryColor":"#232a33","secondaryBorderColor":"#5c6773",
 "tertiaryColor":"#161b22","tertiaryBorderColor":"#3d4651","lineColor":"#aab2bc",
 "textColor":"#e6e1cf","noteBkgColor":"#2d2414","noteBorderColor":"#F0A93B","noteTextColor":"#e6e1cf",
 "actorBkg":"#1f2630","actorBorder":"#F0A93B","signalColor":"#c5ccd3","signalTextColor":"#e6e1cf",
 "clusterBkg":"#161b22","clusterBorder":"#3d4651","edgeLabelBackground":"#161b22"},
 "flowchart":{"htmlLabels":false,"curve":"basis"},"sequence":{"mirrorActors":false}}
JSON

if [ "$#" -gt 0 ]; then
    names=("$@")
else
    names=()
    for f in "$SRC"/*.mmd; do names+=("$(basename "$f" .mmd)"); done
fi

if [ -n "$CHROMIUM" ] && [ -x "$CHROMIUM" ]; then
    printf '{"executablePath":"%s","args":["--no-sandbox"]}\n' "$CHROMIUM" > "$work/puppeteer.json"
    for name in "${names[@]}"; do
        for theme in light dark; do
            npx -y "$MERMAID_CLI" --quiet -p "$work/puppeteer.json" -c "$work/$theme.json" \
                -b transparent -i "$SRC/$name.mmd" -o "$OUT/$name.$theme.svg"
        done
    done
else
    printf '%s\n' "${names[@]}" > "$work/names.txt"
    docker run --rm --entrypoint sh -u "$(id -u):$(id -g)" \
        -v "$PWD:/data" -v "$work:/work:ro" \
        "$MERMAID_DOCKER_IMAGE" -c '
set -eu
jobs="${MERMAID_JOBS:-4}"
xargs -P "$jobs" -I {} sh -c '\''
    name="$1"
    for theme in light dark; do
        /home/mermaidcli/node_modules/.bin/mmdc --quiet \
            -p /puppeteer-config.json -c "/work/${theme}.json" \
            -b transparent -i "/data/book/diagrams/${name}.mmd" \
            -o "/data/book/src/images/diagrams/${name}.${theme}.svg"
    done
'\'' _ {} < /work/names.txt
'
fi

for name in "${names[@]}"; do
    # Two fixes Mermaid's output needs inside an <img>, applied to the file:
    # its root <svg> is width="100%", which stretches every diagram to the
    # column (a narrow one renders huge), so give it its natural width; and
    # it draws edge-label backgrounds at half opacity, so an edge's line
    # strikes through its own label. Also align monospace tokens to JetBrains Mono.
    for theme in light dark; do
        python3 - "$OUT/$name.$theme.svg" <<'PY'
import re, sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
m = re.search(r'max-width:\s*([0-9.]+)px', s)
if m:
    s = re.sub(r'(<svg\b[^>]*?)\swidth="100%"', rf'\1 width="{round(float(m.group(1)))}"', s, count=1)
fix = '#my-svg .edgeLabel rect{opacity:1;}#my-svg code,#my-svg .mono{font-family:"JetBrains Mono",ui-monospace,"Source Code Pro",monospace;}'
if fix not in s:
    s = s.replace("</style>", fix + "</style>", 1)
open(p, "w", encoding="utf-8").write(s)
PY
    done
    echo "rendered $name"
done
