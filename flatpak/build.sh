#!/bin/sh
# Build and install kDesk as a Flatpak (run from anywhere).
set -e
cd "$(dirname "$0")"

# one-time: vendor the crates for an offline build
if [ ! -f cargo-sources.json ]; then
  [ -f flatpak-cargo-generator.py ] || curl -fsSLO \
    https://raw.githubusercontent.com/flatpak/flatpak-builder-tools/master/cargo/flatpak-cargo-generator.py
  python3 -m venv .venv
  .venv/bin/pip install -q aiohttp tomlkit toml
  .venv/bin/python flatpak-cargo-generator.py ../Cargo.lock -o cargo-sources.json
fi

flatpak-builder --user --install --force-clean build-dir org.k1.kdesk.yml
echo "Done. Run it with: flatpak run org.k1.kdesk"
