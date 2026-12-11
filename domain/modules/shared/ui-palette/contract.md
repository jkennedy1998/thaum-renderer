# thaum-renderer/domain/modules/shared/ui-palette

## purpose
Own renderer-wide semantic UI color roles, the live shared palette, and named palette-only snapshots that users can save and apply without changing their UI layout or document.

## owns
- the seven `UiColorRole` semantic slots and their stable persisted names
- `UiPalette`, including the renderer's default Navy colors
- serializable `UiColorPreset` / `UiColorPresetColor` capture, normalization, and palette-only application
- built-in named starter entries: Navy and Parchment

## does not own
- module layout, camera/view state, or module lifecycle
- painter/document/shared-session persistence of presets
- what chrome any consuming module draws with a given semantic role
- the canonical working palette used by color pickers and sprite decoding (`sprite_color_space::canonical_sprite_palette`)

## children-encapsulations
- none

## contents
- `ui_palette.rs`
  - semantic role enum, shared palette, named color-preset model, and focused behavior tests
- `contract.md`
  - boundary truth

## dependencies
- `thaum-renderer/domain/cell-color/`: `CellColor`

## exposed interfaces
- `UiColorRole::{ALL, label, persisted_name, from_persisted_name}`
  - enumerate, display, and safely resolve every supported semantic role
- `UiPalette::{get, get_rgb, set, set_rgb}`
  - read or mutate the host's live semantic UI palette
- `UiColorPreset::{capture, navy, parchment, normalized, apply_to}`
  - capture, normalize, and apply a palette-only named preset

## interface consumers
- `thaum-renderer/domain/persistence/ui-session-state/`: `UiColorRole::{persisted_name, from_persisted_name}`, `UiPalette`
- `thaum-renderer/domain/modules/individuals/ui-customization/`: `UiColorRole`, `UiPalette`
- `thaum-renderer/domain/modules/individuals/color-picker/`: `UiColorRole`, `UiPalette`

## artifacts
- none

## tests
- inline `ui_palette.rs` tests
  - light
  - validates default role separation, targeted live mutation, shared palette clones, stable role naming, exact Navy/Parchment values, capture/apply isolation, and malformed/partial preset normalization

## data
- none

## notes
- Navy is captured from `UiPalette::default()` so the built-in color preset follows the renderer's historical default exactly.
- Parchment contains J's supplied semantic-role RGB values.
- Unknown stored role names are discarded during normalization and missing known roles fall back to Navy; this keeps one bad library entry from invalidating a session file.
