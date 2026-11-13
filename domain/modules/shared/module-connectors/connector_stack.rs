//! A vertical run of standard 3×3 connector nodes sharing their border rows.
//!
//! One node costs three rows (cap, center, cap). Stacked neighbors share one
//! border row (`┣━┫`), so each extra node in the column costs only two rows —
//! a full-width node without paying full-height for it. Interior graphics stay
//! compact (one cell per node), which is what makes the shared-border packing
//! possible at all.

use crate::{
    Cell, CellColor, CellGraphic, CellPoint, CellWeight, ConnectorSide, ConnectorVisualState,
    ModuleConnector, ModuleRect, UiColorRole, UiPalette,
};

/// Vertical packing of 3×3 connector nodes: `n` nodes span `2n + 1` rows,
/// bottom-up, with every interior border row shared between neighbors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorStack {
    pub side: ConnectorSide,
    /// Bottom-up signal char per node — the compact one-cell graphic in the
    /// node's interior.
    pub signals: Vec<char>,
}

impl ConnectorStack {
    pub const fn new(side: ConnectorSide, signals: Vec<char>) -> Self {
        Self { side, signals }
    }

    /// Total rows a stack of `node_count` nodes occupies.
    pub const fn stack_height(node_count: usize) -> usize {
        2 * node_count + 1
    }

    /// The wall x for this stack's side.
    pub fn wall_x(&self, rect: ModuleRect) -> i32 {
        match self.side {
            ConnectorSide::Input => rect.x0,
            ConnectorSide::Output => rect.x1,
        }
    }

    /// Node `index`'s (bottom-up) wall center: the bottom cap sits on
    /// `base_y`, so centers step two rows apart through the shared borders.
    pub fn center_y(base_y: i32, index: usize) -> i32 {
        base_y + 1 + 2 * index as i32
    }

    /// The external pipe attachment point for node `index`, adjacent to its
    /// 3×3 footprint.
    pub fn pipe_anchor(&self, rect: ModuleRect, base_y: i32, index: usize) -> (i32, i32) {
        let x = match self.side {
            ConnectorSide::Input => rect.x0 - 2,
            ConnectorSide::Output => rect.x1 + 2,
        };
        (x, Self::center_y(base_y, index))
    }

    /// True when a point lands within node `index`'s 3×3 footprint.
    pub fn contains(&self, rect: ModuleRect, base_y: i32, index: usize, x: i32, y: i32) -> bool {
        if index >= self.signals.len() {
            return false;
        }
        let wall_x = self.wall_x(rect);
        (wall_x - 1..=wall_x + 1).contains(&x)
            && (Self::center_y(base_y, index) - 1..=Self::center_y(base_y, index) + 1)
                .contains(&y)
    }

    /// Same as `cells`, but with per-node interaction states (bottom-up,
    /// `None` entries or a short slice fall back to Idle). States recolor
    /// frame and signal without changing geometry, matching a single
    /// connector's presentation vocabulary.
    pub fn cells_with_states(
        &self,
        rect: ModuleRect,
        base_y: i32,
        palette: &UiPalette,
        states: Option<&[ConnectorVisualState]>,
    ) -> Vec<Cell> {
        let state_at = |index: usize| {
            states
                .and_then(|s| s.get(index))
                .copied()
                .unwrap_or(ConnectorVisualState::Idle)
        };
        let wall_x = self.wall_x(rect);
        let mut cells: Vec<Cell> = Vec::new();
        let mut push = |x: i32, y: i32, ch: char, color: CellColor| {
            cells.push(Cell {
                position: CellPoint {
                    x: x - rect.x0,
                    y: y - rect.y0,
                    z: 0,
                },
                graphic: CellGraphic::Glyph(ch),
                color,
                weight: CellWeight::from_index_clamped(2),
                ..Cell::default()
            });
        };

        let node_count = self.signals.len();
        if node_count == 0 {
            return cells;
        }

        let cap_frame = palette.get(UiColorRole::Bright);
        push(wall_x - 1, base_y, '┗', cap_frame);
        push(wall_x, base_y, '┳', cap_frame);
        push(wall_x + 1, base_y, '┛', cap_frame);

        for (index, ch) in self.signals.iter().enumerate() {
            let (frame_role, signal_role) = ModuleConnector::roles_for_state(state_at(index));
            let frame = palette.get(frame_role);
            let signal = palette.get(signal_role);
            let center_y = Self::center_y(base_y, index);
            push(wall_x - 1, center_y, '┃', frame);
            push(wall_x, center_y, *ch, signal);
            push(wall_x + 1, center_y, '┃', frame);
            if index + 1 < node_count {
                push(wall_x - 1, center_y + 1, '┣', cap_frame);
                push(wall_x, center_y + 1, '━', cap_frame);
                push(wall_x + 1, center_y + 1, '┫', cap_frame);
            }
        }

        let top_y = base_y + 2 * node_count as i32;
        push(wall_x - 1, top_y, '┏', cap_frame);
        push(wall_x, top_y, '┻', cap_frame);
        push(wall_x + 1, top_y, '┓', cap_frame);

        cells
    }

    /// Cells local to `rect`, bottom-up, one 3×3 node per signal with shared
    /// `┣━┫` borders between neighbors. Same idle skin as a single connector:
    /// Bright frame, Vivid signal.
    pub fn cells(&self, rect: ModuleRect, base_y: i32, palette: &UiPalette) -> Vec<Cell> {
        self.cells_with_states(rect, base_y, palette, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModuleRect;

    fn rect() -> ModuleRect {
        ModuleRect {
            x0: 0,
            y0: 0,
            x1: 10,
            y1: 8,
        }
    }

    fn glyphs_by_row(cells: &[Cell]) -> Vec<String> {
        let mut by_y: std::collections::BTreeMap<i32, Vec<(i32, char)>> = Default::default();
        for cell in cells {
            if let CellGraphic::Glyph(ch) = cell.graphic {
                by_y
                    .entry(cell.position.y)
                    .or_default()
                    .push((cell.position.x, ch));
            }
        }
        by_y
            .into_values()
            .map(|mut row| {
                row.sort_by_key(|(x, _)| *x);
                row.into_iter().map(|(_, ch)| ch).collect::<String>()
            })
            .collect()
    }

    #[test]
    fn one_node_spans_three_rows() {
        assert_eq!(ConnectorStack::stack_height(1), 3);
        assert_eq!(ConnectorStack::stack_height(4), 9, "each extra node costs two rows");
    }

    #[test]
    fn stacked_nodes_share_their_border_rows() {
        let stack = ConnectorStack::new(ConnectorSide::Input, vec!['X', 'Y']);
        let rows = glyphs_by_row(&stack.cells(rect(), 2, &UiPalette::default()));
        assert_eq!(
            rows,
            vec![
                "┗┳┛".to_string(),
                "┃X┃".to_string(),
                "┣━┫".to_string(),
                "┃Y┃".to_string(),
                "┏┻┓".to_string(),
            ],
            "{rows:?}"
        );
    }

    #[test]
    fn centers_step_two_rows_through_shared_borders() {
        assert_eq!(ConnectorStack::center_y(3, 0), 4);
        assert_eq!(ConnectorStack::center_y(3, 1), 6);
        assert_eq!(ConnectorStack::center_y(3, 3), 10);
    }

    #[test]
    fn pipe_anchor_rides_the_node_center_off_the_wall() {
        let stack = ConnectorStack::new(ConnectorSide::Input, vec!['X', 'Y']);
        assert_eq!(stack.pipe_anchor(rect(), 2, 0), (-2, 3));
        assert_eq!(stack.pipe_anchor(rect(), 2, 1), (-2, 5));
    }

    #[test]
    fn contains_covers_each_node_footprint_only() {
        let stack = ConnectorStack::new(ConnectorSide::Input, vec!['X', 'Y']);
        assert!(stack.contains(rect(), 2, 0, 0, 3));
        assert!(stack.contains(rect(), 2, 1, 0, 5));
        assert!(!stack.contains(rect(), 2, 2, 0, 7), "beyond the stack");
        assert!(!stack.contains(rect(), 2, 0, 3, 3), "inside the panel is not ours");
    }

    #[test]
    fn idle_skin_matches_single_connector() {
        let palette = UiPalette::default();
        let stack = ConnectorStack::new(ConnectorSide::Input, vec!['X']);
        let cells = stack.cells(rect(), 2, &palette);
        assert_eq!(cells[0].color, palette.get(UiColorRole::Bright));
        assert_eq!(cells[4].color, palette.get(UiColorRole::Vivid));
    }

    #[test]
    fn hover_state_recolors_only_the_targeted_node() {
        let palette = UiPalette::default();
        let stack = ConnectorStack::new(ConnectorSide::Input, vec!['X', 'Y', 'Z']);
        let cells = stack.cells_with_states(
            rect(),
            2,
            &palette,
            Some(&[ConnectorVisualState::Idle, ConnectorVisualState::Compatible]),
        );
        // Node 0 (rows 0-2 of the group) keeps the idle skin.
        assert_eq!(cells[4].color, palette.get(UiColorRole::Vivid));
        // Node 1's frame inverts to Vivid while its signal dims to Bright.
        let node1 = &cells[9..12];
        assert_eq!(node1[0].color, palette.get(UiColorRole::Vivid));
        assert_eq!(node1[1].color, palette.get(UiColorRole::Bright));
        // Node 2 falls back to idle: Bright frame, Vivid signal.
        assert_eq!(cells[15].color, palette.get(UiColorRole::Bright));
        assert_eq!(cells[16].color, palette.get(UiColorRole::Vivid));
    }
}
