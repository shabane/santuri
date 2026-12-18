# Linux release verification

Run this checklist on the exact AppImage proposed for release. Record one clean Ubuntu 24.04 LTS desktop and one clean Manjaro desktop, with one Wayland session and one X11 session across the pair. Keep the existing Linux, macOS, and Windows CI matrix and the Linux Hugo integration job green for the tagged commit. [ADR-011](ADR.md#adr-011--verify-the-writing-workflow-before-v1) · [ADR-018](ADR.md#adr-018--ship-a-portable-linux-release)

## Build and stage the candidate

1. Set the intended version in `Cargo.toml` and `Cargo.lock`. Confirm the repository URL and that the package's license declaration matches the root `LICENSE` file.
2. Push the matching `v`-prefixed tag for the reviewed commit. The **Linux AppImage** workflow starts automatically. Download its artifact containing `Santuri-<version>-x86_64.AppImage` and its `.sha256` file. To rebuild an existing tag, dispatch the workflow with that tag.
3. Run `sha256sum --check Santuri-<version>-x86_64.AppImage.sha256` after downloading. The integrity check depends on the exact filename, so keep the two files in the same folder. Mark the AppImage executable before launching.
4. After the checks below pass, attach the same AppImage, checksum, and desktop test results to the release. Provide access to the AppImage's corresponding source alongside the download. The packaging workflow stores a workflow artifact with read-only repository permissions.

To rebuild locally from the same commit, use an x86_64 Ubuntu 24.04 environment and the same commands as the workflow. The Ubuntu release, Rust compiler, appimagetool and AppImage runtime are pinned. The runner and Ubuntu packages receive updates within that baseline, so record the workflow run or local package versions along with the artifact checksum.

```sh
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  build-essential ca-certificates clang curl desktop-file-utils file git jq \
  libfontconfig1-dev libwayland-dev libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev patchelf pkg-config
rustup toolchain install 1.100.1 --profile minimal
version=$(cargo +1.100.1 metadata --no-deps --format-version 1 --locked |
  jq -er '.packages[] | select(.name == "santuri") | .version')
cargo +1.100.1 build --locked --release --target x86_64-unknown-linux-gnu
packaging/linux/package-appimage.sh target/x86_64-unknown-linux-gnu/release/santuri "$version" /tmp/santuri-release
```

The package includes the application, its X11 keyboard extension libraries, desktop entry, icon, fonts, and license notices. The launcher preserves the working directory, arguments, and `PATH`. It uses the host desktop services, graphics drivers, font configuration, and core display libraries. [AppImage compatibility](https://docs.appimage.org/reference/best-practices.html)

## Prepare clean test sites

On each test desktop, create a fresh temporary directory. Use Node.js 26.13.1 and npm 12.2.2 to recreate the verified install of Docsy's locked Bootstrap and Font Awesome dependencies. Run these commands from a checkout of the tagged commit, then copy the AppImage and checksum into the temporary directory.

```sh
workspace=$(mktemp -d)
packaging/prepare-theme-smoke.sh "$workspace/sites"
```

The script installs checksum-verified Hugo 0.170.0 and Dart Sass 1.109.0 in the fixture directory. It fetches PaperMod at `e7295f36c2a2746245332ee57c06ff99afb64e98` and Docsy v0.17.0 at `8d38d5f12c3a65c31bfb1ae4f6c4fbb05bad0569`, and records the actual versions in `sites/tool-versions.txt`. PaperMod uses split configuration and separate English and Persian content trees. Docsy uses a conventional site layout and compiles its styles with standalone Sass. The `offline` and `broken` folders are independent projects. [PaperMod revision](https://github.com/adityatelange/hugo-PaperMod/tree/e7295f36c2a2746245332ee57c06ff99afb64e98) · [Docsy revision](https://github.com/google/docsy/tree/8d38d5f12c3a65c31bfb1ae4f6c4fbb05bad0569) · [Hugo Sass requirements](https://gohugo.io/functions/css/sass/)

Set `app` to the absolute path of the executable, then work from the temporary directory.

```sh
cd "$workspace"
version=1.0.0  # Substitute the candidate version.
app="$PWD/Santuri-$version-x86_64.AppImage"
chmod +x "$app"
sha256sum --check "${app##*/}.sha256"
```

## Desktop launch and offline writing

1. Start the download without a project argument. Confirm the application window and icon are visible, the editor fonts load, and `Ctrl+O` opens the desktop's project picker. Open one fixture using the picker. Also launch the package from the temporary directory with a relative fixture path.
2. Start a fresh instance with Hugo absent from its `PATH`. The `restricted` directory prepared by the fixture script contains the launcher's `readlink` command. Open the seed in `sites/offline`, edit it, wait for **Saved**, and check that the updated Markdown is on disk. Try Live Preview and check that the message tells the writer how to install Hugo.
3. Extract the same package and launch its `AppRun` from the temporary directory. Confirm it opens and saves the same project.

```sh
PATH="$PWD/sites/tools/restricted" "$app" sites/offline
"$app" --appimage-extract
PATH="$PWD/sites/tools/restricted" ./squashfs-root/AppRun sites/offline
```

## Writer workflow on both themes

Launch Santuri with the fixture tools on `PATH`. Repeat the workflow in PaperMod's English content root (`articles-dev/posts`) and Docsy's blog (`content/blog`). In PaperMod, also open the Persian seed and check its separate root and language label.

```sh
export PATH="$PWD/sites/tools/hugo:$PWD/sites/tools/dart-sass:$PATH"
"$app" sites/papermod
```

1. Open the seed draft and click Live Preview. Confirm the browser opens the draft at `/santuri-smoke/seed-route/` on the local server. Confirm the page contains **Smoke seed** and has the theme's styles. Keep the preview running while you edit.
2. Create a standalone draft `release-check.md` and a Page Bundle `bundle-check` from the section folder. Confirm the configured content directory, the bundle's `index.md`, and the saved draft flags. Open each draft and use Live Preview. Check that the browser opens the selected page and keeps `/santuri-smoke/` once. Compare to the matching row in `hugo list all --environment development --source sites/papermod` or `--source sites/docsy`.
3. In the standalone draft, type a long paragraph with repeated `سلام دنیا`, English words, punctuation, and a bolded match. Narrow the window until the paragraph wraps. Move the caret and extend or drag a selection across wrapped RTL lines and through a Persian–English boundary. Check the caret and selection stay with the intended characters. Use `Ctrl+F` to navigate matches and `Ctrl+H` to replace them. Confirm one Undo reverts the replacement and that bold markup survives.
4. Import `sites/media/نمونه تصویر.png` and `sites/media/یادداشت test.txt` into the standalone draft and bundle. Use the picker and a desktop drop across the two drafts. Check the original files remain available. On each rendered page, open the linked image and attachment and verify the HTTP responses and content. Check that saved Markdown points to the intended static or bundle files, including the names with spaces and Persian characters. Both fixtures start with the empty `static/` folder used in a standard Hugo scaffold. Repeat the first standalone import on a fresh project without a `static/` folder and record whether a running preview needs to be restarted before it serves the attachment.
5. Save a copy of the standalone draft's front matter header for comparison. Make a body-only change and confirm the header bytes are identical. Change the title in the editor and change the slug, tags, and draft status in **Post Settings**. Check that both draft status values reach disk, then leave the page a draft. Verify that `description: 'Keep my quotes' # Keep my comment` and `releaseMarker: preserved` are still present. Reopen the post and compare the title, settings, and Markdown to the on-disk file.
6. In the live preview, confirm the served page contains a new unique sentence from the saved editor after reload. Make the same check in the browser's network view or by fetching the browser's exact local URL with `curl --noproxy '*' -fsS`.

## Failure paths and process cleanup

1. Type a unique marker in one draft and immediately switch to another. Inspect the first file on disk and reopen it. The pending edit must survive the switch.
2. Start editing the seed, then atomically replace its open Markdown from another process with a version containing a different marker before the editor's next write. If needed, use two terminals or a timed `mv` to repeat the race. Check that Santuri surfaces the conflict and preserves both the external file and the unsaved editor text. Use **Save a Copy** outside the site and inspect both files. Preview must surface the blocked save while the conflict is active.
3. Launch with the supported Hugo and open `sites/broken`. Click Live Preview and confirm the build error identifies the broken template. Repeat on the Docsy fixture with only Hugo and `readlink` visible. The failure should identify the missing Dart Sass executable. Restart with the normal fixture tools on `PATH` and confirm Docsy previews again.

   ```sh
   env -u DART_SASS_BINARY PATH="$PWD/sites/tools/hugo:$PWD/sites/tools/restricted" "$app" sites/docsy
   ```

4. Start preview and record its local URL and listening Hugo PID. Switch to another project, then confirm the previous listener and PID are gone before starting a new preview. Start a new preview, quit the application, and check its listener and PID are gone as well.

## Release record

Keep these results with the exact artifact. An edit-loss, front matter, RTL editing, or core preview failure blocks release until the same check passes on a fresh fixture.

| Record | Value |
| --- | --- |
| Tag, commit, and AppImage SHA-256 | |
| CI run and AppImage workflow run | |
| Ubuntu release, session type, compositor, and driver | |
| Manjaro release, session type, compositor, and driver | |
| Hugo, Sass, Node.js, npm, and upstream theme revisions | Output from `sites/tool-versions.txt` |
| Icon, fonts, picker and standalone launch | Result on each desktop |
| No-Hugo editing and Live Preview message | Result on each desktop |
| PaperMod writer workflow, local URLs, and media checks | Result on each desktop |
| Docsy writer workflow, local URLs, and media checks | Result on each desktop |
| Save race, external conflict, broken theme and Sass diagnostics | Result on each desktop |
| Hugo shutdown and AppImage extraction | Result on each desktop |
