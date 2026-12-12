# GPUI Reference — distilled from https://gpui.rs/docs/

> Source: official GPUI docs, read 2026-12-12. Pinned to `gpui = "0.3.0"`.
> Purpose: prevent the exact mistakes this project already made (see
> §8 "Santuri lessons"). When in doubt, check the linked chapter, then
> `docs.rs` **at the version in `Cargo.lock`** (docs.rs defaults to latest).
> Pre-1.0: releases can break APIs — read `RELEASE_NOTES.md` Unreleased
> before upgrading, keep `gpui` + `gpui_platform` in lockstep
> (`cargo tree -d` must show no duplicate `gpui`).
> Skipped as not-yet-relevant: Overview (philosophy), Examples index
> (we use `input.rs`/`testing.rs`/`a11y.rs` directly), Contributing,
> macOS/Windows/Web platform pages.

## 1. Setup (Installation + Linux + Troubleshooting)

- Toolchain: latest stable (`rustup update stable`). No MSRV guarantees.
- Crates for a standalone app (docs: Installation → Add the crates):
  ```toml
  gpui = "0.3.0"
  gpui_platform = { version = "0.3.0",
      features = ["font-kit", "wayland", "x11"] }
  ```
  `gpui` = UI types; `gpui_platform::application()` = native backend.
  Per-OS features (Installation → table): macOS needs `font-kit`
  (without it text lays out but glyphs never draw); Windows needs none;
  **Linux needs `wayland` and/or `x11` or windows never open**.
  `gpui`'s own `wayland`/`x11` features are empty — they do NOT enable the
  backends; the features must be on `gpui_platform`.
- Linux system packages (Linux → apt/dnf/pacman blocks): build tools,
  Fontconfig, wayland + x11 dev libs, Vulkan loader + GPU driver.
  No `font-kit` needed on Linux (each backend brings text rendering).
- Run from a graphical session. Backend selection: Wayland if
  `WAYLAND_DISPLAY` is set and nonempty, else X11 if `DISPLAY` is set.
  No fallback retry if the selected display is unreachable.
  File dialogs additionally need `xdg-desktop-portal` + backend.
- "No window appears on Linux" (Troubleshooting): 1) features,
  2) system packages, 3) run from the desktop session and check
  `WAYLAND_DISPLAY`/`DISPLAY` (setting the var ≠ access).
  Without a usable backend the app may start **headless silently**.
- Startup skeleton: `application().with_quit_mode(QuitMode::LastWindowClosed).run(|cx| { cx.open_window(opts, |_, cx| cx.new(...)).detach_and_log_err(cx); cx.activate(true); })`.

## 2. Entities and data flow (concepts/entities)

- `Entity<T>` is a handle, not the value. `cx.new(...)` creates it.
- Read: `entity.read(cx)` (`&App`), `read_with` for computed results.
  Multiple shared reads are fine.
- Update: `entity.update(cx, |state, cx| ...)` has **exclusive access**.
  **Never read or update the same entity through its handle inside its own
  update closure — it panics, even via another entity in between.**
  (This killed our first Publish: root → editor → root.)
  Use `update_in` when the closure also needs a `Window`.
- `use_state` / `use_keyed_state` (on `Window`, during render) for
  element-local state instead of extra view fields/entities.
- Strong refs both ways = leak. Child→parent must be `downgrade()` →
  `WeakEntity` (`upgrade()` → `Option`, or `update`/`read_with` on it).
- Cross-entity reactions belong in subscriptions, not nested updates:
  `cx.observe` (notify) and `cx.subscribe` (typed events via
  `EventEmitter` + `cx.emit`). Neither runs inline — delivery happens
  **after the outermost update finishes**. `.detach()` a `Subscription`
  to keep it for the entities' lifetime; store it to control the end.
- `cx.notify()` never happens automatically inside `update`.

## 3. Contexts (concepts/contexts)

| You have | You get it from | Use it for |
|---|---|---|
| `&mut App` | `run` closure, app callbacks | open windows, bind keys, global `on_action` |
| `&mut Context<T>` | build/update/render of `T` | `notify`, `emit`, listeners; derefs to `App` |
| `&mut Window` | render, input callbacks | focus, text system, dispatch; **not a context** |
| `&mut AsyncApp` | `cx.spawn` | after `.await`, no window |
| `&mut AsyncWindowContext` | `cx.spawn_in(window,…)` | after `.await`, with window |

- Inside `entity.update(cx, |state, cx| …)` always use the **inner** `cx`
  (shadowing handles this); the outer one is borrowed by the call.
- `WindowHandle::update(cx, |view, window, cx| …)` to reach a window later.

## 4. Views, elements, styling (concepts/views-elements)

- `Render::render(&mut self, &mut Window, &mut Context<Self>) -> impl IntoElement`.
- `div()` + Tailwind-like chain; `.child` / `.children`; conditional
  styling via `.when(cond, …)` / `.when_some(opt, …)`.
- `.on_click` requires `.id(...)` first (stateful interactivity).
  `cx.listener(|view, event, window, cx| …)` adapts callbacks to view state.
- `#[derive(IntoElement)] + RenderOnce` for stateless components
  (consumes `self`, gets `&mut App` — no entity context).
- Custom `Element` only when builders can't do it (layout/prepaint/paint
  control). Our `BodyRow`/`FieldRow` follow the `input.rs` `TextElement`
  pattern: `request_layout` (fixed height, full width) → `prepaint`
  (shape + selection/caret geometry) → `paint` (quads + shaped text).
- `Svg`: set `text_color` **on the `Svg` itself** — it paints only when
  `style.text.color` is `Some`; it does not reliably inherit the parent's.
  Prefer `.data(bytes)` (no asset-pipeline setup) over `.path(...)`.

## 5. Focus (concepts/focus)

- One focused element per window; typed text, keystrokes, bindings and
  actions start there (or at the root if nothing is focused).
- Own handle: `cx.focus_handle()` stored in a field; `impl Focusable`;
  attach with `.track_focus(&h)`, move with `window.focus(&h, cx)`
  (or `handle.focus(window, cx)`), query with `is_focused` /
  `contains_focused` / `within_focused`.
- Clicking a tracking element focuses it (innermost wins when nested).
- Keyboard travel is manual: `.tab_stop(true)` + `.tab_index(n)` markers,
  `window.focus_next/focus_prev(cx)` called from your own Tab bindings;
  `window.blur(cx)` to unfocus.
- Focus path = root → focused element. Bindings with a key context only
  match on that path; detached handles fall back to root dispatch.
- React: `cx.on_focus/on_blur` (exact handle), `on_focus_in/on_focus_out`
  (incl. descendants), `on_focus_lost` (nothing focused → restore target).

## 6. Actions and key bindings (concepts/actions)

- `actions!(namespace, [Name, …])` for unit actions; `#[derive(Action)]`
  with `Clone + PartialEq` (+ `serde::Deserialize` + `schemars::JsonSchema`
  unless `#[action(no_json)]`) for data-carrying ones.
- `.key_context("X")` on the element + `KeyBinding::new("key", Act, Some("X"))`
  scopes a binding; `None` = global. Same keystroke can mean different
  things per context.
- `.on_action(cx.listener(...))` (bubble: child → root, stops unless
  `cx.propagate()`); `.capture_action(...)` (root → child, continues
  unless `cx.stop_propagation()`). Global `cx.on_action` on `App` runs
  last — good for Quit, bad as a substitute for focused handlers.
- Dispatch order: deepest key context wins; ties → later binding wins
  (user keymaps override defaults); unconsumed actions fall through to
  the next matching binding. Multi-keystroke sequences (`"cmd-k cmd-s"`)
  wait briefly for completion.
- Fire from code: `window.dispatch_action(act.boxed_clone(), cx)` (from
  focus) or `focus_handle.dispatch_action(&act, window, cx)` (targeted,
  no focus move). No keymap lookup → contexts don't apply.

## 7. Async and background work (concepts/async)

- `cx.spawn(|weak, cx: &mut AsyncApp| …)` runs on the foreground thread;
  use `WeakEntity` + re-`update` after `.await` (entity may be gone → the
  weak update returns `Err`, handle it).
- Heavy/blocking work → `cx.background_spawn` (must be `Send + 'static`;
  pass owned data, never UI borrows).
- **Task lifetime: dropping a `Task` cancels it** (at the next `.await`;
  already-running sync code runs to completion). Keep it by awaiting,
  storing in a field (replace/drop = cancel), or `.detach()` to let it
  run. `Task<Result<..>>` + `TaskExt::detach_and_log_err(cx)` only logs —
  surface user-visible failures via `add_notice`-style state instead.
- Timers: `cx.background_executor().timer(d).await` (never
  `std::thread::sleep` on the foreground thread).

## 8. Santuri lessons (bugs we actually hit, mapped to the above)

1. **Silent headless on Linux** — `gpui_platform` without
   `wayland`/`x11` features compiles fine and runs with no window and
   no error (§1). Fix: features on `gpui_platform`, verify with
   `WAYLAND_DEBUG=1` (expect `xdg_toplevel` traffic) and
   `strings` for `wl_compositor`.
2. **Nested same-entity update panics** — `root.update → editor.update →
   save_now → root.update` crashed Publish (§2). Fix pattern: inner
   work returns data/`Result`; the outer holder applies it at its own
   level (`Root::publish` refreshes/notifies itself).
3. **SVG invisible** — `Svg::paint` requires `style.text.color` on the
   element itself (§4). Fix: `icons.rs` sets `.text_color` per icon.
   Residual risk was closed with a `usvg`-based parse test, since paint
   failures are swallowed by `.log_err()`.
4. **Font-dependent geometry** — wrap with the same font size you paint
   with (§4); our `wrap_cache` keys on `(rev, width)` and shapes with
   `body_font` (§7 timers drive the debounce, not threads).
5. **IME needs `EntityInputHandler`** — typing via `key_char` covers
   Latin; composed input (CJK/IME) only arrives through the input
   handler + `window.handle_input` per focused row (§5 focus +
   input example).

## 9. Gaps to close next (from docs, not yet in the app)

- **Keyboard reachability**: buttons need `.focusable()` + `.tab_stop(true)`
  and root-level Tab/Shift-Tab bindings calling `focus_next`/`focus_prev`
  (a11y chapter: a role alone adds no keyboard behavior).
- **Switch state**: draft toggle uses `Role::Switch` but no `.aria_toggled()`
  (a11y: expose state separately from the name).
- **Repeated text IDs**: file rows render bare strings; use `text!(id = …)`
  or stable parent IDs so screen readers see updates, not remove+add.
- **`on_a11y_action`** for non-click accessible actions (spin-button
  pattern); `a11y_synthetic_children` if a custom element must expose
  multiple nodes (our `BodyRow` text runs).
- **Real UI tests**: `gpui` dev-dependency with `test-support`, then
  `#[gpui::test]` + `VisualTestContext` + `simulate_click` /
  `simulate_keystrokes` / `simulate_input` — this would have caught the
  Publish crash without a human. Timers via test clock
  (`run_until_parked`, `advance_clock`); leak checks via
  `GPUI_LEAK_DETECTION=1`.
- **Upgrades**: pre-1.0 breaking changes; upgrade `gpui`+`gpui_platform`
  together; `cargo tree -d` for duplicate `gpui` types; watch
  `RELEASE_NOTES.md` Unreleased.
