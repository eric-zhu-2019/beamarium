# GPUI prototype report (throwaway)

This prototype answers whether Elide's Rust GPUI shell can be built from gpui-component's editor and a GPUI canvas diagram. The code is throwaway. Run on 2026-12-03 on Apple silicon with Rust 1.96.1.

Code is in `src/bin/editor.rs`, `src/bin/tree.rs`, `tools/shot.swift`, and `feed/feed.exs`. Logs are `logs-*.txt` and `build-*.log`. Screenshots are in `shots/`.

To rebuild, run `cargo build --release`. The tree reads snapshots from the feeder, so run `cd feed && PAGE=50 elixir feed.exs | ../target/release/tree` against a node named `target` with cookie `elide`.

## Build. VERIFIED, with workarounds

- gpui-component 0.12.0 pins `gpui-pre =0.3.15`. Opening a window also needs `gpui-pre-platform =0.3.15` with the `font-kit` feature.
- Rust 1.96.1 rejects gpui-pre with `E0658` for `drop_guard` (`app.rs:7`) and `result_option_map_or_default` (gpui-pre-macos `window.rs:928`). `.cargo/config.toml` sets `RUSTC_BOOTSTRAP=1` and enables both features with `-Zcrate-attr`.
- `gpui-pre-apple/build.rs` runs `xcrun metal`. Without the Metal Toolchain the build fails with `metal shader compilation failed` (`build-nometal.log`). The `runtime_shaders` feature builds without it (`build-nometal-rt.log`), but no window was opened in that mode, so runtime shader compile is not verified. The operator then installed the Metal Toolchain, and every later build used it.
- A clean release build of the binaries takes 1 min 43 s with crates already downloaded. `editor` is 29.6 MB (22.5 MB stripped), and `tree` is 10.8 MB.

## Elixir highlighting. VERIFIED

`EditorState::new(window, cx).language("elixir").default_value(text)` with the built-in `tree-sitter-elixir` feature, rendered as `Editor::new(&state)` inside `Root::new(view, window, cx)` after `gpui_component::init(cx)`. Shot `editor-elixir.png`.

## Erlang and HEEx grammars. VERIFIED

`LanguageRegistry::singleton().register("erlang", &GrammarConfig::new(name, tree_sitter::Language::new(tree_sitter_erlang::LANGUAGE), vec![], HIGHLIGHTS_QUERY, "", ""))`. `tree-sitter-erlang 0.22.0` and `tree-sitter-heex 0.8.1` work with gpui-component's tree-sitter 0.26. Shot `editor-erlang.png`. Registering `heex` highlights `~H` content inside Elixir, compared against a control run without it (`editor-heex-in-elixir.png`, `editor-heex-control-unregistered.png`). Elixir inside `<%= %>` stays plain.

## Edits from outside the editor. VERIFIED, with two traps

- A range edit is `apply_lsp_edits(&Vec<lsp_types::TextEdit>, window, cx)`. A whole-text reload is `set_value(text, window, cx)`, which clears undo, emits no event, and moves the cursor to 0. `replace_all` keeps undo.
- Subscribing to `InputEditsEvent` gives a delta per edit, `(InputEdit { start_byte, old_end_byte, new_end_byte, .. }, Rope)`. `InputEvent::Change` carries no data.
- The editor exposes no version or revision number. The internal `document_revision` is private.
- Trap one. `apply_lsp_edits` moves the user's cursor to the end of the edit, so typing jumps (`logs-editor-edits.txt`, `editor-edits-cursor-hijacked.png`). Saving `selected_range()` and restoring it with `set_selected_range` fixes it. Typing and two outside edits then all survive (`logs-editor-edits-keep.txt`, `editor-edits-diagnostic.png`).
- Trap two, read from source and not run. Edits apply one at a time to changing text, so a multi-edit response must be sorted last to first. The batch method `replace_text_in_ranges` is `pub(crate)`.

## LSP hooks. VERIFIED for diagnostics

Providers are fields on `state.lsp_mut()`. `completion_provider.completions(&Rope, offset, CompletionContext, ..) -> Task<Result<CompletionResponse>>`. `hover_provider.hover(&Rope, offset, ..) -> Task<Result<Option<Hover>>>`. `definition_provider.definitions(&Rope, offset, ..) -> Task<Result<Vec<LocationLink>>>`. `code_action_providers` with `id()`, `code_actions(..)`, and `perform_code_action(..)`. Diagnostics have no provider. The app pushes them with `diagnostics_mut().unwrap().push(Diagnostic::new(range, msg).with_severity(DiagnosticSeverity::Error))`, and the underline shows (`editor-edits-diagnostic.png`). One keystroke clears every diagnostic, 1 to 0 (`editor-diagnostic-cleared-by-typing.png`).

## A 200,000-line file. VERIFIED

First paint came 495 to 579 ms after start over 4 runs, against 480 to 550 ms for a 9-line file, so app start dominates. Highlighting arrives by about 2.2 s (`editor-200k-firstpaint.png`, `editor-200k-highlighted-2s.png`). Typing 200 keys at line 100,000 took p50 3.5 ms, p95 10.2 ms, and max 18 ms per keystroke. Frame CPU was p50 1.1 ms and p95 3.9 ms. The crate's own docs describe the editor as built for about 50,000 lines.

## Tree layout and connectors. VERIFIED

A pure `layout(&Node, Dir) -> Layout` places cards, which are ordinary `div` elements. One `PathBuilder::stroke` path drawn with `window.paint_path` inside a `canvas` draws every connector. Shot `tree-topdown-mailbox.png` shows a red mailbox at 1,200, an amber one at 150, and a `+9950 more` card.

## Zoom, pan, and click. VERIFIED with synthetic input only

Input was sent through `window.dispatch_event`. The wheel zoomed from 1.0 to 0.64 about the cursor, a 400 by 200 drag moved the view by exactly 400 by 200, and a click printed `CLICK pid <0.10397.0>` (`logs-tree-input.txt`). A real mouse was not used.

## Restart flash. VERIFIED

Killing `Target.Counter` logged `FLASH Target.Sup/workers#0/'Elixir.Target.Counter'#0 <0.145.0> -> <0.10397.0>`. Shot `tree-flash.png`. About 15 snapshots without a kill gave no false flash. DynamicSupervisor children all have the id `undefined`, so the prototype keyed them by position.

## Top-down against left-to-right. VERIFIED

With 50 children, top-down is 9,922 px wide and needs zoom 0.12 to fit, which is unreadable (`tree-topdown-fit.png`). Left-to-right is 3,874 px tall and scrolls like a list (`tree-left-to-right.png`). At 500 children the sizes are 92,722 px wide against 36,274 px tall. Left-to-right reads better.

## Timing. VERIFIED

| | 57 vertices | 507 vertices |
|---|---|---|
| Layout | 0.02 to 0.08 ms | 0.10 to 0.35 ms |
| Render to painted, first frame | 6 to 8 ms | 32 ms |
| Render to painted, steady | 1 to 3.5 ms | 6 to 14 ms |

Panning 507 vertices for 5 s, 3 runs of 299 frames, gave a frame interval of p50 16.66 ms and p95 17.1 to 18.3 ms, and frame CPU of p50 6.1 to 6.7 ms and p95 7.4 to 7.6 ms. The 60 Hz display sets the interval, not the CPU. The single connector path costs 2.9 to 3.9 ms of that because nothing off screen is skipped.

## What the real shell should do differently

1. Pin the GPUI versions, keep the `RUSTC_BOOTSTRAP` workaround or pin an older toolchain, add `gpui-pre-platform`, and treat the Metal Toolchain as a build requirement.
2. `BufferStore` counts its own versions from `InputEditsEvent`, because the editor has none, and does not rely on `set_value` emitting an event.
3. Wrap `apply_lsp_edits` so it sorts edits last to first and restores the user's selection.
4. The shell keeps diagnostics in its own store, maps them forward through the edit deltas, and pushes them back after every edit, because the editor clears them on each keystroke.
5. Lay supervision trees out left to right by default.
6. Draw only the cards and edges on screen from the start.
7. Key DynamicSupervisor children by pid and never flash them.
8. `elide-drive` can use `window.dispatch_event` through an `AnyWindowHandle` update and `screencapture -l <CGWindowID>`. After an update from an async task, call `window.refresh()`.

## Rust 1.100.1. VERIFIED, no workaround

On 2026-12-03 the operator upgraded to Rust 1.100.1. The same `Cargo.toml` and `Cargo.lock`, built without `.cargo/config.toml` and with `RUSTC_BOOTSTRAP` unset, compiled on stable in 1 min 48 s with only unused-code warnings (`build-rust-1.100.1.log`). The editor opened `samples/demo.erl` with Erlang highlighting and first paint at 436 ms (`shots/editor-erlang-rust-1.100.1.png`). The real shell needs no `RUSTC_BOOTSTRAP`.
