#!/usr/bin/env bash
# Release build of StreamFLOW (Windows, Mac, Linux) without the build machine's folder names inside it.
#
# Rust keeps source paths in the binary for panic messages: every dependency's path under
# %USERPROFILE%\.cargo\registry, the workspace path and the target folder. Built on a personal PC
# that is the person's Windows user name, ~300 times. Cargo's trim-paths would fix it but is not
# stable yet (1.99), so the paths are remapped here, worked out at build time so that no machine's
# paths are written into a committed file. rust/check-binary.ps1 then fails if any are left.
#
#   bash rust/build-release.sh [extra cargo args]      (Git Bash locally; shell: bash in CI)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
win() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf '%s' "$1"; fi; }

home="$(win "${USERPROFILE:-$HOME}")"
cargo_home="$(win "${CARGO_HOME:-${USERPROFILE:-$HOME}/.cargo}")"
rustup_home="$(win "${RUSTUP_HOME:-${USERPROFILE:-$HOME}/.rustup}")"
repo="$(win "$(cd "$here/.." && pwd)")"
target="$(win "${CARGO_TARGET_DIR:-$here/target}")"

# When several prefixes match, rustc applies the LAST one, so the most specific come last.
# RUSTFLAGS-style variables replace the rustflags in .cargo/config.toml, so +crt-static is repeated.
sep=$'\x1f'
# (Windows only: on Linux it would link the C library in, and OpenGL could then not be loaded.)
flags=""
if command -v cygpath >/dev/null; then flags="-Ctarget-feature=+crt-static"; fi
for pair in "$home=/home" "$repo=/src" "$cargo_home=/cargo" "$rustup_home=/rustup" "$target=/target"; do
    flags+="${flags:+$sep}--remap-path-prefix=${pair}"
done
export CARGO_ENCODED_RUSTFLAGS="$flags"

cd "$here"
cargo build --release --locked -p sf-app "$@"
