#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "Usage: $0 <empty smoke-test directory>" >&2
    exit 2
fi

mkdir -p -- "$1"
root=$(realpath -- "$1")
if [[ -n $(find "$root" -mindepth 1 -maxdepth 1 -print -quit) ]]; then
    echo "Use a fresh directory for the smoke fixtures: $root" >&2
    exit 2
fi

scripts=$(cd -- "$(dirname -- "$0")" && pwd -P)
papermod=e7295f36c2a2746245332ee57c06ff99afb64e98
docsy=8d38d5f12c3a65c31bfb1ae4f6c4fbb05bad0569
sass_version=1.109.0
sass_archive=dart-sass-${sass_version}-linux-x64.tar.gz
sass_checksum=0dfa237edc701f59aaaf2799a649ae7cf8f216b05b15fd52dc980fd2ab2910e8
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT

mkdir -p "$root/tools/restricted" "$root/papermod/themes/PaperMod" "$root/docsy/themes/docsy"
"$scripts/install-hugo.sh" "$root/tools/hugo"
ln -s "$(command -v readlink)" "$root/tools/restricted/readlink"

curl -fsSL --retry 3 "https://github.com/sass/dart-sass/releases/download/${sass_version}/${sass_archive}" -o "$scratch/$sass_archive"
(cd "$scratch" && printf '%s  %s\n' "$sass_checksum" "$sass_archive" | sha256sum --check)
tar -xzf "$scratch/$sass_archive" -C "$root/tools"

curl -fsSL --retry 3 "https://codeload.github.com/adityatelange/hugo-PaperMod/tar.gz/$papermod" -o "$scratch/papermod.tar.gz"
tar -xzf "$scratch/papermod.tar.gz" --strip-components=1 -C "$root/papermod/themes/PaperMod"
curl -fsSL --retry 3 "https://codeload.github.com/google/docsy/tar.gz/$docsy" -o "$scratch/docsy.tar.gz"
tar -xzf "$scratch/docsy.tar.gz" --strip-components=2 -C "$root/docsy/themes/docsy" "docsy-$docsy/theme"
npm ci --prefix "$root/docsy/themes/docsy" --ignore-scripts --omit=dev --omit=peer --no-audit --no-fund

mkdir -p "$root/papermod"/{config/_default,config/development,articles-dev/posts,persian/posts,static}
cat > "$root/papermod/config/_default/hugo.toml" <<'TOML'
baseURL = 'https://example.invalid/santuri-smoke/'
title = 'Santuri PaperMod smoke'
theme = 'PaperMod'
defaultContentLanguage = 'en'

[languages.en]
label = 'English'
contentDir = 'articles'
weight = 1

[languages.fa]
label = 'فارسی'
direction = 'rtl'
contentDir = 'persian'
weight = 2
TOML
cat > "$root/papermod/config/development/hugo.toml" <<'TOML'
[languages.en]
contentDir = 'articles-dev'
TOML
cat > "$root/papermod/persian/posts/seed.fa.md" <<'MARKDOWN'
---
title: 'نوشته آزمایشی'
draft: true
---

این نوشته برای بررسی پیش‌نمایش است.
MARKDOWN

mkdir -p "$root/docsy/content/blog" "$root/docsy/static"
cat > "$root/docsy/hugo.toml" <<'TOML'
baseURL = 'https://example.invalid/santuri-smoke/'
title = 'Santuri Docsy smoke'
theme = 'docsy'

[build]
useResourceCacheWhen = 'never'
TOML

mkdir -p "$root/offline/content/posts" "$root/broken/content/posts" "$root/broken/themes/broken-theme/layouts"
cat > "$root/offline/hugo.toml" <<'TOML'
baseURL = 'https://example.invalid/'
title = 'Santuri offline smoke'
TOML
cp "$root/offline/hugo.toml" "$root/broken/hugo.toml"
printf "theme = 'broken-theme'\n" >> "$root/broken/hugo.toml"
printf '{{ deliberately-incomplete-template\n' > "$root/broken/themes/broken-theme/layouts/single.html"

for site in papermod docsy; do
    mkdir -p "$root/$site/archetypes"
    cat > "$root/$site/archetypes/default.md" <<'MARKDOWN'
---
title: '{{ replace .Name "-" " " | title }}'
draft: true
description: 'Keep my quotes' # Keep my comment
params:
  releaseMarker: preserved
---
MARKDOWN
done

for content in papermod/articles-dev/posts docsy/content/blog offline/content/posts broken/content/posts; do
    cat > "$root/$content/seed.md" <<'MARKDOWN'
---
title: 'Smoke seed'
draft: true
url: '/seed-route/'
description: 'Keep my quotes' # Keep my comment
params:
  releaseMarker: preserved
---

Mixed text for a draft. سلام دنیا! Keep the English words next to the Persian words.
MARKDOWN
done

mkdir "$root/media"
base64 --decode > "$root/media/نمونه تصویر.png" <<'BASE64'
iVBORw0KGgoAAAANSUhEUgAAAGAAAABACAIAAABqVuVZAAAAh0lEQVR42u3aMQ0AIAwEwPrADNrQ
hAEUYaEaOlIu+fmT3vhp3D1LGeuU8np/AAIECBAgQIAAAQIECBAgQIAANQP67eBqPyBAgAABAgQI
ECBAgAABAgQIUDcgg5lFERAgQIAAAQIECBAgQIAAAQLkP8hgZlEEBAgQIECAAAECBAgQIECAALUF
St+cDkq/cwj4AAAAAElFTkSuQmCC
BASE64
printf 'Santuri smoke-test attachment\n' > "$root/media/یادداشت test.txt"

{
    printf 'PaperMod %s\nDocsy v0.17.0 %s\n' "$papermod" "$docsy"
    "$root/tools/hugo/hugo" version
    printf 'Dart Sass %s\nNode.js %s\nnpm %s\n' \
        "$("$root/tools/dart-sass/sass" --version)" "$(node --version)" "$(npm --version)"
} | tee "$root/tool-versions.txt"
printf 'Smoke fixtures ready in %s\n' "$root"
