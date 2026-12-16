#!/bin/zsh
# SwiftPM builds an executable, not an app bundle. Supply the metadata that
# System Settings uses to discover the HUD's Focus filter.
set -euo pipefail

hud="$1"
module="${hud:t:r}"
source_file="${0:A:h:h}/Sources/$module/HUDFocusFilter.swift"
plist="$hud/Contents/Info.plist"
resources="$hud/Contents/Resources"
deployment="$(plutil -extract LSMinimumSystemVersion raw "$plist")"
target="arm64-apple-macosx$deployment"
sdk="$(xcrun --sdk macosx --show-sdk-path)"
processor="$(xcrun --find appintentsmetadataprocessor)"
xcode_version="$(xcodebuild -version | awk '/Build version/ {print $3}')"
if [[ -z "$xcode_version" ]]; then
  print -u2 'Cannot determine the Xcode build version for the HUD Focus filter.'
  exit 1
fi
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# SwiftPM backends differ in whether they emit .swiftconstvalues. Type-check
# just the standalone intent to collect its values without rebuilding the HUD.
print -r -- '["AppIntent"]' > "$tmp/protocols.json"
print -r -- "$source_file" > "$tmp/sources"
print -r -- "$tmp/intent.swiftconstvalues" > "$tmp/values"
xcrun swiftc -frontend -typecheck -swift-version 6 -module-name "$module" \
  -sdk "$sdk" -target "$target" -const-gather-protocols-file "$tmp/protocols.json" \
  -emit-const-values-path "$tmp/intent.swiftconstvalues" "$source_file"

mkdir -p "$resources"
"$processor" --output "$resources" --toolchain-dir "${processor:h:h:h}" \
  --module-name "$module" --sdk-root "$sdk" --platform-family macOS \
  --xcode-version "$xcode_version" \
  --deployment-target "$deployment" --target-triple "$target" \
  --bundle-identifier "$(plutil -extract CFBundleIdentifier raw "$plist")" \
  --binary-file "$hud/Contents/MacOS/$module" --compile-time-extraction \
  --source-file-list "$tmp/sources" --swift-const-vals-list "$tmp/values"

# The processor can succeed without exporting the filter.
if ! jq -e --arg type "$module.HUDFocusFilter" '
  .actions.HUDFocusFilter |
  .fullyQualifiedTypeName == $type and .isDiscoverable == true and
  any(.systemProtocols[]; . == "com.apple.link.systemProtocol.FocusConfiguration") and
  any(.parameters[]; .name == "hideHUD" and .isOptional == true and
    (.typeSpecificMetadata | index("LNValueTypeSpecificMetadataKeyDefaultValue") == null))
' "$resources/Metadata.appintents/extract.actionsdata" >/dev/null; then
  print -u2 'Missing or invalid Swarm HUD Focus filter metadata.'
  exit 1
fi
