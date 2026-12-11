//! Renderer-owned named UI layout snapshots.
//!
//! A layout deliberately carries only the camera/view snapshot and singleton
//! module UI state. Applying it is left to a host callback: this boundary does
//! not own a `ModuleRegistry`, module instances, a palette, or disk I/O.

use serde::{Deserialize, Serialize};

use crate::{Camera, PersistedCameraUiState, PersistedModuleUiState};

/// A named user layout: renderer camera/view state plus the host's registered
/// singleton-module UI states.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiLayoutPreset {
    pub name: String,
    pub camera: PersistedCameraUiState,
    pub modules: Vec<PersistedModuleUiState>,
}

impl UiLayoutPreset {
    /// Builds a layout from already-persisted state, useful when a host owns
    /// an authored starter snapshot or has just deserialized user state.
    pub fn new(
        name: impl Into<String>,
        camera: PersistedCameraUiState,
        modules: Vec<PersistedModuleUiState>,
    ) -> Self {
        Self {
            name: name.into(),
            camera,
            modules,
        }
    }

    /// Captures the complete layout state a host is allowed to supply. The
    /// caller decides which singleton modules are registered; this type never
    /// creates, removes, or restores repeatable module instances.
    pub fn capture(
        name: impl Into<String>,
        camera: Camera,
        modules: Vec<PersistedModuleUiState>,
    ) -> Self {
        Self::new(name, PersistedCameraUiState::from_runtime(camera), modules)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModuleRect;

    fn camera(zoom: f32) -> Camera {
        let mut camera = Camera::default();
        camera.zoom = zoom;
        camera
    }

    fn modules() -> Vec<PersistedModuleUiState> {
        vec![
            PersistedModuleUiState::new(
                "toolbox",
                ModuleRect {
                    x0: 1,
                    y0: 2,
                    x1: 11,
                    y1: 12,
                },
                true,
                false,
            ),
            PersistedModuleUiState::new(
                "not-present-on-this-host",
                ModuleRect {
                    x0: -4,
                    y0: 8,
                    x1: 6,
                    y1: 20,
                },
                false,
                true,
            ),
        ]
    }

    #[test]
    fn capture_preserves_camera_and_every_singleton_module_field() {
        let preset = UiLayoutPreset::capture("Grand", camera(0.152_587_89), modules());

        assert_eq!(preset.name, "Grand");
        assert_eq!(preset.camera.zoom, 0.152_587_89);
        assert_eq!(preset.modules.len(), 2);
        assert_eq!(preset.modules[0].module_id, "toolbox");
        assert_eq!(preset.modules[0].rect.x0, 1);
        assert!(preset.modules[0].is_seamless);
        assert!(!preset.modules[0].is_hidden);
        assert_eq!(preset.modules[1].module_id, "not-present-on-this-host");
        assert!(!preset.modules[1].is_seamless);
        assert!(preset.modules[1].is_hidden);
    }

    #[test]
    fn arbitrary_names_zooms_and_unknown_host_module_ids_round_trip() {
        let preset = UiLayoutPreset::capture("my tiny layout", camera(0.298_023_22), modules());
        let serialized = serde_json::to_value(&preset).expect("serialize layout preset");
        let restored: UiLayoutPreset =
            serde_json::from_value(serialized.clone()).expect("deserialize layout preset");

        assert_eq!(restored, preset);
        assert_eq!(restored.modules[1].module_id, "not-present-on-this-host");
        assert!(serialized.get("palette").is_none());
        assert!(serialized.get("color_presets").is_none());
        assert!(serialized.get("instances").is_none());
    }
}
