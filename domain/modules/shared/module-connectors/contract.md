# thaum-renderer/domain/modules/shared/module-connectors

## purpose
Own generic, opt-in 3×3 connector-node geometry and interaction presentation for renderer modules without owning any consumer's graph semantics.

## owns
- `ModuleConnector` input/output side geometry, wall center, exterior pipe anchor, and 3×3 hit region
- `ConnectorStack` vertical packing: `n` 3×3 nodes spanning `2n + 1` rows with one shared `┣━┫` border row per stacked pair, plus each stacked node's wall center, pipe anchor, and 3×3 hit region
- the connector skin: Bright frame and Vivid signal label in its idle state
- presentation-only connector states for drag origin, compatible target, and snapped target

## does not own
- application port identity, signal types, link compatibility, graph persistence, or runtime behavior
- raw pointer capture/dispatch, owned by the parent renderer module registry
- application-specific cable routing or link deletion behavior

## children-encapsulations
- none

## contents
- `module_connectors.rs`
  - connector geometry, cells, hit-test, visual states, and focused tests
- `connector_stack.rs`
  - stacked-node packing (shared border rows), per-node centers/anchors/hit regions, cells, and focused tests
- `contract.md`
  - connector boundary contract

## dependencies
- `thaum-renderer/domain/modules/shared/ui-palette/`: `UiColorRole`, `UiPalette`
- `thaum-renderer/domain/cell/`: `Cell`, `CellGraphic`, `CellWeight`
- `thaum-renderer/domain/modules/`: `ModuleRect`

## exposed interfaces
### ModuleConnector — generic module-wall connector geometry
send: { side: ConnectorSide, signal: char, rect: ModuleRect, palette: UiPalette }
returns: { wallCenter: tuple, pipeAnchor: tuple, cells: Cell[] }
effects: none
via: rpc `ModuleConnector`

### ConnectorVisualState — generic compatibility presentation state
send: { state: ConnectorVisualState }
returns: { frameRole: UiColorRole, signalRole: UiColorRole }
effects: none
via: rpc `ConnectorVisualState`

## interface consumers
- `thaum-soundbox/domains/modules/shared/`: connector drawing and anchors
- `thaum-soundbox/domains/rendering/render-space/`: gesture highlights

## artifacts
- none

## tests
- `module_connectors.rs` inline tests
  - light
  - validates anchors, 3×3 hit bounds, corrected tee orientation, and Bright-frame/Vivid-label idle skin.
- `connector_stack.rs` inline tests
  - light
  - validates the `2n + 1` stacking math, shared `┣━┫` border rows, two-row center steps, per-node anchors/hit regions, and idle skin parity with a single connector.

## data
- none

## notes
- Compatibility state is deliberately presentation-only so menu/item slots can reuse the visual vocabulary later without coupling to soundbox or reviving an application interaction runtime.
- The stack keeps each node's interior a compact one-cell graphic — that is what makes shared-border packing possible; wider node interiors would need full 3-row spacing per node.
