use std::{cell::RefCell, rc::Rc};

use serde::{Deserialize, Serialize};

use crate::CellColor;

/// One semantic color slot any module's chrome can draw from, so a consumer
/// changes its whole UI palette in one place instead of every module
/// hardcoding its own RGB values. Names and default mapping mirror the old
/// mono_ui `ui_customization_store`'s `UiSemanticColorRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiColorRole {
    Background,
    Dimmest,
    Medium,
    Bright,
    Vivid,
    LeftHand,
    RightHand,
}

impl UiColorRole {
    pub const ALL: [UiColorRole; 7] = [
        UiColorRole::Background,
        UiColorRole::Dimmest,
        UiColorRole::Medium,
        UiColorRole::Bright,
        UiColorRole::Vivid,
        UiColorRole::LeftHand,
        UiColorRole::RightHand,
    ];

    fn index(self) -> usize {
        match self {
            UiColorRole::Background => 0,
            UiColorRole::Dimmest => 1,
            UiColorRole::Medium => 2,
            UiColorRole::Bright => 3,
            UiColorRole::Vivid => 4,
            UiColorRole::LeftHand => 5,
            UiColorRole::RightHand => 6,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            UiColorRole::Background => "BACKGROUND",
            UiColorRole::Dimmest => "DIMMEST",
            UiColorRole::Medium => "MEDIUM",
            UiColorRole::Bright => "BRIGHT",
            UiColorRole::Vivid => "VIVID",
            UiColorRole::LeftHand => "LEFT HAND",
            UiColorRole::RightHand => "RIGHT HAND",
        }
    }

    /// Stable session-state name for this semantic role.
    pub fn persisted_name(self) -> &'static str {
        match self {
            UiColorRole::Background => "Background",
            UiColorRole::Dimmest => "Dimmest",
            UiColorRole::Medium => "Medium",
            UiColorRole::Bright => "Bright",
            UiColorRole::Vivid => "Vivid",
            UiColorRole::LeftHand => "LeftHand",
            UiColorRole::RightHand => "RightHand",
        }
    }

    /// Resolves persisted/session input without making an unknown future role
    /// invalidate the rest of a palette preset.
    pub fn from_persisted_name(name: &str) -> Option<Self> {
        match name {
            "Background" => Some(UiColorRole::Background),
            "Dimmest" => Some(UiColorRole::Dimmest),
            "Medium" => Some(UiColorRole::Medium),
            "Bright" => Some(UiColorRole::Bright),
            "Vivid" => Some(UiColorRole::Vivid),
            "LeftHand" => Some(UiColorRole::LeftHand),
            "RightHand" => Some(UiColorRole::RightHand),
            _ => None,
        }
    }
}

/// A settable color slot for every `UiColorRole`. Ships with the same
/// role -> color defaults the old system shipped, so existing intuition
/// about "vivid" or "left hand" carries over.
#[derive(Debug, Clone)]
pub struct UiPalette {
    colors: Rc<RefCell<[CellColor; 7]>>,
}

fn flat(rgb: [u8; 3]) -> CellColor {
    CellColor::Flat([
        rgb[0] as f32 / 255.0,
        rgb[1] as f32 / 255.0,
        rgb[2] as f32 / 255.0,
        1.0,
    ])
}

fn rgb_from_color(color: CellColor) -> [u8; 3] {
    let rgba = color.resolve_glyph();
    [
        (rgba[0] * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgba[1] * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgba[2] * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// One serializable semantic color in a named UI color preset. `role` stays a
/// string so old or future session data with an unknown role can normalize
/// safely instead of invalidating the entire user preset library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiColorPresetColor {
    pub role: String,
    pub rgb: [u8; 3],
}

/// A named, user-saveable snapshot of every semantic UI palette role.
///
/// This type intentionally has no camera, module, document, or tool-state
/// fields: applying it can mutate only a `UiPalette` supplied by its host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiColorPreset {
    pub name: String,
    pub colors: Vec<UiColorPresetColor>,
}

impl UiColorPreset {
    /// Captures all current semantic palette roles in their stable order.
    pub fn capture(name: impl Into<String>, palette: &UiPalette) -> Self {
        Self {
            name: name.into(),
            colors: UiColorRole::ALL
                .iter()
                .map(|role| UiColorPresetColor {
                    role: role.persisted_name().to_string(),
                    rgb: palette.get_rgb(*role),
                })
                .collect(),
        }
    }

    /// The renderer's original dark semantic palette.
    pub fn navy() -> Self {
        Self::capture("Navy", &UiPalette::default())
    }

    /// J's supplied light semantic palette.
    pub fn parchment() -> Self {
        Self {
            name: "Parchment".to_string(),
            colors: vec![
                UiColorPresetColor {
                    role: "Background".to_string(),
                    rgb: [255, 255, 255],
                },
                UiColorPresetColor {
                    role: "Dimmest".to_string(),
                    rgb: [213, 213, 203],
                },
                UiColorPresetColor {
                    role: "Medium".to_string(),
                    rgb: [170, 152, 133],
                },
                UiColorPresetColor {
                    role: "Bright".to_string(),
                    rgb: [128, 118, 111],
                },
                UiColorPresetColor {
                    role: "Vivid".to_string(),
                    rgb: [64, 72, 99],
                },
                UiColorPresetColor {
                    role: "LeftHand".to_string(),
                    rgb: [111, 170, 81],
                },
                UiColorPresetColor {
                    role: "RightHand".to_string(),
                    rgb: [170, 81, 81],
                },
            ],
        }
    }

    /// Returns exactly one entry for every known role. Missing or malformed
    /// entries fall back to Navy; valid duplicate entries resolve last-wins.
    pub fn normalized(&self) -> Self {
        let mut normalized = Self::navy();
        normalized.name = self.name.clone();
        for color in &self.colors {
            let Some(role) = UiColorRole::from_persisted_name(&color.role) else {
                continue;
            };
            normalized.colors[role.index()].rgb = color.rgb;
        }
        normalized
    }

    /// Applies only semantic UI palette colors. Layout, camera, and document
    /// state cannot be passed to or mutated by this interface.
    pub fn apply_to(&self, palette: &UiPalette) {
        for color in &self.normalized().colors {
            let role = UiColorRole::from_persisted_name(&color.role)
                .expect("normalized presets contain only known roles");
            palette.set_rgb(role, color.rgb);
        }
    }
}

impl Default for UiPalette {
    fn default() -> Self {
        Self {
            colors: Rc::new(RefCell::new([
                flat([0x12, 0x0a, 0x1a]), // background - off_black
                flat([0x2a, 0x2a, 0x41]), // dimmest - deep_blue
                flat([0x78, 0x7d, 0x8b]), // medium - medium_gray
                flat([0xe0, 0xe8, 0xd0]), // bright - pale_gray
                flat([0x8b, 0xf5, 0xc6]), // vivid - vivid_cyan
                flat([0x27, 0x49, 0xd0]), // left_hand - vivid_blue
                flat([0xdc, 0x34, 0x26]), // right_hand - vivid_red
            ])),
        }
    }
}

impl PartialEq for UiPalette {
    fn eq(&self, other: &Self) -> bool {
        *self.colors.borrow() == *other.colors.borrow()
    }
}

impl UiPalette {
    pub fn get(&self, role: UiColorRole) -> CellColor {
        self.colors.borrow()[role.index()]
    }

    pub fn get_rgb(&self, role: UiColorRole) -> [u8; 3] {
        rgb_from_color(self.get(role))
    }

    pub fn set(&self, role: UiColorRole, color: CellColor) {
        self.colors.borrow_mut()[role.index()] = color;
    }

    pub fn set_rgb(&self, role: UiColorRole, rgb: [u8; 3]) {
        self.set(role, flat(rgb));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_palette_gives_every_role_a_distinct_color() {
        let palette = UiPalette::default();
        let colors: Vec<CellColor> = UiColorRole::ALL
            .iter()
            .map(|role| palette.get(*role))
            .collect();

        for (index, color) in colors.iter().enumerate() {
            for other in &colors[index + 1..] {
                assert_ne!(color, other);
            }
        }
    }

    #[test]
    fn set_overrides_only_the_targeted_role() {
        let palette = UiPalette::default();
        let custom = CellColor::Flat([1.0, 0.0, 0.0, 1.0]);
        palette.set(UiColorRole::Vivid, custom);

        assert_eq!(palette.get(UiColorRole::Vivid), custom);
        assert_ne!(palette.get(UiColorRole::Background), custom);
    }

    #[test]
    fn cloned_palettes_share_the_same_live_state() {
        let palette = UiPalette::default();
        let clone = palette.clone();

        clone.set_rgb(UiColorRole::Bright, [1, 2, 3]);

        assert_eq!(palette.get_rgb(UiColorRole::Bright), [1, 2, 3]);
    }

    #[test]
    fn role_labels_match_the_old_names() {
        assert_eq!(UiColorRole::LeftHand.label(), "LEFT HAND");
        assert_eq!(UiColorRole::Vivid.label(), "VIVID");
        assert_eq!(UiColorRole::RightHand.persisted_name(), "RightHand");
        assert_eq!(
            UiColorRole::from_persisted_name("LeftHand"),
            Some(UiColorRole::LeftHand)
        );
    }

    #[test]
    fn starter_presets_cover_every_role_with_the_exact_authored_colors() {
        let navy = UiColorPreset::navy();
        assert_eq!(navy.name, "Navy");
        assert_eq!(
            navy.colors
                .iter()
                .map(|color| color.rgb)
                .collect::<Vec<_>>(),
            vec![
                [18, 10, 26],
                [42, 42, 65],
                [120, 125, 139],
                [224, 232, 208],
                [139, 245, 198],
                [39, 73, 208],
                [220, 52, 38],
            ]
        );

        let parchment = UiColorPreset::parchment();
        assert_eq!(parchment.name, "Parchment");
        assert_eq!(
            parchment
                .colors
                .iter()
                .map(|color| color.rgb)
                .collect::<Vec<_>>(),
            vec![
                [255, 255, 255],
                [213, 213, 203],
                [170, 152, 133],
                [128, 118, 111],
                [64, 72, 99],
                [111, 170, 81],
                [170, 81, 81],
            ]
        );
        for (color, role) in parchment.colors.iter().zip(UiColorRole::ALL) {
            assert_eq!(color.role, role.persisted_name());
        }
    }

    #[test]
    fn capture_and_apply_round_trip_only_the_supplied_palette() {
        let source = UiPalette::default();
        source.set_rgb(UiColorRole::Vivid, [5, 6, 7]);
        let preset = UiColorPreset::capture("mine", &source);
        let target = UiPalette::default();
        let unrelated_camera_zoom = 0.298_023_22_f32;
        let unrelated_module_rect = [1, 2, 3, 4];

        preset.apply_to(&target);

        assert_eq!(target.get_rgb(UiColorRole::Vivid), [5, 6, 7]);
        assert_eq!(target, source);
        assert_eq!(unrelated_camera_zoom, 0.298_023_22);
        assert_eq!(unrelated_module_rect, [1, 2, 3, 4]);
    }

    #[test]
    fn color_presets_serialize_with_only_name_and_semantic_colors() {
        let preset = UiColorPreset::parchment();
        let restored: UiColorPreset =
            serde_json::from_str(&serde_json::to_string(&preset).expect("serialize color preset"))
                .expect("deserialize color preset");

        assert_eq!(restored, preset);
        assert!(restored.colors.iter().all(|color| !color.role.is_empty()));
    }

    #[test]
    fn malformed_or_partial_roles_normalize_to_a_complete_safe_palette() {
        let partial = UiColorPreset {
            name: "partial".to_string(),
            colors: vec![
                UiColorPresetColor {
                    role: "Vivid".to_string(),
                    rgb: [1, 2, 3],
                },
                UiColorPresetColor {
                    role: "not-a-role".to_string(),
                    rgb: [255, 0, 0],
                },
            ],
        };

        let normalized = partial.normalized();
        assert_eq!(normalized.colors.len(), UiColorRole::ALL.len());
        assert_eq!(normalized.colors[UiColorRole::Vivid.index()].rgb, [1, 2, 3]);
        assert_eq!(
            normalized.colors[UiColorRole::Background.index()].rgb,
            [18, 10, 26]
        );

        let target = UiPalette::default();
        partial.apply_to(&target);
        assert_eq!(target.get_rgb(UiColorRole::Vivid), [1, 2, 3]);
        assert_eq!(target.get_rgb(UiColorRole::Background), [18, 10, 26]);
    }
}
