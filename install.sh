#!/bin/sh
# Install punkt from a prebuilt GitHub release binary.
#
#   curl -fsSL https://raw.githubusercontent.com/AnH0ang/punkt/main/install.sh | sh
#
# Environment:
#   PUNKT_VERSION      release tag to install, e.g. v0.1.0 (default: latest)
#   PUNKT_INSTALL_DIR  where the binary goes (default: ~/.local/bin)
#   PUNKT_BASE_URL     download the archive from here instead of GitHub Releases
#
# It also writes an install receipt to ~/.config/punkt/punkt-receipt.json, which
# `punkt self update` needs. Keep that file out of git: `punkt init` ignores it.

set -eu

REPO="AnH0ang/punkt"
BIN="punkt"

say() { printf '%s\n' "$*"; }
err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}
have() { command -v "$1" >/dev/null 2>&1; }

unsupported() {
    err "no prebuilt $BIN binary for $1.
Build from source instead: cargo install --git https://github.com/$REPO"
}

# Sets $target to the Rust target triple of this machine.
detect_target() {
    os=$(uname -s)
    arch=$(uname -m)

    case "$os" in
        Darwin)
            # A shell running under Rosetta reports x86_64 on Apple silicon.
            if [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
                arch=arm64
            fi
            os=apple-darwin
            ;;
        Linux)
            if ldd --version 2>&1 | grep -qi musl; then
                unsupported "musl-based Linux"
            fi
            os=unknown-linux-gnu
            ;;
        *) unsupported "$os" ;;
    esac

    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) unsupported "$arch" ;;
    esac

    target="$arch-$os"
}

# fetch URL DEST
fetch() {
    if have curl; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        err "need curl or wget to download $BIN"
    fi
}

# verify FILE CHECKSUM_FILE
verify() {
    want=$(cut -d ' ' -f 1 <"$2")
    if have sha256sum; then
        got=$(sha256sum "$1" | cut -d ' ' -f 1)
    elif have shasum; then
        got=$(shasum -a 256 "$1" | cut -d ' ' -f 1)
    else
        say "warning: no sha256sum or shasum found, skipping checksum verification" >&2
        return 0
    fi
    [ "$got" = "$want" ] || err "checksum mismatch for $(basename "$1")
  expected: $want
  got:      $got"
}

# write_receipt DIR VERSION
#
# `punkt self update` replaces only a binary that a receipt describes. The
# format is the one of the cargo-dist installer, which the update then runs.
write_receipt() {
    case "$2" in
        [0-9]*.[0-9]*.[0-9]*) ;;
        *)
            say "warning: could not read the installed version, so \`$BIN self update\` will not work" >&2
            return 0
            ;;
    esac

    # Absolute, and escaped for JSON.
    prefix=$(CDPATH='' cd -- "$1" && pwd | sed 's/\\/\\\\/g; s/"/\\"/g')
    home="${XDG_CONFIG_HOME:-$HOME/.config}/$BIN"
    source="{\"release_type\":\"github\",\"owner\":\"${REPO%/*}\",\"name\":\"${REPO#*/}\",\"app_name\":\"$BIN\"}"
    # This script leaves shell profiles alone, so an update does too.
    receipt="{\"install_prefix\":\"$prefix\",\"install_layout\":\"flat\",\"binaries\":[\"$BIN\"],\"cdylibs\":[],\"cstaticlibs\":[],\"source\":$source,\"version\":\"$2\",\"provider\":{\"source\":\"install.sh\",\"version\":\"1.0.0\"},\"binary_aliases\":{},\"modify_path\":false}"

    if ! { mkdir -p "$home" && printf '%s\n' "$receipt" >"$home/$BIN-receipt.json"; } 2>/dev/null; then
        say "warning: could not write $home/$BIN-receipt.json, so \`$BIN self update\` will not work" >&2
    fi
}

main() {
    detect_target

    version=${PUNKT_VERSION:-latest}
    dir=${PUNKT_INSTALL_DIR:-$HOME/.local/bin}
    archive="$BIN-$target.tar.xz"

    if [ -n "${PUNKT_BASE_URL:-}" ]; then
        base=${PUNKT_BASE_URL%/}
    elif [ "$version" = latest ]; then
        base="https://github.com/$REPO/releases/latest/download"
    else
        base="https://github.com/$REPO/releases/download/$version"
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT TERM HUP

    say "Downloading $BIN ($version) for $target"
    fetch "$base/$archive" "$tmp/$archive" ||
        err "could not download $base/$archive
Is there a release with a binary for $target?"
    fetch "$base/$archive.sha256" "$tmp/$archive.sha256" ||
        err "could not download $base/$archive.sha256"
    verify "$tmp/$archive" "$tmp/$archive.sha256"

    mkdir "$tmp/unpacked"
    tar -xf "$tmp/$archive" -C "$tmp/unpacked" ||
        err "could not unpack $archive (is xz installed?)"
    src=$(find "$tmp/unpacked" -type f -name "$BIN" | head -n 1)
    [ -n "$src" ] || err "$archive does not contain a $BIN binary"

    # Copy next to the destination, then rename: replaces a running binary safely.
    mkdir -p "$dir"
    cp "$src" "$dir/.$BIN.tmp.$$"
    chmod 755 "$dir/.$BIN.tmp.$$"
    mv -f "$dir/.$BIN.tmp.$$" "$dir/$BIN"

    # Prints "punkt 0.1.0".
    installed=$("$dir/$BIN" --version 2>/dev/null || true)
    say "Installed ${installed:-$BIN} to $dir/$BIN"
    write_receipt "$dir" "${installed#* }"

    case ":$PATH:" in
        *":$dir:"*) ;;
        *)
            say ""
            say "$dir is not on your PATH. Add it with:"
            case "${SHELL:-}" in
                */fish) say "  fish_add_path $dir" ;;
                *) say "  export PATH=\"$dir:\$PATH\"" ;;
            esac
            ;;
    esac
}

# Wrapped in a function so a truncated download never runs half a script.
main "$@"
