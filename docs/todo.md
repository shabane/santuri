# Implementation Roadmap

## Phase 1: Project Bootstrap & Shell
- [x] Initialize Cargo workspace/binary with `gpui`, `serde`, `toml`, `serde_yaml`, `walkdir`, `notify`.
- [x] Create basic GPUI window with dark theme palette (`src/theme.rs`).
- [x] Implement the Slim Top Navigation Bar (sidebar toggle, project/theme pill, auto-save status, preview icon, settings icon, Publish button).
- [x] Verify `cargo check` and `cargo run` render the empty shell cleanly.

## Phase 2: Hugo Core & Dynamic Sidebar
- [x] Implement `src/hugo/project.rs`: detect `hugo.toml`/`config.*`, extract theme name, scan `content/` tree.
- [x] Implement `src/hugo/frontmatter.rs`: parse & serialize YAML/TOML front matter without losing unknown fields.
- [x] Build the Collapsible Left Sidebar (`src/ui/sidebar.rs`) displaying Drafts and the dynamic `content/` tree + "+ New Post" action.

## Phase 3: Minimalist Writing Canvas & Auto-Save
- [x] Build the centered writing canvas (`src/ui/editor.rs`) with borderless Title input and Markdown Body editor.
- [x] Connect editor state to the selected `.md` file with 500ms debounced auto-save and "Saved" / "Saving..." status indicator.

## Phase 4: Contextual Floating Toolbar & Inline Inserter
- [x] Implement text selection tracking and the light-gray (`#F3F3F3`) Floating Toolbar above selected text (applying Markdown syntax wrappers).
- [x] Implement the empty-line circular `+` button that expands horizontally into Image (file picker + auto-copy to bundle/`static`), Code Block, and Divider actions.

## Phase 5: Dynamic Front Matter Settings Drawer
- [x] Build the slide-over right Settings Drawer (`src/ui/settings_drawer.rs`) triggered by the sliders icon.
- [x] Populate fields dynamically: Cover Image picker, Slug, Meta Description, Tags/Categories pills, Draft toggle, plus any extra detected theme fields.

## Phase 6: Hugo Live Server & Polish
- [x] Implement `src/hugo/server.rs` to spawn and cleanly terminate `hugo server -D` in the background.
- [x] Wire the Live Preview (eye icon) button and Publish button (sets `draft = false` and saves).
- [x] Add keyboard shortcuts (`Cmd/Ctrl+S`, `Cmd/Ctrl+B`, `Cmd/Ctrl+I`, `Cmd/Ctrl+\` for sidebar).

## Polish (post-Phase 6, all done)
- [x] SVG icons: `assets/icons/*.svg` (Lucide-style, `currentColor`) rendered via `svg().data(include_str!…)` tinting in `src/ui/icons.rs`; all text glyphs replaced (toolbar keeps Stitch's B/I/T/t letters).
- [x] Mouse selection with real hit-testing: per-row custom `BodyRow` element (`src/ui/editor.rs`) records `(bounds, ShapedLine)` at paint; click/drag/shift-click map window-x → char column via `closest_index_for_x`; word-wrap computed from `viewport_size`.
- [x] Undo/redo: 100-entry snapshot stack, keystroke coalescing (2s), structural checkpoints; `Cmd/Ctrl+Z`, `Cmd/Ctrl+Shift+Z`.
- [x] Live `content/` watcher (`notify` thread + 2s poll): rescans sidebar, silently reloads the open file when clean, never clobbers dirty buffers.
- [x] Render wrap cache: per-line row ranges re-shaped only when buffer or width changes (`content_rev`).
- [x] IME/compose input: `EntityInputHandler` for `Editor` (title + body line) and `TextField`, marked-text underline, routed through checkpoint/autosave.
- [x] Error surfacing: dismissible notice banner (`src/ui/notice.rs`); `HugoServer::start` returns `Result` with human messages; save failures reported, never silent.
- [x] Accessibility: `Role` + `aria_label` on all buttons/toggles/alerts (top bar, sidebar, drawer, toolbar, inserter, notices).
- [x] Packaging: `Cargo.toml` metadata + `[profile.release]`, README, LICENSE-APACHE, `assets/santuri.desktop`, CI workflow (ubuntu/macos/windows check+test+build). Note: replace `repository` placeholder + LICENSE holder; macOS/Windows need manual GUI smoke tests.
- [x] Unit tests: 6 front-matter round-trip tests (`cargo test`), demo-site fixture with stub PaperMod theme verified against real `hugo server` (HTTP 200).
- [x] Bugfix round (from live screenshot review): toolbar chip no longer stretches (`self_start`); SVG icons get explicit `text_color` (GPUI only paints `Svg` with its own text color); TOML keeps document key order (`preserve_order` feature + regression test); mixed `+++/---` delimiters rejected; `open_file`/`save` failures surface as notices; editor canvas + sidebar tree scroll with pinned `+ New Post`; multi-line wrap-selection reselects the true end position; title placeholder renders muted; drawer fields paste with Ctrl/Cmd+V and shape at MONO_SIZE.
- [x] Icon parse regression test (`usvg` dev-dep, `ui::icons::tests::all_icons_parse`): 10 tests green total.
- [x] Double-typing fix: printable text arrives ONLY through `EntityInputHandler` (the official `input.rs` architecture); removed the `key_char` insert path from `Editor::handle_key` and `TextField::handle_key` which typed every character twice (Persian and Latin alike). Fixture restored.
- [x] Publish crash fix: `save_now` no longer calls `root.update` from inside an outer `root.update` (GPUI panics on nested same-entity updates: "cannot update X while it is already being updated"). It returns `Result`; refresh/notice happen at the caller level (`Root::publish`, autosave tick, manual save). Added `publish_round_trip` test.
- [x] Auto RTL: per-line base-direction detection (`is_rtl_line`, first-strong-char rule); RTL rows paint right-aligned (matching caret/selection/mouse mapping); left/right arrows follow visual direction on RTL lines while Home/End stay logical (verified by reading GPUI's focus/action model: Home = line start, End = line end, in both directions); wrapping measures painted extent so RTL lines wrap. Unit tests for detection + headless UI test (`#[gpui::test]` + `VisualTestContext::simulate_keystrokes`) proving End/Home land on logical ends in both directions: 14 tests green.
- [x] Visual RTL order: GPUI 0.3 `shape_line` lays glyphs in logical order (proven by headless test: `x_for_index` grows monotonically even for Persian), so `src/ui/bidi.rs` restores UAX#9 visual order — `unicode-bidi` visual runs + per-grapheme `ShapedLine::cursor` pieces painted left→right, caret/selection/mouse all go through the same piece map (`caret_x`/`byte_for_x`/`selection_quads`/`shaped_visual_pieces`). Wired into `BodyRow` and `TextField`; headless UI sweep for "سلام" now reads logical-end→start left→right, matching cosmic-text ground truth: 20 tests green.
- [x] WYSIWYG pass 1 (images + inline styles, always rendered): new `src/ui/markdown.rs` with source↔display mapping (`line_view`, `parse_image_block`, `resolve_image_path`); `**bold**`/`__`/`*italic*`/`_`/`~~strike~~`/`` `code` ``/`[text](url)` hide markers and paint styled runs (bold/italic via `Font::bold/italic`, link blue+underline, code background, strike); picture-only lines render as `img(Resource::Path)` (Contain, 280px) with alt caption + missing/remote placeholder, never as `![...](...)` source. Caret/selection/mouse map display→source so typing inside bold extends the markers and typing on a picture opens a paragraph below (picture preserved); arrows/Home/End clamp on picture lines; toolbar B/I still wraps source markers. Headless tests for bold mapping + image block + typing below picture: 29 tests green.
- [x] Toolbar placement: the floating chip used to dock at the top of the writing column (it predated selection geometry), so selecting text at the bottom showed the menu at the top. It now renders inline just above the first selected wrap row (`Editor::toolbar_anchor` from this frame's view/wrap caches; image lines anchor above the picture), so it always sits near the selection. Headless test `toolbar_anchors_to_selection_line`: 30 tests green.
- [x] Canvas scroll restore: wheel-over-text did nothing on long docs — the scroll container (flex row, `justify_center`) stretched the writing column to the viewport height via the default cross-axis stretch, so the layout measured no overflow (`scroll_max = 0` clamped every delta back to zero). The column now keeps its natural height (`.items_start()` on `editor-scroll`, horizontal centering untouched). `Editor` carries a `ScrollHandle` (`track_scroll`) for offset observability. Headless regression tests dispatching real `ScrollEvent`s (`wheel_scroll_moves_content`, plus a plain-div harness probe and a click-hit-test companion): 33 tests green.
- [x] Paint-geometry hardening: `shaped_visual_pieces` now measures piece advances from the real shaped pieces (cursor `.width()`) instead of `x_for_index` diffs, so paint positions always match the glyphs even if a multi-run shaping ever lays glyphs non-monotonically. Unit + headless geometry unchanged (30 tests green, zero warnings).
- [x] Real-engine RTL rendering (the big one): live traces of the production linux renderer (`CosmicTextSystem`) proved its `shape_line` already lays RTL glyphs in *visual* x positions (`x_for_index` decreases over Persian runs) while the test-bench `NoopTextSystem` fakes uniform increasing ones — so the earlier piece-reordering layer was re-ordering an already-correct layout and scattering glyphs, and byte-scan wrap slicing was cutting mid-word (corrupting text on type, seen live). `shaped_visual_pieces` now detects real-visual lines (any decreasing byte→x span) and paints the whole shaped line unmodified (`VisualPaint::raw`); caret/selection/hit geometry uses edge-exact grapheme tiles pinned to `[0, width]` (`edge_tiled_row` — Home lands on the true right edge, End on the left edge; regression unit test). RTL lines render as a single wrap row (no mid-word slicing) while LTR keeps normal wrapping: 34 tests green, zero warnings. Version 0.2.0.
