#!/bin/zsh
# Builds the release tarball that the Homebrew formula installs (ADR 0079):
#   swarm-<version>/bin/swarm                    the CLI, with web/dist inside for `swarm ui`
#   swarm-<version>/libexec/SwarmNotify.app      the notice helper (ADR 0077)
#   swarm-<version>/libexec/SwarmHUD.app         the notch usage HUD (ADR 0087)
#   swarm-<version>/libexec/Swarm.app            the window that `swarm ui` opens
#   swarm-<version>/libexec/SwarmName            the branch namer, Apple's on-device model (ADR 0158)
#   swarm-<version>/libexec/skills               the plugin swarm (kit/)
#   swarm-<version>/libexec/NOTICE               third-party notices: the web UI's, the HUD mascots', the HUD font's
set -euo pipefail

root="${0:A:h:h}"
repo="${root:h}"
if [[ "$(uname -m)" != arm64 ]]; then
  print -u2 "the tarball is named macos-arm64, so build it on an arm64 Mac"
  exit 1
fi

# build.rs embeds web/dist, so the web build comes first.
pnpm --dir "$repo/web" install --frozen-lockfile
pnpm --dir "$repo/web" build
cargo build --manifest-path "$repo/Cargo.toml" --release --locked --features serve
swift build --package-path "$root" --disable-sandbox -c release --product SwarmNotify
swift build --package-path "$root" --disable-sandbox -c release --product SwarmHUD
swift build --package-path "$root" --disable-sandbox -c release --product SwarmApp
swift build --package-path "$root" --disable-sandbox -c release --product SwarmName
bin_dir="$(swift build --package-path "$root" --disable-sandbox -c release --show-bin-path)"
version="$(cargo metadata --manifest-path "$repo/Cargo.toml" --no-deps --format-version 1 | jq -r '.packages[0].version')"

out="$root/.build/release"
stage="$out/swarm-$version"
rm -rf "$stage"
mkdir -p "$stage/bin" "$stage/libexec"
cp "$repo/target/release/swarm" "$stage/bin/swarm"
cat "$repo/web/NOTICE" "$root/MASCOT-NOTICE" "$root/Fonts/OFL-Silkscreen.txt" "$repo/vendor/markdown-1.0.0/license" "$repo/vendor/markdown-1.0.0/UPSTREAM.md" > "$stage/libexec/NOTICE"
skills="$stage/libexec/skills"
mkdir -p "$skills"
# The whole kit, because it is the plugin swarm: its skills read blocks/ two folders up, and
# .claude-plugin/ holds the manifest that the CLIs install from.
tar -c -C "$repo/skills" --exclude='.git*' --exclude='__pycache__' --exclude='node_modules' \
  kit | tar -xp -C "$skills"
python3 -I "$repo/scripts/stamp-kit.py" "$skills/kit"
python3 -I "$skills/kit/scripts/test_block_refs.py"
python3 -I "$skills/kit/scripts/test_plugin_skills.py"
# The swarm-local identity (make-sign-identity.sh) makes each app's designated requirement name
# that certificate, not the cdhash, so macOS keeps privacy answers across updates. release.yml
# imports it from secrets; a Mac without it signs ad hoc, and each update asks again.
sign="$(security find-identity -p codesigning | awk '/"swarm-local"/ {print $2; exit}')"
sign="${sign:--}"
print "==> signing with ${sign}"
notify="$stage/libexec/SwarmNotify.app"
mkdir -p "$notify/Contents/MacOS"
cp "$bin_dir/SwarmNotify" "$notify/Contents/MacOS/SwarmNotify"
cp "$root/Resources/SwarmNotify-Info.plist" "$notify/Contents/Info.plist"
plutil -insert CFBundleShortVersionString -string "$version" "$notify/Contents/Info.plist"
# The signature seals the plist to the binary, which the notification center needs.
codesign --force -s "$sign" "$notify"
hud="$stage/libexec/SwarmHUD.app"
mkdir -p "$hud/Contents/MacOS"
cp "$bin_dir/SwarmHUD" "$hud/Contents/MacOS/SwarmHUD"
cp "$root/Resources/SwarmHUD-Info.plist" "$hud/Contents/Info.plist"
plutil -insert CFBundleShortVersionString -string "$version" "$hud/Contents/Info.plist"
"$root/Tools/hud-intents.sh" "$hud"
codesign --force -s "$sign" "$hud"
app="$stage/libexec/Swarm.app"
mkdir -p "$app/Contents/MacOS"
cp "$bin_dir/SwarmApp" "$app/Contents/MacOS/SwarmApp"
cp "$root/Resources/Swarm-Info.plist" "$app/Contents/Info.plist"
mkdir -p "$app/Contents/Resources"
rm -rf "$out/Swarm.iconset"
"$bin_dir/SwarmHUD" --app-icon "$out/Swarm.iconset"
iconutil -c icns "$out/Swarm.iconset" -o "$app/Contents/Resources/Swarm.icns"
plutil -insert CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
codesign --force -s "$sign" "$app"

cp "$bin_dir/SwarmName" "$stage/libexec/SwarmName"
codesign --force -s "$sign" "$stage/libexec/SwarmName"

tarball="$out/swarm-$version-macos-arm64.tar.gz"
tar -czf "$tarball" -C "$out" "swarm-$version"
print "==> $tarball"
