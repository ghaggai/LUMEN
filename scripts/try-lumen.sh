#!/usr/bin/env bash
# Downloads, builds, installs and launches Lumen on macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/ghaggai/LUMEN/fix/followups/scripts/try-lumen.sh | bash
#
# What it does:
#   1. Checks for Xcode command line tools, Node.js and Rust (installs Node via Homebrew
#      and Rust via rustup if they are missing).
#   2. Clones the repository to ~/Lumen (or updates it).
#   3. Builds the app and copies it to ~/Applications/Lumen.app.
#   4. Launches it.
# Re-running it updates and rebuilds. Nothing outside ~/Lumen, ~/Applications and the
# Node/Rust toolchains is touched, and your photos are never modified.
#
# Settings (environment variables):
#   LUMEN_REF=<branch>    which branch to build            (default: fix/followups)
#   LUMEN_DIR=<folder>    where the source goes            (default: ~/Lumen)
#   LUMEN_NO_LAUNCH=1     build and install, don't open it
#   LUMEN_SKIP_FETCH=1    build LUMEN_DIR as it is, don't touch git

set -euo pipefail

REPO_URL="https://github.com/ghaggai/LUMEN.git"
REF="${LUMEN_REF:-fix/followups}"
DIR="${LUMEN_DIR:-$HOME/Lumen}"

say()  { printf '\n\033[1;33m==> %s\033[0m\n' "$*"; }
fail() { printf '\n\033[1;31mError: %s\033[0m\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = "Darwin" ] || fail "This installer is for macOS. On other systems: git clone, then 'npm install && npm run tauri dev'."

# 1. Prerequisites ------------------------------------------------------------------------
say "Checking prerequisites"
if ! xcode-select -p >/dev/null 2>&1; then
  xcode-select --install >/dev/null 2>&1 || true
  fail "Apple's command line tools are needed. An installer window just opened: finish it, then run this command again."
fi

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

node_major() { node -v 2>/dev/null | sed -E 's/^v([0-9]+).*/\1/' || echo 0; }
if ! command -v node >/dev/null 2>&1 || [ "$(node_major)" -lt 18 ]; then
  command -v brew >/dev/null 2>&1 || fail "Node.js 18 or newer is needed. Install it from https://nodejs.org (or install Homebrew from https://brew.sh), then run this command again."
  say "Installing Node.js with Homebrew"
  brew install node
fi

if ! command -v cargo >/dev/null 2>&1; then
  say "Installing Rust (rustup)"
  curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
echo "node $(node -v), npm $(npm -v), $(rustc --version)"

# 2. Source -------------------------------------------------------------------------------
if [ "${LUMEN_SKIP_FETCH:-0}" = "1" ]; then
  say "Using the source in $DIR"
elif [ -d "$DIR/.git" ]; then
  say "Updating $DIR to the latest '$REF'"
  git -C "$DIR" fetch --depth 1 origin "$REF"
  git -C "$DIR" checkout -q -f FETCH_HEAD
else
  [ ! -e "$DIR" ] || fail "$DIR exists but is not a Lumen checkout. Move it, or set LUMEN_DIR to another folder."
  say "Downloading Lumen ('$REF') to $DIR"
  git clone --depth 1 --branch "$REF" "$REPO_URL" "$DIR"
fi
cd "$DIR"

# 3. Build --------------------------------------------------------------------------------
say "Installing JavaScript dependencies"
npm ci --no-audit --no-fund

say "Building the app (the first build takes several minutes)"
npm run tauri build -- --bundles app

APP_SRC="$DIR/src-tauri/target/release/bundle/macos/Lumen.app"
[ -d "$APP_SRC" ] || fail "The build finished but $APP_SRC was not produced."

# 4. Install and launch -------------------------------------------------------------------
say "Installing to ~/Applications/Lumen.app"
pkill -x lumen >/dev/null 2>&1 || true
mkdir -p "$HOME/Applications"
rm -rf "$HOME/Applications/Lumen.app"
cp -R "$APP_SRC" "$HOME/Applications/Lumen.app"

if [ "${LUMEN_NO_LAUNCH:-0}" = "1" ]; then
  say "Installed. Open it from ~/Applications/Lumen.app"
else
  say "Launching Lumen"
  open "$HOME/Applications/Lumen.app"
  echo "Lumen is installed in ~/Applications. Next time just open it from there (or run this command again to update)."
fi
