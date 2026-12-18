#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

if [[ $# != 3 ]]; then
    echo "Usage: $0 <locked release binary> <Cargo version> <output directory>" >&2
    exit 2
fi

# Keep the application's glibc baseline aligned with the documented desktop minimum.
# shellcheck disable=SC1091
source /etc/os-release
if [[ $ID != ubuntu || $VERSION_ID != 24.04 || $(uname -m) != x86_64 ]]; then
    echo 'Build the AppImage on Ubuntu 24.04 x86_64.' >&2
    exit 2
fi

binary=$(realpath -- "$1")
version=$2
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][A-Za-z0-9.+-]+)?$ ]]; then
    echo "Invalid Cargo version: $version" >&2
    exit 2
fi
mkdir -p -- "$3"
output=$(realpath -- "$3")
repo=$(git -C "$(dirname -- "$0")" rev-parse --show-toplevel)
export SOURCE_DATE_EPOCH
SOURCE_DATE_EPOCH=$(git -C "$repo" show -s --format=%ct HEAD)

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
appdir=$scratch/Santuri.AppDir
mkdir -p "$appdir/usr/lib"
tools=$scratch/tools
mkdir "$tools"

fetch() {
    local url=$1 checksum=$2 filename=${1##*/}
    curl -fsSL --retry 3 "$url" -o "$tools/$filename"
    (cd "$tools" && printf '%s  %s\n' "$checksum" "$filename" | sha256sum --check)
}

fetch 'https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage' \
    'ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0'
fetch 'https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64' \
    '2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d'
chmod +x "$tools/appimagetool-x86_64.AppImage"

install -Dm755 "$binary" "$appdir/usr/bin/santuri"
install -m755 "$repo/packaging/linux/AppRun" "$appdir/AppRun"
install -Dm644 "$repo/assets/santuri.desktop" "$appdir/usr/share/applications/santuri.desktop"
printf 'X-AppImage-Version=%s\n' "$version" >> "$appdir/usr/share/applications/santuri.desktop"
desktop-file-validate "$appdir/usr/share/applications/santuri.desktop"
ln -s usr/share/applications/santuri.desktop "$appdir/santuri.desktop"
icon_path=usr/share/icons/hicolor/scalable/apps/santuri.svg
mkdir -p "$appdir/${icon_path%/*}"
sed '1s!<svg !<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" color="#1B82C1" !' \
    "$repo/assets/icons/logo.svg" > "$appdir/$icon_path"
ln -s "$icon_path" "$appdir/santuri.svg"
ln -s santuri.svg "$appdir/.DirIcon"

notices=$appdir/usr/share/licenses/santuri
mkdir -p "$notices" "$appdir/usr/share/fonts/santuri"
install -m644 "$repo/LICENSE-APACHE" "$repo/LICENSE-GPL-3.0" "$repo"/assets/fonts/*-OFL.txt "$notices/"
install -m644 "$repo"/assets/fonts/*.ttf "$appdir/usr/share/fonts/santuri/"

# Bundle the X11 keyboard extension libraries. Use the host's core XCB,
# xkbcommon and graphics stack so the compositor and drivers use host libraries.
# RUNPATH confines the bundled libraries to Santuri, including on AppRun launches.
loader_origin=\$ORIGIN
for entry in libxkbcommon-x11-0:libxkbcommon-x11.so.0 libxcb-xkb1:libxcb-xkb.so.1; do
    package=${entry%:*}
    soname=${entry#*:}
    install -m755 "/usr/lib/x86_64-linux-gnu/$soname" "$appdir/usr/lib/$soname"
    install -Dm644 "/usr/share/doc/$package/copyright" "$notices/$package/copyright"
    patchelf --set-rpath "$loader_origin" "$appdir/usr/lib/$soname"
done
patchelf --set-rpath "$loader_origin/../lib" "$appdir/usr/bin/santuri"

filename=Santuri-${version}-x86_64.AppImage
(
    cd "$scratch"
    env -u VERSION ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tools/appimagetool-x86_64.AppImage" \
        --runtime-file "$tools/runtime-x86_64" "$appdir" "$filename"
    chmod +x "$filename"
    "./$filename" --appimage-extract >/dev/null
    cmp "$appdir/AppRun" squashfs-root/AppRun
    cmp "$appdir/usr/bin/santuri" squashfs-root/usr/bin/santuri
    cmp "$appdir/santuri.desktop" squashfs-root/santuri.desktop
    grep -Fqx "X-AppImage-Version=$version" squashfs-root/santuri.desktop
    cmp "$appdir/santuri.svg" squashfs-root/.DirIcon
    dependencies=$(env -u LD_LIBRARY_PATH ldd squashfs-root/usr/bin/santuri)
    printf '%s\n' "$dependencies"
    if [[ $dependencies == *'not found'* ]]; then
        echo 'The extracted application has an unresolved shared library.' >&2
        exit 1
    fi
    grep -Eq 'libxkbcommon-x11\.so\.0 => .*/squashfs-root/usr/bin/\.\./lib/' <<< "$dependencies"
    grep -Eq 'libxcb-xkb\.so\.1 => .*/squashfs-root/usr/(bin/\.\./)?lib/' <<< "$dependencies"
    sha256sum "$filename" > "$filename.sha256"
    sha256sum --check "$filename.sha256"
)
install -m755 "$scratch/$filename" "$output/$filename"
install -m644 "$scratch/$filename.sha256" "$output/$filename.sha256"
