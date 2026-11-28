#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Commits exactly the paths named, as CLAUDE.md requires, or nothing:
#
#     scripts/commit.sh -F MESSAGE_FILE PATH...
#
# Stages PATH... (nothing else), runs .githooks/pre-commit on that tree (the
# quick tier, with unstaged changes set aside while it runs), commits authored
# by the maintainer with one Signed-off-by, and checks the sign-off of every
# commit since origin/main. Each step's failure stops the rest: no commit
# follows a failed check, whatever the caller chains after this script.

set -Eeuo pipefail

NAME="Tom F."
EMAIL="tomf@tomtomtech.net"

if [ "$#" -lt 3 ] || [ "$1" != "-F" ] || [ ! -f "$2" ]; then
    echo "usage: $0 -F MESSAGE_FILE PATH..." >&2
    exit 2
fi
message=$2
shift 2
root=$(git rev-parse --show-toplevel)
cd "$root"

git add -- "$@"
if git diff --cached --quiet; then
    echo "commit.sh: refused: nothing staged from $*" >&2
    exit 1
fi
# The hook runs as part of `git commit` when hooks are enabled; when they are
# not, here, so the check is never skipped.
if [ "$(git config --get core.hooksPath || true)" != ".githooks" ]; then
    .githooks/pre-commit
fi
git -c user.name="$NAME" -c user.email="$EMAIL" commit -q -F "$message" \
    --trailer "Signed-off-by: $NAME <$EMAIL>"
bash scripts/check_dco.sh origin/main HEAD
git log --oneline -1
