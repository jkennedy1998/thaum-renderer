# thaum-renderer/domain/ui-layout-presets

## purpose
Own the reusable renderer layout snapshot shape: a user-named camera/view plus registered singleton-module UI state, independent of a host application's registry, palette, storage, or instance lifecycle.

## owns
- serializable `UiLayoutPreset { name, camera, modules }`
- capture from one renderer `Camera` and host-selected persisted singleton-module states
- preserving unknown module IDs for a host to harmlessly ignore while applying its layout callback

## does not own
- live `ModuleRegistry` mutation or choosing how a host applies a layout
- layout persistence or user-library initialization
- palette/color snapshots, painter files, multiplayer/shared-session state, or document state
- repeatable instance module creation, removal, or restoration

## children-encapsulations
- none

## contents
- `ui_layout_presets.rs`
  - typed layout-preset model, capture helper, and focused model tests
- `contract.md`
  - boundary truth

## dependencies
- `thaum-renderer/domain/camera/`: `Camera`
- `thaum-renderer/domain/persistence/ui-session-state/`: `PersistedCameraUiState`, `PersistedModuleUiState`

## exposed interfaces
- `UiLayoutPreset::new(name, camera, modules)`
  - construct a layout from persisted state, including authored host starters
- `UiLayoutPreset::capture(name, camera, modules)`
  - capture a renderer camera and host-selected singleton modules into a palette-free layout

## interface consumers
- none

## artifacts
- none

## tests
- inline `ui_layout_presets.rs` tests
  - light
  - validates camera/module capture, serialization of arbitrary names and zooms, preservation of unknown module IDs, and absence of palette/color/instance fields

## data
- none

## notes
- Application hosts apply `camera` and `modules` through their own callbacks. This keeps the generic type usable without coupling it to a concrete `ModuleRegistry` or application-specific module IDs.
