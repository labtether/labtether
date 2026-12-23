# Design

How the desktop app and the app in the browser look. Both are the same GPUI
code. The iOS app keeps its own controls and system font and uses the same
colour roles.

## Where the values live

| File | What it holds |
|---|---|
| `rust/crates/ui-kit/src/tokens.rs` | Every colour, for the dark and the light theme. A test checks text at 4.5:1 and status dots at 3:1 |
| `rust/crates/ui-kit/src/text.rs` | The type scale and the fonts |
| `rust/crates/ui-kit/src/icons.rs` | The line icons |
| `rust/crates/ui-kit/src/layout.rs` | Sheets, rows and spacing |

Views read colours through `theme()` and pick them by role. No view names a
hex colour.

## Colour roles

| Role | Use |
|---|---|
| `canvas` | Window background |
| `surface` | Sheets and the sidebar |
| `popover` | Menus, dialogs, toasts |
| `sunk` | Text fields and terminal output |
| `text`, `text2`, `text3` | Primary, secondary and quiet text |
| `accent` | The one filled button on a page, focus and text selection |
| `ok`, `warn`, `bad` | Status dots |
| `warn_text`, `bad_text` | Status words |
| `bad_fill` | The button for something that cannot be undone |
| `chart`, `chart_fill` | The one hue of a chart, which is never a status |

## Rules

- **Accent:** at most one filled button on a page. Switches, checkboxes and
  selected tabs do not use it.
- **Shape:** content sits on sheets on the canvas. No sheet inside a sheet.
- **Lists first:** one row per thing. The name, then a quiet second line. A
  problem replaces the second line, in `warn_text` or `bad_text`.
- **Status:** a word plus a time: "Offline since 21:12", "Recovered at 14:05".
- **Type:** the system font; Inter in the browser. Mono only for commands,
  paths, code, logs and terminals.
- **Icons:** outlined, in the colour of the text beside them. Never in a
  coloured box.
- **Not used:** gradients, glows, glass, left accent bars, KPI tiles, emoji,
  rainbow charts, raw IDs in normal views.
- **Words:** the "No AI slop" rules in [AGENTS.md](../AGENTS.md).
