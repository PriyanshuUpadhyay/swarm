#!/bin/zsh
# SwiftPM builds an executable, not an app bundle. Supply the metadata that
# System Settings uses to discover the HUD's Focus filter.
set -euo pipefail

hud="$1"
source_file="${0:A:h:h}/Sources/SwarmHUD/HUDFocusFilter.swift"
plist="$hud/Contents/Info.plist"
resources="$hud/Contents/Resources"
deployment="$(plutil -extract LSMinimumSystemVersion raw "$plist")"
target="arm64-apple-macosx$deployment"
sdk="$(xcrun --sdk macosx --show-sdk-path)"
processor="$(xcrun --find appintentsmetadataprocessor)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# SwiftPM backends differ in whether they emit .swiftconstvalues. Type-check
# just the standalone intent to collect its values without rebuilding the HUD.
print -r -- '["AppIntent"]' > "$tmp/protocols.json"
print -r -- "$source_file" > "$tmp/sources"
print -r -- "$tmp/intent.swiftconstvalues" > "$tmp/values"
xcrun swiftc -frontend -typecheck -swift-version 6 -module-name SwarmHUD \
  -sdk "$sdk" -target "$target" -const-gather-protocols-file "$tmp/protocols.json" \
  -emit-const-values-path "$tmp/intent.swiftconstvalues" "$source_file"

mkdir -p "$resources"
"$processor" --output "$resources" --toolchain-dir "${processor:h:h:h}" \
  --module-name SwarmHUD --sdk-root "$sdk" --platform-family macOS \
  --xcode-version "$(xcodebuild -version | awk '/Build version/ {print $3}')" \
  --deployment-target "$deployment" --target-triple "$target" \
  --bundle-identifier "$(plutil -extract CFBundleIdentifier raw "$plist")" \
  --binary-file "$hud/Contents/MacOS/SwarmHUD" --compile-time-extraction \
  --source-file-list "$tmp/sources" --swift-const-vals-list "$tmp/values"
# The processor can succeed without writing metadata.
test -s "$resources/Metadata.appintents/extract.actionsdata"
