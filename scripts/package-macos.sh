#!/usr/bin/env bash
set -euo pipefail

# Build on macOS for the host Rust architecture.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
[[ $(uname -s) == Darwin ]] || { echo 'macOS is required.' >&2; exit 1; }
for tool in cargo rustc python3 sips iconutil ditto shasum plutil codesign hdiutil; do
    command -v "$tool" >/dev/null || { echo "Required command not found: $tool" >&2; exit 1; }
done
[[ -f backends/NyaScrapingCore/Cargo.toml ]] || {
    echo 'Missing backend submodule. Run: git submodule update --init --recursive' >&2
    exit 1
}
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(printf '%s' "$metadata" | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "nya-scraping"))')
target_dir=$(printf '%s' "$metadata" | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
target=$(rustc -vV | sed -n 's/^host: //p')
[[ $target == *-apple-darwin ]] || { echo 'A macOS Rust host toolchain is required.' >&2; exit 1; }
cargo build --locked --release -p nya-scraping --target "$target"

output_dir="$repo_root/build/packages"
mkdir -p "$output_dir"
staging=$(mktemp -d "${TMPDIR:-/tmp}/nya-package.XXXXXXXX")
trap 'rm -rf "$staging"' EXIT
name="NyaScraping-$version-macos-$target"
package="$staging/$name"
app="$package/NyaScraping.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target_dir/$target/release/nya-scraping" "$app/Contents/MacOS/nya-scraping"
chmod 755 "$app/Contents/MacOS/nya-scraping"
cp LICENSE "$package/LICENSE"

# Crop the source to a square before scaling, so the icon is not distorted.
iconset="$staging/AppIcon.iconset"
mkdir -p "$iconset"
sips -c 1024 1024 apps/desktop/assets/icon.png --out "$staging/icon.png" >/dev/null
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$staging/icon.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$staging/icon.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>nya-scraping</string>
<key>CFBundleIdentifier</key><string>com.nyascraping.desktop</string>
<key>CFBundleName</key><string>NyaScraping</string>
<key>CFBundleDisplayName</key><string>NyaScraping</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >/dev/null
# Seal the entire bundle; the linker's ad-hoc signature covers only the binary.
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
# A disk image preserves Unix executable permissions when installed with Finder.
image="$output_dir/$name.dmg"
hdiutil create -quiet -fs HFS+ -format UDZO -volname NyaScraping -srcfolder "$package" "$staging/$name.dmg"
mv -f "$staging/$name.dmg" "$image"
archive="$output_dir/$name.zip"
# Create a fresh archive so an older ZIP cannot retain stale files.
ditto -c -k --sequesterRsrc --keepParent "$package" "$staging/$name.zip"
mv -f "$staging/$name.zip" "$archive"
(cd "$output_dir" && shasum -a 256 "$name.zip") > "$archive.sha256"
(cd "$output_dir" && shasum -a 256 "$name.dmg") > "$image.sha256"
printf 'Packages created: %s\n                  %s\nChecksums: %s.sha256 and %s.sha256\n' "$image" "$archive" "$image" "$archive"
