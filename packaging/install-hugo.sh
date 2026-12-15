#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
    echo "Usage on Linux x86_64: $0 <directory for hugo>" >&2
    exit 2
fi

version=0.170.0
archive=hugo_${version}_linux-amd64.tar.gz
checksum=0930754ec22ad2dd1a252f8c31a5e57faccc9d15f1c3d381ddafcb96eeb8aef0
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT

curl -fsSL --retry 3 "https://github.com/gohugoio/hugo/releases/download/v${version}/${archive}" -o "$scratch/$archive"
(cd "$scratch" && printf '%s  %s\n' "$checksum" "$archive" | sha256sum --check)
tar -xzf "$scratch/$archive" -C "$scratch" hugo
install -Dm755 "$scratch/hugo" "$1/hugo"
"$1/hugo" version
