#!/usr/bin/env bash
# SaveHarbour installer for Linux and SteamOS.
#
# It downloads one release file, checks it against the release's SHA256SUMS and
# only then installs. Nothing is piped into a shell. The default install needs
# no root: the engine goes to ~/.local/bin, the Decky plugin to
# ~/homebrew/plugins (which is yours on a Deck).
#
#   bash install.sh                 # engine, for the current user
#   bash install.sh --decky         # Decky plugin (includes the engine)
#   bash install.sh --system        # engine to /usr/local/bin (uses sudo)
#   bash install.sh --version 1.2.0 # a pinned release instead of the latest
#
# Environment: SAVEHARBOUR_REPO (default TRLtom/SaveHarbour),
#              SAVEHARBOUR_PREFIX (default ~/.local), DECKY_PLUGINS_DIR.
set -euo pipefail

REPO="${SAVEHARBOUR_REPO:-TRLtom/SaveHarbour}"
PREFIX="${SAVEHARBOUR_PREFIX:-$HOME/.local}"
DECKY_DIR="${DECKY_PLUGINS_DIR:-$HOME/homebrew/plugins}"
MODE=engine
PIN=""
FROM=""
SYSTEM=0
EXPERIMENTAL=0

usage() {
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
}

die() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

info() {
    printf '%s\n' "$*"
}

while [ $# -gt 0 ]; do
    case "$1" in
        --decky) MODE=decky ;;
        --system) SYSTEM=1 ;;
        --experimental) EXPERIMENTAL=1 ;;
        --version)
            shift
            PIN=${1:-}
            [ -n "$PIN" ] || die "--version needs a version, e.g. 1.2.0"
            PIN=${PIN#v}
            [[ $PIN =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$ ]] ||
                die "not a release version: $PIN (expected 1.2.0 or 1.2.0-rc.1)"
            ;;
        --prefix)
            shift
            PREFIX=${1:-}
            [ -n "$PREFIX" ] || die "--prefix needs a directory"
            ;;
        --from)
            shift
            FROM=${1:-}
            [ -d "${FROM:-}" ] || die "--from needs a directory with the release files"
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *) die "unknown option: $1 (try --help)" ;;
    esac
    shift
done

if [ "$SYSTEM" -eq 1 ] && [ "$MODE" = decky ]; then
    die "--system is for the engine; the Decky plugin is always installed for your user"
fi
if [ "$SYSTEM" -eq 1 ]; then
    PREFIX=/usr/local
fi

case "$(uname -s)" in
    Linux) ;;
    *) die "this installer is for Linux (SteamOS included); on Windows use install.ps1" ;;
esac

case "$(uname -m)" in
    x86_64 | amd64) ARCH=x86_64 ;;
    aarch64 | arm64) ARCH=aarch64 ;;
    *) die "unsupported architecture: $(uname -m)" ;;
esac

if [ "$ARCH" = aarch64 ] && [ "$EXPERIMENTAL" -ne 1 ]; then
    die "the aarch64 build is experimental and has not been tested on hardware; pass --experimental to install it anyway"
fi

# Release URL layout. Versioned asset names are used for a pinned release; the
# unversioned aliases live on /releases/latest/download and are always the
# newest release.
if [ -n "$PIN" ]; then
    base="https://github.com/$REPO/releases/download/v$PIN"
    engine_asset="saveharbour-$PIN-$ARCH-unknown-linux-musl.tar.gz"
    decky_asset="saveharbour-decky-v$PIN.zip"
else
    base="https://github.com/$REPO/releases/latest/download"
    engine_asset="saveharbour-$ARCH-unknown-linux-musl.tar.gz"
    decky_asset="saveharbour-decky.zip"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

need() {
    command -v "$1" >/dev/null 2>&1 || die "needs $1, which is not installed"
}

# Fetch URL to file. --proto '=https' keeps a redirect from downgrading to
# plain HTTP; both tools are given the same flags where they exist.
fetch() {
    url=$1
    dest=$2
    if [ -n "$FROM" ]; then
        name=${url##*/}
        [ -f "$FROM/$name" ] || die "not in --from directory: $FROM/$name"
        cp "$FROM/$name" "$dest"
        return
    fi
    if command -v curl >/dev/null 2>&1; then
        curl --fail --location --silent --show-error \
            --proto '=https' --tlsv1.2 --output "$dest" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget --https-only --quiet --output-document="$dest" "$url"
    else
        die "needs curl or wget"
    fi
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print $1 }'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print $1 }'
    else
        die "needs sha256sum or shasum to verify the download"
    fi
}

# verify FILE NAME SHA256SUMS: the hash must come from the release, and the
# file must match it exactly.
verify() {
    file=$1
    name=$2
    sums=$3
    expected=$(awk -v n="$name" '$2 == n { print $1; exit }' "$sums")
    [ -n "$expected" ] || die "$name is not listed in SHA256SUMS"
    actual=$(sha256_of "$file")
    if [ "$actual" != "$expected" ]; then
        die "checksum mismatch for $name
  expected $expected
  got      $actual
Nothing was installed."
    fi
    info "checksum ok: $name"
}

download_sums() {
    if [ -n "$FROM" ]; then
        [ -f "$FROM/SHA256SUMS" ] || die "not in --from directory: SHA256SUMS"
        cp "$FROM/SHA256SUMS" "$tmp/SHA256SUMS"
    else
        fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS"
    fi
}

install_engine() {
    need tar
    info "downloading $engine_asset"
    fetch "$base/$engine_asset" "$tmp/$engine_asset"
    download_sums
    verify "$tmp/$engine_asset" "$engine_asset" "$tmp/SHA256SUMS"

    mkdir -p "$tmp/engine"
    tar -xzf "$tmp/$engine_asset" -C "$tmp/engine" --no-same-owner
    src=$(find "$tmp/engine" -type f -name saveharbour -print -quit)
    [ -n "$src" ] || die "the archive does not contain a saveharbour binary"

    # A binary for the wrong libc or CPU fails here, before anything is moved.
    "$src" --version >/dev/null 2>&1 ||
        die "the downloaded binary does not run on this machine ($(uname -m))"

    bindir="$PREFIX/bin"
    sudo=""
    if [ "$SYSTEM" -eq 1 ] && [ "$(id -u)" -ne 0 ]; then
        need sudo
        sudo=sudo
    elif [ "$(id -u)" -ne 0 ] && [ -d "$bindir" ] && [ ! -w "$bindir" ]; then
        die "cannot write to $bindir; use --prefix or --system"
    fi
    if ! $sudo mkdir -p "$bindir" 2>/dev/null; then
        die "cannot create $bindir; use --prefix or --system"
    fi
    if [ "$(id -u)" -ne 0 ] && [ "$SYSTEM" -eq 0 ] && [ ! -w "$bindir" ]; then
        die "cannot write to $bindir; use --prefix or --system"
    fi

    if [ -e "$bindir/saveharbour" ]; then
        info "replacing $bindir/saveharbour"
    fi
    $sudo install -m 0755 "$src" "$bindir/saveharbour"
    info "installed: $bindir/saveharbour ($("$bindir/saveharbour" --version))"

    case ":$PATH:" in
        *":$bindir:"*) ;;
        *)
            info ""
            info "Add it to your PATH (once):"
            info "  echo 'export PATH=\"$bindir:\$PATH\"' >> ~/.profile && . ~/.profile"
            ;;
    esac
    info ""
    info "Next:"
    info "  saveharbour scan"
    info "  saveharbour watch        # back up games when they close"
}

install_decky() {
    need unzip
    [ -d "$DECKY_DIR" ] || die "no Decky Loader plugins directory at $DECKY_DIR
Install Decky Loader first, or set DECKY_PLUGINS_DIR."

    info "downloading $decky_asset"
    fetch "$base/$decky_asset" "$tmp/$decky_asset"
    download_sums
    verify "$tmp/$decky_asset" "$decky_asset" "$tmp/SHA256SUMS"

    mkdir -p "$tmp/plugin"
    unzip -q "$tmp/$decky_asset" -d "$tmp/plugin"
    src=$(find "$tmp/plugin" -type f -name plugin.json -print -quit)
    [ -n "$src" ] || die "the archive does not contain plugin.json"
    pkg=$(dirname "$src")
    for f in main.py dist/index.js bin/saveharbour; do
        [ -e "$pkg/$f" ] || die "the archive is missing $f"
    done
    chmod 0755 "$pkg/bin/saveharbour"
    "$pkg/bin/saveharbour" --version >/dev/null 2>&1 ||
        die "the bundled engine does not run on this machine"

    name=$(basename "$pkg")
    dest="$DECKY_DIR/$name"
    if [ -e "$dest" ]; then
        backup="$dest.bak-$(date +%Y%m%d-%H%M%S)"
        mv "$dest" "$backup"
        info "previous install moved to $backup"
    fi
    cp -R "$pkg" "$dest"
    info "installed: $dest ($("$dest/bin/saveharbour" --version))"
    info ""
    info "Restart Decky Loader to load the plugin:"
    info "  Settings > General > Restart Plugin Loader"
    info "  (or, over SSH: sudo systemctl restart plugin_loader)"
}

if [ "$MODE" = decky ]; then
    install_decky
else
    install_engine
fi
