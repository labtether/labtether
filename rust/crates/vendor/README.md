# Vendored Crates

This directory holds minimal, auditable `[patch.crates-io]` overrides used by the
LabTether Rust workspace.

## Upgrade Provenance Rule

Every vendored crate update uses two separate commits:

1. **Unmodified upstream snapshot** from crates.io (or pinned upstream git commit).
2. **LabTether patch commit** with narrow, documented changes on top.

This keeps `git diff <upstream-commit>..<patch-commit>` clean and easy to rebase
when a newer upstream release lands.

## Vendored Crates

| Crate | Upstream Base | Purpose |
|---|---|---|
| `alacritty_terminal` | `0.26.0` (git snapshot) | Browser/WASM terminal support |
| `gpui` | `0.3.0` (crates.io) | Taffy layout-request reuse, painted line-layout retention, SVG decode cache + fast path, `uniform_list` sizing, `list` top-padding scroll fix, modality double-draw skip, variable-refresh repeat-frame skip, Windows immediate input draw (`window/at_once.rs`) |
| `gpui_platform_apple` | `0.3.0` (crates.io) | Background Metal device/pipeline pre-warming (`metal_renderer::prepare`), direct CoreText font lookup (`CTFontCreateWithName`), display-link input deferral and repeat-frame gating, `dispatcher::after_each_task` hook |
| `gpui_platform_macos` | `0.3.0` (crates.io) | Pre-launch startup (`start_first`), foreground task policy, held-until-drawn first frame, lazy keyboard layout resolution, async `open_url`, click/hover immediate input draw |
| `gpui_platform_windows` | `0.3.0` (crates.io) | Background DirectWrite + icon pre-warming (`start_early`), cached `IDWriteTextFormat1` per `(FontId, Pixels)`, deferred mid-frame `device_lost` recovery |
| `gpui_renderer_wgpu` | `0.3.0` (crates.io) | Background Linux wgpu instance/adapter/device/pipeline pre-warming (`made_ahead::make_ahead`), shared pipeline/shader caches, fast glyph rasterization and cosmic-text font lookup |

## Verification

Whenever you bump GPUI or edit a vendored crate:

```sh
cargo xtask check-latest-gpui
cargo xtask check-policy
cargo deny check
python3 scripts/ci/check-line-limit.py
```
