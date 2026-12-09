#!/usr/bin/env bash
# Construit le binaire optimisé et l'archive de distribution.
#
#   scripts/release.sh [cible]   ex. x86_64-unknown-linux-gnu (défaut : machine locale)
#
# Résultat dans dist/ : pgadmin4-tui-<version>-<cible>.tar.gz et son .sha256.
# Les templates SQL sont intégrés au binaire : l'archive se suffit à elle-même.
set -euo pipefail
cd "$(dirname "$0")/.."
target=${1:-$(rustc -vV | sed -n 's/^host: //p')}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="pgadmin4-tui-$version-$target"

cargo build --release --locked --target "$target"

rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "target/$target/release/pgadmin4-tui" README.md NOTICE "dist/$name/"
[ -f LICENSE ] && cp LICENSE "dist/$name/"
tar -C dist -czf "dist/$name.tar.gz" "$name"
rm -rf "dist/$name"
(cd dist && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
echo "dist/$name.tar.gz"
