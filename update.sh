#!/usr/bin/env bash
# Update an existing install: refresh the sources, rebuild the Rust binary,
# reinstall it and restart the service.
set -euo pipefail

APP_DIR="/opt/moidify"
SERVICE_USER="moidify"
REPO_URL="https://github.com/Moid-M/moidify"
GIT_REPO_URL="${REPO_URL}.git"
BRANCH="main"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --branch) BRANCH="$2"; shift 2 ;;
    --branch=*) BRANCH="${1#*=}"; shift ;;
    *) shift ;;
  esac
done

if [[ $EUID -ne 0 ]]; then
  echo "This must be run as root (sudo)."
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: cargo not found. Install Rust first: https://rustup.rs"
  exit 1
fi

echo "Updating Moidify (branch: $BRANCH)..."

# Stage the new sources somewhere that is not the install dir, so a partially
# downloaded tree can never be what the service is running.
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
if [[ -f "$SCRIPT_DIR/Cargo.toml" && "$SCRIPT_DIR" != "$APP_DIR" ]]; then
  echo "Using local source files from $SCRIPT_DIR"
  rsync -a --exclude=target --exclude=venv --exclude=music \
    --exclude=data --exclude=covers "$SCRIPT_DIR/" "$STAGE/"
elif [[ -f "$APP_DIR/Cargo.toml" && -d "$APP_DIR/.git" ]]; then
  cd "$APP_DIR"
  git stash --include-untracked 2>/dev/null || true
  git pull origin "$BRANCH" 2>/dev/null || git pull "$GIT_REPO_URL" "$BRANCH"
  rsync -a --exclude=target "$APP_DIR/" "$STAGE/"
else
  echo "Downloading ${REPO_URL} (${BRANCH})..."
  curl -sL "${REPO_URL}/archive/refs/heads/${BRANCH}.tar.gz" \
    | tar -xz -C "$STAGE" --strip-components=1
fi

if [[ ! -f "$STAGE/Cargo.toml" ]]; then
  echo "Error: no Cargo.toml in the fetched sources - aborting, nothing changed."
  exit 1
fi

echo "Building (release)..."
(cd "$STAGE" && cargo build --release --locked)

echo "Installing..."
install -m 755 "$STAGE/target/release/moidify-server" "$APP_DIR/moidify-server"
install -m 755 "$STAGE/moidify" /usr/local/bin/moidify 2>/dev/null || true
rsync -a --delete "$STAGE/static/" "$APP_DIR/static/"
rsync -a --delete "$STAGE/moidify-commands/" "$APP_DIR/moidify-commands/"
install -m 755 "$STAGE/update.sh" "$APP_DIR/update.sh"
install -m 755 "$STAGE/uninstall.sh" "$APP_DIR/uninstall.sh"
[[ -f "$STAGE/version.txt" ]] && cp "$STAGE/version.txt" "$APP_DIR/version.txt"

chown -R "$SERVICE_USER":"$SERVICE_USER" "$APP_DIR" 2>/dev/null || true

if systemctl list-unit-files moidify.service >/dev/null 2>&1; then
  systemctl restart moidify.service
  echo ""
  echo "Moidify updated and restarted."
  echo "Check status: systemctl status moidify"
else
  echo ""
  echo "Moidify updated. No systemd unit found - restart it yourself."
fi
