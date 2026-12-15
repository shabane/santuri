# Architecture Decision Records (ADR)

## Version 1 scope

Version 1 targets Hugo projects. Santuri preserves shortcode source in Markdown and relies on Hugo to render it in the site preview. Support for Astro, Jekyll, and other site generators, along with visual shortcode editing, can be considered after v1.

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
- **Update** · [ADR-005](#adr-005--preview-the-open-hugo-page) supersedes the 500 ms auto-save delay.
- **Contextual UI:**
  1. **Floating Selection Toolbar:** Appears above selected text (`#F3F3F3` background, dark icons: Bold, Italic, Link, H1, H2, List, Inline Code, Quote).
  2. **Inline `+` Inserter:** Appears on empty lines; expands horizontally to insert Image, Code Block, or Divider.

## ADR-005 — Preview the open Hugo page

**Status** · Accepted

### Context

The editor currently waits 500 ms after the last edit before saving. The eye button starts or reuses the Hugo preview server and opens the site home page. Writers want edits saved as they type and the eye button to open the post they are editing. Hugo determines the final URL from the site's configuration and front matter, including settings such as `slug`, custom permalinks, and language prefixes.

### Decision

- Every edit marks the Markdown document as pending auto-save. Use one resettable debounce timer and retain the latest revision. Start the save after 200 ms without edits or 750 ms after the first pending edit, whichever comes first. The 750 ms threshold makes the write eligible during continuous typing. An in-progress write can delay the next one until the worker is free.
- Save on a background worker with at most one write in flight per document. Reuse atomic replacement and the existing on-disk conflict checks. Report **Saved** only when the latest revision is on disk. Manual save, preview, opening or creating another post, switching projects, and closing the window skip the debounce and wait for the required save.
- Clicking the eye button waits for the revision visible at the time of the click, or a newer revision, to reach disk. If saving fails, show the save error and keep the editor buffer available. With a project open and no document selected, the button opens the site home page.
- Reuse the managed local `hugo server -D` from ADR-003. Resolve the file in the background using `hugo list all` with the preview server's project and configuration environment. Read the CSV by header, match its source path to the open file, and use the permalink's encoded request path with the preview server's actual local host and port. Keep Hugo's base path exactly once.
- Hugo renders and serves the HTML. Santuri opens the resolved URL in the system browser after the saved revision has been picked up by Hugo. With a running server, wait for the rebuild if needed. A successful response from an earlier build can still contain stale HTML. Bound the wait and surface a timeout if the updated preview is unavailable. Discard a pending result if the user switches projects or requests a different preview. Let Hugo's existing live reload refresh the opened page after subsequent edits.
- If Hugo cannot resolve or serve the page, show the cause in the preview notice. If the server is running, offer **Open Site Preview** as an explicit action.

### Trade-offs

The short debounce groups rapid edits into one disk write and reduces Hugo rebuilds. The maximum wait saves progress during uninterrupted typing. One pending revision and one in-flight write bound the backlog even when disk I/O is slow.

Each page preview adds a Hugo lookup before opening the browser. Resolving on demand keeps the mapping current when a writer changes `slug` or `url`. `--navigateToChanged` only navigates on live reload. The initial click needs the URL even when the file is already saved. [Hugo content listing](https://gohugo.io/commands/hugo_list_all/) · [Hugo server options](https://gohugo.io/commands/hugo_server/)

### Acceptance criteria

- A burst of edits within the debounce window produces one save. During continuous typing the maximum wait triggers periodic saves. With slow I/O, writes remain serial and the latest pending revision eventually reaches disk. **Saved** appears only after that write succeeds.
- Clicking preview or switching posts before the debounce expires saves the pending revision without waiting for the timer.
- A standalone post and a draft in a Page Bundle each open directly on the first click and when the same server is already running.
- A click immediately after editing opens the updated HTML even when the previous build still responds successfully at the same URL. Changing the post's slug or permalink opens its new URL. A site base path, an encoded filename or slug, and a fallback server port all resolve to the correct page.
- A save conflict leaves edits in the editor and shows the save error. A missing page shows the preview notice with the site link when available. An old request cannot open a page after switching projects.

### Feasibility check

A temporary Hugo site used `articles/` as its content directory, `/blog/` as its base path, and a draft Page Bundle with a custom permalink. The path from `hugo list all` returned HTTP 200 on the local `hugo server -D` and contained the draft text. A separate fixture confirmed that a running Hugo server served updated text at the same URL after an atomic replacement of the Markdown file.

## ADR-006 — Recover edits after an external save conflict

**Status** · Accepted

### Context

Santuri compares the file on disk with the version it opened or last saved. When an external edit conflicts with unsaved changes, the save is blocked and the editor keeps the unsaved text. The writer needs a way to preserve that text and resume working on the original file.

### Decision

- On an external modification conflict, pause writes to the original and keep the current editor contents. Show a persistent conflict notice with **Save a Copy** and **Reload from Disk**. Preview and publish continue to report the blocked original save.
- **Save a Copy** writes the editor's current Markdown, including front matter, to a new file using atomic creation that refuses an existing destination. Use a save picker so the writer can choose a location, including outside the site's content tree. After success, show the copy path. Keep the original file selected, its editor contents visible, and the conflict notice available.
- **Reload from Disk** reads the latest original into the editor and resumes auto-save after a successful reload. Ask before replacing edits that have changed since the last successful copy or have never been copied. If reading or parsing the original fails, keep the current editor contents and show the error.
- Record the exact revision written to a copy. If the writer later leaves or closes the post while the conflict is active, offer to leave the original intact when a copy covers the current revision. Further edits require saving a fresh copy or explicitly discarding them before leaving.

### Trade-offs

Saving a separate copy preserves both versions and lets the writer decide when to load the disk version. It adds a destination choice and leaves the original paused until the writer reloads or leaves it.

### Acceptance criteria

- After an external edit blocks auto-save, further typing preserves both the original on disk and the editor text.
- Saving a copy captures the current text and front matter, leaves the original unchanged, and keeps the original selected with the same editor contents. Canceling the picker or encountering a write error keeps the edits and conflict available.
- Reload shows the latest original and enables auto-save again. Reloading without a copy of the current revision requires confirmation. A failed reload leaves the editor text available.
- An edit made during or after a copy remains visibly unprotected until it is saved to a new copy. Preview and publish cannot mistake a recovery copy for a successful save of the original.

## ADR-007 — Find and replace in the open document

**Status** · Accepted

### Context

Finding or correcting repeated text in a long post currently requires locating each occurrence manually. The editor stores Markdown source and maps it to display text. A word can appear bold or as a link label while its surrounding syntax is hidden, and Persian text can share a visual line with English text.

### Decision

- Add a Find bar scoped to the open document's title and body. Open it with `Ctrl+F` or `Cmd+F`. Open Replace with `Ctrl+H` on Linux and Windows or `Cmd+Option+F` on macOS. Reuse the editor's text fields for keyboard editing, clipboard, and IME input. `Enter` and `Shift+Enter` move through matches with wraparound. `Escape` closes the bar and returns focus to the document.
- Match literal text with a **Match Case** option. Search the displayed text in formatted mode and the Markdown source in source mode. Use the document's logical text order so a match can cross a visual wrap. Scroll the active result into view and show its position and the total result count. Recompute results when the document, query, or display mode changes.
- Map formatted matches back to their Markdown source using the editor's existing line mappings. Replacing a word inside a bold span or link label preserves its markers and link destination. A match that crosses hidden syntax and cannot be replaced without affecting that syntax remains navigable. Show that it can be edited in source mode, and report how many such matches **Replace All** skipped.
- Apply **Replace** to the active eligible match. **Replace All** uses the non-overlapping matches from one current document revision and applies them in reverse source order. Each action makes one Undo entry and requests auto-save once through ADR-005. Undo and Redo refresh the results. An empty query has no matches, and an empty replacement removes the eligible matched text.

### Trade-offs

Using the editor's display mode lets writers search for the text they see and lets source-mode users target markup and link destinations. Safe replacement across hidden markup needs a source mapping. Restricting edits where that mapping would change hidden syntax preserves surrounding formatting.

### Acceptance criteria

- Find locates matches in the title and body, scrolls to the active one, and follows logical reading order across wrapped Persian and mixed Persian–English lines. Navigating matches leaves the document contents unchanged.
- Replacing `سلام` inside `**سلام**` keeps the bold formatting. Replacing part of a Markdown link label keeps its destination. A match spanning hidden syntax remains findable and reports its replacement status. Source mode can find and replace a link destination directly.
- **Replace All** updates every eligible match once, even if the replacement contains the search term. One Undo restores the prior document, including title and body when both changed.

## ADR-008 — Resolve Hugo project layout from configuration

**Status** · Accepted

### Context

Project detection currently requires both a configuration file in the project root and a `content/` directory. Hugo also supports configuration split across directories, custom `contentDir` paths, and content directories per language. The sidebar, file watcher, breadcrumb, and folder actions all currently depend on a single content root.

### Decision

- Discover the nearest project candidate from conventional `hugo.*` and `config.*` files or configuration files under `config/_default/` and `config/development/`. Recognize the candidate independently of whether a `content/` directory is present.
- Resolve the layout off the UI thread using `hugo config --format json --environment development`, with the same Hugo binary and environment as preview. Read the enabled languages and request each language's effective configuration with `--lang` when needed. Use Hugo's effective content paths and theme settings. [Hugo configuration directories](https://gohugo.io/configuration/introduction/#configuration-directory) · [Hugo config command](https://gohugo.io/commands/hugo_config/)
- Use the resolved local roots for the sidebar, watcher, breadcrumb, and folder actions. Show separately configured language roots with their language labels. Scan a shared root once and keep file-name translations like `about.fa.md` visible in that tree. Resolve relative paths against the project directory and show the actual configured path when a root is missing. Treat each resolved root as the boundary for file and folder creation. [Hugo multilingual content](https://gohugo.io/content-management/multilingual/#translate-your-content)
- Keep single-file, single-root projects editable without Hugo through local parsing of the root configuration. For projects that require merged configuration, show that their layout needs Hugo to be resolved. If Hugo reports a configuration error, report the error and retain the current open project. The project layout covered here is the configured local `contentDir` for each language.

### Trade-offs

Reading effective settings from Hugo avoids duplicating its precedence rules. It adds a background process when opening a project. The local fallback preserves the existing writing workflow on systems where Hugo is absent.

### Acceptance criteria

- Existing root-file projects still open from the site folder or a nested file. A project with configuration in `config/_default/` and no `content/` folder opens its configured root, including a `config/development/` override used by preview.
- A project with separate Persian and English roots shows both, and creating a file targets the chosen root. Shared-directory translations are listed once per file. Updates in either root appear in the sidebar and have the correct breadcrumb.
- A conventional single-root project opens with Hugo absent. A layout that cannot be resolved shows a relevant configuration message and leaves the existing open project available.

### Feasibility check

In a temporary Hugo project with split configuration, the development environment reported `articles-dev` for English and `persian` for Persian. The production environment reported `articles` for English. The language directory override was returned by `hugo config --lang fa` in that language's effective `contentdir`.

## ADR-009 — Create drafts as Markdown files or Hugo Page Bundles

**Status** · Accepted

### Context

The folder menu creates a standalone `.md` draft from the front matter of `archetypes/default.md`. It leaves out the archetype body, Hugo template expansion, and section-specific templates. Writers also need to create a Leaf Bundle so a post and its resources can live together.

### Decision

- Keep **New Markdown File…** and **New Folder…**, and add **New Page Bundle…** to the content folder menu. A name such as `spring-trip` creates `spring-trip.md` or `spring-trip/index.md` in the selected folder. Show the destination before creation and use the selected content root from ADR-008.
- Use `hugo new content` in the project's development environment when Hugo is available. Let Hugo select the section and archetype from the destination, expand values such as the date and title, and copy resources provided by a directory archetype. For a bundle, use the directory form when a directory archetype applies. When Hugo confirms there is no matching directory archetype and has created nothing, use the `index.md` destination so a file archetype or the default can supply the page. [Hugo archetypes](https://gohugo.io/content-management/archetypes/) · [Hugo content creation](https://gohugo.io/commands/hugo_new_content/)
- The new page starts as a draft. Keep the generated body and the rest of the front matter, including the title supplied by the archetype. Validate the generated entry before opening it. If generation, validation, or writing the draft flag fails, show the error and identify any files already created.
- With Hugo absent, create a local draft file or bundle for projects whose layout Santuri can resolve. Reuse a supported static default template when available and use a minimal draft when the template requires Hugo evaluation. If Hugo runs and reports a template error, show that error so the writer can address the project template.
- Flush pending edits in the current post before generating a new document. Validate the requested name and destination within the selected root, reject existing destinations, and use creation without overwrite. After success, refresh the tree and open the new Markdown document. Label a bundle entry by its title, with its folder name as the fallback.

### Trade-offs

The writer chooses the layout explicitly and gets the same section template Hugo uses for command-line creation. Directory archetypes can supply files alongside `index.md`. The local fallback keeps creation available before Hugo is installed and uses template content that Santuri can read directly.

### Acceptance criteria

- Both creation actions use the folder and language root selected in the sidebar. Creating an empty folder remains available through its existing action.
- A section archetype provides the expanded title, date, and body. A directory archetype provides `index.md` and its resources. A section with a file archetype can still create an `index.md` bundle. Each new page opens as a draft.
- An existing file or folder is preserved, and a failed save on the previously open post keeps that post and its edits available. The no-Hugo fallback can create a basic draft file and a bundle in a supported local project.

### Feasibility check

In a temporary multilingual site, Hugo created a standalone draft and an `index.md` page under the configured Persian content root, both from a section file archetype. A directory archetype created a separate bundle and copied its bundled resource. A directory target without a matching directory archetype returned an error, while the explicit `index.md` target worked.

## ADR-010 — Preserve front matter and allow source edits

**Status** · Accepted

### Context

Santuri reads YAML and TOML front matter into a data model and serializes that model on every save. Unknown keys generally survive as values, but reserialization can remove comments and change quoting or layout even when the writer only changed the post body. Theme-specific fields are currently displayed as read-only values. [Hugo front matter](https://gohugo.io/content-management/front-matter/)

### Decision

- Keep the front matter source, including delimiters, and its parsed values together in the document. Copy the original front matter bytes on body-only saves. A file without front matter stays that way until a metadata edit, including an explicit title edit, creates a header.
- For title edits, settings fields, and draft changes, patch the targeted YAML or TOML value and preserve the original format, unrelated keys, and comments. Validate the patched header and check that its parsed values differ only as intended. If a form edit cannot preserve the surrounding source safely, keep the current value and offer **Edit Front Matter** for that change.
- Add **Edit Front Matter** below the existing fields in the Post Settings drawer. Show the YAML or TOML source without the enclosing delimiters. Keep edits in a temporary buffer until **Apply** validates the entire header. If validation fails, show the error and keep the typed source available for correction. **Cancel** discards the temporary edit. The valid apply is one Undo action, refreshes the form and title, and triggers the same auto-save as any other document edit.
- Use the same validated representation for normal saves, publish, and recovery copies. Preserve the existing save-conflict checks when a raw edit is applied. Bind the temporary edit to the current document and front matter revision so a stale edit cannot overwrite a newer header.

### Trade-offs

Keeping both source text and parsed values lets the drawer display useful controls while keeping the on-disk header stable. A targeted edit is straightforward for common values. YAML anchors, aliases, and other shared structures can make a form edit affect several fields, so the source editor gives the writer control over the full change in those cases.

### Acceptance criteria

- Editing only the body leaves the header byte-for-byte identical, including comments, delimiters, key order, quoting, theme fields, and line endings. A Markdown file without a header stays headerless during body edits.
- Form edits to a title, slug, tags, or draft affect their intended values and preserve unrelated fields and surrounding source. A complex YAML fixture verifies that a patch cannot silently change values that refer to an anchor.
- Applying a valid source edit updates custom fields and the drawer together, saves through the normal path, and can be undone in one step. Invalid source stays in the source field for correction while the last valid header remains in the document and on disk. A simultaneous external edit follows ADR-006.

## ADR-011 — Verify the writing workflow before v1

**Status** · Accepted

### Context

The repository already has Rust and GPUI regression tests, an optional test that renders Markdown with Hugo, and a demo site with a small stand-in theme. CI checks, tests, and builds on Linux, macOS, and Windows. A release check also needs to follow the writer's workflow against actual Hugo themes and inspect the resulting files and pages.

### Decision

- Keep the normal locked check, test, and build jobs. Add a Linux integration run with a pinned Hugo version and temporary site fixtures so it can test the actual Hugo process, the generated URL, and the HTML served there. Keep the existing no-Hugo editing path covered separately.
- Use a small baseline site with conventional configuration and a multilingual site with split configuration, custom content directories, and a permalink override. For release verification, use clean copies of two upstream themes, one with a stylesheet build dependency. Record the theme and tool versions used for the checks.
- Run a real desktop smoke test on Linux. Cover opening the project, creating a standalone draft and a Page Bundle, writing mixed Persian and English, finding and replacing text, inserting media, changing post settings, and previewing the open post. Verify the caret and selection over wrapped RTL lines, then reopen the post and check its saved Markdown and front matter.
- Exercise failure paths with isolated fixtures. Switch posts with a save pending, edit the open file externally and recover a copy, and start preview against a broken theme. Verify that neither version of the post is lost and that the preview error is actionable. Check that the local Hugo process shuts down after changing projects or exiting.

### Release criteria

- The locked check, test, and build jobs pass on Linux, macOS, and Windows. Version 1 requires the pinned Hugo integration suite and a desktop smoke test on Linux. macOS and Windows are covered by the existing build and test matrix for v1.
- Both upstream themes pass the writer workflow on Linux. The open draft resolves to the correct local URL, the rendered HTML includes the latest text, and intended media URLs work. The release record includes the OS and session type, Hugo version, theme revisions, and results.
- A failure that loses edits, changes unrelated front matter, breaks core RTL editing, or breaks the supported preview workflow blocks the release until the same scenario passes after a fix.

## ADR-012 — Import media and attachments into a post

**Status** · Accepted

### Context

The image picker can already copy an image into a Page Bundle or `static/images/` and insert image Markdown. Writers also need to drag files from the desktop into a post, paste screenshots, and attach ordinary files that readers can open from the published page.

### Decision

- Accept files dropped into the open post's body and show where they will be inserted. Reuse the import path for the image picker and for clipboard images pasted into the body. Keep plain-text paste available. Insert each supported image on its own line as an image wrapped in a link to the original file. Insert other files, including PDFs, audio, and video, as Markdown links labeled with their file names.
- Use standard Markdown for the linked image. Santuri renders the image in the canvas, and the published page links it to the original-size file. Existing plain image syntax remains supported. [CommonMark images](https://spec.commonmark.org/0.31.2/#images)

  ```markdown
  [![Sunrise over Mount Damavand](damavand.png "Mount Damavand")](damavand.png)
  ```

- Let the writer edit **Alt text** and an optional **Image title** from the image block after insertion. Start with an editable label based on the filename and encourage a description of the image. Save the metadata in the Markdown image syntax so Hugo can emit HTML `alt` and `title` attributes. The writer can add a visible caption as a paragraph below the image. [Google image metadata guidance](https://developers.google.com/search/docs/appearance/google-images#descriptive-text)
- Copy imported files and leave the originals in place. Use bundle-relative links for resources Hugo will publish with a Leaf Bundle. Use the site's static area for standalone posts and for files Hugo would treat as bundle content instead of publishing as downloads, such as Markdown. Keep the existing images directory for static images and use `attachments/` for other static imports. Build static URLs using the configured site base path, encode file names in link destinations, and escape link labels. [Hugo page resources](https://gohugo.io/content-management/page-resources/#publishing)
- Copy in the background. Bind the operation to the originating post and insertion point, and install files with unique names without overwriting existing files. If the post is closed or the insertion point is no longer available, cancel the pending insert and remove its staged copies. For a drop of several files, insert successful imports in input order and report any failed files with their causes.
- Commit the text inserted by one import as a single Undo step and request auto-save through ADR-005. Undo removes the Markdown references and leaves the copied files available for Redo or reuse. Show a copy error before inserting a reference to a file that could not be imported.

### Trade-offs

Markdown keeps the image and attachment references portable across themes. Links let readers open audio and video in the browser using the same workflow as other attachments. Keeping imported files after Undo protects files that may already be referenced elsewhere.

### Acceptance criteria

- Dropping an image, a PDF, and an audio or video file into one post inserts one linked image and two file links in order. Pasting an image from the clipboard uses the same storage rules, and pasting text still inserts text.
- The linked image appears in Santuri and in Hugo's output. Clicking it in the published page opens the original file. Persian alt text and an optional title survive editing, saving, reopening, and rendering as HTML. Existing unwrapped images still display.
- A Page Bundle attachment, a static attachment, and a filename with spaces or Persian characters resolve in the rendered site, including when `baseURL` contains a subpath. Markdown attached for download is served as a file.
- A name collision preserves the existing file. A copy failure inserts no broken reference. Switching posts before a copy completes cannot insert a link into the new post. One Undo reverses the insert and Redo restores working references.

### Feasibility check

In a temporary Hugo site served under `/blog/`, a draft Page Bundle served an attached PDF at its custom permalink and a Markdown download from `static/attachments/`. Hugo returned HTTP 404 for the original URL of a Markdown file placed inside the bundle, confirming the need for the static path for that case.

A second fixture verified that Hugo renders the Markdown as an image inside a link to the original file, with Persian `alt` and `title` values intact. The published image bytes matched the original.

## ADR-013 — Navigate the open post with a heading outline

**Status** · Accepted

### Context

The sidebar lists Hugo content files. Inside a long post, writers have to scroll or search for a particular section. The editor already classifies Markdown blocks and maps source positions to their rendered rows.

### Decision

- Add **Files** and **Outline** views to the existing sidebar. **Files** remains the default. Preserve expanded folders and the Drafts filter when switching views. Reuse the width, row spacing, and light and dark tokens from the Stitch content tree design.
- Build the outline from the open post's current Markdown body, including unsaved edits. Use the editor's Markdown block model to identify headings written with `#` through `######` and headings underlined with `=` or `-`. Show their readable text with indentation based on heading level. Skip fenced and indented code blocks and horizontal rules. [CommonMark block syntax](https://spec.commonmark.org/0.31.2/#atx-headings)
- Store each heading's source position so identical headings remain distinct. Clicking a heading or activating it by keyboard scrolls it into view and moves the caret to the heading text. Highlight the section containing the caret. Resolve the jump against the current document so edits and layout changes keep the target accurate.
- Refresh entries when the document changes and when headings are added, edited, or removed. Show a short empty state when an open post has no headings. Navigation uses the in-memory editor and leaves the Markdown unchanged.

### Trade-offs

Using the existing sidebar keeps the writing canvas layout consistent. The writer switches back to **Files** to browse the project. Local heading positions make navigation work for drafts and unsaved edits before a Hugo preview exists.

### Acceptance criteria

- A post with mixed Persian and English headings shows them in document order with readable labels and the correct nesting. Two headings with the same label each jump to their own position, including when a heading wraps visually.
- Both heading syntaxes appear. Fenced-code examples, indented code, and a standalone horizontal rule stay outside the list. Editing or deleting a heading updates **Outline** before the file is saved.
- Mouse and keyboard navigation move the caret and highlight the current section without adding an Undo entry or requesting a save. Switching back to **Files** restores the same directory view.

### Feasibility check

A temporary Hugo site rendered two identically named headings and one underlined heading as separate headings. It rendered a standalone rule separately and kept a heading-like line inside a code fence as code.

## ADR-014 — Suggest existing tags and categories

**Status** · Accepted

### Context

Post Settings currently presents one **Categories & Tags** field. It displays categories when tags are empty, and edits to the field write to `tags`. Hugo represents categories and tags as separate front matter lists. Writers should be able to reuse an existing name without entering a spelling variant. [Hugo taxonomy terms](https://gohugo.io/content-management/taxonomies/#assign-terms-to-content)

### Decision

- Show separate **Tags** and **Categories** controls in Post Settings. Each control reads and writes its corresponding YAML or TOML key through ADR-010. Display selected values as removable chips. Use **Edit Front Matter** for custom taxonomy fields.
- Collect terms from both lists while scanning the current project's content roots. Reuse the parsed file metadata and existing file-change updates, including adds, edits, and deletions. Include draft posts. Keep suggestions scoped to the current project and available while editing without Hugo.
- As the writer types, show matching existing terms from that control, excluding terms already selected. Reuse the stored spelling when a suggestion is picked. Match search text without regard to case while preserving Persian and other Unicode text in the stored value. Repeated occurrences of the same term appear as one suggestion.
- Support choosing a suggestion with the mouse or keyboard. Offer **Add** for a new nonempty term so the writer can still create an original label. Commit the add or removal as one change and trigger auto-save. Query typing and dismissal leave the selected values intact.

### Trade-offs

Keeping suggestions per field and per project matches the site's own vocabulary. The same label can legitimately occur in both lists. Using an explicit add action lets the writer search, correct, or cancel before changing the post.

### Acceptance criteria

- A post with categories and no tags shows those categories in **Categories**. Adding a tag updates `tags` and leaves `categories` and unrelated front matter unchanged.
- Reused terms appear once, and selecting a Persian or English suggestion writes its existing spelling. A new term can be added and removed with the keyboard. Dismissing a query causes no save.
- Updating or deleting the last post using a term refreshes suggestions. Switching projects clears the previous project's vocabulary. Suggestions continue to work in a supported local project with Hugo absent.

## ADR-015 — Show a live word count for the open post

**Status** · Rejected

**Outcome** · The word count was declined as unnecessary.

### Context

Writers need a quick sense of how long a post is while writing. Counting the raw Markdown would include link destinations, image metadata, and other source text that readers do not see. Santuri already uses Unicode word boundaries for cursor navigation.

### Decision

- Show a compact **Words** label beside the save status in the existing top bar when a post is open. Use the existing label typography and color tokens. On narrow windows, give the existing controls priority over the count.
- Count the prose in the Markdown body, including section headings, visible link text, and captions written as normal paragraphs. Exclude the separate post title field, front matter, Markdown markers, hidden link destinations, image metadata, and code blocks. Inline code contributes visible word-like text.
- Use the editor's Markdown block and inline classification and the existing Unicode word segmentation. Count the same text in source and formatted modes. Compute from the in-memory body so the count can update before auto-save.
- Cache the count by body revision so repainting, scrolling, and metadata edits reuse the existing value. Opening a different post, typing, Undo, and Redo refresh it as needed.

### Trade-offs

A single body count gives the writer a consistent measure in both editor modes. It measures the prose Santuri can read locally. Hugo themes can add their own text to the published page, so their word-count display may differ.

### Acceptance criteria

- `می‌روم، Rust و نسخهٔ ۱۲!` shows five words, with the Persian half-space remaining inside one word.
- Formatting, a changed link destination, image metadata, and toggling source mode leave the count unchanged. A visible heading, a prose caption, or a link label contributes its words. Fenced and indented code blocks contribute zero.
- The count updates while typing and after Undo or Redo without an explicit save. The count resets when a different post opens and disappears when there is no open post.

### Feasibility check

The locked `unicode-segmentation` version split the mixed-language acceptance example into five words and kept the Persian half-space inside the first word.

## ADR-016 — Open posts quickly by title or path

**Status** · Accepted

### Context

The file tree is useful for browsing, but opening a known post in a large project can require expanding several folders. The project already collects file names, paths, and front matter titles for its sidebar.

### Decision

- Open a compact **Quick Open** picker with `Ctrl+P` on Linux and Windows or `Cmd+P` on macOS, including while the sidebar is hidden. `Ctrl+O` or `Cmd+O` continues to open a project. Reuse the editor's text field and existing light and dark styling.
- Match the query against each indexed post's title, file name, and project-relative path. Search all content roots in the current project, including drafts. Rank exact matches ahead of prefix and substring matches, and use the path as a stable tiebreaker. Show each result's title and path so identically named entries, including `index.md` files, are distinguishable.
- Support mouse selection and arrow keys, with `Enter` to open the selected result and `Escape` to dismiss the picker. Open through the same save and file-loading path as the sidebar. If the current post has a save conflict, follow ADR-006 and leave it open pending the writer's decision.
- Use the existing project file index and its updates. Query text filters file metadata in memory. An empty query shows the normal file list and an unmatched query shows an empty state.

### Trade-offs

Matching title and path lets a writer find a post with a short query and works with the file metadata the app already maintains. The picker serves file navigation. ADR-007 handles searching text inside the open post.

### Acceptance criteria

- A Persian title, an English file name, and a partial folder path each locate the expected post. Two bundles named `index.md` show different paths and open the correct file. Drafts are available even if the sidebar is hidden.
- `Ctrl+P` or `Cmd+P`, arrow keys, and `Enter` open a match. `Escape` restores focus to the current post without switching files. The project picker shortcut still opens the project picker.
- Opening a result flushes pending edits in the current post. A save conflict leaves both versions available and keeps the original post open. Updating or deleting a file refreshes its search result.

## ADR-017 — Find text across the current project

**Status** · Accepted

**Release** · After v1

### Context

Quick Open finds posts by title and path. When a writer remembers a phrase from a post, they need to search its contents and jump to where the phrase occurs. The project already indexes its Markdown paths, and ADR-007 defines matching and source positions for the open document.

### Decision

- Add a **Search** view to the existing sidebar and open it with `Ctrl+Shift+F` on Linux and Windows or `Cmd+Shift+F` on macOS. Search the titles and readable Markdown text of posts in all content roots of the current project, including drafts. Use the same literal matching and **Match Case** behavior as formatted mode in ADR-007. The search operates locally.
- Read indexed files on a background worker and use the in-memory text for the open post. Cancel or invalidate older requests when the query or project changes. Use the existing file watcher to refresh results for changed files, and show results grouped by post with a relative path and a snippet for each matching line.
- Selecting a result uses the existing file-open and pending-save workflow. Revalidate the source range against the loaded document and highlight the first match on that line. If the file changed or the match disappeared, update the results and show the current state. The search action reads project files. Text replacement remains scoped to the open document through ADR-007.

### Trade-offs

On-demand background scanning reuses the project file list and avoids maintaining a second content database. A large project may take longer to search, so query cancellation and a responsive editor take priority over completing a superseded scan.

### Acceptance criteria

- A Persian or mixed Persian–English phrase finds readable text in multiple posts, including a draft and the current post's unsaved buffer. The visible text of a Markdown link matches in the same way as it does in the open document's formatted view.
- Same-named posts are distinguishable by path. Clicking a result opens the correct post and scrolls to the match. A save conflict keeps the current editor contents available.
- Changing the query or switching projects leaves results from the latest request only. An externally edited or deleted file cannot cause navigation to a stale source position.

## ADR-018 — Ship a portable Linux release

**Status** · Accepted

### Context

The repository has a release build profile, application icon, desktop entry, and embedded fonts. CI builds the binary, and the README starts the application with Cargo. A public Linux release needs a downloadable build that a writer can run from a clean desktop without a Rust installation or source checkout.

### Decision

- Distribute an `x86_64` AppImage as the primary v1 Linux download. Build from the release commit with the locked Rust dependencies and a pinned Linux baseline compatible with the oldest environment advertised for the release. Package the application, its required bundled libraries, icon, desktop entry, and license notices. Record the runtime requirements and document the extract-and-run option for systems without FUSE support. [AppImage compatibility guidance](https://docs.appimage.org/reference/best-practices.html) · [Running without FUSE](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)
- Use the existing icon and desktop metadata. Match the filename, package metadata, and download checksum to the release version, and replace placeholder repository and copyright metadata before a public release. Document launching from a downloaded file and opening the first Hugo project.
- Keep Hugo and project-specific build tools external. Writing in a supported local project works before Hugo is installed. Preview uses the project's installed Hugo and provides an actionable message when a required tool is missing. Build and test coverage for macOS and Windows follows ADR-011.
- Verify the packaged artifact on clean Ubuntu LTS and Manjaro desktops using the release workflow in ADR-011. Exercise the Wayland and X11 backends across those checks, and record the actual OS versions and session types used.

### Trade-offs

An AppImage gives Ubuntu and Manjaro users one versioned download and uses the same artifact for both. It requires a compatible desktop runtime and may need FUSE or the documented extraction path. Keeping Hugo external lets each site use the version its theme expects.

### Acceptance criteria

- The versioned package starts from a directory outside the source checkout on both test desktops, with the expected icon, fonts, and file picker. In a clean environment with Hugo absent, a standard project still opens and saves Markdown.
- With the documented Hugo prerequisites installed, the packaged app previews the open post in the browser. The release includes the package checksum and the recorded Linux desktop test results.

## ADR-019 — Manage draft status in Post Settings

**Status** · Accepted

### Context

The top bar's **Publish** button and the **Draft** switch in Post Settings both change the open post's draft status. The **Publish** label can suggest that the site was deployed. Hugo projects can ship content using Git and CI, a manual build and upload, or other hosting workflows.

### Decision

- Remove the **Publish** button from the top bar. Use the existing **Draft** switch in **Post Settings** as the only control for this state. Turning Draft off sets `draft = false`. Turning it on sets `draft = true`. The eye button opens Live Preview as described in ADR-005.
- Save the draft flag and pending edits through normal auto-save using the validated, atomic save path. The save indicator reflects when the change reaches disk. On a conflict, keep the current document open and use the recovery actions from ADR-006.
- Version 1 uses the site's existing tools for Git operations and deployment. The writing and readiness workflow works offline and on projects that use any version-control setup.
- Revisit in-app Git and deployment after v1 as product decisions of their own. Evaluate local change review, commit, push, and deployment against the workflows writers actually use. A future remote action should identify the target repository or site and report its own result.

### Trade-offs

Using the Draft switch puts the post's status beside its other settings. The site's release workflow determines when the saved content reaches readers.

### Acceptance criteria

- The Draft switch saves both values of `draft` in the open Markdown file, including offline and in a project folder without Git. The save indicator reflects the completed write, and the eye button opens the post's preview.
- If a draft status change conflicts with an external edit, the writer sees the recovery actions and keeps the editor contents available.
