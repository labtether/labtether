# Design

How the desktop app and the app in the browser look. Both are the same GPUI
code. The iOS app keeps its own controls and system font and uses the same
colour roles.

## Where the values live

| File | What it holds |
|---|---|
| `rust/crates/ui-kit/src/tokens.rs` | Every colour, for the dark and the light theme. A test checks text at 4.5:1 and status dots at 3:1 |
| `rust/crates/ui-kit/src/text.rs` | The type scale and the fonts |
| `rust/crates/ui-kit/src/icons.rs` | The line icons, one for each kind of device |
| `rust/crates/ui-kit/src/logos.rs` | The logos of well-known services, by name or container image |
| `rust/crates/ui-kit/src/picture.rs` | The tile at the start of a row, and the thin bar |
| `rust/crates/ui-kit/src/layout.rs` | Sheets, rows and spacing |
| `rust/crates/ui-state/src/pages.rs` | The sidebar, and which pages are tabs of one entry |

The app follows the theme of the system until a person chooses light or dark in
Settings or with the button beside the search field. On Linux it is dark until
then. The choice stays on that computer or in that browser.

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
- **Devices:** an outlined tile shows the kind of device. Only a warning or a
  fault puts a dot on its corner, and the words next to it say the same.
- **Measurements:** a thin grey bar with the number after it, in columns under
  one line of headings. It has a colour only when it breaks an alert rule. A
  narrow page shows only the numbers, and then only the names.
- **Guests:** a VM or a container hangs on a line below its host. A list that
  is filtered has no lines.
- **Services and containers:** the logo in a tile, or a line icon. A problem puts a
  dot on its corner and a word behind the host. No word while it is up.
- **Topology:** hosts stand in rows with their guests below them. Links run
  between the rows, never through a device, and side by side where they meet.
- **Sections:** the buttons of a section stand beside its title. Short sections may
  stand in two columns.
- **New or Add:** "New" for what LabTether makes (group, user, action, API key), "Add"
  for what exists already (device, connection, console, channel).
- **Main button of a form:** "Create" below a title with New, "Add" below a title with
  Add, "Save" for a change.
- **Page of one thing:** "Devices > pve01" with its tile and state, the buttons at the
  end, then tabs. The same for an open folder, log, screen and recording.
- **Page of a device:** charts stand in a grid, with the facts beside them, or below
  them in a narrow window.
- **Links:** in the rows of a list and beside a heading they are underlined only
  under the pointer. In the details of one thing they always are.
- **Navigation:** one entry for each place. Pages that belong together are tabs
  below one title: Automations and Settings.
- **Not used:** gradients, glows, glass, left accent bars, KPI tiles, rows of
  counts, emoji, rainbow charts, raw IDs in normal views.
- **Words:** the "No AI slop" rules in [AGENTS.md](../AGENTS.md).
