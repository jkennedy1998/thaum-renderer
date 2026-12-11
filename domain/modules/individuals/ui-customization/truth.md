# thaum-renderer/domain/modules/individuals/ui-customization design truths

### 2026-12-11T13-28-00Z-ui-colors-becomes-a-ui-module
- j-quote: "No I think I think UI colors needs to be a UI module now that I've thought this through"
- interpretation: `UiCustomizationModule` ("UI COLORS") stops being color-only; it expands into a broader "UI module" that also owns the new layout-preset controls (save/list/apply/rename/delete) and the moved RESET LAYOUT button.

### 2026-12-11T13-28-00Z-reset-layout-moves-into-the-ui-module
- j-quote: "I think reset layout is a button that we could move to this new module that's a great catch it doesn't need to be on that bottom bar anymore It really should be on the UI module I think that would be quite clean."
- interpretation: the painter's `layout:reset` command-bar button (currently in `module_menu_buttons`/`handle_command_bar_button` in thaum-painter's `main.rs`) relocates into the UI module's own click handling; it stops being a bottom-bar command.

### 2026-12-11T13-28-00Z-layout-preset-buttons-mirror-tool-presets-ux
- j-quote: "we're going to need to be able to save a preset get rid of a reset and then show the listed resets and be able to set them to me that kind of sounds like our preset tools logic slightly. We could do double right Click to get rid of a reset and double left Click to rename a preset and then there could be like a plus button to have the current preset saved"
- interpretation: named layout presets reuse the exact tool-presets interaction model (`domain/modules/individuals/tool-presets` in thaum-painter): a `+`/SAVE action captures the current layout as a new named preset, double-left-click renames, double-right-click deletes, a listed row applies. Should reuse the existing shared `DoubleClick` helper (`domain/modules/shared/click-timing`).

### 2026-12-11T13-28-00Z-layout-preset-feature-lives-at-the-renderer-level
- j-quote: "since modules in general are set in the renderer I could even see using this behavior of saving them... as a renderer feature so we could put it on UI colors"
- interpretation: the named-layout-preset mechanism is a `thaum-renderer`-owned concept (new sibling domain next to `domain/persistence/ui-session-state`), not painter-specific, so other renderer consumers (thaum-painter, sound box, future game UIs) can reuse it. Scope for now is the non-instance, singleton module set only — repeatable "instance" modules (e.g. sound box nodes) are explicitly deferred/unresolved: "maybe it just saves modules that aren't instances... we don't necessarily need that in the painter atm but it could be usefull later."

### 2026-12-11T13-35-54Z-layout-presets-exclude-palette
- j-quote: "I don't think a layout preset should capture palette colors"
- interpretation: a layout preset captures only UI-layout state; palette colors remain a separate concern and must not be applied, overwritten, or persisted inside a named layout.

### 2026-12-11T13-35-54Z-layouts-are-user-state-and-release-is-gated
- j-quote: "we should make sure that this is cleanly separated where things are user and where things are file based"
- model-quote: "the end of this Plan can be with making sure that the GitHub is updated and pushed out live so that people can use this after I approve a delivered windows build. We will need the builds working for Mac Windows and Linux."
- interpretation: named layouts are per-user UI state rather than painter-file/shared-document data; release happens only after J approves a delivered Windows build and all three platform build lanes are working.

### 2026-12-11T14-24-00Z-four-authored-layouts-capture-view-scale
- j-quote: "lets used the names grand, large, mid, mini"
- model-quote: "each view is a different level of view"
- interpretation: Grand, Large, Mid, and Mini are the four named painter starter layouts. A layout captures its authored camera/view scale as well as singleton-module state, while reducing visible panels as the view becomes smaller: Grand `0.15258789`, Large `0.19073486`, Mid `0.23841858`, Mini `0.29802322`.

### 2026-12-11T14-24-00Z-color-presets-are-a-separate-user-library
- j-quote: "ideally no colors are saved in these presets, and we can have color saved presets"
- model-quote: "use my ones now from the files i gave you to make the color preset \"parchment\" and use the default dark blue one from the current default we had as something like \"navy\""
- interpretation: named color presets are a separate per-user palette library. Seed Parchment from J's supplied UI captures and Navy from the renderer default; a layout never stores or applies either palette.

### 2026-12-11T14-24-00Z-two-scrollable-preset-lists-share-one-mechanism
- j-quote: "users are going to have to be able to have these presets saved too. maybe we could have two list of presets on the layout module so we can keep things super minimal for the user.... then they can scroll on this module"
- model-quote: "double click to rename coor preset, double right click to delete it. left click to set it. right click also sets it. there should be a shared implementation for preset kind of things. we have this with the tool presets already."
- interpretation: the renderer UI module has independently scrollable Layouts and Colors lists. Both reuse one shared preset-list interaction seam, including double-left rename and double-right delete; either left or right click applies a color preset.

### 2026-12-11T14-30-00Z-no-reset-ui-button
- j-quote: "lets omit the button. the entries to different UI layouts / color setups is through here."
- interpretation: remove the painter command-bar RESET LAYOUT action and provide no reset replacement inside UI. Named Layout and Color preset entries are the only UI setup switching surface.

### 2026-12-11T21-08-00Z-three-sections-renamed
- j-quote: "let's do these three let's do UI layouts Actually let's make it \"interface preset\" \"interface scheme\" and \"set scheme\""
- interpretation: the UI panel's three categories are named interface preset (layout list), interface scheme (color list), and set scheme (per-role editing), replacing the LAYOUTS/COLORS/ROLES labels.

### 2026-12-11T21-08-00Z-sections-share-height-equally
- j-quote: "I wish that it would expand out wider if the module was taller so that it would fit the contents and then scroll the rest that didn't fit ideally equally for the three categories"
- interpretation: section viewports are computed from the panel's live height and split equally across the three sections; overflow scrolls inside each section instead of lower sections being clipped.

### 2026-12-11T21-08-00Z-ui-panel-always-open-top-right
- j-quote: "the UI module I think it would be nice if it was always open on each of these four presets probably on the right side of all of the contents that are open"
- model-quote: "let's make sure the UI module is on the top right of all of the four setups"
- interpretation: every starter layout (Grand/Large/Mid/Mini) carries the UI panel open, positioned right of the rightmost open module and top-aligned with the topmost open module; it may start partly outside the standard view.

### 2026-12-11T21-08-00Z-camera-pan-zoom-preset-is-future-work
- j-quote: "I wonder if it would even make sense to save where the camera is. Like the the Pan if we could save the pan and the zoom in those UI presets I think that would be really good because that's what I that's what I built the UI resets for is I built them to B in particular camera views. I don't think we need to do that in this pass actually maybe we could leave a note there that that's a potential improvement"
- interpretation: a dedicated camera pan/zoom preset kind is recorded as a potential future improvement, not this pass; layout presets already capture camera zoom and HUD pan today.
