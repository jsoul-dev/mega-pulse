# Design Rules (`DESIGN.md`)

Project design taste rules for **MEGA Pulse** (Rust + GPUI). Every rule traces directly to explicit user feedback and confirmed decisions.

## Color & Surfaces

- **Use the layered Apple dark palette in `src/ui/theme.rs` and always sync `gpui_component::Theme` via `theme::apply_app_theme(cx)` at startup.**
  Tokens: `#0B0D11` canvas, `#10131A` sidebar, `#161A23` card surface, `#1C212C` elevated surface, `#252B38` 1px borders, `#8492A8` WCAG AA muted ink, `#1E6BE6` primary blue, and `#CF2432` MEGA crimson reserved strictly for the brand mark and destructive confirmation actions (never solid red buttons on table rows).
  Why: keeps custom GPUI cards and stock `gpui-component` controls (buttons, switches, inputs, dialogs, scrims, scrollbars) visually cohesive with modern Apple dark craft instead of mixing stark default-white widgets with dark slate.
  <!-- 2026-12-27: "i really want a redesign to make this more modern, check the apple design by emil kowalski" + confirmed "yes write all" -->

- **Match inner table/callout corner radii to their parent rounded card.**
  Table headers and trailing rows inside `card()` (`rounded(px(14.0))`) must apply `.rounded_t(px(13.0))` / `.rounded_b(px(13.0))` so elevated row backgrounds never bleed past rounded card corners.
  Why: square inner row fills poke through rounded card corners in GPUI.
  <!-- 2026-12-27: "some ui have problems" (screenshot of Files table header corner bleed) -->

- **Use the Pulse Cloud brand mark (`assets/logo/megapulse-symbol-white.svg` & `assets/app.ico`) across the GPUI sidebar, README hero, and Windows `.exe` / taskbar / titlebar.**
  Why: an original, zero-letter 100/100 audited geometric mark (cloud monolith sliced by a negative-space heartbeat) that communicates MEGA Pulse cleanly from 256 px down to 16 px.
  <!-- 2026-12-27: "create a more unique logo, don't lock yourself behine on these simple, letter kind of logos" + "woah i really liked C the pulse cloud" -->

## Spacing & layout

- **Always use auto-hiding overlay scrollbars (`overflow_y_scrollbar()`) with `pr(px(38.0))` right gutter padding on scrollable workspace views.**
  Why: standard scrollbars sitting flush against account cards look crowded and ugly; overlay scrollbars with generous right gutter clearance never touch card borders.
  <!-- 2026-12-27: "fix that scrollbar its a bit close to the accounts and kinda ugly" -->

- **Give page header title/subtitle blocks `.flex_1().min_w(px(240.0))` alongside `.flex_wrap()` button groups.**
  Why: long subtitles without `flex_1()` expand to intrinsic text width and push right-aligned header buttons (`Refresh All`, `Reload`) off the right edge of the window.
  <!-- 2026-12-27: "some ui have problems" (screenshots of Refresh All and Reload clipped at right window edge) -->

- **Always use `.flex().flex_row()` (never `.h_flex()`) for multi-card rows that need equal-height cards, paired with `.v_flex().justify_between()` on each card.**
  Why: `gpui_component`'s `.h_flex()` injects `.items_center()`, which shrinks shorter cards vertically to their content height instead of stretching them to match their tallest sibling (`align-items: stretch`).
  <!-- 2026-12-27: "the combined mega storage and inactivity health card are not the same height" -->

- **Never place bare `.truncate()` directly inside a `.v_flex()` or non-flex `div()` in GPUI; always wrap each single-line truncated element in `div().w_full().h_flex().child(div().flex_1().min_w_0().truncate()...)` (or `theme::truncated_line(...)`) and pair user-meaningful truncated values (emails, paths, account labels) with a `Tooltip`.**
  Why: GPUI's Taffy layout engine collapses bare `.truncate()` children inside `.v_flex()`/block containers down to `...`; an `.h_flex()` parent with `.flex_1().min_w_0()` gives the text track a definite bounded width, and a `Tooltip` keeps the full value inspectable.
  <!-- 2026-12-27: "also the megacmdsession only shows 3 dots instead of the label or name or email" -->

- **Never use `gpui_component::switch::Switch::label(...)`; always pair an unlabeled `.flex_shrink_0()` `Switch` with a separate text `div()` in a clickable `.h_flex()` row (`on_mouse_down(MouseButton::Left, ...)`).**
  Why: `gpui-component 0.5.1`'s built-in `Switch::label(...)` compresses the switch thumb track and overlaps the first letter of the label text, while making the full row clickable restores a WCAG 2.5.8 (`>= 24px`) target size (safe because `Switch` stops left-mouse propagation).
  <!-- 2026-12-27: screenshot of Export Accounts switch overlapping "Encrypt with..." + v1.0.4 UI review -->

- **Render toast notifications in a bottom-right overlay stack (`bottom: 18px; right: 20px`), never top-right, with `.occlude()` on every toast card, distinct semantic icons (`CircleCheck`/`Info`/`TriangleAlert`/`CircleX`), `.small()` dismiss buttons with tooltip, sticky errors, hover-pause on timed dismissal, and a 200ms cubic ease-out fade.**
  Why: top-right toasts cover primary page header actions (`Refresh All`, `Upload`, `Reload`); bottom-right toasts with `.occlude()`, semantic icons, sticky errors, and hover-pause stay legible, accessible, and never click through onto underlying controls or modal scrims.
  <!-- 2026-12-27: "can you move the toast notification to bottom right instead of upper right" + v1.0.4 UI review -->

## Interaction

- **Never open a Windows console window on desktop GUI launch.**
  Keep `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` in `src/main.rs` and `CREATE_NO_WINDOW` (`0x0800_0000`) on all child processes (`MEGAclient.exe`, `reg.exe`), attaching to the parent console (`AttachConsole(ATTACH_PARENT_PROCESS)`) only when CLI arguments are passed.
  Why: double-clicking a native desktop `.exe` should open only the app window, never a stray Command Prompt behind it.
  <!-- 2026-12-27: "why does a cmd window opens with the exe?" -->

- **Multi-item user-managed lists (like Accounts) must support persisted manual ordering controls (`↑` / `↓` with tooltips).**
  Why: lets the operator keep their primary or highest-priority MEGA accounts at the top of the workspace instead of rigid insertion-only order.
  <!-- 2026-12-27: "allow to reorder the accounts" + confirmed "yes write all" -->
