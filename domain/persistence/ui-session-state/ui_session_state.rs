use serde::{Deserialize, Serialize};

use crate::{
    Camera, CameraProjectionMode, CameraRoll, CameraSwing, CellPoint, LayerVisualizerMode,
    LayerVisualizerProfile, ModuleRect, ParallaxProfile, PerspectiveProfile, UiColorPreset,
    UiColorRole, UiLayoutPreset, UiPalette, WorldPoint,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedModuleRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl From<ModuleRect> for PersistedModuleRect {
    fn from(value: ModuleRect) -> Self {
        Self {
            x0: value.x0,
            y0: value.y0,
            x1: value.x1,
            y1: value.y1,
        }
    }
}

impl PersistedModuleRect {
    pub fn to_runtime(self) -> ModuleRect {
        ModuleRect {
            x0: self.x0,
            y0: self.y0,
            x1: self.x1,
            y1: self.y1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedModuleUiState {
    pub module_id: String,
    pub rect: PersistedModuleRect,
    pub is_seamless: bool,
    #[serde(default)]
    pub is_hidden: bool,
}

impl PersistedModuleUiState {
    pub fn new(
        module_id: impl Into<String>,
        rect: ModuleRect,
        is_seamless: bool,
        is_hidden: bool,
    ) -> Self {
        Self {
            module_id: module_id.into(),
            rect: rect.into(),
            is_seamless,
            is_hidden,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedCameraUiState {
    pub position: [i32; 3],
    pub focus_target: [i32; 3],
    pub swing: String,
    pub roll: String,
    pub projection_mode: String,
    pub visible_plane_radius: i32,
    pub visible_plane_depth_offset: i32,
    pub zoom: f32,
    pub hud_pan_offset: [i32; 2],
    #[serde(default = "default_perspective_scale_strength")]
    pub perspective_scale_strength: f32,
    #[serde(default = "default_perspective_position_strength")]
    pub perspective_position_strength: f32,
    #[serde(default = "default_perspective_near_floor_fraction")]
    pub perspective_near_floor_fraction: f32,
    #[serde(default)]
    pub parallax_enabled: bool,
    #[serde(default = "default_parallax_strength")]
    pub parallax_strength: f32,
    #[serde(default = "default_layer_visualizer_mode")]
    pub layer_visualizer_mode: String,
}

fn default_layer_visualizer_mode() -> String {
    format!("{:?}", LayerVisualizerMode::default())
}

fn default_perspective_scale_strength() -> f32 {
    PerspectiveProfile::default().scale_strength
}

fn default_perspective_position_strength() -> f32 {
    PerspectiveProfile::default().position_strength
}

fn default_perspective_near_floor_fraction() -> f32 {
    PerspectiveProfile::default().near_floor_fraction
}

fn default_parallax_strength() -> f32 {
    ParallaxProfile::default().strength
}

impl PersistedCameraUiState {
    pub fn from_runtime(camera: Camera) -> Self {
        Self {
            position: [camera.position.x, camera.position.y, camera.position.z],
            focus_target: [
                camera.focus_target.x,
                camera.focus_target.y,
                camera.focus_target.z,
            ],
            swing: format!("{:?}", camera.swing),
            roll: format!("{:?}", camera.roll),
            projection_mode: format!("{:?}", camera.projection_mode),
            visible_plane_radius: camera.visible_plane_radius,
            visible_plane_depth_offset: camera.visible_plane_depth_offset,
            zoom: camera.zoom,
            hud_pan_offset: [camera.hud_pan_offset.x, camera.hud_pan_offset.y],
            perspective_scale_strength: camera.perspective.scale_strength,
            perspective_position_strength: camera.perspective.position_strength,
            perspective_near_floor_fraction: camera.perspective.near_floor_fraction,
            parallax_enabled: camera.parallax.enabled,
            parallax_strength: camera.parallax.strength,
            layer_visualizer_mode: format!("{:?}", camera.layer_visualizer.mode),
        }
    }

    pub fn apply_to_runtime(&self, camera: &mut Camera) {
        camera.position = WorldPoint {
            x: self.position[0],
            y: self.position[1],
            z: self.position[2],
        };
        camera.focus_target = WorldPoint {
            x: self.focus_target[0],
            y: self.focus_target[1],
            z: self.focus_target[2],
        };
        if let Some(swing) = swing_from_name(&self.swing) {
            camera.swing = swing;
        }
        if let Some(roll) = roll_from_name(&self.roll) {
            camera.roll = roll;
        }
        if let Some(projection_mode) = projection_mode_from_name(&self.projection_mode) {
            camera.projection_mode = projection_mode;
        }
        camera.visible_plane_radius = self.visible_plane_radius;
        camera.visible_plane_depth_offset = self.visible_plane_depth_offset;
        camera.zoom = self.zoom.clamp(Camera::MIN_ZOOM, Camera::MAX_ZOOM);
        camera.hud_pan_offset = CellPoint {
            x: self.hud_pan_offset[0],
            y: self.hud_pan_offset[1],
            z: 0,
        };
        camera.perspective = PerspectiveProfile {
            scale_strength: self.perspective_scale_strength,
            position_strength: self.perspective_position_strength,
            near_floor_fraction: self.perspective_near_floor_fraction,
        };
        camera.parallax = ParallaxProfile {
            enabled: self.parallax_enabled,
            strength: self.parallax_strength,
            offset: [0.0, 0.0],
        };
        camera.layer_visualizer = LayerVisualizerProfile {
            mode: layer_visualizer_mode_from_name(&self.layer_visualizer_mode).unwrap_or_default(),
            ..LayerVisualizerProfile::default()
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedUiPaletteColor {
    pub role: String,
    pub rgb: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedUiPaletteState {
    pub colors: Vec<PersistedUiPaletteColor>,
}

impl Default for PersistedUiPaletteState {
    fn default() -> Self {
        Self {
            colors: UiColorRole::ALL
                .iter()
                .map(|role| PersistedUiPaletteColor {
                    role: role.persisted_name().to_string(),
                    rgb: UiPalette::default().get_rgb(*role),
                })
                .collect(),
        }
    }
}

impl PersistedUiPaletteState {
    pub fn from_runtime(palette: &UiPalette) -> Self {
        Self {
            colors: UiColorRole::ALL
                .iter()
                .map(|role| PersistedUiPaletteColor {
                    role: role.persisted_name().to_string(),
                    rgb: palette.get_rgb(*role),
                })
                .collect(),
        }
    }

    pub fn apply_to_runtime(&self, palette: &UiPalette) {
        for color in &self.colors {
            if let Some(role) = UiColorRole::from_persisted_name(&color.role) {
                palette.set_rgb(role, color.rgb);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedRendererUiSessionState {
    pub camera: PersistedCameraUiState,
    pub modules: Vec<PersistedModuleUiState>,
    #[serde(default)]
    pub palette: PersistedUiPaletteState,
    /// User-owned named layout library. It is independent of `palette`.
    #[serde(default)]
    pub layout_presets: Vec<UiLayoutPreset>,
    /// User-owned named semantic-color library. It is independent of layout
    /// camera/module state and of the live `palette` snapshot above.
    #[serde(default)]
    pub color_presets: Vec<UiColorPreset>,
    /// Distinguishes an old/fresh session that needs its host's starter
    /// entries from an intentional user-created empty preset library.
    #[serde(default)]
    pub preset_library_initialized: bool,
}

impl PersistedRendererUiSessionState {
    pub fn new(camera: Camera, modules: Vec<PersistedModuleUiState>, palette: &UiPalette) -> Self {
        Self {
            camera: PersistedCameraUiState::from_runtime(camera),
            modules,
            palette: PersistedUiPaletteState::from_runtime(palette),
            layout_presets: Vec::new(),
            color_presets: Vec::new(),
            preset_library_initialized: false,
        }
    }

    /// Stores a host's first-run entries exactly once. Hosts must persist the
    /// returned state so an intentionally emptied library is never reseeded.
    pub fn initialize_preset_library(
        &mut self,
        layout_presets: Vec<UiLayoutPreset>,
        color_presets: Vec<UiColorPreset>,
    ) -> bool {
        if self.preset_library_initialized {
            return false;
        }
        self.layout_presets = layout_presets;
        self.color_presets = color_presets;
        self.preset_library_initialized = true;
        true
    }
}

fn swing_from_name(name: &str) -> Option<CameraSwing> {
    match name {
        "PosX" => Some(CameraSwing::PosX),
        "NegX" => Some(CameraSwing::NegX),
        "PosY" => Some(CameraSwing::PosY),
        "NegY" => Some(CameraSwing::NegY),
        "PosZ" => Some(CameraSwing::PosZ),
        "NegZ" => Some(CameraSwing::NegZ),
        _ => None,
    }
}

fn roll_from_name(name: &str) -> Option<CameraRoll> {
    match name {
        "Deg0" => Some(CameraRoll::Deg0),
        "Deg90" => Some(CameraRoll::Deg90),
        "Deg180" => Some(CameraRoll::Deg180),
        "Deg270" => Some(CameraRoll::Deg270),
        _ => None,
    }
}

fn projection_mode_from_name(name: &str) -> Option<CameraProjectionMode> {
    match name {
        "Perspective" => Some(CameraProjectionMode::Perspective),
        "Orthographic" => Some(CameraProjectionMode::Orthographic),
        _ => None,
    }
}

fn layer_visualizer_mode_from_name(name: &str) -> Option<LayerVisualizerMode> {
    match name {
        "Off" => Some(LayerVisualizerMode::Off),
        "Delta" => Some(LayerVisualizerMode::Delta),
        "On" => Some(LayerVisualizerMode::On),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> PersistedRendererUiSessionState {
        PersistedRendererUiSessionState::new(Camera::default(), Vec::new(), &UiPalette::default())
    }

    #[test]
    fn old_session_json_loads_with_an_uninitialized_empty_preset_library() {
        let mut legacy = serde_json::to_value(state()).expect("serialize current state");
        let object = legacy.as_object_mut().expect("state is an object");
        object.remove("layout_presets");
        object.remove("color_presets");
        object.remove("preset_library_initialized");

        let restored: PersistedRendererUiSessionState =
            serde_json::from_value(legacy).expect("load old session JSON");
        assert!(restored.layout_presets.is_empty());
        assert!(restored.color_presets.is_empty());
        assert!(!restored.preset_library_initialized);
    }

    #[test]
    fn preset_libraries_round_trip_without_color_or_layout_cross_contamination() {
        let mut state = state();
        let layout = UiLayoutPreset::capture("my layout", Camera::default(), Vec::new());
        let colors = UiColorPreset::parchment();
        assert!(state.initialize_preset_library(vec![layout.clone()], vec![colors.clone()]));

        let restored: PersistedRendererUiSessionState =
            serde_json::from_str(&serde_json::to_string(&state).expect("serialize session state"))
                .expect("deserialize session state");

        assert_eq!(restored.layout_presets, vec![layout]);
        assert_eq!(restored.color_presets, vec![colors]);
        assert!(restored.layout_presets[0].modules.is_empty());
        assert!(restored.preset_library_initialized);
    }

    #[test]
    fn initialized_but_emptied_library_cannot_be_reseeded() {
        let mut state = state();
        assert!(state.initialize_preset_library(
            vec![UiLayoutPreset::capture(
                "starter",
                Camera::default(),
                Vec::new()
            )],
            vec![UiColorPreset::navy()],
        ));
        state.layout_presets.clear();
        state.color_presets.clear();

        let mut restored: PersistedRendererUiSessionState = serde_json::from_str(
            &serde_json::to_string(&state).expect("serialize emptied library"),
        )
        .expect("deserialize emptied library");
        assert!(restored.preset_library_initialized);
        assert!(!restored.initialize_preset_library(
            vec![UiLayoutPreset::capture(
                "replacement",
                Camera::default(),
                Vec::new()
            )],
            vec![UiColorPreset::parchment()],
        ));
        assert!(restored.layout_presets.is_empty());
        assert!(restored.color_presets.is_empty());
    }
}
