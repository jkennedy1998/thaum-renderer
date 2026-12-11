# thaum-renderer/domain/persistence/ui-session-state

## purpose
Own the renderer-neutral serialized envelope for one application's current UI snapshot and its per-user named layout/color preset libraries.

## owns
- persisted camera/view and singleton-module UI state shapes
- persisted live semantic palette snapshot
- independent `layout_presets` and `color_presets` library fields
- the one-time preset-library initialization marker and guarded initializer

## does not own
- application disk paths, file I/O, user identity, or session loading policy
- application-authored first-run layout entries
- applying a layout to a live registry/camera or applying colors to a live palette
- painter document, tool, multiplayer, or shared-session state

## children-encapsulations
- none

## contents
- `ui_session_state.rs`
  - serializable renderer UI state, palette snapshot conversion, and compatibility tests
- `contract.md`
  - boundary truth

## dependencies
- `thaum-renderer/domain/camera/`: `Camera`, camera profiles
- `thaum-renderer/domain/modules/shared/ui-palette/`: `UiColorRole`, `UiPalette`, `UiColorPreset`
- `thaum-renderer/domain/ui-layout-presets/`: `UiLayoutPreset`

## exposed interfaces
- `PersistedRendererUiSessionState::new(camera, modules, palette)`
  - snapshot a live renderer UI without implicitly creating named presets
- `PersistedRendererUiSessionState::initialize_preset_library(layouts, colors) -> bool`
  - atomically store host-supplied first-run preset entries once; false leaves an initialized library untouched
- `PersistedUiPaletteState::{from_runtime, apply_to_runtime}`
  - convert the live semantic palette to/from persisted role values

## interface consumers
- `thaum-painter/domain/user-state/user-session-state/`: `PersistedRendererUiSessionState`
- `thaum-painter/orchestration/build-commands/`: `PersistedRendererUiSessionState`

## artifacts
- none

## tests
- inline `ui_session_state.rs` tests
  - light
  - validates legacy JSON defaults, independent layout/color library serde, and preserving intentional delete-all state across restart

## data
- none

## notes
- A missing initialization marker means an old or fresh session. Each host chooses its own starters then calls the guarded initializer and persists the result.
