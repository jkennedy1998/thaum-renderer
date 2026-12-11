# thaum-renderer/domain/modules/shared/preset-list

## purpose
Own reusable interaction state for named preset lists so renderer and consumer modules share saving, scrolling, apply selection, inline rename, and delete behavior without sharing any preset payload or application semantics.

## owns
- `PresetListController` state for one independently scrollable named list
- primary-button SAVE activation
- button-aware item selection events
- double-left rename and double-right delete detection
- inline rename keyboard state and emitted semantic actions
- list viewport range and row-scroll math over the shared `ScrollState` seam

## does not own
- preset payload shapes, capture, application, or persistence
- row geometry, panel drawing, or host-specific labels
- module pointer routing or keyboard dispatch
- tool-specific left/right/middle apply meaning

## children-encapsulations
- none

## contents
- `preset_list.rs`
  - reusable controller, semantic actions, and focused inline tests
- `contract.md`
  - boundary truth

## dependencies
- `thaum-renderer/domain/modules/shared/click-timing/`: `DoubleClick`
- `thaum-renderer/domain/modules/shared/scroll-state/`: `ScrollState`
- `thaum-renderer/domain/modules/shared/text-entry/`: `TextEntryField`
- `thaum-renderer/domain/modules/`: `ModulePointerButton`

## exposed interfaces
- `PresetListController`
  - controller for one named preset list; host maps rows to item indices and consumes actions
- `PresetListAction`
  - `Save`, button-aware `Apply`, `Rename`, and `Delete` events for the host payload
- `PRESET_RENAME_MAX_CHARS`
  - canonical inline preset-name length limit

## interface consumers
- `thaum-painter/domain/modules/individuals/tool-presets/`

## artifacts
- none

## tests
- inline `preset_list.rs` tests
  - light
  - validates save gating, first-click apply plus second-click rename/delete, rename commit, and independent list scrolling

## data
- none

## notes
- A host owns payload-specific behavior. This permits Tool Presets to retain its left/right/middle hand-apply semantics while Layouts and Colors use their own application callbacks.
