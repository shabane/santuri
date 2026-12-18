# Santuri

Minimalist distraction-free Hugo markdown editor. A native, GPU-accelerated desktop app (Rust + [GPUI](https://gpui.rs)) for writing Hugo posts: open a Hugo site folder, browse its configured content folders, write in a calm centered canvas with auto-save, tweak front matter in a slide-over drawer, and preview via `hugo server`.

## Linux AppImage

Download the x86_64 AppImage and matching `.sha256` file from the [Linux AppImage workflow](https://github.com/shabane/santuri/actions/workflows/release-appimage.yml) run for your version tag. Santuri targets Ubuntu 24.04 LTS and Manjaro desktops with Wayland or X11, a working Vulkan driver, fontconfig, and the desktop's XDG portal and `xdg-open` for the file picker and preview. Install FUSE 2 support for a mounted launch or use the extraction instructions below.

```sh
# Substitute the downloaded version.
version=0.2.5
app="Santuri-$version-x86_64.AppImage"
sha256sum --check "$app.sha256"
chmod +x "$app"
"./$app"
```

A project path can follow the AppImage name. From the window, press `Ctrl+O` and choose the folder that contains your Hugo configuration. Pick a post and start writing. Santuri saves as you work. Open **Post Settings** to edit the draft flag and other front matter. The eye button opens Live Preview for the current post.

For preview, install your site's required `hugo` version and any theme tools such as Dart Sass. Put them on the `PATH` of the process that launches Santuri. Editing and saving a conventional local project work with Hugo absent. [Hugo on Linux](https://gohugo.io/installation/linux/)

On systems without FUSE support, extract the package in an empty directory and launch the extracted copy. [AppImage extraction](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)

```sh
"./$app" --appimage-extract
./squashfs-root/AppRun /path/to/your/hugo-site
```

## Run from source

Install Rust stable and the platform build dependencies for GPUI. Then use `cargo run --locked -- demo-site` from the repository root, or replace `demo-site` with the path to your Hugo site. The checked-in demo uses a small fixture theme. [GPUI installation](https://gpui.rs/docs/)

## Writing and preview

- Santuri reads Hugo's effective development configuration, shows separate language roots, and creates standalone Markdown drafts or Hugo Page Bundles.
- Open several posts or source files in tabs from the content tree or project search. Switching tabs saves pending post edits and keeps each post's editing position and undo history.
- Auto-save starts after 200 ms without edits or after 750 ms of continuous pending edits. The **Saved** indicator reflects the latest version on disk. If another program edits the same file, Santuri keeps your changes available and offers **Save a Copy** and **Reload from Disk**.
- The editor supports mixed Persian and English, formatting, an outline, Find and Replace in the open post, and search by file or folder name in the content tree. Import images as linked previews and files as Markdown attachments. Santuri copies them to the Page Bundle or site static folder.
- **Post Settings** includes separate **Tags** and **Categories** fields, the **Draft** switch, and **Edit Front Matter** for YAML or TOML. Body edits preserve the existing front matter.
- Live Preview saves the current post, resolves its local Hugo URL, and opens it in your browser. The preview server stops when you switch projects or close Santuri.
- Project search includes file and folder names, paths, and UTF-8 text up to 4 MiB per file, including the open post's unsaved edits. It covers Hugo configuration, templates, data, and assets. Generated Hugo output, Git internals, and `node_modules` are skipped. A body match opens the post at the matching line. Other text files open in a read-only source view and binary files open with the system's default app.

| Shortcut | Action |
| --- | --- |
| `Ctrl/⌘+O` | Open project |
| `Ctrl/⌘+P` | Quick Open a post |
| `Ctrl/⌘+Shift+O` | Focus the outline. Use the arrow keys to select a heading and `Enter` to jump. |
| `Ctrl/⌘+F` | Find in the open post |
| `Ctrl+H` (Linux and Windows), `⌘+Option+F` (macOS) | Replace in the open post |
| `Ctrl/⌘+Shift+F` | Find content files and folders by name or path |
| `Ctrl/⌘+K` | Search names, paths, and text across the Hugo project |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Switch to the next or previous open file |
| `Ctrl/⌘+W` | Close the active file tab |
| `Ctrl/⌘+S` | Save now |
| `Ctrl/⌘+B`, `Ctrl/⌘+I`, `Ctrl/⌘+Z` | Bold, italic, undo |
| `Shift+Enter` or `Ctrl/⌘+Enter` | Insert a line break within a paragraph or blockquote |

The [release verification guide](docs/release-verification.md) covers the AppImage build and the desktop checklist with clean upstream themes.

## Project structure

```text
src/
  main.rs            # entry point, window + app state wiring
  theme.rs           # dark-mode palette
  hugo/              # Hugo integration (no UI)
    project.rs       # site discovery, effective Hugo configuration, content trees
    frontmatter.rs   # YAML/TOML front matter parsing and source edits
    document.rs      # open-file model
    server.rs        # local Hugo process and post URLs
  ui/                # GPUI components
    top_bar.rs       # slim navigation bar
    sidebar.rs       # collapsible content/ tree + drafts + new post
    editor.rs        # centered canvas, selection, undo/redo
    floating_toolbar.rs
    inline_inserter.rs
    settings_drawer.rs
    text_field.rs
    icons.rs         # SVG icon loading/tinting
demo-site/           # fixture Hugo site (stub PaperMod theme) for dev + tests
assets/icons/        # Lucide-style SVG icons + logo
docs/                # ADR.md (architecture decisions), todo.md (roadmap)
```

See `docs/ADR.md` for the key design decisions and `docs/todo.md` for the full roadmap.

## License

Santuri's source code is available under either the [Apache License 2.0](LICENSE-APACHE) or the [GNU General Public License version 3](LICENSE-GPL-3.0), at your option. Third-party components retain their own licenses.
