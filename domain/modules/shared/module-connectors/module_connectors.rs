//! Optional flowchart-style connection nodes for renderer modules.
//!
//! A connector is a generic 3×3 visual island replacing one short run of a
//! panel wall. Consumers own port identity and compatibility; this module owns
//! only geometry, hit-testing, and visual compatibility states.

use crate::{Cell, CellGraphic, CellWeight, ModuleRect, UiColorRole, UiPalette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorSide {
    Input,
    Output,
}

/// Presentation-only state supplied by a consumer during an interaction.
/// It deliberately conveys no application compatibility rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectorVisualState {
    #[default]
    Idle,
    DragOrigin,
    Compatible,
    SnapTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleConnector {
    pub side: ConnectorSide,
    pub signal: char,
}

impl ModuleConnector {
    pub const fn input(signal: char) -> Self {
        Self {
            side: ConnectorSide::Input,
            signal,
        }
    }

    pub const fn output(signal: char) -> Self {
        Self {
            side: ConnectorSide::Output,
            signal,
        }
    }

    /// The center on the module wall; the 3×3 node grows one cell either side.
    pub fn wall_center(self, rect: ModuleRect) -> (i32, i32) {
        (
            match self.side {
                ConnectorSide::Input => rect.x0,
                ConnectorSide::Output => rect.x1,
            },
            (rect.y0 + rect.y1) / 2,
        )
    }

    /// The external pipe attachment point, adjacent to the 3×3 node.
    pub fn pipe_anchor(self, rect: ModuleRect) -> (i32, i32) {
        let (_, y) = self.wall_center(rect);
        (
            match self.side {
                ConnectorSide::Input => rect.x0 - 2,
                ConnectorSide::Output => rect.x1 + 2,
            },
            y,
        )
    }

    /// True when a cell-space point lands within the 3×3 connector island.
    pub fn contains(self, rect: ModuleRect, x: i32, y: i32) -> bool {
        let (center_x, center_y) = self.wall_center(rect);
        (center_x - 1..=center_x + 1).contains(&x) && (center_y - 1..=center_y + 1).contains(&y)
    }

    /// Chebyshev distance from a point to the 3×3 node footprint. A point
    /// immediately outside its edge is one cell away, so users may release
    /// directly on a visible node or its exterior pipe anchor.
    pub fn snap_distance(self, rect: ModuleRect, x: i32, y: i32) -> i32 {
        let (center_x, center_y) = self.wall_center(rect);
        let dx = ((x - center_x).abs() - 1).max(0);
        let dy = ((y - center_y).abs() - 1).max(0);
        dx.max(dy)
    }

    /// Cells local to `rect` so a module can append them to its existing group.
    pub fn cells(self, rect: ModuleRect, palette: &UiPalette) -> Vec<Cell> {
        self.cells_with_state(rect, palette, ConnectorVisualState::Idle)
    }

    /// Role mapping for a presentation state, shared with the stack variant.
    pub fn roles_for_state(state: ConnectorVisualState) -> (UiColorRole, UiColorRole) {
        match state {
            ConnectorVisualState::Idle => (UiColorRole::Bright, UiColorRole::Vivid),
            ConnectorVisualState::DragOrigin => (UiColorRole::Vivid, UiColorRole::Bright),
            ConnectorVisualState::Compatible => (UiColorRole::Vivid, UiColorRole::Bright),
            ConnectorVisualState::SnapTarget => (UiColorRole::Vivid, UiColorRole::Vivid),
        }
    }

    /// Cells with consumer-provided interaction presentation. Normal chrome
    /// remains Bright-frame/Vivid-label; temporary interaction states invert
    /// or intensify that contrast without changing connector geometry.
    pub fn cells_with_state(
        self,
        rect: ModuleRect,
        palette: &UiPalette,
        state: ConnectorVisualState,
    ) -> Vec<Cell> {
        let (wall_x, wall_y) = self.wall_center(rect);
        let (frame_role, signal_role) = Self::roles_for_state(state);
        [
            // HUD cell Y increases upward, so the visual top row uses +1.
            ('┏', -1, 1, frame_role),
            ('┻', 0, 1, frame_role),
            ('┓', 1, 1, frame_role),
            ('┃', -1, 0, frame_role),
            (self.signal, 0, 0, signal_role),
            ('┃', 1, 0, frame_role),
            ('┗', -1, -1, frame_role),
            ('┳', 0, -1, frame_role),
            ('┛', 1, -1, frame_role),
        ]
        .into_iter()
        .map(|(glyph, dx, dy, color_role)| Cell {
            position: crate::CellPoint {
                x: wall_x + dx - rect.x0,
                y: wall_y + dy - rect.y0,
                z: 0,
            },
            graphic: CellGraphic::Glyph(glyph),
            color: palette.get(color_role),
            weight: CellWeight::from_index_clamped(2),
            ..Cell::default()
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> ModuleRect {
        ModuleRect {
            x0: 0,
            y0: 0,
            x1: 10,
            y1: 8,
        }
    }

    #[test]
    fn output_node_replaces_one_wall_slot_and_pipes_right() {
        let node = ModuleConnector::output('M');
        assert_eq!(node.wall_center(rect()), (10, 4));
        assert_eq!(node.pipe_anchor(rect()), (12, 4));
        assert!(node.contains(rect(), 10, 4));
        assert!(!node.contains(rect(), 12, 4));
    }

    #[test]
    fn visible_node_and_exterior_anchor_are_both_within_snap_range() {
        let node = ModuleConnector::output('M');
        assert_eq!(node.snap_distance(rect(), 10, 4), 0);
        assert_eq!(node.snap_distance(rect(), 12, 4), 1);
        assert_eq!(node.snap_distance(rect(), 13, 4), 2);
    }

    #[test]
    fn node_uses_correct_top_and_bottom_tees() {
        let cells = ModuleConnector::input('M').cells(rect(), &UiPalette::default());
        assert_eq!(cells[1].graphic, CellGraphic::Glyph('┻'));
        assert_eq!(cells[1].position.y, 5, "top cap is visually above center");
        assert_eq!(cells[7].graphic, CellGraphic::Glyph('┳'));
        assert_eq!(
            cells[7].position.y, 3,
            "bottom cap is visually below center"
        );
    }

    #[test]
    fn idle_frame_is_bright_while_its_signal_is_vivid() {
        let palette = UiPalette::default();
        let cells = ModuleConnector::input('M').cells(rect(), &palette);
        assert_eq!(cells[0].color, palette.get(UiColorRole::Bright));
        assert_eq!(cells[4].color, palette.get(UiColorRole::Vivid));
    }
}
