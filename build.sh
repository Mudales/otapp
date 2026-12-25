#!/usr/bin/env bash
# Builds two APKs into dist/:
#   otapp-<version>-universal.apk  - runs on every Android phone (bigger)
#   otapp-<version>-arm64.apk      - modern 64-bit phones only
# The version comes from src-tauri/tauri.conf.json. Signs with ANDROID_KEYSTORE_PATH, ANDROID_KEYSTORE_PASSWORD,
# ANDROID_KEY_ALIAS and ANDROID_KEY_PASSWORD if set, otherwise with the debug key.
set -euo pipefail
cd "$(dirname "$0")"

VERSION=$(sed -n 's/^  "version": "\(.*\)",/\1/p' src-tauri/tauri.conf.json)
OUT=src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk
mkdir -p dist

echo "==> Building arm64 APK"
cargo tauri android build --apk --target aarch64
cp "$OUT" "dist/otapp-$VERSION-arm64.apk"

echo "==> Building universal APK"
cargo tauri android build --apk
cp "$OUT" "dist/otapp-$VERSION-universal.apk"

ls -lh dist/otapp-"$VERSION"-*.apk
