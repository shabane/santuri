# Architecture Decision Records (ADR)

## ADR-001: UI Framework & Styling (GPUI)
- **Decision:** Use `zed-industries/gpui` for native, GPU-accelerated desktop UI.
- **Styling:** Dark mode minimalist aesthetic (`#1E1E1E` canvas, `#171717` sidebar, `#2A2A2A` dividers, `#E5E5E5` text, `#6E6E6E` muted, `#1B82C1` primary accent).
- **Constraint:** Check the exact `gpui` crate version and API in `Cargo.toml` before writing UI code (e.g., `Entity<T>`, `Render`, `Context<Self>`). Keep components modular under `src/ui/`.

## ADR-002: Dynamic Hugo Project & Theme Detection
- **Decision:** On opening a directory, parse `hugo.toml` / `config.toml` / `config.yaml` to detect the active theme and site settings.
- **Directory Tree:** Dynamically scan `content/` recursively to build the collapsible left sidebar (supporting `Drafts` filter and folders like `posts/`, `projects/`).
- **Dynamic Front Matter:** Inspect `archetypes/default.md` and existing posts to infer theme-specific Front Matter fields (TOML `+++` or YAML `---`), and render them dynamically in the right-hand Settings Drawer.
- **Asset Handling:** Detect whether the post is a Page Bundle (`index.md` inside a folder) or a standalone `.md` file to save inserted images in the right path (bundle folder vs `static/images/`).

## ADR-003: Live Theme Preview Strategy
- **Decision:** Spawn `hugo server -D` as a managed background child process (`std::process::Command`) when a project is loaded, capturing its local URL (default `http://localhost:1313`) and killing it cleanly on app exit.
- **Why:** GPUI does not have a native embedded WebView out of the box. For MVP, the "Live Preview" (eye icon) button will open/focus the live URL in the system browser (or a lightweight native Markdown preview pane inside GPUI) rather than fighting complex native WebView embedding.

## ADR-004: Editor Core & UX
- **Decision:** Single-column centered writing canvas with borderless title and body inputs. Match Stitch's maximum width of 840px in writing mode and 720px with a panel open. Debounce auto-save for 500ms and save pending edits before opening another post, creating a post, or closing the window.
- **Contextual UI:**
  1. **Floating Selection Toolbar:** Appears above selected text (`#F3F3F3` background, dark icons: Bold, Italic, Link, H1, H2, List, Inline Code, Quote).
  2. **Inline `+` Inserter:** Appears on empty lines; expands horizontally to insert Image, Code Block, or Divider.
