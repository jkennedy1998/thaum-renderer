use std::{cell::RefCell, rc::Rc};

use thaum_renderer_tools_color::nearest_rgb_in_collection;

use crate::{
    title_hotspot, Cell, CellColor, CellGraphic, CellGroup, CellGroupIntakeBehavior, CellPoint,
    CellWeight, GizmoBar, GizmoClickOutcome, GizmoKind, GizmoState, Hotspot, Module,
    ModulePointerEvent, ModuleRect, PanelChrome, PersistedModuleUiState, UiColorRole, UiPalette,
    WorldPoint,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragTarget {
    Field,
    HueSlider,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct HsvColor {
    hue: f32,
    saturation: f32,
    value: f32,
}

fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn rgb_to_hsv(rgb: [u8; 3]) -> HsvColor {
    let red = rgb[0] as f32 / 255.0;
    let green = rgb[1] as f32 / 255.0;
    let blue = rgb[2] as f32 / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let delta = max - min;

    let hue = if delta <= f32::EPSILON {
        0.0
    } else if (max - red).abs() <= f32::EPSILON {
        (((green - blue) / delta) / 6.0).rem_euclid(1.0)
    } else if (max - green).abs() <= f32::EPSILON {
        (((blue - red) / delta) + 2.0) / 6.0
    } else {
        (((red - green) / delta) + 4.0) / 6.0
    };

    HsvColor {
        hue,
        saturation: if max <= f32::EPSILON {
            0.0
        } else {
            delta / max
        },
        value: max,
    }
}

fn hsv_to_rgb(hsv: HsvColor) -> [u8; 3] {
    let hue = hsv.hue.rem_euclid(1.0);
    let saturation = clamp01(hsv.saturation);
    let value = clamp01(hsv.value);
    let chroma = value * saturation;
    let scaled_hue = hue * 6.0;
    let secondary = chroma * (1.0 - ((scaled_hue.rem_euclid(2.0)) - 1.0).abs());
    let (red, green, blue) = match scaled_hue.floor() as i32 {
        0 => (chroma, secondary, 0.0),
        1 => (secondary, chroma, 0.0),
        2 => (0.0, chroma, secondary),
        3 => (0.0, secondary, chroma),
        4 => (secondary, 0.0, chroma),
        _ => (chroma, 0.0, secondary),
    };
    let match_value = value - chroma;
    [
        ((red + match_value) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((green + match_value) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((blue + match_value) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn content_layout(rect: ModuleRect) -> (i32, i32, i32, i32, i32) {
    let (content_x, content_y) = PanelChrome::content_origin();
    let (content_width, content_height) = PanelChrome::content_size(rect);
    let field_x0 = content_x;
    let field_x1 = (content_x + content_width - 3).max(content_x);
    let field_y0 = content_y + 2;
    let field_y1 = (content_y + content_height - 1).max(field_y0);
    let slider_x = (field_x1 + 2).min(content_x + content_width - 1);
    (field_x0, field_x1, field_y0, field_y1, slider_x)
}

fn ratio_at(position: i32, start: i32, end: i32) -> f32 {
    if end <= start {
        0.0
    } else {
        (position - start) as f32 / (end - start) as f32
    }
    .clamp(0.0, 1.0)
}

const WHEEL_HUE_STEP: f32 = 1.0 / 36.0;

fn rgb_cell(rgb: [u8; 3]) -> CellColor {
    CellColor::Flat([
        rgb[0] as f32 / 255.0,
        rgb[1] as f32 / 255.0,
        rgb[2] as f32 / 255.0,
        1.0,
    ])
}

/// Shared selected-color bridge for a consumer that needs a color block's
/// live pick without owning its UI.
pub struct ColorBlockLink {
    selected_rgb: RefCell<[u8; 3]>,
}

impl ColorBlockLink {
    pub fn new(selected_rgb: [u8; 3]) -> Rc<Self> {
        Rc::new(Self {
            selected_rgb: RefCell::new(selected_rgb),
        })
    }

    pub fn selected_rgb(&self) -> [u8; 3] {
        *self.selected_rgb.borrow()
    }

    pub fn set_selected_rgb(&self, rgb: [u8; 3]) {
        *self.selected_rgb.borrow_mut() = rgb;
    }
}

pub struct ColorBlockModule {
    id: String,
    rect: ModuleRect,
    palette: UiPalette,
    indexed_palette: Vec<[u8; 3]>,
    /// Whether picks snap to the indexed palette. On (default), the block
    /// bands every pick onto the nearest palette entry; off, field/slider/
    /// wheel picks keep their raw color — the free-pick mode behind the
    /// clamp widget, so users can paint (and then `+`-add) colors outside
    /// the palette.
    clamped: bool,
    selected_rgb: [u8; 3],
    selected_hsv: HsvColor,
    selected_link: Option<Rc<ColorBlockLink>>,
    drag_target: Option<DragTarget>,
    gizmos: GizmoBar,
    gizmo_state: GizmoState,
    /// Hover over the clamp toggle (the extra gizmo beside the seamless
    /// gizmo), for its vivid hover treatment.
    clamp_hovered: bool,
    hidden: bool,
}

impl ColorBlockModule {
    pub fn new(id: impl Into<String>, rect: ModuleRect, palette: UiPalette) -> Self {
        let selected_rgb = [235, 235, 235];
        Self {
            id: id.into(),
            rect,
            palette,
            indexed_palette: Vec::new(),
            clamped: true,
            selected_rgb,
            selected_hsv: rgb_to_hsv(selected_rgb),
            selected_link: None,
            drag_target: None,
            gizmos: GizmoBar::standard(),
            gizmo_state: GizmoState::new(),
            clamp_hovered: false,
            hidden: false,
        }
    }

    /// Publishes every committed selection to one consumer-owned bridge.
    pub fn with_selected_link(mut self, link: Rc<ColorBlockLink>) -> Self {
        self.selected_rgb = self.snap_rgb(link.selected_rgb());
        self.selected_hsv = rgb_to_hsv(self.selected_rgb);
        link.set_selected_rgb(self.selected_rgb);
        self.selected_link = Some(link);
        self
    }

    fn publish_selected(&self) {
        if let Some(link) = &self.selected_link {
            link.set_selected_rgb(self.selected_rgb);
        }
    }

    pub fn with_indexed_palette(mut self, indexed_palette: &[[u8; 3]]) -> Self {
        self.indexed_palette = indexed_palette.to_vec();
        self.selected_rgb = self.resolve_rgb(self.selected_hsv);
        self
    }

    /// Replaces the banded palette at runtime without disturbing the current
    /// selection: the consumer owns the palette policy and may swap the live
    /// list (for example a document-owned palette the user edits), and the
    /// user's wheel-scrolled color must stay where they left it. The next
    /// set/snap resolves against the new list.
    pub fn set_indexed_palette(&mut self, indexed_palette: &[[u8; 3]]) {
        self.indexed_palette = indexed_palette.to_vec();
    }

    /// Whether picks snap to the indexed palette right now.
    pub fn clamped(&self) -> bool {
        self.clamped
    }

    /// Toggles index clamping. Turning clamping back on re-snaps the current
    /// selection to the nearest palette entry; turning it off leaves the
    /// selection untouched (it was already snapped or already raw).
    pub fn set_clamped(&mut self, clamped: bool) {
        self.clamped = clamped;
        let snapped = self.snap_rgb(self.selected_rgb);
        if snapped != self.selected_rgb {
            self.selected_rgb = snapped;
            self.selected_hsv = rgb_to_hsv(snapped);
        }
        self.publish_selected();
    }

    pub fn selected_rgb(&self) -> [u8; 3] {
        self.selected_rgb
    }

    /// The color a click at absolute point `(x, y)` would pick — the
    /// resolved (palette-snapped when clamped) field/slider color — or
    /// `None` when the point is outside the field and hue slider. The
    /// same hit-test a click uses, without mutating the selection, so
    /// wrappers can key double-click detection on the picked color.
    pub fn picked_rgb_at(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        let (field_x0, field_x1, field_y0, field_y1, slider_x) = content_layout(self.rect);
        let local_x = x - self.rect.x0;
        let local_y = y - self.rect.y0;
        if local_x >= field_x0 && local_x <= field_x1 && local_y >= field_y0 && local_y <= field_y1
        {
            Some(self.resolve_rgb(HsvColor {
                hue: self.selected_hsv.hue,
                saturation: ratio_at(local_x, field_x0, field_x1),
                value: ratio_at(local_y, field_y0, field_y1),
            }))
        } else if local_x == slider_x && local_y >= field_y0 && local_y <= field_y1 {
            Some(self.resolve_rgb(HsvColor {
                hue: ratio_at(local_y, field_y0, field_y1),
                saturation: 1.0,
                value: 1.0,
            }))
        } else {
            None
        }
    }

    pub fn set_selected_rgb(&mut self, rgb: [u8; 3]) {
        let snapped = self.snap_rgb(rgb);
        if snapped == self.selected_rgb {
            // Re-applying the already-committed color (e.g. a consumer syncing
            // its hand color before a click) must not re-derive HSV from the
            // snapped palette entry: that would drag the wheel-scrolled hue
            // marker away from where the user left it.
            return;
        }
        self.selected_rgb = snapped;
        self.selected_hsv = rgb_to_hsv(snapped);
        self.publish_selected();
    }

    fn snap_rgb(&self, rgb: [u8; 3]) -> [u8; 3] {
        if self.indexed_palette.is_empty() || !self.clamped {
            rgb
        } else {
            self.indexed_palette[nearest_rgb_in_collection(rgb, &self.indexed_palette)]
        }
    }

    fn resolve_rgb(&self, hsv: HsvColor) -> [u8; 3] {
        self.snap_rgb(hsv_to_rgb(hsv))
    }

    fn set_from_field_point(&mut self, x: i32, y: i32) {
        let (field_x0, field_x1, field_y0, field_y1, _) = content_layout(self.rect);
        self.selected_hsv.saturation = ratio_at(x, field_x0, field_x1);
        self.selected_hsv.value = ratio_at(y, field_y0, field_y1);
        self.selected_rgb = self.resolve_rgb(self.selected_hsv);
        self.publish_selected();
    }

    fn set_from_hue_slider_point(&mut self, y: i32) {
        let (_, _, field_y0, field_y1, _) = content_layout(self.rect);
        self.selected_hsv.hue = ratio_at(y, field_y0, field_y1);
        self.selected_rgb = self.resolve_rgb(self.selected_hsv);
        self.publish_selected();
    }

    /// Where the clamp toggle lives: the extra-gizmo slot right of the
    /// seamless (silence) gizmo on the top border row — the same slot
    /// pattern the drawing space uses for its wheel-mode/background
    /// widgets (J 2026-12-11: the `#`/`*` toggle belongs with the gizmos,
    /// not down on the hex readout row).
    fn clamp_local_x(&self) -> i32 {
        self.gizmos.title_start_x()
    }

    fn is_clamp_hit(rect: ModuleRect, x: i32, y: i32) -> bool {
        let local_x = x - rect.x0;
        let local_y = y - rect.y0;
        let height = rect.y1 - rect.y0;
        local_y == height - 1 && local_x == GizmoBar::standard().title_start_x()
    }

    /// The clamp toggle cell: `#` while picks snap to the indexed palette,
    /// `*` in free-pick mode. Free mode draws vivid so it reads at a
    /// glance; hover is vivid/heavier either way, matching the drawing
    /// space's extra gizmos.
    fn clamp_cell(&self, rect: ModuleRect) -> Cell {
        let height = rect.y1 - rect.y0;
        Cell {
            position: CellPoint {
                x: self.clamp_local_x(),
                y: height - 1,
                z: 0,
            },
            graphic: CellGraphic::Glyph(if self.clamped { '#' } else { '*' }),
            color: if self.clamp_hovered || !self.clamped {
                self.palette.get(UiColorRole::Vivid)
            } else {
                self.palette.get(UiColorRole::Medium)
            },
            weight: CellWeight::from_index_clamped(if self.clamp_hovered { 3 } else { 2 }),
            ..Cell::default()
        }
    }

    fn scroll_hue(&mut self, delta_y: f32) {
        if delta_y == 0.0 {
            return;
        }
        self.selected_hsv.hue = (self.selected_hsv.hue
            + if delta_y > 0.0 {
                WHEEL_HUE_STEP
            } else {
                -WHEEL_HUE_STEP
            })
        .rem_euclid(1.0);
        self.selected_rgb = self.resolve_rgb(self.selected_hsv);
        self.publish_selected();
    }
}

impl Module for ColorBlockModule {
    fn id(&self) -> &str {
        &self.id
    }

    fn rect(&self) -> ModuleRect {
        self.rect
    }

    /// Tooltip hotspots: the module's gizmo bar, so every gizmo-enabled
    /// panel grows tooltips from one shared implementation.
    /// Tooltip hotspots: the module's gizmo bar plus the SV field and hue
    /// slider, so both editing surfaces explain themselves.
    fn hotspots(&self) -> Vec<Hotspot> {
        let (field_x0, field_x1, field_y0, field_y1, slider_x) = content_layout(self.rect);
        let custom = vec![
            title_hotspot(
                self.rect,
                self.gizmos.title_start_x(),
                "color block module",
                "select a flat color from the color block for the left or right hand. uses the indexed color system. scroll to traverse hue easily.",
            ),
            Hotspot::new(
                ModuleRect {
                    x0: self.rect.x0 + field_x0,
                    y0: self.rect.y0 + field_y0,
                    x1: self.rect.x0 + field_x1,
                    y1: self.rect.y0 + field_y1,
                },
                "color field",
                "click or drag to pick saturation and value; a hand click assigns the color",
            ),
            Hotspot::new(
                ModuleRect {
                    x0: self.rect.x0 + slider_x,
                    y0: self.rect.y0 + field_y0,
                    x1: self.rect.x0 + slider_x,
                    y1: self.rect.y0 + field_y1,
                },
                "hue slider",
                "click or drag to pick the hue",
            ),
            Hotspot::new(
                ModuleRect {
                    x0: self.rect.x0 + self.clamp_local_x(),
                    y0: self.rect.y0 + (self.rect.y1 - self.rect.y0 - 1),
                    x1: self.rect.x0 + self.clamp_local_x(),
                    y1: self.rect.y0 + (self.rect.y1 - self.rect.y0 - 1),
                },
                "clamp toggle",
                "click to toggle index clamping: '#' snaps picks onto the palette, '*' lets you pick any raw color (then + in the palette module adds it to the palette). double-right-click a clamped color to remove it from the palette.",
            ),
        ];
        self.gizmos.hotspots_with(self.rect, custom)
    }

    fn draw(&self) -> CellGroup {
        let origin = WorldPoint {
            x: self.rect.x0,
            y: self.rect.y0,
            z: 0,
        };
        let (field_x0, field_x1, field_y0, field_y1, slider_x) = content_layout(self.rect);
        let mut cells: Vec<Cell> = if self.gizmo_state.is_seamless() {
            Vec::new()
        } else {
            self.gizmo_state
                .decorate_panel_chrome(
                    PanelChrome::new(self.rect, &self.palette)
                        .with_title("COLOR BLOCK")
                        // +2 clears the clamp toggle cell beside the gizmo bar.
                        .with_title_start_x(self.gizmos.title_start_x() + 2),
                    &self.palette,
                )
                .cells()
        };
        if self.gizmo_state.should_draw_gizmo_bar() {
            cells.extend(
                self.gizmos
                    .cells(self.rect, &self.gizmo_state, &self.palette),
            );
            cells.push(self.clamp_cell(self.rect));
        }

        for y in field_y0..=field_y1 {
            for x in field_x0..=field_x1 {
                let rgb = self.resolve_rgb(HsvColor {
                    hue: self.selected_hsv.hue,
                    saturation: ratio_at(x, field_x0, field_x1),
                    value: ratio_at(y, field_y0, field_y1),
                });
                cells.push(Cell {
                    position: CellPoint { x, y, z: 0 },
                    graphic: CellGraphic::Glyph('█'),
                    color: rgb_cell(rgb),
                    weight: CellWeight::from_index_clamped(1),
                    ..Cell::default()
                });
            }
        }

        for y in field_y0..=field_y1 {
            let rgb = self.resolve_rgb(HsvColor {
                hue: ratio_at(y, field_y0, field_y1),
                saturation: 1.0,
                value: 1.0,
            });
            cells.push(Cell {
                position: CellPoint {
                    x: slider_x,
                    y,
                    z: 0,
                },
                graphic: CellGraphic::Glyph('█'),
                color: rgb_cell(rgb),
                weight: CellWeight::from_index_clamped(1),
                ..Cell::default()
            });
        }

        let marker_x =
            field_x0 + ((field_x1 - field_x0) as f32 * self.selected_hsv.saturation).round() as i32;
        let marker_y =
            field_y0 + ((field_y1 - field_y0) as f32 * self.selected_hsv.value).round() as i32;
        cells.push(Cell {
            position: CellPoint {
                x: marker_x.clamp(field_x0, field_x1),
                y: marker_y.clamp(field_y0, field_y1),
                z: 0,
            },
            graphic: CellGraphic::Glyph('◎'),
            color: self.palette.get(UiColorRole::Vivid),
            weight: CellWeight::from_index_clamped(3),
            ..Cell::default()
        });
        let slider_y =
            field_y0 + ((field_y1 - field_y0) as f32 * self.selected_hsv.hue).round() as i32;
        cells.push(Cell {
            position: CellPoint {
                x: slider_x - 1,
                y: slider_y.clamp(field_y0, field_y1),
                z: 0,
            },
            graphic: CellGraphic::Glyph('▶'),
            color: self.palette.get(UiColorRole::Vivid),
            weight: CellWeight::from_index_clamped(2),
            ..Cell::default()
        });

        let hex = format!(
            "#{:02X}{:02X}{:02X}",
            self.selected_rgb[0], self.selected_rgb[1], self.selected_rgb[2]
        );
        for (index, glyph) in hex.chars().enumerate() {
            cells.push(Cell {
                position: CellPoint {
                    x: field_x0 + index as i32,
                    y: field_y0 - 2,
                    z: 0,
                },
                graphic: CellGraphic::Glyph(glyph),
                color: self.palette.get(UiColorRole::Medium),
                weight: CellWeight::from_index_clamped(2),
                ..Cell::default()
            });
        }

        cells.push(Cell {
            position: CellPoint {
                x: slider_x,
                y: field_y0 - 2,
                z: 0,
            },
            graphic: CellGraphic::Glyph('█'),
            color: rgb_cell(self.selected_rgb),
            weight: CellWeight::from_index_clamped(3),
            ..Cell::default()
        });

        CellGroup::from_cells(origin, cells).with_intake_behavior(CellGroupIntakeBehavior::Flat2d)
    }

    fn on_pointer_event(&mut self, event: ModulePointerEvent) {
        match event {
            ModulePointerEvent::Click { x, y, .. } => {
                // The clamp toggle sits beside the gizmo bar on the top
                // border row; a click flips clamping and never picks.
                if Self::is_clamp_hit(self.rect, x, y) {
                    self.set_clamped(!self.clamped);
                    return;
                }
                if let Some(outcome) = self.gizmo_state.handle_click(&self.gizmos, self.rect, x, y)
                {
                    if outcome == GizmoClickOutcome::Gizmo(GizmoKind::Close) {
                        self.hidden = true;
                    }
                    return;
                }
                let (field_x0, field_x1, field_y0, field_y1, slider_x) = content_layout(self.rect);
                let local_x = x - self.rect.x0;
                let local_y = y - self.rect.y0;
                if local_x >= field_x0
                    && local_x <= field_x1
                    && local_y >= field_y0
                    && local_y <= field_y1
                {
                    self.drag_target = Some(DragTarget::Field);
                    self.set_from_field_point(local_x, local_y);
                } else if local_x == slider_x && local_y >= field_y0 && local_y <= field_y1 {
                    self.drag_target = Some(DragTarget::HueSlider);
                    self.set_from_hue_slider_point(local_y);
                }
            }
            ModulePointerEvent::Move { x, y } => {
                self.clamp_hovered = Self::is_clamp_hit(self.rect, x, y);
                self.gizmo_state.note_pointer(&self.gizmos, self.rect, x, y);
                if let Some(next_rect) = self.gizmo_state.drag_rect(x, y) {
                    self.rect = next_rect;
                    return;
                }
                match self.drag_target {
                    Some(DragTarget::Field) => {
                        self.set_from_field_point(x - self.rect.x0, y - self.rect.y0)
                    }
                    Some(DragTarget::HueSlider) => self.set_from_hue_slider_point(y - self.rect.y0),
                    None => {}
                }
            }
            ModulePointerEvent::Up { .. } => {
                self.drag_target = None;
                self.gizmo_state.end_drag();
            }
            ModulePointerEvent::Enter => self.gizmo_state.set_hovered(true),
            ModulePointerEvent::Leave => {
                self.clamp_hovered = false;
                self.gizmo_state.set_hovered(false);
            }
            ModulePointerEvent::Down { .. } => {}
        }
    }

    fn on_wheel(&mut self, _x: i32, _y: i32, _delta_x: f32, delta_y: f32) -> bool {
        self.scroll_hue(delta_y);
        true
    }

    fn wants_pointer_capture(&self) -> bool {
        self.gizmo_state.wants_pointer_capture() || self.drag_target.is_some()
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

    fn rect() -> ModuleRect {
        ModuleRect {
            x0: 0,
            y0: 0,
            x1: 18,
            y1: 11,
        }
    }

    #[test]
    fn clicking_the_field_selects_a_color() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default());
        let before = module.selected_rgb();

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 4,
            y: 5,
            button: ModulePointerButton::Left,
        });

        assert_ne!(module.selected_rgb(), before);
    }

    #[test]
    fn dragging_the_slider_updates_the_hue_until_pointer_up() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default());
        module.set_selected_rgb([255, 0, 0]);
        let (_, _, field_y0, field_y1, slider_x) = content_layout(rect());

        module.on_pointer_event(ModulePointerEvent::Click {
            x: slider_x,
            y: field_y0,
            button: ModulePointerButton::Left,
        });
        assert!(module.wants_pointer_capture());
        let hue_after_click = module.selected_hsv.hue;

        module.on_pointer_event(ModulePointerEvent::Move {
            x: slider_x,
            y: field_y1,
        });
        assert_ne!(module.selected_hsv.hue, hue_after_click);

        module.on_pointer_event(ModulePointerEvent::Up {
            x: slider_x,
            y: field_y1,
        });
        assert!(!module.wants_pointer_capture());
    }

    #[test]
    fn reapplying_the_committed_rgb_keeps_the_scrolled_hue() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default())
            .with_indexed_palette(&[[0, 0, 0], [255, 0, 0], [255, 255, 255]]);
        module.selected_hsv.hue = 0.04;
        module.selected_rgb = module.resolve_rgb(module.selected_hsv);
        let committed = module.selected_rgb;
        let hue_before = module.selected_hsv.hue;

        // Consumers re-apply the committed hand color before each click;
        // that round-trip must not snap the continuous hue to the palette
        // entry's own hue.
        module.set_selected_rgb(committed);

        assert_eq!(module.selected_hsv.hue, hue_before);
    }

    #[test]
    fn clicking_the_field_starts_pointer_capture() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default());

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 4,
            y: 5,
            button: ModulePointerButton::Left,
        });

        assert!(module.wants_pointer_capture());
    }

    #[test]
    fn dragging_updates_the_selected_color_until_pointer_up() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default());
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 4,
            y: 5,
            button: ModulePointerButton::Left,
        });
        let after_click = module.selected_rgb();

        module.on_pointer_event(ModulePointerEvent::Move { x: 10, y: 9 });
        assert_ne!(module.selected_rgb(), after_click);

        module.on_pointer_event(ModulePointerEvent::Up { x: 10, y: 9 });
        assert!(!module.wants_pointer_capture());
    }

    #[test]
    fn wheel_scroll_loops_the_hue() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default());
        module.set_selected_rgb([255, 0, 0]);

        module.on_wheel(0, 0, 0.0, 1.0);
        let after_up = module.selected_rgb();
        assert_ne!(after_up, [255, 0, 0]);

        for _ in 0..36 {
            module.on_wheel(0, 0, 0.0, -1.0);
        }
        assert_ne!(module.selected_rgb(), after_up);
    }

    #[test]
    fn indexed_palette_bands_the_field_output() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default())
            .with_indexed_palette(&[[0, 0, 0], [255, 0, 0], [255, 255, 255]]);

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 4,
            y: 5,
            button: ModulePointerButton::Left,
        });

        assert!(matches!(
            module.selected_rgb(),
            [0, 0, 0] | [255, 0, 0] | [255, 255, 255]
        ));
    }

    #[test]
    fn the_clamp_widget_toggles_free_picking_and_back() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default())
            .with_indexed_palette(&[[0, 0, 0], [255, 0, 0], [255, 255, 255]]);
        assert!(module.clamped());
        // The widget is the extra gizmo right of the seamless gizmo on
        // the top border row: title_start_x() = 9, y = height - 1 = 10.
        let widget_x = 9;
        let widget_y = 10;

        module.on_pointer_event(ModulePointerEvent::Click {
            x: widget_x,
            y: widget_y,
            button: ModulePointerButton::Left,
        });
        assert!(!module.clamped());

        // An off-palette pick now holds exactly — no banding.
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 4,
            y: 5,
            button: ModulePointerButton::Left,
        });
        let raw_pick = module.selected_rgb();
        assert!(![[0, 0, 0], [255, 0, 0], [255, 255, 255]].contains(&raw_pick));

        // Toggling back re-snaps the selection to the nearest entry.
        module.on_pointer_event(ModulePointerEvent::Click {
            x: widget_x,
            y: widget_y,
            button: ModulePointerButton::Left,
        });
        assert!(module.clamped());
        assert!([[0, 0, 0], [255, 0, 0], [255, 255, 255]].contains(&module.selected_rgb()));
    }

    #[test]
    fn the_clamp_widget_click_never_picks_a_color() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default())
            .with_indexed_palette(&[[0, 0, 0], [255, 0, 0], [255, 255, 255]]);
        let before = module.selected_rgb();

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 9,
            y: 10,
            button: ModulePointerButton::Left,
        });

        assert_eq!(module.selected_rgb(), before);
    }

    #[test]
    fn the_old_hex_row_spot_no_longer_toggles_the_clamp() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default())
            .with_indexed_palette(&[[0, 0, 0], [255, 0, 0], [255, 255, 255]]);
        // The pre-2026-12-11 widget spot: hex row, right of the readout.
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 1 + 8,
            y: 1,
            button: ModulePointerButton::Left,
        });
        assert!(module.clamped(), "the clamp toggle moved to the gizmo row");
    }

    #[test]
    fn the_clamp_widget_draws_hash_when_clamped_and_star_with_vivid_when_free() {
        let mut module = ColorBlockModule::new("block", rect(), UiPalette::default())
            .with_indexed_palette(&[[0, 0, 0], [255, 0, 0], [255, 255, 255]]);
        let group = module.draw();
        let widget_cell = &group.cells[&CellPoint {
            x: 9,
            y: 10,
            z: 0,
        }];
        assert_eq!(widget_cell.graphic, CellGraphic::Glyph('#'));
        assert_eq!(widget_cell.color, module.palette.get(UiColorRole::Medium));

        module.set_clamped(false);
        let group = module.draw();
        let widget_cell = &group.cells[&CellPoint {
            x: 9,
            y: 10,
            z: 0,
        }];
        assert_eq!(widget_cell.graphic, CellGraphic::Glyph('*'));
        assert_eq!(widget_cell.color, module.palette.get(UiColorRole::Vivid));
    }
}
