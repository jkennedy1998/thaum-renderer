use crate::{
    canonical_sprite_palette, title_hotspot, Cell, CellColor, CellGraphic, CellGroup,
    CellGroupIntakeBehavior, CellPoint, CellWeight, GizmoBar, GizmoClickOutcome, GizmoKind,
    GizmoState, Hotspot, Module, ModulePointerEvent, ModuleRect, PanelChrome,
    PersistedModuleUiState, UiColorRole, UiPalette, WorldPoint,
};

/// One swatch's footprint in cells, plus how many swatches fit across the
/// content width. The block size steps down as the palette grows so every
/// color stays visible at a glance instead of truncating off the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SwatchLayout {
    block_w: i32,
    block_h: i32,
    columns: i32,
    /// Content rows available above the footer reserve.
    content_height: i32,
    /// Local y of the grid's bottom row (the footer reserve sits below it).
    base_y: i32,
}

impl SwatchLayout {
    /// How many swatches this layout can hold.
    fn capacity(&self) -> usize {
        (self.columns.max(0) * (self.content_height.max(0) / self.block_h.max(1))) as usize
    }

    /// Top-left cell offset (within the content area) of the swatch at
    /// `order_index` (0 = top-left). Rows aggregate downward from the top
    /// like an ordinary top-to-bottom list.
    fn position(&self, order_index: usize) -> (i32, i32) {
        let order_index = order_index as i32;
        let row = order_index / self.columns.max(1);
        (
            (order_index % self.columns.max(1)) * self.block_w,
            self.base_y + self.content_height - (row + 1) * self.block_h,
        )
    }

    /// The swatch order index under content-local `(x, y)`, if any.
    fn order_at(&self, local_x: i32, local_y: i32) -> Option<usize> {
        if local_x < 0
            || local_y < self.base_y
            || local_x >= self.columns.max(1) * self.block_w
            || local_y >= self.base_y + self.content_height
        {
            return None;
        }
        let row = (self.base_y + self.content_height - 1 - local_y) / self.block_h.max(1);
        let column = local_x / self.block_w.max(1);
        let order_index = (row * self.columns.max(1) + column) as usize;
        (order_index < self.capacity()).then_some(order_index)
    }
}

/// One display slot: an indexed swatch, or a ghost hand color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayEntry {
    pub rgb: [u8; 3],
    pub ghost: bool,
}

/// Picks the largest block size that still fits every swatch in the
/// content area above the footer reserve, stepping 3x2 -> 2x2 -> 2x1 ->
/// 1x1. Falls back to 1x1 (truncating only when the palette exceeds the
/// panel's absolute cell capacity) for a panel too small for anything
/// bigger. This is what both `draw()` and a click's hit-test read, so
/// they can never disagree about where a swatch is.
fn swatch_layout(rect: ModuleRect, footer_rows: i32, count: usize) -> SwatchLayout {
    let (content_width, content_height) = PanelChrome::content_size(rect);
    let content_height = (content_height - footer_rows).max(1);
    for (block_w, block_h) in [(3, 2), (2, 2), (2, 1), (1, 1)] {
        let columns = (content_width / block_w).max(1);
        let rows = count.div_ceil(columns as usize).max(1) as i32;
        if rows * block_h <= content_height {
            return SwatchLayout {
                block_w,
                block_h,
                columns,
                content_height,
                base_y: footer_rows.max(0),
            };
        }
    }
    SwatchLayout {
        block_w: 1,
        block_h: 1,
        columns: content_width.max(1),
        content_height,
        base_y: footer_rows.max(0),
    }
}

/// `(value, hue, saturation)` of one RGB color in 0..=1 / 0..360 / 0..=1
/// terms — the inputs of the display-order sort key. Value is the max
/// channel; hue is the standard HSV hue; saturation is delta/value (black
/// has no chroma and no meaningful hue, so it reads as saturation 0).
fn value_hue_saturation(rgb: [u8; 3]) -> (f32, f32, f32) {
    let channel = |index: usize| rgb[index] as f32 / 255.0;
    let (r, g, b) = (channel(0), channel(1), channel(2));
    let value = r.max(g).max(b);
    let delta = value - r.min(g).min(b);
    let saturation = if value <= 0.0 { 0.0 } else { delta / value };
    let hue = if delta <= 0.0 {
        0.0
    } else if value == r {
        ((g - b) / delta * 60.0).rem_euclid(360.0)
    } else if value == g {
        ((b - r) / delta * 60.0 + 120.0).rem_euclid(360.0)
    } else {
        ((r - g) / delta * 60.0 + 240.0).rem_euclid(360.0)
    };
    (value, hue, saturation)
}

/// The display sort key for one color: value-major (lightest first), hue
/// next, saturation descending as the tie-break. Poured into rows this
/// makes each row a lightness band running through the hues left to
/// right, so neighbors are close in both axes and no row starts mid-ramp
/// the way a hue-major linear order does. Grays (hue 0, saturation 0)
/// sit at the left edge of each band they fall in.
fn color_sort_key(rgb: [u8; 3]) -> (f32, f32, f32) {
    let (value, hue, saturation) = value_hue_saturation(rgb);
    (-value, hue, -saturation)
}

/// A flowing-list color picker drawing every color in the renderer's
/// canonical palette as one clickable swatch block, packed edge-to-edge
/// with no gap and wrapping to fit whatever width is currently
/// available. Display order is derived from the colors themselves —
/// lightness bands, lightest first, hue running left to right within
/// each band — so the list never reorganizes on click; clicking only
/// selects. Swatch blocks step down in size as the palette grows so
/// every color stays visible at a glance. Generic enough for any
/// thaum-renderer consumer, so it lives here rather than in a per-program
/// `individuals/`. Draws itself with the shared move/close/resize/seamless
/// gizmo bar.
pub struct ColorPickerModule {
    id: String,
    rect: ModuleRect,
    palette: UiPalette,
    indexed_palette: Vec<[u8; 3]>,
    /// The selected swatch's raw RGB, keyed by color rather than list
    /// position so a palette swap or re-sort never loses the selection.
    selected_rgb: Option<[u8; 3]>,
    /// Hand colors not yet in the indexed palette, drawn as ghost
    /// swatches (`▒`) sorted into the lightness bands by their own
    /// value/hue, so a user can see an unindexed hand color next to its
    /// neighbors and adopt it into the palette.
    ghost_rgbs: Vec<[u8; 3]>,
    gizmos: GizmoBar,
    gizmo_state: GizmoState,
    /// Bottom content rows a wrapper reserves for its own footer strip: the
    /// swatch grid lays out and hit-tests only the content rows above them,
    /// so wrapper-drawn footer content never shares a row with a swatch.
    footer_rows: i32,
    hidden: bool,
}

impl ColorPickerModule {
    pub fn new(id: impl Into<String>, rect: ModuleRect, palette: UiPalette) -> Self {
        let indexed_palette = canonical_sprite_palette().to_vec();
        Self {
            id: id.into(),
            rect,
            palette,
            selected_rgb: None,
            indexed_palette,
            ghost_rgbs: Vec::new(),
            gizmos: GizmoBar::standard(),
            gizmo_state: GizmoState::new(),
            footer_rows: 0,
            hidden: false,
        }
    }

    /// Reserves `footer_rows` bottom content rows for a wrapper's own
    /// footer strip: the swatch grid shrinks to the content rows above
    /// them, so the panel keeps one chrome (one bottom border) while the
    /// wrapper renders its strip inside the content area's bottom.

    pub fn with_indexed_palette(mut self, indexed_palette: &[[u8; 3]]) -> Self {
        self.set_indexed_palette(indexed_palette);
        self
    }

    pub fn with_footer_rows(mut self, footer_rows: i32) -> Self {
        self.footer_rows = footer_rows;
        self
    }

    /// Replaces the ghost swatches (hand colors not yet indexed). Ghosts
    /// already in the indexed palette are dropped, as are duplicates.
    pub fn set_ghost_rgbs(&mut self, ghost_rgbs: &[[u8; 3]]) {
        self.ghost_rgbs = ghost_rgbs
            .iter()
            .copied()
            .filter(|rgb| !self.indexed_palette.contains(rgb))
            .collect::<Vec<_>>()
            .into_iter()
            .fold(Vec::new(), |mut kept, rgb| {
                if !kept.contains(&rgb) {
                    kept.push(rgb);
                }
                kept
            });
    }

    /// Every display slot in display order — indexed colors and ghosts
    /// merged and sorted together by the lightness-band key, so a ghost
    /// sits next to its nearest neighbors. `draw()`, the hotspots, and
    /// click hit-testing all read this same list.
    pub fn display_entries(&self) -> Vec<DisplayEntry> {
        let mut entries: Vec<DisplayEntry> = self
            .indexed_palette
            .iter()
            .copied()
            .map(|rgb| DisplayEntry { rgb, ghost: false })
            .chain(
                self.ghost_rgbs
                    .iter()
                    .copied()
                    .map(|rgb| DisplayEntry { rgb, ghost: true }),
            )
            .collect();
        entries.sort_by(|a, b| {
            let key_a = color_sort_key(a.rgb);
            let key_b = color_sort_key(b.rgb);
            key_a
                .0
                .total_cmp(&key_b.0)
                .then_with(|| key_a.1.total_cmp(&key_b.1))
                .then_with(|| key_a.2.total_cmp(&key_b.2))
        });
        entries
    }

    /// Replaces the swatch palette at runtime. The consumer owns the palette
    /// policy and may swap the live list (for example a document-owned
    /// palette the user edits); the selection survives the swap when its
    /// color is still in the new list and drops when it is not. Display
    /// order is always derived from the colors, never stored.
    pub fn set_indexed_palette(&mut self, indexed_palette: &[[u8; 3]]) {
        self.indexed_palette = if indexed_palette.is_empty() {
            canonical_sprite_palette().to_vec()
        } else {
            indexed_palette.to_vec()
        };
        if let Some(rgb) = self.selected_rgb {
            if !self.indexed_palette.contains(&rgb) {
                self.selected_rgb = None;
            }
        }
    }

    /// The currently selected swatch's raw RGB, if any swatch has been clicked yet.
    pub fn selected_rgb(&self) -> Option<[u8; 3]> {
        self.selected_rgb
    }

    /// The swatch color at absolute point `(x, y)`, if the point lands on a
    /// drawn swatch — the same hit-test a click uses, without selecting.
    /// Wrappers that need the clicked color before forwarding the event
    /// (e.g. double-click detection keyed on the swatch) read it here.
    pub fn rgb_at(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        // Ghost-aware, like `draw` and hit-testing: the layout is sized
        // by the merged display entries, so a ghost swatch hit-tests to
        // its own rgb instead of the indexed swatch that would sit
        // there without ghosts.
        let (content_x, content_y) = PanelChrome::content_origin();
        let entries = self.display_entries();
        let layout = swatch_layout(self.rect, self.footer_rows, entries.len());
        let local_x = x - self.rect.x0 - content_x;
        let local_y = y - self.rect.y0 - content_y;
        let order_index = layout.order_at(local_x, local_y)?;
        entries.get(order_index).map(|entry| entry.rgb)
    }

    /// The display order as palette indices — lightness bands, lightest
    /// first, hue running left to right within each band — a read view
    /// for consumers and tests mapping a display position back to a
    /// color; `draw()`, the hotspots, and click hit-testing all read
    /// this same order.
    pub fn display_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.indexed_palette.len()).collect();
        order.sort_by(|&a, &b| {
            // f32 has no `Ord`, so the key compares field by field.
            let key_a = color_sort_key(self.indexed_palette[a]);
            let key_b = color_sort_key(self.indexed_palette[b]);
            key_a
                .0
                .total_cmp(&key_b.0)
                .then_with(|| key_a.1.total_cmp(&key_b.1))
                .then_with(|| key_a.2.total_cmp(&key_b.2))
        });
        order
    }

    /// Absolute cell coordinates of the top-left cell of the display
    /// slot at `order_index` (0 = top-left), in the same layout `draw()`
    /// and hit-testing use — wrappers and tests click through this so
    /// they track block sizing and ghost insertion.
    pub fn display_position(&self, order_index: usize) -> (i32, i32) {
        let (content_x, content_y) = PanelChrome::content_origin();
        let entries = self.display_entries();
        let layout = swatch_layout(self.rect, self.footer_rows, entries.len());
        let (column, row) = layout.position(order_index);
        (self.rect.x0 + content_x + column, self.rect.y0 + content_y + row)
    }

    /// Replaces the panel rect directly — for wrappers that reserve part of
    /// their own bounds around this picker.
    pub fn set_rect(&mut self, rect: ModuleRect) {
        self.rect = rect;
    }

    /// Selects the color now displayed at `order_index`, clamped to the
    /// list — the repeated-`−` wipe seam: after a wrapper removes the
    /// selected swatch, the color that took its display slot becomes the
    /// selection, so pressing `−` again removes the next one. An empty
    /// palette clears the selection.
    pub fn select_display_position(&mut self, order_index: usize) {
        let entries = self.display_entries();
        if entries.is_empty() {
            self.selected_rgb = None;
            return;
        }
        let order_index = order_index.min(entries.len() - 1);
        self.selected_rgb = Some(entries[order_index].rgb);
    }

    /// Whether seamless mode currently strips the border/background/title.
    pub fn is_seamless(&self) -> bool {
        self.gizmo_state.is_seamless()
    }

    pub fn set_seamless(&mut self, seamless: bool) {
        self.gizmo_state.set_seamless(seamless);
    }

    /// The palette currently driving the swatch list (read view for
    /// consumers asserting or syncing against it).
    pub fn indexed_palette(&self) -> &[[u8; 3]] {
        &self.indexed_palette
    }
}

impl Module for ColorPickerModule {
    fn id(&self) -> &str {
        &self.id
    }

    fn rect(&self) -> ModuleRect {
        self.rect
    }

    /// Tooltip hotspots: the module's gizmo bar plus one hotspot per drawn
    /// swatch, so every color explains itself through the shared tooltip
    /// implementation.
    fn hotspots(&self) -> Vec<Hotspot> {
        let (content_x, content_y) = PanelChrome::content_origin();
        let entries = self.display_entries();
        let layout = swatch_layout(self.rect, self.footer_rows, entries.len());
        let capacity = layout.capacity();
        let mut custom = vec![title_hotspot(
            self.rect,
            self.gizmos.title_start_x(),
            "color module",
            "picks a palette color for your given hand. left click for left hand, right click for right hand.",
        )];
        custom.extend(
            entries
                .into_iter()
                .take(capacity)
                .enumerate()
                .map(|(order_index, entry)| {
                    let (column, row) = layout.position(order_index);
                    let x = self.rect.x0 + content_x + column;
                    let y = self.rect.y0 + content_y + row;
                    let rgb = entry.rgb;
                    Hotspot::new(
                        ModuleRect {
                            x0: x,
                            y0: y,
                            x1: x + layout.block_w - 1,
                            y1: y + layout.block_h - 1,
                        },
                        "color swatch",
                        format!("click to use rgb {},{},{}", rgb[0], rgb[1], rgb[2]),
                    )
                }),
        );
        self.gizmos.hotspots_with(self.rect, custom)
    }

    fn draw(&self) -> CellGroup {
        let origin = WorldPoint {
            x: self.rect.x0,
            y: self.rect.y0,
            z: 0,
        };
        let (content_x, content_y) = PanelChrome::content_origin();
        let entries = self.display_entries();
        let layout = swatch_layout(self.rect, self.footer_rows, entries.len());
        let vivid = self.palette.get(UiColorRole::Vivid);

        let mut cells: Vec<Cell> = if self.gizmo_state.is_seamless() {
            Vec::new()
        } else {
            self.gizmo_state
                .decorate_panel_chrome(
                    PanelChrome::new(self.rect, &self.palette)
                        .with_title("COLORS")
                        .with_title_start_x(self.gizmos.title_start_x()),
                    &self.palette,
                )
                .cells()
        };
        if self.gizmo_state.should_draw_gizmo_bar() {
            cells.extend(
                self.gizmos
                    .cells(self.rect, &self.gizmo_state, &self.palette),
            );
        }

        // Every swatch is a block of cells at the layout's block size,
        // all at max weight so the colors read boldly; the selected
        // swatch's block takes the vivid role color and a '◆' on its
        // top-left cell.
        for (order_index, entry) in entries.into_iter().take(layout.capacity()).enumerate() {
            let (column, row) = layout.position(order_index);
            let rgb = entry.rgb;
            let is_selected = self.selected_rgb == Some(rgb);
            for dy in 0..layout.block_h {
                for dx in 0..layout.block_w {
                    cells.push(Cell {
                        position: CellPoint {
                            x: content_x + column + dx,
                            y: content_y + row + dy,
                            z: 0,
                        },
                        graphic: CellGraphic::Glyph(
                            if is_selected && dx == 0 && dy == layout.block_h - 1 {
                                '◆'
                            } else if entry.ghost {
                                '▒'
                            } else {
                                '█'
                            },
                        ),
                        color: if is_selected {
                            vivid.clone()
                        } else {
                            CellColor::Flat([
                                rgb[0] as f32 / 255.0,
                                rgb[1] as f32 / 255.0,
                                rgb[2] as f32 / 255.0,
                                1.0,
                            ])
                        },
                        weight: CellWeight::THREE,
                        ..Cell::default()
                    });
                }
            }
        }

        CellGroup::from_cells(origin, cells).with_intake_behavior(CellGroupIntakeBehavior::Flat2d)
    }

    fn on_pointer_event(&mut self, event: ModulePointerEvent) {
        match event {
            ModulePointerEvent::Click { x, y, .. } => {
                if let Some(outcome) = self.gizmo_state.handle_click(&self.gizmos, self.rect, x, y)
                {
                    if outcome == GizmoClickOutcome::Gizmo(GizmoKind::Close) {
                        self.hidden = true;
                    }
                    return;
                }

                let (content_x, content_y) = PanelChrome::content_origin();
                let entries = self.display_entries();
                let layout = swatch_layout(self.rect, self.footer_rows, entries.len());
                let local_x = x - self.rect.x0 - content_x;
                let local_y = y - self.rect.y0 - content_y;
                let Some(order_index) = layout.order_at(local_x, local_y) else {
                    return;
                };
                if let Some(entry) = entries.get(order_index) {
                    self.selected_rgb = Some(entry.rgb);
                }
            }
            ModulePointerEvent::Move { x, y } => {
                self.gizmo_state.note_pointer(&self.gizmos, self.rect, x, y);
                if let Some(next_rect) = self.gizmo_state.drag_rect(x, y) {
                    self.rect = next_rect;
                }
            }
            ModulePointerEvent::Up { .. } => {
                self.gizmo_state.end_drag();
            }
            ModulePointerEvent::Enter => {
                self.gizmo_state.set_hovered(true);
            }
            ModulePointerEvent::Leave => {
                self.gizmo_state.set_hovered(false);
            }
            ModulePointerEvent::Down { .. } => {}
        }
    }

    fn wants_pointer_capture(&self) -> bool {
        self.gizmo_state.wants_pointer_capture()
    }

    fn is_hidden(&self) -> bool {
        self.hidden
    }

    fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    fn persisted_ui_state(&self) -> Option<PersistedModuleUiState> {
        Some(PersistedModuleUiState::new(
            self.id(),
            self.rect,
            self.gizmo_state.is_seamless(),
            self.hidden,
        ))
    }

    fn apply_persisted_ui_state(&mut self, state: &PersistedModuleUiState) {
        self.rect = state.rect.to_runtime();
        self.gizmo_state.set_seamless(state.is_seamless);
        self.hidden = state.is_hidden;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModulePointerButton;

    // Wide/tall enough to fit all 24 swatches (14 columns x 2 rows, packed
    // edge-to-edge) plus a 1-cell chrome inset on every side, with the
    // old-style header row reserved inside the border for the full gizmo
    // bar (four glyphs, two cells each) followed by the "COLORS" title.
    fn rect(x0: i32, y0: i32) -> ModuleRect {
        ModuleRect {
            x0,
            y0,
            x1: x0 + 16,
            y1: y0 + 8,
        }
    }

    fn swatch_glyph_cells(group: &CellGroup) -> usize {
        group
            .cells
            .values()
            .filter(|cell| {
                matches!(
                    cell.graphic,
                    CellGraphic::Glyph('█') | CellGraphic::Glyph('◆')
                )
            })
            .count()
    }

    #[test]
    fn draws_every_canonical_palette_color_as_a_block() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        let group = picker.draw();
        let layout = swatch_layout(picker.rect(), 0, canonical_sprite_palette().len());

        assert_eq!(
            swatch_glyph_cells(&group),
            canonical_sprite_palette().len() * layout.block_w as usize * layout.block_h as usize
        );
    }

    #[test]
    fn draws_a_chrome_border_gizmo_bar_and_title_around_the_grid() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        let group = picker.draw();

        assert_eq!(
            group.cells[&CellPoint { x: 0, y: 0, z: 0 }].graphic,
            CellGraphic::Glyph('┗')
        );
        // Gizmo bar: move, close, resize, seamless at local x = 1, 3, 5, 7.
        assert_eq!(
            group.cells[&CellPoint { x: 1, y: 7, z: 0 }].graphic,
            CellGraphic::Glyph('#')
        );
        assert_eq!(
            group.cells[&CellPoint { x: 7, y: 7, z: 0 }].graphic,
            CellGraphic::Glyph('S')
        );
        // Title starts right after the gizmo bar (local x = 9) on the header row.
        assert_eq!(
            group.cells[&CellPoint { x: 9, y: 7, z: 0 }].graphic,
            CellGraphic::Glyph('C')
        );
    }

    #[test]
    fn no_swatch_is_selected_before_any_click() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        assert_eq!(picker.selected_rgb(), None);
    }

    #[test]
    fn clicking_a_swatch_selects_its_exact_palette_color() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        // display order position 5, at whatever block the layout chose.
        let layout = swatch_layout(picker.rect(), 0, canonical_sprite_palette().len());
        let (column, row) = layout.position(5);
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1 + column,
            y: 1 + row,
            button: ModulePointerButton::Left,
        });

        let order = picker.display_order();
        let expected = canonical_sprite_palette()[order[5]];
        assert_eq!(picker.selected_rgb(), Some(expected));
    }

    #[test]
    fn click_outside_the_grid_is_ignored() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 100,
            y: 100,
            button: ModulePointerButton::Left,
        });

        assert_eq!(picker.selected_rgb(), None);
    }

    #[test]
    fn click_on_the_chrome_border_itself_is_ignored() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 0,
            y: 0,
            button: ModulePointerButton::Left,
        });

        assert_eq!(picker.selected_rgb(), None);
    }

    #[test]
    fn selected_swatch_draws_with_the_vivid_role_color() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        // display order position 0 (top-left) -> local (1, 1 + (content_height - 1)) = (1, 5)
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1,
            y: 5,
            button: ModulePointerButton::Left,
        });

        let group = picker.draw();
        let selected_cell = &group.cells[&CellPoint { x: 1, y: 5, z: 0 }];
        assert_eq!(selected_cell.color, picker.palette.get(UiColorRole::Vivid));
        assert_eq!(selected_cell.graphic, CellGraphic::Glyph('◆'));
    }

    #[test]
    fn clicking_the_move_gizmo_starts_requesting_pointer_capture() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1,
            y: 7,
            button: ModulePointerButton::Left,
        });

        assert!(picker.wants_pointer_capture());
    }

    #[test]
    fn dragging_after_a_move_click_relocates_the_panel_in_real_time() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1,
            y: 7,
            button: ModulePointerButton::Left,
        });
        picker.on_pointer_event(ModulePointerEvent::Move { x: 4, y: 10 });

        assert_eq!(picker.rect(), rect(3, 3));
    }

    #[test]
    fn releasing_the_pointer_ends_the_drag_and_stops_capture_requests() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1,
            y: 7,
            button: ModulePointerButton::Left,
        });
        picker.on_pointer_event(ModulePointerEvent::Move { x: 4, y: 10 });
        picker.on_pointer_event(ModulePointerEvent::Up { x: 4, y: 10 });

        assert!(!picker.wants_pointer_capture());
        // A further move without a new gizmo click no longer moves the panel.
        picker.on_pointer_event(ModulePointerEvent::Move { x: 40, y: 40 });
        assert_eq!(picker.rect(), rect(3, 3));
    }

    #[test]
    fn clicking_resize_then_grabbing_an_edge_and_dragging_grows_only_that_edge() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 5,
            y: 7,
            button: ModulePointerButton::Left,
        }); // arm resize
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 16,
            y: 4,
            button: ModulePointerButton::Left,
        }); // grab right edge
        picker.on_pointer_event(ModulePointerEvent::Move { x: 20, y: 4 });

        assert_eq!(
            picker.rect(),
            ModuleRect {
                x0: 0,
                y0: 0,
                x1: 20,
                y1: 8
            }
        );
    }

    #[test]
    fn a_plain_click_inside_the_panel_while_resize_is_armed_still_selects_a_swatch() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 5,
            y: 7,
            button: ModulePointerButton::Left,
        }); // arm resize
        let layout = swatch_layout(picker.rect(), 0, canonical_sprite_palette().len());
        let (column, row) = layout.position(5);
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1 + column,
            y: 1 + row,
            button: ModulePointerButton::Left,
        }); // swatch, not an edge

        let order = picker.display_order();
        let expected = canonical_sprite_palette()[order[5]];
        assert_eq!(picker.selected_rgb(), Some(expected));
    }

    #[test]
    fn clicking_the_close_gizmo_marks_the_panel_closed() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 3,
            y: 7,
            button: ModulePointerButton::Left,
        });

        assert!(picker.is_hidden());
    }

    #[test]
    fn clicking_the_seamless_gizmo_hides_the_border_and_the_gizmo_bar_until_hovered() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 7,
            y: 7,
            button: ModulePointerButton::Left,
        });

        let group = picker.draw();
        assert!(!group.cells.contains_key(&CellPoint { x: 0, y: 0, z: 0 }));
        assert!(!has_gizmo_bar(&group));

        picker.on_pointer_event(ModulePointerEvent::Enter);
        let hovered_group = picker.draw();
        assert_eq!(
            hovered_group.cells[&CellPoint { x: 7, y: 7, z: 0 }].graphic,
            CellGraphic::Glyph('S')
        );
    }

    #[test]
    fn a_gizmo_click_does_not_also_select_a_swatch() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1,
            y: 7,
            button: ModulePointerButton::Left,
        });

        assert_eq!(picker.selected_rgb(), None);
    }

    fn has_gizmo_bar(group: &CellGroup) -> bool {
        group.cells.contains_key(&CellPoint { x: 1, y: 7, z: 0 })
    }

    #[test]
    fn seamless_hides_the_gizmo_bar_until_the_pointer_enters_and_hides_it_again_on_leave() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 7,
            y: 7,
            button: ModulePointerButton::Left,
        }); // toggle seamless

        assert!(!has_gizmo_bar(&picker.draw()));

        picker.on_pointer_event(ModulePointerEvent::Enter);
        assert!(has_gizmo_bar(&picker.draw()));

        picker.on_pointer_event(ModulePointerEvent::Leave);
        assert!(!has_gizmo_bar(&picker.draw()));
    }

    #[test]
    fn hovering_does_not_affect_the_gizmo_bar_when_not_seamless() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());

        assert!(has_gizmo_bar(&picker.draw()));
        picker.on_pointer_event(ModulePointerEvent::Leave);
        assert!(has_gizmo_bar(&picker.draw()));
    }

    #[test]
    fn shrinking_the_panel_below_default_reflows_swatches_into_more_rows_and_still_fits_all_of_them(
    ) {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 5,
            y: 7,
            button: ModulePointerButton::Left,
        }); // arm resize
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 16,
            y: 4,
            button: ModulePointerButton::Left,
        }); // grab right edge
        picker.on_pointer_event(ModulePointerEvent::Move { x: 8, y: 4 }); // shrink hard

        let group = picker.draw();
        assert_eq!(swatch_glyph_cells(&group), canonical_sprite_palette().len());
    }

    #[test]
    fn swatches_that_do_not_fit_the_shrunk_content_are_clipped_not_drawn_past_the_border() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 5,
            y: 7,
            button: ModulePointerButton::Left,
        }); // arm resize
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 16,
            y: 4,
            button: ModulePointerButton::Left,
        }); // grab right edge
            // width 6 -> 4 content columns x 5 content rows = 20 capacity < 24
        picker.on_pointer_event(ModulePointerEvent::Move { x: 6, y: 4 });

        let group = picker.draw();
        assert_eq!(swatch_glyph_cells(&group), 20);
    }

    #[test]
    fn swatches_pack_edge_to_edge_with_no_gap_and_wrap_at_the_content_width() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        let group = picker.draw();

        // content width is 14 cells and content height is 5 (16x8 rect minus
        // a 1-cell inset on each side plus the reserved header row), so display
        // positions 0..13 fill row 0 — nearest the top content row, local y = 5 —
        // back-to-back with no gap between adjacent swatches, then position 14 wraps
        // to the row below (local y = 4).
        assert_eq!(
            group.cells[&CellPoint { x: 1, y: 5, z: 0 }].graphic,
            CellGraphic::Glyph('█')
        );
        assert_eq!(
            group.cells[&CellPoint { x: 14, y: 5, z: 0 }].graphic,
            CellGraphic::Glyph('█')
        );
        assert_eq!(
            group.cells[&CellPoint { x: 1, y: 4, z: 0 }].graphic,
            CellGraphic::Glyph('█')
        );
    }

    #[test]
    fn footer_rows_keep_the_swatch_grid_out_of_the_reserved_bottom_rows() {
        let picker =
            ColorPickerModule::new("picker", rect(0, 0), UiPalette::default()).with_footer_rows(2);
        let group = picker.draw();

        // content is 14x5; a 2-row footer reserve shrinks the grid to 3
        // rows, so the bottom two content rows (local y 1 and 2) hold no
        // swatches while the top row still packs from local y = 5.
        for y in [1, 2] {
            for x in 1..=14 {
                assert_ne!(
                    group.cells[&CellPoint { x, y, z: 0 }].graphic,
                    CellGraphic::Glyph('█'),
                    "a swatch leaked into the reserved footer row {y}"
                );
            }
        }
        assert_eq!(
            group.cells[&CellPoint { x: 1, y: 5, z: 0 }].graphic,
            CellGraphic::Glyph('█')
        );
    }

    #[test]
    fn a_click_in_a_reserved_footer_row_does_not_select_a_swatch() {
        let mut picker =
            ColorPickerModule::new("picker", rect(0, 0), UiPalette::default()).with_footer_rows(2);

        // local (6, 2) is inside the reserved footer rows.
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 6,
            y: 2,
            button: ModulePointerButton::Left,
        });
        assert_eq!(picker.selected_rgb(), None);

        // a real swatch click still selects.
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 6,
            y: 5,
            button: ModulePointerButton::Left,
        });
        assert_eq!(
            picker.selected_rgb(),
            Some(canonical_sprite_palette()[picker.display_order()[5]])
        );
    }

    #[test]
    fn clicking_a_swatch_reorders_nothing() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        let layout = swatch_layout(picker.rect(), 0, canonical_sprite_palette().len());
        let (column, row) = layout.position(5);
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1 + column,
            y: 1 + row,
            button: ModulePointerButton::Left,
        });

        let order = picker.display_order();
        let group = picker.draw();
        // The '◆' marks the selected block's top-left cell.
        let selected_cell = &group.cells[&CellPoint { x: 1 + column, y: 1 + row, z: 0 }];
        assert_eq!(selected_cell.graphic, CellGraphic::Glyph('◆'));
        assert_eq!(selected_cell.color, picker.palette.get(UiColorRole::Vivid));

        // the slot right of the selection still holds exactly the color
        // display order puts there — the click selected, it did not move
        // anything in the list.
        let neighbor_rgb = canonical_sprite_palette()[order[6]];
        let (neighbor_column, neighbor_row) = layout.position(6);
        assert_eq!(
            group.cells[&CellPoint { x: 1 + neighbor_column, y: 1 + neighbor_row, z: 0 }].color,
            CellColor::Flat([
                neighbor_rgb[0] as f32 / 255.0,
                neighbor_rgb[1] as f32 / 255.0,
                neighbor_rgb[2] as f32 / 255.0,
                1.0,
            ])
        );
    }

    #[test]
    fn display_order_sorts_lightness_bands_with_hue_running_left_to_right() {
        // Value-major: lightest band first, hue ascending within a band,
        // saturation descending as the tie-break. Grays (hue 0) sit at
        // the left edge of the band they fall in.
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[
                [255, 255, 255], // white — value 1.0, hue 0, saturation 0
                [0, 255, 255],   // cyan — value 1.0, hue 180
                [128, 0, 0],     // dark red — value 0.5, hue 0
                [0, 0, 0],       // black — value 0.0
                [255, 0, 0],     // bright red — value 1.0, hue 0, saturation 1.0
                [250, 240, 240], // near-gray — value ~0.98
                [128, 128, 128], // mid gray — value 0.5, hue 0, saturation 0
            ]);

        let order = picker.display_order();
        let palette = picker.indexed_palette();
        // Lightest band: saturation breaks the hue-0 tie (red before white).
        assert_eq!(palette[order[0]], [255, 0, 0]);
        assert_eq!(palette[order[1]], [255, 255, 255]);
        assert_eq!(palette[order[2]], [0, 255, 255]);
        assert_eq!(palette[order[3]], [250, 240, 240]);
        // Next band: dark red before mid gray on saturation.
        assert_eq!(palette[order[4]], [128, 0, 0]);
        assert_eq!(palette[order[5]], [128, 128, 128]);
        assert_eq!(palette[order[6]], [0, 0, 0]);
    }

    #[test]
    fn same_hue_and_value_sorts_more_saturated_first() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[
                [255, 64, 64], // hue 0, value 1.0, saturation 0.75
                [255, 0, 0],   // hue 0, value 1.0, saturation 1.0
            ]);

        let order = picker.display_order();
        assert_eq!(picker.indexed_palette()[order[0]], [255, 0, 0]);
        assert_eq!(picker.indexed_palette()[order[1]], [255, 64, 64]);
    }

    #[test]
    fn selection_survives_a_palette_swap_when_the_color_stays_and_drops_when_it_leaves() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[[1, 2, 3], [4, 5, 6], [7, 8, 9]]);
        picker.on_pointer_event(ModulePointerEvent::Click {
            x: 1,
            y: 5,
            button: ModulePointerButton::Left,
        });
        let selected = picker.selected_rgb().expect("a swatch was clicked");

        picker.set_indexed_palette(&[[9, 9, 9], selected]);
        assert_eq!(picker.selected_rgb(), Some(selected));

        picker.set_indexed_palette(&[[9, 9, 9], [8, 8, 8]]);
        assert_eq!(picker.selected_rgb(), None);
    }

    #[test]
    fn select_display_position_picks_the_clamped_slot() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[[1, 2, 3], [4, 5, 6], [7, 8, 9]]);

        picker.select_display_position(1);
        let order = picker.display_order();
        assert_eq!(
            picker.selected_rgb(),
            Some(picker.indexed_palette()[order[1]])
        );

        // Past the end clamps to the last slot. (The picker never holds an
        // empty palette: `set_indexed_palette(&[])` re-seeds the canonical
        // default, matching the painter's own non-empty palette policy.)
        picker.select_display_position(99);
        let order = picker.display_order();
        assert_eq!(
            picker.selected_rgb(),
            Some(picker.indexed_palette()[order[2]])
        );
    }

    #[test]
    fn the_swatch_list_aggregates_downward_from_the_top_not_upward_from_the_bottom() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default());
        let group = picker.draw();

        // display position 0 sits at the highest content row (local y = 5, below
        // the header row at local y = 7), not the lowest — the lowest content
        // row (local y = 1) is still plain chrome background,
        // not a swatch.
        assert_eq!(
            group.cells[&CellPoint { x: 1, y: 5, z: 0 }].graphic,
            CellGraphic::Glyph('█')
        );
        assert_eq!(
            group.cells[&CellPoint { x: 1, y: 1, z: 0 }].graphic,
            CellGraphic::Glyph(' ')
        );
    }

    #[test]
    fn ghost_hand_colors_draw_as_half_blocks_sorted_into_the_bands() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[[255, 0, 0], [0, 0, 255]]);
        picker.set_ghost_rgbs(&[[0, 255, 0], [255, 0, 0]]); // red already indexed: dropped
        let entries = picker.display_entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries.iter().filter(|entry| entry.ghost).count(),
            1,
            "only the unindexed green is a ghost"
        );
        let group = picker.draw();
        assert!(group
            .cells
            .values()
            .any(|cell| cell.graphic == CellGraphic::Glyph('▒')));
    }

    #[test]
    fn rgb_at_hit_tests_ghosts_in_their_sorted_slot() {
        let mut picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[[255, 0, 0], [0, 0, 64]]);
        // Gray value 128 sorts between red (255) and dark blue (64):
        // the ghost sits in the middle, not appended at the end.
        picker.set_ghost_rgbs(&[[128, 128, 128]]);
        let entries = picker.display_entries();
        assert_eq!(entries[1], DisplayEntry { rgb: [128, 128, 128], ghost: true });
        let (ghost_x, ghost_y) = picker.display_position(1);
        assert_eq!(picker.rgb_at(ghost_x, ghost_y), Some([128, 128, 128]));
        let (red_x, red_y) = picker.display_position(0);
        assert_eq!(picker.rgb_at(red_x, red_y), Some([255, 0, 0]));
    }

    #[test]
    fn custom_indexed_palette_replaces_the_default_swatches() {
        let picker = ColorPickerModule::new("picker", rect(0, 0), UiPalette::default())
            .with_indexed_palette(&[[1, 2, 3], [4, 5, 6], [7, 8, 9]]);
        let group = picker.draw();

        // Three swatches at the preferred 3x2 block size: 3 * 6 cells.
        assert_eq!(swatch_glyph_cells(&group), 18);
        // Every swatch cell draws at max weight.
        assert!(group
            .cells
            .values()
            .filter(|cell| matches!(
                cell.graphic,
                CellGraphic::Glyph('█') | CellGraphic::Glyph('◆')
            ))
            .all(|cell| cell.weight == CellWeight::THREE));
    }
}
