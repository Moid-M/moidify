#!/usr/bin/env bash
# Local development launcher: builds and runs the Rust server in the background.
set -e
cd "$(dirname "$0")"

if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: Rust is required to build Moidify."
  echo "Install it with: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  exit 1
fi

if ! command -v ffmpeg >/dev/null 2>&1; then
  echo "Warning: ffmpeg not found - transcoded stream qualities will fall back"
  echo "         to the original file. Install it with your package manager."
fi

echo "Building Moidify (debug)..."
cargo build

echo "Starting Moidify..."
echo "Open http://localhost:8000 in your browser"
nohup ./target/debug/moidify-server > /tmp/moidify.log 2>&1 &
disown
echo "Server PID: $!"
echo "Logs: /tmp/moidify.log"
