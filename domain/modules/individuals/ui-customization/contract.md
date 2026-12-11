# thaum-renderer/domain/modules/individuals/ui-customization

## purpose
Own the renderer's visible **UI** panel: two independently scrollable named preset lists for user UI layouts and semantic palettes, alongside direct per-role palette editing. Its three sections — **interface preset**, **interface scheme**, and **set scheme** — share the panel's content rows equally and scroll their own overflow.

## owns
- `UiCustomizationModule` drawing, row geometry, hit testing, list wheel routing, hotspots, and gizmo behavior
- two composed `PresetListController` instances: interface preset (layouts) and interface scheme (colors)
- the equal-share section viewport split and the set-scheme role scroll
- layout/color save, apply, rename, and delete event handling against host-provided shared libraries
- direct left/right hand color assignment to individual `UiColorRole` entries

## does not own
- camera or `ModuleRegistry` state; a consuming host supplies layout capture/apply callbacks
- user-session file I/O, first-run library seeding, or durable persistence policy
- layout/color preset models or generic list interaction mechanics
- painter document, tool, multiplayer, or shared-session state

## children-encapsulations
- none

## contents
- `ui_customization_module.rs`
  - UI panel composition, callbacks, input routing, and focused interaction tests
- `contract.md`
  - boundary truth
- `truth.md`
  - J's durable UI-preset design decisions

## dependencies
- `thaum-renderer/domain/modules/`: `Module`, pointer/wheel dispatch, `ModuleRect`
- `thaum-renderer/domain/modules/shared/preset-list/`: `PresetListController`, `PresetListAction`
- `thaum-renderer/domain/modules/shared/ui-palette/`: `UiPalette`, `UiColorPreset`, `UiColorRole`
- `thaum-renderer/domain/ui-layout-presets/`: `UiLayoutPreset`

## exposed interfaces
- `UiCustomizationModule::new(id, rect, palette, get_left_rgb, get_right_rgb)`
  - create the panel with direct semantic-role editing and empty preset-library handles
- `UiCustomizationModule::with_preset_libraries(layouts, colors, capture_layout, apply_layout)`
  - bind user-owned named libraries and application-owned layout callbacks
- `UiCustomizationModule::on_key_capture(label) -> bool`
  - route inline rename input while either list owns keyboard focus

## interface consumers
- `thaum-painter/orchestration/build-commands/`: `UiCustomizationModule::{new, with_preset_libraries, on_key_capture}`

## artifacts
- none

## tests
- inline `ui_customization_module.rs` tests
  - light
  - validates independent list scrolling, layout callback/palette isolation, primary color application, shared save/rename behavior, and direct role recoloring

## data
- none

## notes
- There is deliberately no reset UI control. Named Layout and Color entries are the sole UI-setup switching surface.
- Preset libraries are shared handles because the application owns persistence; the panel only mutates them in response to explicit user interaction.
- Section viewports are computed from the live panel height, never a fixed row count: a taller panel grows all three sections equally, a shorter one scrolls inside each. The remainder rows go to the preset lists first because they grow with user content.
- Potential future improvement (J 2026-12-11): a dedicated camera pan/zoom preset kind. Layout presets already capture camera zoom and HUD pan, so no separate mechanism exists yet.
