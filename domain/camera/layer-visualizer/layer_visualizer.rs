/// User-tunable "layer visualizer": tints every non-focus-plane cell's
/// resolved color toward a background color so a user always has a clean
/// read on which depth plane is focused, without relying on mouse-parallax
/// drift alone (distinct from [`super::ParallaxProfile`] — this never moves
/// anything on screen, it only tints color).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerVisualizerMode {
    /// No tint, ever. The historical look, unchanged.
    Off,
    /// Tints only while the focus plane is actively changing (scroll, or an
    /// angle change via roll/swing), snapping to full strength on the frame
    /// the change happens, then easing back out. `delta_strength` carries
    /// the host's own eased 0..1 value for this mode.
    Delta,
    /// Tints every non-focus-plane cell, always, at full strength.
    On,
}

impl Default for LayerVisualizerMode {
    fn default() -> Self {
        Self::Off
    }
}

/// `strength` is 1.0 when effective (On, or mid-flash under Delta) and 0.0
/// when not — the fraction of the full 50% tint currently applying. Capped
/// below 50% on purpose: a stronger tint would start fighting legibility of
/// the layer being tinted, same spirit as parallax's deliberately small
/// default drift.
pub const LAYER_VISUALIZER_MAX_TINT: f32 = 0.5;

/// `background` is not a user knob: the host resolves it every frame from
/// the drawing file's own background (or the viewer's UI background when
/// the file has none) and feeds it in, exactly like [`super::ParallaxProfile`]'s
/// host-fed pointer `offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerVisualizerProfile {
    pub mode: LayerVisualizerMode,
    /// Host-fed eased 0..1 strength, meaningful only when `mode` is `Delta`:
    /// the host snaps this to `1.0` the frame the focus plane changes, then
    /// eases it back to `0.0` over its own fixed window. Ignored by `Off`
    /// and `On`, which are always fully off/on.
    pub delta_strength: f32,
    /// Host-fed resolved background color to tint toward.
    pub background: [f32; 4],
}

impl Default for LayerVisualizerProfile {
    fn default() -> Self {
        Self {
            mode: LayerVisualizerMode::default(),
            delta_strength: 0.0,
            background: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

impl LayerVisualizerProfile {
    /// The 0..1 fraction of the full tint currently in effect, independent
    /// of depth: `Off` is always 0, `On` is always 1, `Delta` is the host's
    /// own eased value clamped into range.
    fn effective_strength(self) -> f32 {
        match self.mode {
            LayerVisualizerMode::Off => 0.0,
            LayerVisualizerMode::On => 1.0,
            LayerVisualizerMode::Delta => self.delta_strength.clamp(0.0, 1.0),
        }
    }
}

/// Blends `color` toward `a..b`'s linear interpolation at `t` (0 = `a`,
/// 1 = `b`), component-wise including alpha. Shared by every ratio-based
/// color blend in the renderer (layer-visualizer tint today; Detailer's
/// additive color authoring reuses this too).
pub fn lerp_color(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Tints one resolved cell color under the profile at `depth` (signed plane
/// offset from the focus plane; `0` is the focus plane itself). The focus
/// plane never tints, matching parallax's own "focus plane never moves"
/// rule, so a user always has one plane that reads at true color.
pub fn layer_visualizer_tint(
    profile: LayerVisualizerProfile,
    depth: i32,
    color: [f32; 4],
) -> [f32; 4] {
    if depth == 0 {
        return color;
    }
    let strength = profile.effective_strength();
    if strength <= 0.0 {
        return color;
    }
    lerp_color(
        color,
        profile.background,
        LAYER_VISUALIZER_MAX_TINT * strength,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(mode: LayerVisualizerMode) -> LayerVisualizerProfile {
        LayerVisualizerProfile {
            mode,
            delta_strength: 1.0,
            background: [1.0, 1.0, 1.0, 1.0],
        }
    }

    const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

    #[test]
    fn off_never_tints_any_depth() {
        assert_eq!(
            layer_visualizer_tint(profile(LayerVisualizerMode::Off), -3, RED),
            RED
        );
        assert_eq!(
            layer_visualizer_tint(profile(LayerVisualizerMode::Off), 0, RED),
            RED
        );
        assert_eq!(
            layer_visualizer_tint(profile(LayerVisualizerMode::Off), 3, RED),
            RED
        );
    }

    #[test]
    fn the_focus_plane_never_tints_in_any_mode() {
        for mode in [
            LayerVisualizerMode::Off,
            LayerVisualizerMode::Delta,
            LayerVisualizerMode::On,
        ] {
            assert_eq!(layer_visualizer_tint(profile(mode), 0, RED), RED);
        }
    }

    #[test]
    fn on_tints_every_non_focus_depth_at_full_strength() {
        let tinted = layer_visualizer_tint(profile(LayerVisualizerMode::On), -2, RED);
        assert_eq!(
            tinted,
            lerp_color(RED, [1.0, 1.0, 1.0, 1.0], LAYER_VISUALIZER_MAX_TINT)
        );
        assert_eq!(
            layer_visualizer_tint(profile(LayerVisualizerMode::On), 5, RED),
            lerp_color(RED, [1.0, 1.0, 1.0, 1.0], LAYER_VISUALIZER_MAX_TINT)
        );
    }

    #[test]
    fn delta_scales_the_tint_by_the_hosts_eased_strength() {
        let mut p = profile(LayerVisualizerMode::Delta);
        p.delta_strength = 0.5;
        let tinted = layer_visualizer_tint(p, 1, RED);
        assert_eq!(
            tinted,
            lerp_color(RED, p.background, LAYER_VISUALIZER_MAX_TINT * 0.5)
        );

        p.delta_strength = 0.0;
        assert_eq!(layer_visualizer_tint(p, 1, RED), RED);
    }

    #[test]
    fn delta_strength_outside_0_1_clamps() {
        let mut p = profile(LayerVisualizerMode::Delta);
        p.delta_strength = 4.0;
        assert_eq!(
            layer_visualizer_tint(p, 1, RED),
            lerp_color(RED, p.background, LAYER_VISUALIZER_MAX_TINT)
        );

        p.delta_strength = -4.0;
        assert_eq!(layer_visualizer_tint(p, 1, RED), RED);
    }

    #[test]
    fn lerp_color_interpolates_every_channel_including_alpha() {
        let a = [0.0, 0.0, 0.0, 0.0];
        let b = [1.0, 1.0, 1.0, 1.0];
        assert_eq!(lerp_color(a, b, 0.25), [0.25, 0.25, 0.25, 0.25]);
        assert_eq!(lerp_color(a, b, 0.0), a);
        assert_eq!(lerp_color(a, b, 1.0), b);
    }

    #[test]
    fn lerp_color_clamps_t_outside_0_1() {
        let a = [0.0, 0.0, 0.0, 0.0];
        let b = [1.0, 1.0, 1.0, 1.0];
        assert_eq!(lerp_color(a, b, -1.0), a);
        assert_eq!(lerp_color(a, b, 2.0), b);
    }
}
