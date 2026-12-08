#!/bin/sh
# Install or remove PlanOS: the planos binary, its Claude Code plugin and its agy hooks.
#
#   curl -fsSL https://raw.githubusercontent.com/feryadialoi/planos/main/install.sh | sh
#
# Downloads the latest prebuilt binary for this machine and checks its SHA-256 sum. With
# --build, or on a machine with no prebuilt binary, it builds with cargo: this checkout when
# run from a clone, else the source archive of main (no git clone). Then it adds the plugin
# planos@planos to Claude Code and the planos hooks to agy, for each one that is installed.

set -eu

REPO="https://github.com/feryadialoi/planos"
MARKETPLACE_SOURCE="feryadialoi/planos"
PLUGIN="planos@planos"
MARKETPLACE="planos"
DIR="${PLANOS_INSTALL_DIR:-$HOME/.local/bin}"
BUILD=0
AGENTS=1
UNINSTALL=0

usage() {
    cat <<'USAGE'
Install PlanOS: the planos binary, its Claude Code plugin and its agy hooks.

  curl -fsSL https://raw.githubusercontent.com/feryadialoi/planos/main/install.sh | sh
  curl -fsSL .../install.sh | sh -s -- --build        build from source with cargo
  curl -fsSL .../install.sh | sh -s -- --dir DIR      install into DIR (default ~/.local/bin)
  curl -fsSL .../install.sh | sh -s -- --no-agents    leave Claude Code and agy alone
  curl -fsSL .../install.sh | sh -s -- --uninstall    remove the plugin, the agy hooks and the binary
  ./install.sh --build                                from a clone: build this checkout

PLANOS_INSTALL_DIR sets the folder too. Upgrade later with: planos update; remove with: planos uninstall
USAGE
}

while [ $# -gt 0 ]; do
    case "$1" in
        --build) BUILD=1 ;;
        --no-agents|--no-plugin) AGENTS=0 ;;
        --uninstall) UNINSTALL=1 ;;
        --dir) shift; DIR="${1:?--dir needs a folder}" ;;
        -h|--help) usage; exit 0 ;;
        *) echo "planos install: unknown option $1" >&2; exit 2 ;;
    esac
    shift
done

say() { printf '%s\n' "$*"; }
die() { printf 'planos install: %s\n' "$*" >&2; exit 1; }

has_marketplace() { claude plugin marketplace list 2>/dev/null | grep -Eq "[[:space:]]${MARKETPLACE}[[:space:]]*$"; }

# The checkout this script lives in, or empty when piped from curl.
HERE=""
case "$0" in
    */install.sh|install.sh)
        d=$(cd "$(dirname "$0")" 2>/dev/null && pwd) || d=""
        if [ -n "$d" ] && [ -f "$d/Cargo.toml" ] && [ -d "$d/.claude-plugin" ]; then HERE="$d"; fi
        ;;
esac

# The planos to run for setup and stop: the one installed here, else any on PATH.
planos_bin() {
    if [ -x "$DIR/planos" ]; then echo "$DIR/planos"; else command -v planos 2>/dev/null || true; fi
}

if [ "$UNINSTALL" = 1 ]; then
    bin=$(planos_bin)
    if [ -n "$bin" ]; then
        "$bin" stop >/dev/null 2>&1 || true
        if command -v agy >/dev/null 2>&1 || [ -f "$HOME/.gemini/config/hooks.json" ]; then
            "$bin" setup agy --remove || true
        fi
    fi
    if command -v claude >/dev/null 2>&1; then
        claude plugin uninstall "$PLUGIN" >/dev/null 2>&1 && say "removed the plugin $PLUGIN" || true
        if has_marketplace; then
            claude plugin marketplace remove "$MARKETPLACE" >/dev/null 2>&1 && say "removed the marketplace $MARKETPLACE" || true
        fi
    fi
    if [ -f "$DIR/planos" ]; then rm -f "$DIR/planos" && say "removed $DIR/planos"; fi
    if [ -x "$HOME/.cargo/bin/planos" ]; then say "note: an older planos is in ~/.cargo/bin; remove it with: cargo uninstall planos"; fi
    say "done; saved plans stay in ~/.planos (delete that folder to remove them)"
    exit 0
fi

command -v curl >/dev/null 2>&1 || die "curl is needed"
command -v tar >/dev/null 2>&1 || die "tar is needed"

# The release target of this machine, or nothing when no binary is built for it.
target() {
    case "$(uname -s)-$(uname -m)" in
        Darwin-arm64) echo aarch64-apple-darwin ;;
        Darwin-x86_64) echo x86_64-apple-darwin ;;
        Linux-x86_64) echo x86_64-unknown-linux-musl ;;
        Linux-aarch64|Linux-arm64) echo aarch64-unknown-linux-musl ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT INT TERM

# Puts the file $1 at $DIR/planos through a rename, so a running copy keeps its old file.
place() {
    mkdir -p "$DIR"
    cp "$1" "$DIR/planos.new" && chmod 755 "$DIR/planos.new" && mv -f "$DIR/planos.new" "$DIR/planos"
}

# The newest release's binary for target $1. A release is published once Linux is built and its
# Mac binaries follow when a macOS runner is free, so for a few minutes the newest release may
# have none for this machine: then the release before it is the newest that has one. Without the
# API (rate limited, offline) it is the latest release's.
asset_url() {
    api="https://api.github.com/repos/${REPO#https://github.com/}/releases?per_page=10"
    found=$(curl -fsSL "$api" 2>/dev/null | grep -o "\"browser_download_url\": *\"[^\"]*/planos-$1\.tar\.gz\"" | head -n 1 | sed 's/.*"\(http[^"]*\)"$/\1/')
    if [ -n "$found" ]; then echo "$found"; else echo "$REPO/releases/latest/download/planos-$1.tar.gz"; fi
}

# The newest release binary for this machine, checked against its sum. Fails, changing
# nothing, when there is none or it does not match.
download() {
    t=$(target)
    url=$(asset_url "$t")
    say "downloading $url"
    if ! curl -fsSL "$url" -o "$TMP/release.tar.gz" 2>/dev/null || ! curl -fsSL "$url.sha256" -o "$TMP/sum" 2>/dev/null; then
        say "no release has a planos-$t binary yet (its build may still be running)"
        return 1
    fi
    [ "$(sha256 "$TMP/release.tar.gz")" = "$(cut -d' ' -f1 < "$TMP/sum")" ] || { say "checksum mismatch, not installing it"; return 1; }
    tar -xzf "$TMP/release.tar.gz" -C "$TMP"
    place "$TMP/planos"
}

# Builds this checkout, or main from its source archive (a tarball, not a git clone).
build() {
    command -v cargo >/dev/null 2>&1 || die "cargo is needed to build: install Rust from https://rustup.rs"
    if [ -n "$HERE" ]; then
        src="$HERE"
    else
        url="$REPO/archive/refs/heads/main.tar.gz"
        say "downloading $url"
        curl -fsSL "$url" -o "$TMP/src.tar.gz" || die "download failed"
        mkdir -p "$TMP/src"
        tar -xzf "$TMP/src.tar.gz" -C "$TMP/src" --strip-components 1
        src="$TMP/src"
    fi
    say "building $src"
    CARGO_INCREMENTAL=0 cargo build --locked --release --manifest-path "$src/Cargo.toml" --target-dir "$TMP/target"
    place "$TMP/target/release/planos"
}

# Builds only when asked, or on a machine no binary is made for.
if [ "$BUILD" = 1 ]; then
    build
elif [ -z "$(target)" ]; then
    say "no prebuilt binary for $(uname -s) $(uname -m), building from source"
    build
elif ! download; then
    die "nothing installed; try again in a few minutes (or --build to compile it here)"
fi

say "installed $DIR/planos ($("$DIR/planos" --version))"

if [ "$AGENTS" = 1 ]; then
    # Claude Code: the plugin's hooks run `planos` from PATH.
    if command -v claude >/dev/null 2>&1; then
        if has_marketplace; then
            claude plugin marketplace update "$MARKETPLACE" >/dev/null 2>&1 || true
        else
            claude plugin marketplace add "${HERE:-$MARKETPLACE_SOURCE}" >/dev/null 2>&1 || true
        fi
        if claude plugin install "$PLUGIN" >/dev/null 2>&1 || claude plugin update "$PLUGIN" >/dev/null 2>&1; then
            say "Claude Code: plugin $PLUGIN (restart Claude Code or run /reload-plugins)"
        else
            say "Claude Code: could not install the plugin; in Claude Code run /plugin marketplace add $MARKETPLACE_SOURCE, then /plugin install $PLUGIN"
        fi
    else
        say "Claude Code: not found; run this again once it is installed"
    fi
    # agy: a planos group in ~/.gemini/config/hooks.json, next to any others.
    if command -v agy >/dev/null 2>&1; then
        "$DIR/planos" setup agy | sed 's/^PlanOS: /agy: /' | head -n 1
    else
        say "agy: not found; run this again (or planos setup agy) once it is installed"
    fi
fi

# A running service from an older build restarts on the next hook call; stopping it now makes
# the new version take effect at once.
"$DIR/planos" stop >/dev/null 2>&1 || true

# An older install built with cargo would shadow or be shadowed by this one.
if [ -x "$HOME/.cargo/bin/planos" ] && [ "$HOME/.cargo/bin" != "$DIR" ]; then
    say "note: an older planos is in ~/.cargo/bin; remove it with: cargo uninstall planos"
fi
case ":$PATH:" in
    *":$DIR:"*) ;;
    *) say "note: $DIR is not on PATH; add it, for example: export PATH=\"$DIR:\$PATH\"" ;;
esac
say "Enter plan mode (shift+tab in Claude Code, agy --mode plan in agy) and ask for a plan."
