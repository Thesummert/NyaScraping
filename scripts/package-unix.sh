#!/usr/bin/env bash
set -euo pipefail

# Run on the platform being packaged; the resulting binary uses the host architecture.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
case "$(uname -s)" in
    Darwin) exec "$repo_root/scripts/package-macos.sh" "$@" ;;
    Linux) platform=linux ;;
    *) echo "This script requires macOS or Linux." >&2; exit 1 ;;
esac
command -v python3 >/dev/null || { echo "python3 is required." >&2; exit 1; }
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(printf '%s' "$metadata" | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "nya-scraping"))')
target_dir=$(printf '%s' "$metadata" | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
target=$(rustc -vV | sed -n 's/^host: //p')
[ -n "$target" ] || { echo "Could not determine Rust host target." >&2; exit 1; }
cargo build --locked --release -p nya-scraping --target "$target"
output_dir="$repo_root/build/packages"
mkdir -p "$output_dir"
staging=$(mktemp -d "${TMPDIR:-/tmp}/nya-package.XXXXXXXX")
trap 'rm -rf "$staging"' EXIT
name="NyaScraping-$version-$platform-$target"

package="$staging/$name"
mkdir -p "$package/bin" "$package/share/applications" "$package/share/pixmaps"
cp "$target_dir/$target/release/nya-scraping" "$package/bin/nya-scraping"
cp LICENSE "$package/LICENSE"
cp apps/desktop/assets/icon.png "$package/share/pixmaps/nya-scraping.png"
cat > "$package/share/applications/nya-scraping.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=NyaScraping
Comment=Embedded Debug Studio
Exec=nya-scraping
Icon=nya-scraping
Terminal=false
Categories=Development;Debugger;
DESKTOP
archive="$output_dir/$name.tar.gz"
tar -C "$staging" -czf "$archive" "$name"
printf 'Package created: %s\n' "$archive"
