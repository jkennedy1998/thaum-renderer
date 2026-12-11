//! Shared interaction state for a named-preset list.
//!
//! A host owns payloads, persistence, drawing, and row geometry. This
//! controller owns the duplicated interaction mechanics: save activation,
//! scroll position, button-aware list selection, double-left inline rename,
//! double-right deletion, and rename-key capture.

use std::ops::Range;
use std::time::Instant;

use crate::{text_entry::TextEntryField, DoubleClick, ModulePointerButton, ScrollState};

pub const PRESET_RENAME_MAX_CHARS: usize = 24;

/// One semantic result from a pointer or key interaction with a preset list.
/// The host applies this to its own payload collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetListAction {
    Save,
    Apply {
        index: usize,
        button: ModulePointerButton,
    },
    Rename {
        index: usize,
        name: String,
    },
    Delete {
        index: usize,
    },
}

struct RenameSession {
    index: usize,
    field: TextEntryField,
}

/// Reusable state for one independently scrollable named-preset list.
///
/// It intentionally does not know a payload type or panel bounds. A module
/// maps pointer coordinates to an item index and draws the visible names;
/// this controller returns the resulting semantic action.
pub struct PresetListController {
    scroll: ScrollState,
    rename_double_click: DoubleClick<usize>,
    delete_double_click: DoubleClick<usize>,
    rename: Option<RenameSession>,
}

impl Default for PresetListController {
    fn default() -> Self {
        Self::new()
    }
}

impl PresetListController {
    pub fn new() -> Self {
        Self {
            scroll: ScrollState::new(),
            rename_double_click: DoubleClick::new(),
            delete_double_click: DoubleClick::new(),
            rename: None,
        }
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll.offset()
    }

    pub fn visible_indices(&self, item_count: usize, viewport_rows: usize) -> Range<usize> {
        let max = ScrollState::max_offset(item_count, viewport_rows);
        let start = self.scroll.offset().min(max);
        start..(start + viewport_rows).min(item_count)
    }

    /// Scroll one row per wheel step. Returns true only if the view moved.
    pub fn on_wheel(&mut self, delta_y: f32, item_count: usize, viewport_rows: usize) -> bool {
        self.scroll
            .wheel(delta_y, ScrollState::max_offset(item_count, viewport_rows))
    }

    /// SAVE is deliberately primary-button-only, matching the existing Tool
    /// Presets module and avoiding accidental captures from alternate clicks.
    pub fn on_save_click(&self, button: ModulePointerButton) -> Option<PresetListAction> {
        (button == ModulePointerButton::Left).then_some(PresetListAction::Save)
    }

    /// Handles a click on a visible preset row. The first left/right click is
    /// still delivered as Apply; its matching second click becomes Rename or
    /// Delete respectively, exactly matching the established Tool Presets UX.
    pub fn on_preset_click(
        &mut self,
        index: usize,
        button: ModulePointerButton,
        now: Instant,
    ) -> Option<PresetListAction> {
        if button == ModulePointerButton::Left && self.rename_double_click.note_click(index, now) {
            let mut field = TextEntryField::new(PRESET_RENAME_MAX_CHARS, "name + enter");
            field.focus();
            self.rename = Some(RenameSession { index, field });
            return None;
        }
        if button == ModulePointerButton::Right && self.delete_double_click.note_click(index, now) {
            self.rename_double_click.clear();
            return Some(PresetListAction::Delete { index });
        }
        Some(PresetListAction::Apply { index, button })
    }

    pub fn rename_display(&self, index: usize, fallback_name: &str) -> String {
        match self.rename.as_ref() {
            Some(session) if session.index == index => {
                format!("{fallback_name}: {}", session.field.display())
            }
            _ => fallback_name.to_string(),
        }
    }

    pub fn is_renaming(&self) -> bool {
        self.rename.is_some()
    }

    /// Routes keyboard input only while an inline rename owns it. A committed,
    /// nonblank name is emitted for the host to store; Escape produces none.
    pub fn on_key_capture(&mut self, label: &str) -> Option<PresetListAction> {
        let session = self.rename.as_mut()?;
        session.field.handle_key_label(label);
        if let Some(name) = session.field.take_commit() {
            let index = self
                .rename
                .take()
                .expect("rename session just checked")
                .index;
            let name = name.trim().to_string();
            return (!name.is_empty()).then_some(PresetListAction::Rename { index, name });
        }
        if label == "ESCAPE" {
            self.rename = None;
        }
        None
    }

    /// Forget rename and click history after a host removes the active row or
    /// replaces the list wholesale.
    pub fn clear_transient_state(&mut self) {
        self.rename = None;
        self.rename_double_click.clear();
        self.delete_double_click.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn save_is_left_click_only() {
        let list = PresetListController::new();
        assert_eq!(
            list.on_save_click(ModulePointerButton::Left),
            Some(PresetListAction::Save)
        );
        assert_eq!(list.on_save_click(ModulePointerButton::Right), None);
        assert_eq!(list.on_save_click(ModulePointerButton::Middle), None);
    }

    #[test]
    fn left_double_click_renames_after_the_first_apply() {
        let mut list = PresetListController::new();
        let t0 = Instant::now();
        assert_eq!(
            list.on_preset_click(2, ModulePointerButton::Left, t0),
            Some(PresetListAction::Apply {
                index: 2,
                button: ModulePointerButton::Left
            })
        );
        assert_eq!(
            list.on_preset_click(2, ModulePointerButton::Left, t0 + Duration::from_millis(10)),
            None
        );
        assert!(list.is_renaming());
        assert_eq!(list.rename_display(2, "Grand"), "Grand: _");

        for key in ["M", "I", "D", "ENTER"] {
            if let Some(action) = list.on_key_capture(key) {
                assert_eq!(
                    action,
                    PresetListAction::Rename {
                        index: 2,
                        name: "MID".to_string()
                    }
                );
            }
        }
        assert!(!list.is_renaming());
    }

    #[test]
    fn right_double_click_deletes_after_the_first_apply() {
        let mut list = PresetListController::new();
        let t0 = Instant::now();
        assert_eq!(
            list.on_preset_click(1, ModulePointerButton::Right, t0),
            Some(PresetListAction::Apply {
                index: 1,
                button: ModulePointerButton::Right
            })
        );
        assert_eq!(
            list.on_preset_click(
                1,
                ModulePointerButton::Right,
                t0 + Duration::from_millis(10)
            ),
            Some(PresetListAction::Delete { index: 1 })
        );
    }

    #[test]
    fn independent_lists_keep_scroll_and_click_history_separate() {
        let mut layouts = PresetListController::new();
        let colors = PresetListController::new();
        assert!(layouts.on_wheel(-1.0, 4, 2));
        assert_eq!(layouts.scroll_offset(), 1);
        assert_eq!(colors.scroll_offset(), 0);
        assert_eq!(layouts.visible_indices(4, 2), 1..3);
        assert_eq!(colors.visible_indices(4, 2), 0..2);
    }
}
