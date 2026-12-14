# Santuri

Minimalist distraction-free Hugo markdown editor. A native, GPU-accelerated desktop app (Rust + [GPUI](https://gpui.rs)) for writing Hugo posts: open a Hugo site folder, browse its `content/` tree, write in a calm centered canvas with auto-save, tweak front matter in a slide-over drawer, and preview via `hugo server`.

## Prerequisites

- Rust stable toolchain (`rustc` / `cargo`). MSRV is declared as 1.89 in `Cargo.toml`.
- A `hugo` binary on your `PATH` for Live Preview (`hugo server -D`). The editor itself works without it, but preview needs it.
- Linux: Wayland and/or X11 system dependencies for GPUI (fontconfig, clang, Mesa/OpenGL-type libraries, etc.). See the Installation section at <https://gpui.rs/docs/> for the current list — install those before building.
- macOS / Windows: supported on a best-effort basis (see CI below); day-to-day development targets Linux.

## Quickstart

```sh
# From the repo root, open the bundled fixture site:
cargo run -- demo-site

# Or open any Hugo site folder:
cargo run -- /path/to/your/hugo-site
```

Then:

1. Pick a post in the sidebar, or right-click a folder (including `content/`) to create a Markdown file or subfolder there.
2. Write — the document auto-saves ~500 ms after you stop typing (watch the Saved / Saving… indicator in the top bar).
3. Click the sliders icon to edit front matter (slug, tags, draft, cover image, theme fields).
4. Click the eye icon for Live Preview (runs `hugo server -D`, opens `http://localhost:1313` in your browser).
5. Click **Publish** (sets `draft = false` and saves).

Useful shortcuts: `Ctrl/⌘+S` save now · `Ctrl/⌘+B` bold · `Ctrl/⌘+I` italic · `Ctrl/⌘+\`` toggle sidebar · `Ctrl/⌘+Z` / `Ctrl/⌘+Shift+Z` undo / redo.

## Features (mapped to `docs/todo.md`)

- **Phase 1 — App shell:** GPUI window with dark theme palette and a slim top navigation bar (sidebar toggle, project/theme pill, auto-save status, preview + settings icons, Publish button).
- **Phase 2 — Hugo core & sidebar:** detects `hugo.toml` / `config.*`, extracts the theme name, scans the `content/` tree; collapsible left sidebar with Drafts filter and folder actions for creating Markdown files and directories; YAML/TOML front-matter parse + serialize that preserves unknown fields.
- **Phase 3 — Writing canvas & auto-save:** centered borderless Title + Markdown Body canvas with 500 ms debounced auto-save and Saved / Saving… status.
- **Phase 4 — Floating toolbar & inserter:** selection-anchored formatting toolbar (bold, italic, link, headings, list, code, quote) and an empty-line `+` inserter for images (auto-copied into page bundles or `static/`), code blocks, and dividers.
- **Phase 5 — Settings drawer:** slide-over drawer with cover-image picker, slug, meta description, tags/categories pills, draft toggle, plus auto-detected theme-specific fields.
- **Phase 6 — Live server & polish:** managed `hugo server -D` child process with clean shutdown, Live Preview + Publish wiring, keyboard shortcuts; SVG icon set, mouse selection with real hit-testing, undo/redo stack, live `content/` watcher that never clobbers dirty buffers; 6 front-matter round-trip unit tests and a `demo-site/` fixture verified against a real `hugo server` (HTTP 200).

## Project structure

```text
src/
  main.rs            # entry point, window + app state wiring
  theme.rs           # dark-mode palette
  hugo/              # Hugo integration (no UI)
    project.rs       # site detection, theme name, content/ tree scan
    frontmatter.rs   # YAML/TOML front-matter parse + serialize
    document.rs      # open-file model
    server.rs        # `hugo server -D` child-process lifecycle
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

Licensed under the Apache License, Version 2.0. See `LICENSE-APACHE` for the full text.
