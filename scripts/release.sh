#!/usr/bin/env bash
# Build wcord and publish it as a GitHub Release. The in-app updater
# (wcord-core/src/update.rs) downloads the `wcord-x86_64-linux` asset
# from the latest release, so releases must carry exactly that name.
#
# Usage:  scripts/release.sh [tag]          (token from .gh-token, gitignored)
#         GH_TOKEN=... scripts/release.sh   (env overrides the file)
#   tag defaults to v<workspace version from Cargo.toml>
# Requires: cargo, curl, jq (optional; falls back to a small python parse)
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)"
TAG="${1:-v$VERSION}"
REPO="${WCORD_UPDATE_REPO:-USER12mSD4C/wcord}"
ASSET="wcord-x86_64-linux"

echo "== building $TAG =="
cargo build --release -p wcord --offline
mkdir -p dist
cp target/release/wcord "dist/$ASSET"
chmod +x "dist/$ASSET"
"dist/$ASSET" --version
sha256sum "dist/$ASSET" > "dist/$ASSET.sha256"

# Token resolution: env wins; otherwise read the gitignored .gh-token
# file (mode 0600) in the repo root. The token is never echoed or committed.
TOKEN="${GH_TOKEN:-}"
if [ -z "$TOKEN" ] && [ -f .gh-token ]; then
  TOKEN="$(tr -d ' \t\r\n' < .gh-token)"
fi
if [ -z "$TOKEN" ]; then
  echo "built dist/$ASSET (+ .sha256) but no GitHub token found (GH_TOKEN unset, no .gh-token);"
  echo "create release $TAG at https://github.com/$REPO/releases/new and attach both files."
  exit 0
fi

echo "== publishing release $TAG to $REPO =="
API="https://api.github.com/repos/$REPO"
# Create the release (ignore 'already exists' and continue to upload).
curl -fsSL -X POST "$API/releases" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Accept: application/vnd.github+json" \
  -H "Content-Type: application/json" \
  -d "{\"tag_name\": \"$TAG\", \"name\": \"wcord $TAG\", \"draft\": false, \"prerelease\": false}" \
  >/dev/null || echo "release $TAG may already exist; uploading assets anyway"

UPLOAD="https://uploads.github.com/repos/$REPO/releases/$(curl -fsSL "$API/releases/tags/$TAG" -H "Authorization: Bearer $TOKEN" | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')/assets"
for f in "dist/$ASSET" "dist/$ASSET.sha256"; do
  name="$(basename "$f")"
  echo "uploading $name"
  curl -fsSL -X POST "$UPLOAD?name=$name" \
    -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/octet-stream" \
    --data-binary "@$f" >/dev/null
done
echo "done: $TAG published; clients on older versions will be offered the update."
