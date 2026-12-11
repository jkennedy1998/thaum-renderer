use std::{cell::RefCell, rc::Rc, time::Instant};

use crate::{
    push_text_cells, title_hotspot, Cell, CellGraphic, CellGroup, CellGroupIntakeBehavior,
    CellPoint, CellWeight, GizmoBar, GizmoClickOutcome, GizmoKind, GizmoState, Hotspot, Module,
    ModulePointerButton, ModulePointerEvent, ModuleRect, PanelChrome, PersistedModuleUiState,
    PresetListAction, PresetListController, ScrollState, UiColorPreset, UiColorRole,
    UiLayoutPreset, UiPalette, WorldPoint,
};

/// The three sections share the panel's content rows equally (J 2026-12-11):
/// interface preset, interface scheme, and set scheme each grow as the panel
/// grows, and each scrolls whatever does not fit its share.
const SECTION_COUNT: usize = 3;

/// Rows every view carries regardless of height: one heading per section
/// plus the save row under each preset list.
const FIXED_SECTION_ROWS: usize = SECTION_COUNT + 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiRow {
    InterfacePresetHeading,
    InterfacePreset(usize),
    InterfacePresetSave,
    InterfaceSchemeHeading,
    InterfaceScheme(usize),
    InterfaceSchemeSave,
    SetSchemeHeading,
    Role(UiColorRole),
}

/// Renderer UI configuration panel: named layout/color preset libraries plus
/// individual semantic palette-role editing. Hosts supply layout capture/apply
/// callbacks so this module never owns a camera or `ModuleRegistry`.
pub struct UiCustomizationModule {
    id: String,
    rect: ModuleRect,
    palette: UiPalette,
    gizmos: GizmoBar,
    gizmo_state: GizmoState,
    hidden: bool,
    selected_role: UiColorRole,
    get_left_rgb: Box<dyn Fn() -> [u8; 3]>,
    get_right_rgb: Box<dyn Fn() -> [u8; 3]>,
    layout_presets: Rc<RefCell<Vec<UiLayoutPreset>>>,
    color_presets: Rc<RefCell<Vec<UiColorPreset>>>,
    layout_list: PresetListController,
    color_list: PresetListController,
    role_scroll: ScrollState,
    capture_layout: Option<Box<dyn Fn() -> UiLayoutPreset>>,
    apply_layout: Option<Box<dyn Fn(&UiLayoutPreset)>>,
}

impl UiCustomizationModule {
    pub fn new(
        id: impl Into<String>,
        rect: ModuleRect,
        palette: UiPalette,
        get_left_rgb: impl Fn() -> [u8; 3] + 'static,
        get_right_rgb: impl Fn() -> [u8; 3] + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            rect,
            palette,
            gizmos: GizmoBar::standard(),
            gizmo_state: GizmoState::new(),
            hidden: false,
            selected_role: UiColorRole::Vivid,
            get_left_rgb: Box::new(get_left_rgb),
            get_right_rgb: Box::new(get_right_rgb),
            layout_presets: Rc::new(RefCell::new(Vec::new())),
            color_presets: Rc::new(RefCell::new(Vec::new())),
            layout_list: PresetListController::new(),
            color_list: PresetListController::new(),
            role_scroll: ScrollState::new(),
            capture_layout: None,
            apply_layout: None,
        }
    }

    /// Visible rows per section, split equally across the three sections
    /// from the panel's live content height. A taller panel grows every
    /// section; a shorter one shrinks them to a one-row minimum and the
    /// overflow scrolls inside each section. The remainder rows go to the
    /// preset lists first because those grow with user content.
    fn section_viewports(&self) -> [usize; SECTION_COUNT] {
        let (_, content_height) = PanelChrome::content_size(self.rect);
        let shareable = (content_height.max(0) as usize)
            .saturating_sub(FIXED_SECTION_ROWS)
            .max(SECTION_COUNT);
        let base = shareable / SECTION_COUNT;
        let remainder = shareable % SECTION_COUNT;
        [
            base + usize::from(remainder > 0),
            base + usize::from(remainder > 1),
            base,
        ]
    }

    /// Connect user-owned named libraries and the application's camera/module
    /// capture/apply callbacks. The supplied vectors are shared session state;
    /// this module changes no disk state itself.
    pub fn with_preset_libraries(
        mut self,
        layout_presets: Rc<RefCell<Vec<UiLayoutPreset>>>,
        color_presets: Rc<RefCell<Vec<UiColorPreset>>>,
        capture_layout: impl Fn() -> UiLayoutPreset + 'static,
        apply_layout: impl Fn(&UiLayoutPreset) + 'static,
    ) -> Self {
        self.layout_presets = layout_presets;
        self.color_presets = color_presets;
        self.capture_layout = Some(Box::new(capture_layout));
        self.apply_layout = Some(Box::new(apply_layout));
        self
    }

    fn content_bounds(&self) -> (i32, i32, i32) {
        let (content_x, content_y) = PanelChrome::content_origin();
        let (content_width, _) = PanelChrome::content_size(self.rect);
        (content_x, content_y, content_x + content_width - 1)
    }

    /// Visible rows lay out from the content top downward. Each section
    /// shows only its equal share of the panel, so a short resized panel
    /// scrolls inside sections rather than clipping the lower ones.
    fn rows(&self) -> Vec<(i32, UiRow)> {
        let (_, content_y, _) = self.content_bounds();
        let (_, content_height) = PanelChrome::content_size(self.rect);
        let mut y = content_y + content_height - 1;
        let mut rows = Vec::new();
        let mut push = |row: UiRow| {
            if y >= content_y {
                rows.push((y, row));
            }
            y -= 1;
        };

        let [preset_viewport, scheme_viewport, role_viewport] = self.section_viewports();
        push(UiRow::InterfacePresetHeading);
        for index in self
            .layout_list
            .visible_indices(self.layout_presets.borrow().len(), preset_viewport)
        {
            push(UiRow::InterfacePreset(index));
        }
        push(UiRow::InterfacePresetSave);
        push(UiRow::InterfaceSchemeHeading);
        for index in self
            .color_list
            .visible_indices(self.color_presets.borrow().len(), scheme_viewport)
        {
            push(UiRow::InterfaceScheme(index));
        }
        push(UiRow::InterfaceSchemeSave);
        push(UiRow::SetSchemeHeading);
        let roles = UiColorRole::ALL;
        let role_max = ScrollState::max_offset(roles.len(), role_viewport);
        let role_start = self.role_scroll.offset().min(role_max);
        for role in roles[role_start..(role_start + role_viewport).min(roles.len())]
            .iter()
            .copied()
        {
            push(UiRow::Role(role));
        }
        rows
    }

    fn row_at(&self, x: i32, y: i32) -> Option<UiRow> {
        let local_x = x - self.rect.x0;
        let local_y = y - self.rect.y0;
        let (content_x, _, content_x1) = self.content_bounds();
        if local_x < content_x || local_x > content_x1 {
            return None;
        }
        self.rows()
            .into_iter()
            .find_map(|(row_y, row)| (row_y == local_y).then_some(row))
    }

    #[cfg(test)]
    fn row_y(&self, wanted: UiRow) -> Option<i32> {
        self.rows()
            .into_iter()
            .find_map(|(y, row)| (row == wanted).then_some(y))
    }

    fn button_rgb(&self, button: ModulePointerButton) -> Option<[u8; 3]> {
        match button {
            ModulePointerButton::Left => Some((self.get_left_rgb)()),
            ModulePointerButton::Right => Some((self.get_right_rgb)()),
            ModulePointerButton::Middle => None,
        }
    }

    fn apply_layout_action(&mut self, action: Option<PresetListAction>) {
        match action {
            Some(PresetListAction::Apply { index, .. }) => {
                let preset = self.layout_presets.borrow().get(index).cloned();
                if let (Some(preset), Some(apply)) = (preset, self.apply_layout.as_ref()) {
                    apply(&preset);
                }
            }
            Some(PresetListAction::Delete { index }) => {
                if index < self.layout_presets.borrow().len() {
                    self.layout_presets.borrow_mut().remove(index);
                    self.layout_list.clear_transient_state();
                }
            }
            _ => {}
        }
    }

    fn apply_color_action(&mut self, action: Option<PresetListAction>) {
        match action {
            Some(PresetListAction::Apply { index, button })
                if matches!(
                    button,
                    ModulePointerButton::Left | ModulePointerButton::Right
                ) =>
            {
                if let Some(preset) = self.color_presets.borrow().get(index) {
                    preset.apply_to(&self.palette);
                }
            }
            Some(PresetListAction::Delete { index }) => {
                if index < self.color_presets.borrow().len() {
                    self.color_presets.borrow_mut().remove(index);
                    self.color_list.clear_transient_state();
                }
            }
            _ => {}
        }
    }

    /// Routes inline rename keys to whichever list owns the active text field.
    /// The host must call this before its regular key bindings while this UI
    /// module is visible.
    pub fn on_key_capture(&mut self, label: &str) -> bool {
        if self.hidden {
            return false;
        }
        if self.layout_list.is_renaming() {
            if let Some(PresetListAction::Rename { index, name }) =
                self.layout_list.on_key_capture(label)
            {
                if let Some(preset) = self.layout_presets.borrow_mut().get_mut(index) {
                    preset.name = name;
                }
            }
            return true;
        }
        if self.color_list.is_renaming() {
            if let Some(PresetListAction::Rename { index, name }) =
                self.color_list.on_key_capture(label)
            {
                if let Some(preset) = self.color_presets.borrow_mut().get_mut(index) {
                    preset.name = name;
                }
            }
            return true;
        }
        false
    }
}

impl Module for UiCustomizationModule {
    fn id(&self) -> &str {
        &self.id
    }

    fn rect(&self) -> ModuleRect {
        self.rect
    }

    fn hotspots(&self) -> Vec<Hotspot> {
        let (content_x, _, content_x1) = self.content_bounds();
        let mut custom = vec![title_hotspot(
            self.rect,
            self.gizmos.title_start_x(),
            "UI module",
            "save and apply UI layouts and colors; edit individual semantic roles",
        )];
        custom.extend(self.rows().into_iter().filter_map(|(y, row)| {
            let (title, description) = match row {
                UiRow::InterfacePresetHeading
                | UiRow::InterfaceSchemeHeading
                | UiRow::SetSchemeHeading => return None,
                UiRow::InterfacePreset(_) => (
                    "interface preset",
                    "left click applies; double left click renames; double right click deletes",
                ),
                UiRow::InterfacePresetSave => (
                    "save interface preset",
                    "left click saves the current camera and panels",
                ),
                UiRow::InterfaceScheme(_) => (
                    "interface scheme",
                    "left or right click applies; double left click renames; double right click deletes",
                ),
                UiRow::InterfaceSchemeSave => (
                    "save interface scheme",
                    "left click saves the current semantic palette",
                ),
                UiRow::Role(role) => (
                    role.label(),
                    "left click recolors from the left hand; right click uses the right hand",
                ),
            };
            Some(Hotspot::new(
                ModuleRect {
                    x0: self.rect.x0 + content_x,
                    y0: self.rect.y0 + y,
                    x1: self.rect.x0 + content_x1,
                    y1: self.rect.y0 + y,
                },
                title,
                description,
            ))
        }));
        self.gizmos.hotspots_with(self.rect, custom)
    }

    fn draw(&self) -> CellGroup {
        let origin = WorldPoint {
            x: self.rect.x0,
            y: self.rect.y0,
            z: 0,
        };
        let mut cells: Vec<Cell> = if self.gizmo_state.is_seamless() {
            Vec::new()
        } else {
            self.gizmo_state
                .decorate_panel_chrome(
                    PanelChrome::new(self.rect, &self.palette)
                        .with_title("UI")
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

        let (_, _, max_x) = self.content_bounds();
        let bright = self.palette.get(UiColorRole::Bright);
        let medium = self.palette.get(UiColorRole::Medium);
        let vivid = self.palette.get(UiColorRole::Vivid);
        for (y, row) in self.rows() {
            match row {
                UiRow::InterfacePresetHeading => {
                    push_text_cells(
                        &mut cells,
                        1,
                        y,
                        "INTERFACE PRESET",
                        bright,
                        CellWeight::from_index_clamped(2),
                        max_x,
                    );
                }
                UiRow::InterfacePreset(index) => {
                    let presets = self.layout_presets.borrow();
                    if let Some(preset) = presets.get(index) {
                        let display = self.layout_list.rename_display(index, &preset.name);
                        push_text_cells(
                            &mut cells,
                            1,
                            y,
                            &format!("  {display}"),
                            medium,
                            CellWeight::from_index_clamped(1),
                            max_x,
                        );
                    }
                }
                UiRow::InterfacePresetSave => {
                    push_text_cells(
                        &mut cells,
                        1,
                        y,
                        "+ SAVE PRESET",
                        vivid,
                        CellWeight::from_index_clamped(1),
                        max_x,
                    );
                }
                UiRow::InterfaceSchemeHeading => {
                    push_text_cells(
                        &mut cells,
                        1,
                        y,
                        "INTERFACE SCHEME",
                        bright,
                        CellWeight::from_index_clamped(2),
                        max_x,
                    );
                }
                UiRow::InterfaceScheme(index) => {
                    let presets = self.color_presets.borrow();
                    if let Some(preset) = presets.get(index) {
                        let display = self.color_list.rename_display(index, &preset.name);
                        push_text_cells(
                            &mut cells,
                            1,
                            y,
                            &format!("  {display}"),
                            medium,
                            CellWeight::from_index_clamped(1),
                            max_x,
                        );
                    }
                }
                UiRow::InterfaceSchemeSave => {
                    push_text_cells(
                        &mut cells,
                        1,
                        y,
                        "+ SAVE SCHEME",
                        vivid,
                        CellWeight::from_index_clamped(1),
                        max_x,
                    );
                }
                UiRow::SetSchemeHeading => {
                    push_text_cells(
                        &mut cells,
                        1,
                        y,
                        "SET SCHEME",
                        bright,
                        CellWeight::from_index_clamped(2),
                        max_x,
                    );
                }
                UiRow::Role(role) => {
                    let selected = role == self.selected_role;
                    cells.push(Cell {
                        position: CellPoint { x: 1, y, z: 0 },
                        graphic: CellGraphic::Glyph(if selected { '▶' } else { ' ' }),
                        color: if selected { vivid } else { medium },
                        weight: CellWeight::from_index_clamped(if selected { 2 } else { 1 }),
                        ..Cell::default()
                    });
                    cells.push(Cell {
                        position: CellPoint { x: 3, y, z: 0 },
                        graphic: CellGraphic::Glyph('█'),
                        color: self.palette.get(role),
                        weight: CellWeight::from_index_clamped(3),
                        ..Cell::default()
                    });
                    push_text_cells(
                        &mut cells,
                        5,
                        y,
                        role.label(),
                        if selected { bright } else { medium },
                        CellWeight::from_index_clamped(if selected { 2 } else { 1 }),
                        max_x,
                    );
                }
            }
        }

        CellGroup::from_cells(origin, cells).with_intake_behavior(CellGroupIntakeBehavior::Flat2d)
    }

    fn on_pointer_event(&mut self, event: ModulePointerEvent) {
        match event {
            ModulePointerEvent::Click { x, y, button } => {
                if let Some(outcome) = self.gizmo_state.handle_click(&self.gizmos, self.rect, x, y)
                {
                    if outcome == GizmoClickOutcome::Gizmo(GizmoKind::Close) {
                        self.hidden = true;
                    }
                    return;
                }
                match self.row_at(x, y) {
                    Some(UiRow::InterfacePresetSave) => {
                        if self.layout_list.on_save_click(button) == Some(PresetListAction::Save) {
                            if let Some(capture) = self.capture_layout.as_ref() {
                                let mut preset = capture();
                                preset.name =
                                    format!("layout {}", self.layout_presets.borrow().len() + 1);
                                self.layout_presets.borrow_mut().push(preset);
                            }
                        }
                    }
                    Some(UiRow::InterfacePreset(index)) => {
                        self.color_list.clear_transient_state();
                        let action =
                            self.layout_list
                                .on_preset_click(index, button, Instant::now());
                        self.apply_layout_action(action);
                    }
                    Some(UiRow::InterfaceSchemeSave) => {
                        if self.color_list.on_save_click(button) == Some(PresetListAction::Save) {
                            let name = format!("colors {}", self.color_presets.borrow().len() + 1);
                            self.color_presets
                                .borrow_mut()
                                .push(UiColorPreset::capture(name, &self.palette));
                        }
                    }
                    Some(UiRow::InterfaceScheme(index)) => {
                        self.layout_list.clear_transient_state();
                        let action = self
                            .color_list
                            .on_preset_click(index, button, Instant::now());
                        self.apply_color_action(action);
                    }
                    Some(UiRow::Role(role)) => {
                        self.selected_role = role;
                        if let Some(rgb) = self.button_rgb(button) {
                            self.palette.set_rgb(role, rgb);
                        }
                    }
                    None
                    | Some(
                        UiRow::InterfacePresetHeading
                        | UiRow::InterfaceSchemeHeading
                        | UiRow::SetSchemeHeading,
                    ) => {}
                }
            }
            ModulePointerEvent::Move { x, y } => {
                self.gizmo_state.note_pointer(&self.gizmos, self.rect, x, y);
                if let Some(next_rect) = self.gizmo_state.drag_rect(x, y) {
                    self.rect = next_rect;
                }
            }
            ModulePointerEvent::Up { .. } => self.gizmo_state.end_drag(),
            ModulePointerEvent::Enter => self.gizmo_state.set_hovered(true),
            ModulePointerEvent::Leave => self.gizmo_state.set_hovered(false),
            ModulePointerEvent::Down { .. } => {}
        }
    }

    fn on_key_capture(&mut self, label: &str) -> bool {
        UiCustomizationModule::on_key_capture(self, label)
    }

    fn on_wheel(&mut self, x: i32, y: i32, _delta_x: f32, delta_y: f32) -> bool {
        match self.row_at(x, y) {
            Some(
                UiRow::InterfacePresetHeading
                | UiRow::InterfacePreset(_)
                | UiRow::InterfacePresetSave,
            ) => {
                let [preset_viewport, _, _] = self.section_viewports();
                self.layout_list.on_wheel(
                    delta_y,
                    self.layout_presets.borrow().len(),
                    preset_viewport,
                )
            }
            Some(
                UiRow::InterfaceSchemeHeading
                | UiRow::InterfaceScheme(_)
                | UiRow::InterfaceSchemeSave,
            ) => {
                let [_, scheme_viewport, _] = self.section_viewports();
                self.color_list.on_wheel(
                    delta_y,
                    self.color_presets.borrow().len(),
                    scheme_viewport,
                )
            }
            Some(UiRow::SetSchemeHeading | UiRow::Role(_)) => {
                let [_, _, role_viewport] = self.section_viewports();
                self.role_scroll.wheel(
                    delta_y,
                    ScrollState::max_offset(UiColorRole::ALL.len(), role_viewport),
                )
            }
            _ => false,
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
    use std::cell::Cell as StateCell;

    fn rect() -> ModuleRect {
        ModuleRect {
            x0: 0,
            y0: 0,
            x1: 24,
            y1: 24,
        }
    }

    fn module(palette: UiPalette) -> UiCustomizationModule {
        UiCustomizationModule::new("ui", rect(), palette, || [1, 2, 3], || [7, 8, 9])
    }

    fn click(module: &mut UiCustomizationModule, row: UiRow, button: ModulePointerButton) {
        let y = module.rect.y0 + module.row_y(row).expect("row is visible");
        module.on_pointer_event(ModulePointerEvent::Click { x: 3, y, button });
    }

    #[test]
    fn left_and_right_click_apply_hand_colors_to_individual_roles() {
        let palette = UiPalette::default();
        let mut module = module(palette.clone());
        click(
            &mut module,
            UiRow::Role(UiColorRole::Background),
            ModulePointerButton::Left,
        );
        click(
            &mut module,
            UiRow::Role(UiColorRole::Dimmest),
            ModulePointerButton::Right,
        );

        assert_eq!(palette.get_rgb(UiColorRole::Background), [1, 2, 3]);
        assert_eq!(palette.get_rgb(UiColorRole::Dimmest), [7, 8, 9]);
    }

    #[test]
    fn layout_application_uses_only_the_host_callback_and_keeps_palette_intact() {
        let palette = UiPalette::default();
        let layouts = Rc::new(RefCell::new(vec![UiLayoutPreset::capture(
            "Grand",
            crate::Camera::default(),
            Vec::new(),
        )]));
        let colors = Rc::new(RefCell::new(Vec::new()));
        let applied = Rc::new(StateCell::new(0));
        let mut module = module(palette.clone()).with_preset_libraries(
            layouts,
            colors,
            || UiLayoutPreset::capture("saved", crate::Camera::default(), Vec::new()),
            {
                let applied = applied.clone();
                move |_| applied.set(applied.get() + 1)
            },
        );
        let before = palette.clone();

        click(
            &mut module,
            UiRow::InterfacePreset(0),
            ModulePointerButton::Left,
        );

        assert_eq!(applied.get(), 1);
        assert_eq!(palette, before);
    }

    #[test]
    fn either_primary_color_click_applies_only_the_color_preset() {
        let palette = UiPalette::default();
        let layouts = Rc::new(RefCell::new(Vec::new()));
        let colors = Rc::new(RefCell::new(vec![UiColorPreset::parchment()]));
        let applied = Rc::new(StateCell::new(0));
        let mut module = module(palette.clone()).with_preset_libraries(
            layouts,
            colors,
            || UiLayoutPreset::capture("saved", crate::Camera::default(), Vec::new()),
            {
                let applied = applied.clone();
                move |_| applied.set(applied.get() + 1)
            },
        );

        click(
            &mut module,
            UiRow::InterfaceScheme(0),
            ModulePointerButton::Right,
        );

        assert_eq!(palette.get_rgb(UiColorRole::Background), [255, 255, 255]);
        assert_eq!(applied.get(), 0);
    }

    #[test]
    fn two_lists_scroll_independently() {
        let palette = UiPalette::default();
        // Eight entries per list so each list overflows its equal share of
        // the panel and actually has something to scroll.
        let layouts = Rc::new(RefCell::new(
            (0..8)
                .map(|index| {
                    UiLayoutPreset::capture(
                        format!("layout {index}"),
                        crate::Camera::default(),
                        Vec::new(),
                    )
                })
                .collect(),
        ));
        let colors = Rc::new(RefCell::new(
            (0..8)
                .map(|index| UiColorPreset::capture(format!("colors {index}"), &palette))
                .collect(),
        ));
        let mut module = module(palette).with_preset_libraries(
            layouts,
            colors,
            || UiLayoutPreset::capture("saved", crate::Camera::default(), Vec::new()),
            |_| {},
        );
        let layout_y = module.rect.y0 + module.row_y(UiRow::InterfacePresetHeading).unwrap();
        let color_y = module.rect.y0 + module.row_y(UiRow::InterfaceSchemeHeading).unwrap();

        assert!(module.on_wheel(3, layout_y, 0.0, -1.0));
        assert_eq!(module.layout_list.scroll_offset(), 1);
        assert_eq!(module.color_list.scroll_offset(), 0);
        assert!(module.on_wheel(3, color_y, 0.0, -1.0));
        assert_eq!(module.color_list.scroll_offset(), 1);
    }

    #[test]
    fn save_and_rename_use_the_shared_preset_list_mechanics() {
        let palette = UiPalette::default();
        let layouts = Rc::new(RefCell::new(Vec::new()));
        let colors = Rc::new(RefCell::new(Vec::new()));
        let mut module = module(palette).with_preset_libraries(
            layouts.clone(),
            colors.clone(),
            || UiLayoutPreset::capture("captured", crate::Camera::default(), Vec::new()),
            |_| {},
        );

        click(
            &mut module,
            UiRow::InterfacePresetSave,
            ModulePointerButton::Left,
        );
        click(
            &mut module,
            UiRow::InterfaceSchemeSave,
            ModulePointerButton::Left,
        );
        assert_eq!(layouts.borrow().len(), 1);
        assert_eq!(colors.borrow().len(), 1);

        click(
            &mut module,
            UiRow::InterfaceScheme(0),
            ModulePointerButton::Left,
        );
        click(
            &mut module,
            UiRow::InterfaceScheme(0),
            ModulePointerButton::Left,
        );
        assert!(module.on_key_capture("M"));
        assert!(module.on_key_capture("ENTER"));
        assert_eq!(colors.borrow()[0].name, "M");
    }

    #[test]
    fn sections_share_content_rows_equally_and_scroll_their_overflow() {
        let palette = UiPalette::default();
        let layouts = Rc::new(RefCell::new(
            (0..8)
                .map(|index| {
                    UiLayoutPreset::capture(
                        format!("layout {index}"),
                        crate::Camera::default(),
                        Vec::new(),
                    )
                })
                .collect(),
        ));
        let colors = Rc::new(RefCell::new(Vec::new()));
        let mut module = module(palette).with_preset_libraries(
            layouts,
            colors,
            || UiLayoutPreset::capture("saved", crate::Camera::default(), Vec::new()),
            |_| {},
        );

        // Content height 21 minus the five fixed heading/save rows leaves 16
        // rows to split: 6 + 5 + 5 across the three sections.
        assert_eq!(module.section_viewports(), [6, 5, 5]);

        // The set-scheme section scrolls its seven fixed roles within its
        // share instead of being clipped by the preset lists.
        let role_y = module.rect.y0
            + module
                .row_y(UiRow::Role(UiColorRole::ALL[0]))
                .expect("first visible role row");
        assert!(module.on_wheel(3, role_y, 0.0, -1.0));
        let visible_roles: Vec<_> = module
            .rows()
            .into_iter()
            .filter_map(|(_, row)| match row {
                UiRow::Role(role) => Some(role),
                _ => None,
            })
            .collect();
        assert_eq!(visible_roles.len(), 5);
        assert_eq!(visible_roles[0], UiColorRole::ALL[1]);
    }

    #[test]
    fn a_taller_panel_grows_every_section_instead_of_clipping() {
        let palette = UiPalette::default();
        let mut module = module(palette);
        module.rect.y1 = module.rect.y1 + 6;

        // Content height 27 minus the five fixed rows leaves 22 rows:
        // 8 + 7 + 7, so all seven roles fit without scrolling.
        assert_eq!(module.section_viewports(), [8, 7, 7]);
        let role_count = module
            .rows()
            .into_iter()
            .filter(|(_, row)| matches!(row, UiRow::Role(_)))
            .count();
        assert_eq!(role_count, UiColorRole::ALL.len());
    }

    #[test]
    fn a_short_panel_keeps_one_row_per_section_minimum() {
        let palette = UiPalette::default();
        let mut module = module(palette);
        module.rect.y1 = module.rect.y0 + 5;

        // Content height 2 cannot honor the five fixed rows; every section
        // still keeps its one-row share and scrolls the rest.
        assert_eq!(module.section_viewports(), [1, 1, 1]);
    }
}
