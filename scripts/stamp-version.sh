#!/usr/bin/env bash
# Set the version the release is built as, from the git tag.
#
# The tag is the source of truth: `v1.4.0` builds as `1.4.0`. When a git sha is
# given it is appended as semver build metadata (`1.4.0+g1a2b3c4`), which is a
# valid Cargo version and is what `saveharbour --version` prints. Cargo.lock is
# not updated here: release builds run without `--locked` after stamping.
#
# Files changed: Cargo.toml ([workspace.package] version) and
# plugin/package.json (version; the Decky store reads this one).
#
# Usage:
#   scripts/stamp-version.sh v1.4.0 [sha]          # write both files
#   scripts/stamp-version.sh --print v1.4.0 [sha]  # print 1.4.0+g1a2b3c4
#   scripts/stamp-version.sh --semver v1.4.0       # print 1.4.0
#   scripts/stamp-version.sh --check v1.4.0 [sha]  # exit 1 if files differ
set -euo pipefail

cd "$(dirname "$0")/.."

usage() {
    sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
}

die() {
    printf 'stamp-version: %s\n' "$*" >&2
    exit 1
}

mode="write"
case "${1:-}" in
    --print) mode=print; shift ;;
    --semver) mode=semver; shift ;;
    --check) mode=check; shift ;;
    -h | --help) usage; exit 0 ;;
esac

tag=${1:-}
[ -n "$tag" ] || { usage >&2; exit 2; }
sha=${2:-}

# v1.2.3, 1.2.3, v1.2.3-rc.1. Build metadata in the tag is not allowed: the sha
# provides it, and a tag that already has metadata makes the expected string
# ambiguous.
semver_re='^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$'
[[ $tag =~ $semver_re ]] || die "not a release tag: $tag (expected v1.2.3 or v1.2.3-rc.1)"

version=${tag#v}
if [ -n "$sha" ]; then
    [[ $sha =~ ^[0-9a-f]{7,40}$ ]] || die "not a git sha: $sha"
    stamp="$version+g$sha"
else
    stamp="$version"
fi

case "$mode" in
    print) printf '%s\n' "$stamp"; exit 0 ;;
    semver) printf '%s\n' "$version"; exit 0 ;;
esac

# Inside [workspace.package] only: member crates use `version.workspace = true`
# and must not be rewritten.
stamp_cargo() {
    local file=$1 value=$2
    awk -v v="$value" '
        /^\[workspace\.package\][[:space:]]*$/ { in_pkg = 1; print; next }
        /^\[/ { in_pkg = 0 }
        in_pkg && !done && /^version[[:space:]]*=/ {
            print "version = \"" v "\""
            done = 1
            next
        }
        { print }
        END { if (!done) exit 3 }
    ' "$file" > "$file.tmp" || { rm -f "$file.tmp"; die "no version line in [workspace.package] of $file"; }
    mv "$file.tmp" "$file"
}

# The first "version" key in plugin/package.json is the package's own.
stamp_plugin() {
    local file=$1 value=$2
    awk -v v="$value" '
        !done && /"version"[[:space:]]*:/ {
            sub(/"version"[[:space:]]*:[[:space:]]*"[^"]*"/, "\"version\": \"" v "\"")
            done = 1
        }
        { print }
        END { if (!done) exit 3 }
    ' "$file" > "$file.tmp" || { rm -f "$file.tmp"; die "no version field in $file"; }
    mv "$file.tmp" "$file"
}

if [ "$mode" = check ]; then
    have_cargo=$(awk '
        /^\[workspace\.package\][[:space:]]*$/ { in_pkg = 1; next }
        /^\[/ { in_pkg = 0 }
        in_pkg && /^version[[:space:]]*=/ { gsub(/^[^"]*"|".*$/, ""); print; exit }
    ' Cargo.toml)
    have_plugin=$(awk '
        !done && /"version"[[:space:]]*:/ {
            line = $0
            sub(/^.*"version"[[:space:]]*:[[:space:]]*"/, "", line)
            sub(/".*$/, "", line)
            print line
            exit
        }
    ' plugin/package.json)
    if [ "$have_cargo" != "$stamp" ] || [ "$have_plugin" != "$version" ]; then
        printf 'stamp-version: Cargo.toml is %s and plugin/package.json is %s; expected %s and %s\n' \
            "$have_cargo" "$have_plugin" "$stamp" "$version" >&2
        exit 1
    fi
    printf 'ok: %s\n' "$stamp"
    exit 0
fi

stamp_cargo Cargo.toml "$stamp"
stamp_plugin plugin/package.json "$version"

printf 'version: %s (Cargo.toml), %s (plugin/package.json)\n' "$stamp" "$version"
printf 'note: Cargo.lock still has the old version; release builds run without --locked.\n'
