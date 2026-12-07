use std::cell::{Cell as StdCell, RefCell};
use std::rc::Rc;

use crate::PerspectiveProfile;
use crate::{
    title_hotspot, Cell, CellGraphic, CellGroup, CellGroupIntakeBehavior, CellPoint, CellWeight,
    GizmoBar, GizmoClickOutcome, GizmoKind, GizmoState, Hotspot, LayerVisualizerMode,
    LayerVisualizerProfile, Module, ModulePointerButton, ModulePointerEvent, ModuleRect,
    PanelChrome, ParallaxProfile, PersistedModuleUiState, PropertyRows, ScrollState, Scrollbar,
    ScrollbarSpan, UiColorRole, UiPalette, WorldPoint,
};

/// One editable perspective knob: a label, wheel fine-step, clamped range,
/// and the preset cycle a click walks through.
struct Knob {
    label: &'static str,
    presets: &'static [f32],
    wheel_step: f32,
    min: f32,
    max: f32,
}

const SCALE_KNOB: Knob = Knob {
    label: "scale",
    presets: &[0.0, 0.5, 0.9, 1.2, 1.5, 2.0],
    wheel_step: 0.05,
    min: 0.0,
    max: 2.0,
};

const POSITION_KNOB: Knob = Knob {
    label: "position",
    presets: &[0.0, 0.5, 0.9, 1.2, 1.5, 2.0],
    wheel_step: 0.05,
    min: 0.0,
    max: 2.0,
};

const FLOOR_KNOB: Knob = Knob {
    label: "floor",
    presets: &[0.28, 0.15, 0.0],
    wheel_step: 0.02,
    min: 0.0,
    max: 0.5,
};

/// Strength slider for mouse parallax. Kept small on purpose: parallax is a
/// slight drift, not a camera pan.
const PARALLAX_STRENGTH_KNOB: Knob = Knob {
    label: "str",
    presets: &[0.0, 0.05, 0.15, 0.25, 0.4, 0.5],
    wheel_step: 0.01,
    min: 0.0,
    max: ParallaxProfile::MAX_STRENGTH,
};

/// Rows below the perspective knobs: the parallax toggle, then the strength
/// slider. Both edit the shared [`ParallaxProfile`], not the perspective.
const PARALLAX_TOGGLE_ROW: usize = 3;
const PARALLAX_STRENGTH_ROW: usize = 4;
/// Depth row: the camera's render depth (focus-plane center). Wheel scrolls
/// the focus depth through the host-owned camera; click re-centers it at 0.
const DEPTH_ROW: usize = 5;
/// Bottom camera row: the camera's rendered-layer count (`visible_plane_radius` —
/// how many depth planes render on each side of the focus plane). Wheel
/// steps it through the host-owned camera; click cycles the presets.
pub const MAX_VISIBLE_PLANE_RADIUS: i32 = 512;
const LAYERS_ROW: usize = 6;
/// Zoom row: the camera's zoom — the same value the − and + keys drive
/// (`Camera::zoom_in`/`zoom_out`, one multiplicative step each). Wheel
/// steps one zoom step per notch (matching the wheel binding those keys
/// share); click cycles the zoom presets.
const ZOOM_ROW: usize = 7;
/// Presentation quality is an application preference rather than camera
/// projection truth, but belongs in this user-facing camera-settings panel.
/// It controls the percentage of the output surface used for offscreen
/// rendering before the renderer upscales it.
const QUALITY_ROW: usize = 8;
/// Visualizer row: the layer-visualizer off/delta/on cycle (J 2026-12-06).
/// Tints non-focus-plane cells toward the background color so a user always
/// has a clean read on which depth plane is focused — distinct from
/// parallax, which only ever moves the view, never tints color.
const VISUALIZER_ROW: usize = 9;
const ZOOM_PRESETS: &[f32] = &[0.05, 0.15, 0.3, 0.6, 1.0, 2.0, 4.0];
const LAYERS_PRESETS: &[i32] = &[
    0,
    1,
    2,
    4,
    8,
    12,
    16,
    24,
    32,
    64,
    128,
    256,
    MAX_VISIBLE_PLANE_RADIUS,
];
const ROW_COUNT: usize = 10;

/// User-selected offscreen render scale. Hosts apply this to their window
/// surface; it is deliberately independent from camera zoom and projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderQualityProfile {
    internal_render_scale: f32,
}

impl Default for RenderQualityProfile {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl RenderQualityProfile {
    pub const MIN_INTERNAL_RENDER_SCALE: f32 = 0.25;
    pub const MAX_INTERNAL_RENDER_SCALE: f32 = 1.0;

    pub fn new(internal_render_scale: f32) -> Self {
        let mut profile = Self {
            internal_render_scale: Self::MAX_INTERNAL_RENDER_SCALE,
        };
        profile.set_internal_render_scale(internal_render_scale);
        profile
    }

    pub fn internal_render_scale(self) -> f32 {
        self.internal_render_scale
    }

    pub fn render_scale_percent(self) -> u8 {
        (self.internal_render_scale * 100.0).round() as u8
    }

    pub fn set_internal_render_scale(&mut self, internal_render_scale: f32) {
        self.internal_render_scale = internal_render_scale.clamp(
            Self::MIN_INTERNAL_RENDER_SCALE,
            Self::MAX_INTERNAL_RENDER_SCALE,
        );
    }
}

const QUALITY_PRESETS: &[f32] = &[1.0, 0.75, 0.5, 0.33, 0.25];
const QUALITY_WHEEL_STEP: f32 = 0.05;

/// Host ↔ panel bridge for the camera's render depth. The host owns the
/// camera, so the panel never edits it directly: wheel steps accumulate here
/// and the host drains them into `Camera::pan_focus_depth` once per frame,
/// then publishes the live focus depth back for the row's display.
pub struct CameraDepthLink {
    pending_steps: StdCell<i32>,
    current: StdCell<i32>,
}

impl CameraDepthLink {
    /// Host-side constructor: the depth starts centered at 0.
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            pending_steps: StdCell::new(0),
            current: StdCell::new(0),
        })
    }

    /// Panel-side wheel input: one signed step per wheel notch, matching the
    /// canvas depth scroll's per-event step counting.
    pub fn scroll(&self, steps: i32) {
        self.pending_steps.set(self.pending_steps.get() + steps);
    }

    /// Host-side drain: apply the accumulated steps to the camera.
    pub fn drain_pending(&self) -> i32 {
        let steps = self.pending_steps.get();
        self.pending_steps.set(0);
        steps
    }

    /// Host-side publish: the live focus depth for the row's display.
    pub fn set_current(&self, depth: i32) {
        self.current.set(depth);
    }

    pub fn current(&self) -> i32 {
        self.current.get()
    }
}

/// Host ↔ panel bridge for the camera's rendered-layer count. Same shape as
/// [`CameraDepthLink`]: the host owns the camera, so wheel steps accumulate
/// here, the host drains them into `Camera::visible_plane_radius` (clamped
/// to `0..=MAX_VISIBLE_PLANE_RADIUS`) once per frame, then publishes the
/// live radius back for the row's display.
pub struct CameraLayersLink {
    pending_steps: StdCell<i32>,
    current: StdCell<i32>,
}

impl CameraLayersLink {
    /// Host-side constructor: the count starts at the camera default (8).
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            pending_steps: StdCell::new(0),
            current: StdCell::new(0),
        })
    }

    /// Panel-side wheel input: one signed step per wheel notch.
    pub fn scroll(&self, steps: i32) {
        self.pending_steps.set(self.pending_steps.get() + steps);
    }

    /// Host-side drain: apply the accumulated steps to the camera.
    pub fn drain_pending(&self) -> i32 {
        let steps = self.pending_steps.get();
        self.pending_steps.set(0);
        steps
    }

    /// Host-side publish: the live `visible_plane_radius` for the row's display.
    pub fn set_current(&self, radius: i32) {
        self.current.set(radius);
    }

    pub fn current(&self) -> i32 {
        self.current.get()
    }
}

/// One drained host command from [`CameraZoomLink`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CameraZoomCommand {
    None,
    /// Apply N multiplicative zoom steps — the exact − and + key semantics
    /// (`Camera::zoom_in`/`zoom_out`, which already clamp to MIN/MAX zoom).
    Steps(i32),
    /// Snap the zoom to an absolute preset value (clamp host-side to
    /// `Camera::MIN_ZOOM`..`MAX_ZOOM`).
    Set(f32),
}

/// Host ↔ panel bridge for the camera's zoom. Same shape as
/// [`CameraDepthLink`] plus one absolute-preset channel: the host owns the
/// camera, so wheel steps accumulate here, the host drains them into the
/// same `Camera::zoom_in`/`zoom_out` steps the − and + keys drive (or snaps
/// to a clicked preset), then publishes the live zoom back for the row's
/// display.
pub struct CameraZoomLink {
    pending_steps: StdCell<i32>,
    pending_target: StdCell<Option<f32>>,
    current: StdCell<f32>,
}

impl CameraZoomLink {
    /// Host-side constructor: the zoom starts at the camera default (1.0).
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            pending_steps: StdCell::new(0),
            pending_target: StdCell::new(None),
            current: StdCell::new(1.0),
        })
    }

    /// Panel-side wheel input: one signed step per wheel notch, wheel up =
    /// zoom in — matching the wheel binding that shares the − / + actions.
    pub fn scroll(&self, steps: i32) {
        self.pending_steps.set(self.pending_steps.get() + steps);
    }

    /// Panel-side click input: snap the zoom to an absolute preset value.
    pub fn request_zoom(&self, zoom: f32) {
        self.pending_target.set(Some(zoom));
    }

    /// Host-side drain: one command per frame, preset targets outranking
    /// accumulated steps (a click is a deliberate snap).
    pub fn drain_pending(&self) -> CameraZoomCommand {
        if let Some(target) = self.pending_target.replace(None) {
            return CameraZoomCommand::Set(target);
        }
        let steps = self.pending_steps.replace(0);
        if steps != 0 {
            CameraZoomCommand::Steps(steps)
        } else {
            CameraZoomCommand::None
        }
    }

    /// Host-side publish: the live camera zoom for the row's display.
    pub fn set_current(&self, zoom: f32) {
        self.current.set(zoom);
    }

    pub fn current(&self) -> f32 {
        self.current.get()
    }
}

fn knob(index: usize) -> &'static Knob {
    match index {
        0 => &SCALE_KNOB,
        1 => &POSITION_KNOB,
        _ => &FLOOR_KNOB,
    }
}

fn knob_value(profile: &PerspectiveProfile, index: usize) -> f32 {
    match index {
        0 => profile.scale_strength,
        1 => profile.position_strength,
        _ => profile.near_floor_fraction,
    }
}

fn set_knob_value(profile: &mut PerspectiveProfile, index: usize, value: f32) {
    match index {
        0 => profile.scale_strength = value,
        1 => profile.position_strength = value,
        _ => profile.near_floor_fraction = value,
    }
}

/// One-line tooltip copy for a row: what the knob edits and how the
/// wheel/click interaction behaves (standard hotspot seam, matching the
/// controls panel's per-row tooltips).
fn row_tooltip(index: usize) -> (&'static str, &'static str) {
    match index {
        0 => (
            "scale",
            "how much closer layers scale up; wheel fine-tunes, click cycles presets",
        ),
        1 => (
            "position",
            "how much closer layers shift sideways; wheel fine-tunes, click cycles presets",
        ),
        PARALLAX_TOGGLE_ROW => (
            "parallax",
            "toggles mouse-parallax drift on/off; wheel or click flips it",
        ),
        PARALLAX_STRENGTH_ROW => (
            "str",
            "how far the parallax drifts; wheel fine-tunes, click cycles presets",
        ),
        DEPTH_ROW => (
            "depth",
            "which depth plane the camera focuses; wheel steps, click re-centers at 0",
        ),
        LAYERS_ROW => (
            "layers",
            "how many depth layers render each side of focus; wheel steps, click cycles presets",
        ),
        ZOOM_ROW => (
            "zoom",
            "camera zoom; wheel steps in/out, click snaps the next preset",
        ),
        QUALITY_ROW => (
            "quality",
            "offscreen render scale before upscale; wheel fine-tunes, click cycles presets",
        ),
        VISUALIZER_ROW => (
            "visualizer",
            "tints other layers toward the background so you always see which one is focused; off/delta/on, wheel or click cycles",
        ),
        _ => (
            "floor",
            "caps near-layer scaling so close layers stay readable; wheel fine-tunes, click cycles presets",
        ),
    }
}
/// Renderer-owned camera perspective panel: edits a shared
/// [`PerspectiveProfile`] (scale strength, position strength, near-camera
/// floor) so any app that opts into renderer modules can hand its users
/// direct perspective tuning. The host owns the `Camera` and syncs its
/// `perspective` field from the shared cell.
///
/// Wheel over a knob row fine-tunes it; click cycles through presets; wheel
/// anywhere else falls through so viewport camera behavior keeps working.
pub struct CameraPerspectiveModule {
    id: String,
    rect: ModuleRect,
    profile: Rc<RefCell<PerspectiveProfile>>,
    parallax: Rc<RefCell<ParallaxProfile>>,
    layer_visualizer: Rc<RefCell<LayerVisualizerProfile>>,
    depth: Rc<CameraDepthLink>,
    layers: Rc<CameraLayersLink>,
    zoom: Rc<CameraZoomLink>,
    quality: Rc<RefCell<RenderQualityProfile>>,
    palette: UiPalette,
    gizmos: GizmoBar,
    gizmo_state: GizmoState,
    hidden: bool,
    /// The row currently under the pointer, driving the responsive
    /// value/label highlight.
    hovered_row: Option<usize>,
    /// Row-scroll offset for the knob/value band. The bottom hint row stays
    /// pinned; when the panel is shorter than the row list the rows crop
    /// into the visible band and the list scrolls (shared `ScrollState`).
    scroll: ScrollState,
    /// Vertical scrollbar over the knob/value band, overlaid on the
    /// rightmost content column; drag state lives here, geometry re-synced
    /// on every pointer/wheel event so panel resizes keep it honest.
    scrollbar: Scrollbar,
}

impl CameraPerspectiveModule {
    pub fn new(
        id: impl Into<String>,
        rect: ModuleRect,
        profile: Rc<RefCell<PerspectiveProfile>>,
        parallax: Rc<RefCell<ParallaxProfile>>,
        layer_visualizer: Rc<RefCell<LayerVisualizerProfile>>,
        depth: Rc<CameraDepthLink>,
        layers: Rc<CameraLayersLink>,
        zoom: Rc<CameraZoomLink>,
    ) -> Self {
        Self {
            id: id.into(),
            rect,
            profile,
            parallax,
            layer_visualizer,
            depth,
            layers,
            zoom,
            quality: Rc::new(RefCell::new(RenderQualityProfile::default())),
            palette: UiPalette::default(),
            gizmos: GizmoBar::standard(),
            gizmo_state: GizmoState::new(),
            hidden: false,
            hovered_row: None,
            scroll: ScrollState::new(),
            scrollbar: Scrollbar::new(ScrollbarSpan::Vertical {
                x: 0,
                top: 0,
                bottom: 0,
            }),
        }
    }

    /// The perspective profile this module edits, for hosts to bind into
    /// their camera.
    pub fn profile(&self) -> Rc<RefCell<PerspectiveProfile>> {
        self.profile.clone()
    }

    /// The parallax profile this module edits, for hosts to bind into their
    /// camera (the host still feeds the pointer offset every frame).
    pub fn parallax_profile(&self) -> Rc<RefCell<ParallaxProfile>> {
        self.parallax.clone()
    }

    /// The layer-visualizer profile this module edits (`mode` only — the
    /// host owns feeding `delta_strength`/`background` every frame), for
    /// hosts to bind into their camera.
    pub fn layer_visualizer_profile(&self) -> Rc<RefCell<LayerVisualizerProfile>> {
        self.layer_visualizer.clone()
    }

    /// The depth link this module scrolls, for hosts to drain into their
    /// camera's focus depth each frame.
    pub fn depth_link(&self) -> Rc<CameraDepthLink> {
        self.depth.clone()
    }

    /// The layers link this module scrolls, for hosts to drain into their
    /// camera's `visible_plane_radius` each frame.
    pub fn layers_link(&self) -> Rc<CameraLayersLink> {
        self.layers.clone()
    }

    /// The zoom link this module scrolls, for hosts to drain into the same
    /// camera zoom the − and + keys drive each frame.
    pub fn zoom_link(&self) -> Rc<CameraZoomLink> {
        self.zoom.clone()
    }

    /// Binds a host-owned presentation-quality preference into this panel.
    /// The host applies its current scale to the presentation surface.
    pub fn with_render_quality(mut self, quality: Rc<RefCell<RenderQualityProfile>>) -> Self {
        self.quality = quality;
        self
    }

    /// Binds the host's shared responsive `UiPalette` (J 2026-09-12): the
    /// panel previously kept its own default palette and read as the one
    /// off-palette module on screen. `UiPalette` clones share their color
    /// slots through an `Rc`, so this keeps UI COLORS live for the panel.
    pub fn with_palette(mut self, palette: UiPalette) -> Self {
        self.palette = palette;
        self
    }

    pub fn render_quality_profile(&self) -> Rc<RefCell<RenderQualityProfile>> {
        self.quality.clone()
    }

    /// Bottom hint row stays pinned; the knob/value rows scroll in the band
    /// above it once the panel is shorter than the row list.
    fn available_scroll_rows(&self) -> usize {
        let (_, content_height) = PanelChrome::content_size(self.rect);
        ScrollState::available_rows(content_height.max(0) as usize, 0, 1)
    }

    fn max_scroll_rows(&self) -> usize {
        ScrollState::max_offset(ROW_COUNT, self.available_scroll_rows())
    }

    /// Where the vertical scrollbar lives this frame: the rightmost content
    /// column, spanning the knob/value band (the pinned hint row at the
    /// content's screen-bottom end stays bar-free).
    fn scrollbar_span(&self) -> ScrollbarSpan {
        let (content_x, content_y) = PanelChrome::content_origin();
        let (content_width, content_height) = PanelChrome::content_size(self.rect);
        let top = content_y + (content_height - 1).max(0);
        // Same shape as the graphic picker's bar: the track spans exactly
        // the knob/value band — the pinned hint row at `content_y` stays
        // bar-free — clamped for degenerate panel heights. The old
        // `.max(...)` here collapsed the track to one cell, which rendered
        // only the bar's top cap (J 2026-10-11 report).
        let bottom = (top - self.available_scroll_rows() as i32 + 1).max(content_y);
        ScrollbarSpan::Vertical {
            x: content_x + content_width - 1,
            top,
            bottom,
        }
    }

    /// Press on the bar: thumb grab or track page-jump. Returns whether the
    /// bar consumed the press.
    fn scrollbar_press(&mut self, local_x: i32, local_y: i32) -> bool {
        let max = self.max_scroll_rows();
        let mut offset = self.scroll.offset();
        let consumed = self.scrollbar.on_down(
            local_x,
            local_y,
            ROW_COUNT,
            self.available_scroll_rows(),
            &mut offset,
        );
        self.scroll.set_offset(offset, max);
        consumed
    }

    /// Pointer move during a live bar drag: re-map the grab point.
    fn scrollbar_drag(&mut self, local_x: i32, local_y: i32) -> bool {
        let max = self.max_scroll_rows();
        let mut offset = self.scroll.offset();
        let moved = self.scrollbar.on_drag(
            local_x,
            local_y,
            ROW_COUNT,
            self.available_scroll_rows(),
            &mut offset,
        );
        self.scroll.set_offset(offset, max);
        moved
    }

    /// Which knob/parallax row (if any) is under this screen-space point,
    /// at the current scroll offset. Rows stack downward from the top
    /// content row, one line each, matching the property-rows convention
    /// (draw output is module-local, events are screen-space like
    /// `PropertyRows::hit_test`). Rows respond only across their rendered
    /// content span (J), never the whole panel width. The pinned hint row,
    /// panel chrome, and slots past the row-list end report `None` so
    /// wheel events there can drive the list scroll instead of a knob.
    fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.rect.contains(x, y) {
            return None;
        }
        let local_y = y - self.rect.y0;
        let top_row_y = PropertyRows::top_row_y(self.rect);
        if local_y > top_row_y {
            return None;
        }
        let slot = (top_row_y - local_y) as usize;
        if slot >= self.available_scroll_rows() {
            return None;
        }
        let index = self.scroll.offset() + slot;
        if index >= ROW_COUNT {
            return None;
        }
        // Content-bounded rows (J): outside the rendered label/value span
        // the row is not the row — that band stays list-scroll and bar
        // space, so the scrollbar column and the right padding never
        // fine-tune a knob or raise its tooltip.
        let (profile, parallax, layer_visualizer, quality) = (
            self.profile.borrow(),
            self.parallax.borrow(),
            self.layer_visualizer.borrow(),
            self.quality.borrow(),
        );
        let (row_x0, row_x1) =
            self.row_content_span(&profile, &parallax, &layer_visualizer, &quality, index);
        let local_x = x - self.rect.x0;
        (local_x >= row_x0 && local_x <= row_x1).then_some(index)
    }

    /// Label/value text for one row — the single source both draw and the
    /// hit-tests read, so the interactive span can never drift from what
    /// is actually rendered.
    fn row_label_value(
        &self,
        profile: &PerspectiveProfile,
        parallax: &ParallaxProfile,
        layer_visualizer: &LayerVisualizerProfile,
        quality: &RenderQualityProfile,
        index: usize,
    ) -> (String, String, bool) {
        if index == VISUALIZER_ROW {
            (
                // 9 chars, same length budget as every other row label
                // (`value_x` starts at `content_x + 9`); "visualizer" itself
                // is 10 and would clip into the value column.
                "visualize".to_string(),
                match layer_visualizer.mode {
                    LayerVisualizerMode::Off => "off",
                    LayerVisualizerMode::Delta => "delta",
                    LayerVisualizerMode::On => "on",
                }
                .to_string(),
                layer_visualizer.mode != LayerVisualizerMode::Off,
            )
        } else if index == PARALLAX_TOGGLE_ROW {
            (
                "parallax".to_string(),
                if parallax.enabled { "on" } else { "off" }.to_string(),
                parallax.enabled,
            )
        } else if index == PARALLAX_STRENGTH_ROW {
            (
                "str".to_string(),
                format!("{:.2}", parallax.strength),
                parallax.enabled,
            )
        } else if index == DEPTH_ROW {
            (
                "depth".to_string(),
                format!("{}", self.depth.current()),
                true,
            )
        } else if index == LAYERS_ROW {
            (
                "layers".to_string(),
                format!("{}", self.layers.current()),
                true,
            )
        } else if index == ZOOM_ROW {
            (
                "zoom".to_string(),
                format!("{:.2}", self.zoom.current()),
                true,
            )
        } else if index == QUALITY_ROW {
            (
                "quality".to_string(),
                format!("{}%", quality.render_scale_percent()),
                true,
            )
        } else {
            (
                knob(index).label.to_string(),
                format!("{:.2}", knob_value(profile, index)),
                true,
            )
        }
    }

    /// The module-local x span one row's rendered content covers,
    /// inclusive: from the content's left edge to the last rendered value
    /// glyph. J: rows span their contents, not the whole module, so the
    /// band right of the values stays list-scroll and scrollbar space.
    fn row_content_span(
        &self,
        profile: &PerspectiveProfile,
        parallax: &ParallaxProfile,
        layer_visualizer: &LayerVisualizerProfile,
        quality: &RenderQualityProfile,
        index: usize,
    ) -> (i32, i32) {
        let (content_x, _) = PanelChrome::content_origin();
        let value_x = content_x + 9;
        let (_, value, _) =
            self.row_label_value(profile, parallax, layer_visualizer, quality, index);
        let x1 = value_x + value.chars().count() as i32 - 1;
        (content_x, x1.max(content_x))
    }

    /// The layer-visualizer row cycles forward through off -> delta -> on
    /// and wraps, same "click/wheel-up cycles, wheel-down reverses" shape as
    /// the other preset-style rows below.
    fn cycle_layer_visualizer_mode(
        current: LayerVisualizerMode,
        forward: bool,
    ) -> LayerVisualizerMode {
        use LayerVisualizerMode::{Delta, Off, On};
        match (current, forward) {
            (Off, true) => Delta,
            (Delta, true) => On,
            (On, true) => Off,
            (Off, false) => On,
            (Delta, false) => Off,
            (On, false) => Delta,
        }
    }

    fn apply_wheel(
        &self,
        profile: &mut PerspectiveProfile,
        parallax: &mut ParallaxProfile,
        layer_visualizer: &mut LayerVisualizerProfile,
        index: usize,
        delta_y: f32,
    ) {
        if index == VISUALIZER_ROW {
            // Wheel up cycles forward (off -> delta -> on), wheel down
            // reverses; a zero delta is a no-op, matching every other row.
            if delta_y > 0.0 {
                layer_visualizer.mode =
                    Self::cycle_layer_visualizer_mode(layer_visualizer.mode, true);
            } else if delta_y < 0.0 {
                layer_visualizer.mode =
                    Self::cycle_layer_visualizer_mode(layer_visualizer.mode, false);
            }
            return;
        }
        if index == PARALLAX_TOGGLE_ROW {
            // Wheel over the toggle flips it, matching the click behavior.
            parallax.enabled = !parallax.enabled;
            Self::ensure_usable_strength(parallax);
            return;
        }
        if index == DEPTH_ROW {
            // One signed step per wheel notch, matching the canvas depth
            // scroll: wheel up steps toward the viewer, wheel down away.
            let steps = if delta_y > 0.0 {
                1
            } else if delta_y < 0.0 {
                -1
            } else {
                0
            };
            self.depth.scroll(steps);
            return;
        }
        if index == LAYERS_ROW {
            // One rendered layer per wheel notch, clamped host-side.
            let steps = if delta_y > 0.0 {
                1
            } else if delta_y < 0.0 {
                -1
            } else {
                0
            };
            self.layers.scroll(steps);
            return;
        }
        if index == ZOOM_ROW {
            // One multiplicative zoom step per wheel notch, wheel up = zoom
            // in — the same step the − and + keys drive.
            let steps = if delta_y > 0.0 {
                1
            } else if delta_y < 0.0 {
                -1
            } else {
                0
            };
            self.zoom.scroll(steps);
            return;
        }
        if index == QUALITY_ROW {
            let step = if delta_y > 0.0 {
                QUALITY_WHEEL_STEP
            } else if delta_y < 0.0 {
                -QUALITY_WHEEL_STEP
            } else {
                return;
            };
            let mut quality = self.quality.borrow_mut();
            let next = quality.internal_render_scale() + step;
            quality.set_internal_render_scale(next);
            return;
        }
        let knob = if index == PARALLAX_STRENGTH_ROW {
            &PARALLAX_STRENGTH_KNOB
        } else {
            knob(index)
        };
        let step = if delta_y > 0.0 {
            knob.wheel_step
        } else if delta_y < 0.0 {
            -knob.wheel_step
        } else {
            return;
        };
        let value = if index == PARALLAX_STRENGTH_ROW {
            parallax.strength + step
        } else {
            knob_value(profile, index) + step
        };
        let value = (value).clamp(knob.min, knob.max);
        let rounded = (value * 100.0).round() / 100.0;
        if index == PARALLAX_STRENGTH_ROW {
            parallax.strength = rounded;
        } else {
            set_knob_value(profile, index, rounded);
        }
    }

    fn cycle_preset(
        &self,
        profile: &mut PerspectiveProfile,
        parallax: &mut ParallaxProfile,
        layer_visualizer: &mut LayerVisualizerProfile,
        index: usize,
    ) {
        if index == VISUALIZER_ROW {
            // Click cycles forward, same direction as wheel-up.
            layer_visualizer.mode = Self::cycle_layer_visualizer_mode(layer_visualizer.mode, true);
            return;
        }
        if index == PARALLAX_TOGGLE_ROW {
            parallax.enabled = !parallax.enabled;
            Self::ensure_usable_strength(parallax);
            return;
        }
        if index == DEPTH_ROW {
            // Click re-centers the render depth at 0.
            self.depth.scroll(-self.depth.current());
            return;
        }
        if index == LAYERS_ROW {
            // Click cycles the rendered-layer presets.
            let current = self.layers.current();
            let position = LAYERS_PRESETS
                .iter()
                .enumerate()
                .min_by(|a, b| (*a.1 - current).abs().cmp(&(*b.1 - current).abs()))
                .map(|(i, _)| i)
                .unwrap_or(0);
            let next = LAYERS_PRESETS[(position + 1) % LAYERS_PRESETS.len()];
            self.layers.scroll(next - current);
            return;
        }
        if index == ZOOM_ROW {
            // Click cycles upward through the zoom presets and wraps, the
            // quality row's click-preset behavior; the host clamps the snap
            // to the camera's zoom range.
            let current = self.zoom.current();
            let next = ZOOM_PRESETS
                .iter()
                .copied()
                .find(|preset| *preset > current + f32::EPSILON)
                .unwrap_or(*ZOOM_PRESETS.first().expect("zoom presets are non-empty"));
            self.zoom.request_zoom(next);
            return;
        }
        if index == QUALITY_ROW {
            // Click cycles upward through the presets and wraps, matching
            // the sibling knob rows' click-cycles-presets behavior.
            let mut quality = self.quality.borrow_mut();
            let current = quality.internal_render_scale();
            let next = QUALITY_PRESETS
                .iter()
                .rev()
                .copied()
                .find(|preset| *preset > current + f32::EPSILON)
                .unwrap_or(
                    *QUALITY_PRESETS
                        .last()
                        .expect("quality presets are non-empty"),
                );
            quality.set_internal_render_scale(next);
            return;
        }
        let knob = if index == PARALLAX_STRENGTH_ROW {
            &PARALLAX_STRENGTH_KNOB
        } else {
            knob(index)
        };
        let current = if index == PARALLAX_STRENGTH_ROW {
            parallax.strength
        } else {
            knob_value(profile, index)
        };
        let position = knob
            .presets
            .iter()
            .enumerate()
            .min_by(|a, b| (a.1 - current).abs().total_cmp(&(b.1 - current).abs()))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let next = knob.presets[(position + 1) % knob.presets.len()];
        if index == PARALLAX_STRENGTH_ROW {
            parallax.strength = next;
        } else {
            set_knob_value(profile, index, next);
        }
    }

    /// Enabling parallax through the panel guarantees a non-zero strength so
    /// the first toggle is immediately visible.
    fn ensure_usable_strength(parallax: &mut ParallaxProfile) {
        if parallax.enabled && parallax.strength <= 0.0 {
            parallax.strength = ParallaxProfile::DEFAULT_STRENGTH;
        }
    }
}

impl Module for CameraPerspectiveModule {
    fn id(&self) -> &str {
        &self.id
    }

    fn rect(&self) -> ModuleRect {
        self.rect
    }

    /// Tooltip hotspots: the module's gizmo bar plus a title hotspot naming
    /// the panel and its camera truth.
    fn hotspots(&self) -> Vec<Hotspot> {
        let mut custom = vec![title_hotspot(
            self.rect,
            self.gizmos.title_start_x(),
            "perspective module",
            "adjusts the camera settings per artfile. parallax triggers with mouse movement, scale and position interact with relative layer depth. turn it all down to 0 for orthographic!",
        )];
        // One full-row tooltip per visible row, mirroring draw's iteration:
        // the standard hover seam that explains each row's wheel/click
        // behavior, so the panel's interactive rows are discoverable like
        // every other module's buttons.
        let (_, content_y) = PanelChrome::content_origin();
        let (_, content_height) = PanelChrome::content_size(self.rect);
        let top_row_y = content_y + (content_height - 1).max(0);
        let (profile, parallax, layer_visualizer, quality) = (
            self.profile.borrow(),
            self.parallax.borrow(),
            self.layer_visualizer.borrow(),
            self.quality.borrow(),
        );
        for slot in 0..self.available_scroll_rows() {
            let index = self.scroll.offset() + slot;
            if index >= ROW_COUNT {
                break;
            }
            let (title, description) = row_tooltip(index);
            // One tooltip per visible row, bounded to the row's rendered
            // content (J): hovering the panel's right padding must not
            // raise the row's tooltip.
            let (row_x0, row_x1) =
                self.row_content_span(&profile, &parallax, &layer_visualizer, &quality, index);
            custom.push(Hotspot::new(
                ModuleRect {
                    x0: self.rect.x0 + row_x0,
                    y0: self.rect.y0 + top_row_y - slot as i32,
                    x1: self.rect.x0 + row_x1,
                    y1: self.rect.y0 + top_row_y - slot as i32,
                },
                title,
                description,
            ));
        }
        self.gizmos.hotspots_with(self.rect, custom)
    }

    fn draw(&self) -> CellGroup {
        let mut cells: Vec<Cell> = if self.gizmo_state.is_seamless() {
            Vec::new()
        } else {
            self.gizmo_state
                .decorate_panel_chrome(
                    PanelChrome::new(self.rect, &self.palette)
                        .with_title("PERSPECTIVE")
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

        let (content_x, content_y) = PanelChrome::content_origin();
        let (content_width, content_height) = PanelChrome::content_size(self.rect);
        let content_right = content_x + content_width; // exclusive crop edge
        let top_row_y = content_y + (content_height - 1).max(0);
        let value_x = content_x + 9;
        let profile = self.profile.borrow();
        let parallax = self.parallax.borrow();
        let layer_visualizer = self.layer_visualizer.borrow();
        let quality = self.quality.borrow();

        // The row list crops to the visible band above the pinned hint row
        // and scrolls when the panel is shorter than the content: a smaller
        // module crops its contents instead of spilling them past its edges.
        let max_scroll = self.max_scroll_rows();
        for slot in 0..self.available_scroll_rows() {
            let index = self.scroll.offset() + slot;
            if index >= ROW_COUNT {
                break;
            }
            let y = top_row_y - slot as i32;
            let (label, value, engaged) =
                self.row_label_value(&profile, &parallax, &layer_visualizer, &quality, index);
            // Standard responsive role ladder (matching the controls panel):
            // labels Medium, values Bright at rest and Vivid when the row is
            // engaged (parallax on) or under the pointer.
            let hovered = self.hovered_row == Some(index);
            for (offset, glyph) in label.chars().enumerate() {
                let x = content_x + offset as i32;
                if x >= content_right {
                    break;
                }
                cells.push(Cell {
                    position: CellPoint { x, y, z: 0 },
                    graphic: CellGraphic::Glyph(glyph),
                    color: self.palette.get(if hovered {
                        UiColorRole::Vivid
                    } else {
                        UiColorRole::Medium
                    }),
                    weight: CellWeight::from_index_clamped(1),
                    ..Cell::default()
                });
            }
            for (offset, glyph) in value.chars().enumerate() {
                let x = value_x + offset as i32;
                if x >= content_right {
                    break;
                }
                cells.push(Cell {
                    position: CellPoint { x, y, z: 0 },
                    graphic: CellGraphic::Glyph(glyph),
                    color: self.palette.get(if engaged || hovered {
                        UiColorRole::Vivid
                    } else {
                        UiColorRole::Bright
                    }),
                    weight: CellWeight::from_index_clamped(2),
                    ..Cell::default()
                });
            }
        }

        // Hint row on the bottom content line, dimmed. When the row list
        // overflows the panel, edge arrows mark the scroll state (▲ more
        // rows above, ▼ more rows below).
        let hint_y = content_y;
        let hint_right = if max_scroll > 0 {
            content_right.saturating_sub(2)
        } else {
            content_right
        };
        for (offset, glyph) in "wheel fine  click preset".chars().enumerate() {
            let x = content_x + offset as i32;
            if x >= hint_right {
                break;
            }
            cells.push(Cell {
                position: CellPoint { x, y: hint_y, z: 0 },
                graphic: CellGraphic::Glyph(glyph),
                color: self.palette.get(UiColorRole::Dimmest),
                weight: CellWeight::from_index_clamped(1),
                ..Cell::default()
            });
        }
        if max_scroll > 0 && content_width >= 2 {
            let arrows = [
                if self.scroll.offset() > 0 { '▲' } else { ' ' },
                if self.scroll.offset() < max_scroll {
                    '▼'
                } else {
                    ' '
                },
            ];
            for (offset, glyph) in arrows.into_iter().enumerate() {
                cells.push(Cell {
                    position: CellPoint {
                        x: content_right - 2 + offset as i32,
                        y: hint_y,
                        z: 0,
                    },
                    graphic: CellGraphic::Glyph(glyph),
                    color: self.palette.get(UiColorRole::Dimmest),
                    weight: CellWeight::from_index_clamped(1),
                    ..Cell::default()
                });
            }
        }

        // Vertical scrollbar over the knob/value band, drawn last so the
        // thumb/track overwrite any row cell they sit on. Only renders when
        // the row list overflows the band. The span derives fresh each
        // frame so a boot/restore render is never a stale leftover bar.
        cells.extend(self.scrollbar.cells_with_span(
            self.scrollbar_span(),
            ROW_COUNT,
            self.available_scroll_rows(),
            self.scroll.offset(),
            &self.palette,
            None,
            self.scrollbar.is_active(),
        ));

        // Group origin is the rect origin (shared module convention): cells
        // are rect-local, so an origin of (0,0) would draw the panel at the
        // screen's bottom-left corner while hit-testing still listens at
        // `self.rect` — making the panel visibly dead to input.
        let mut group = CellGroup::new(WorldPoint {
            x: self.rect.x0,
            y: self.rect.y0,
            z: 0,
        })
        .with_intake_behavior(CellGroupIntakeBehavior::Flat2d);
        group.extend(cells);
        group
    }

    fn on_pointer_event(&mut self, event: ModulePointerEvent) {
        self.scrollbar.set_span(self.scrollbar_span());
        match event {
            ModulePointerEvent::Click { x, y, button } => {
                if let Some(outcome) = self.gizmo_state.handle_click(&self.gizmos, self.rect, x, y)
                {
                    if outcome == GizmoClickOutcome::Gizmo(GizmoKind::Close) {
                        self.hidden = true;
                    }
                    return;
                }
                // A left press on the scrollbar is bar interaction (thumb
                // grab or track page-jump), never a preset cycle.
                if button == ModulePointerButton::Left
                    && self.scrollbar_press(x - self.rect.x0, y - self.rect.y0)
                {
                    return;
                }
                if button == ModulePointerButton::Left {
                    if let Some(index) = self.row_at(x, y) {
                        let mut profile = self.profile.borrow_mut();
                        let mut parallax = self.parallax.borrow_mut();
                        let mut layer_visualizer = self.layer_visualizer.borrow_mut();
                        self.cycle_preset(
                            &mut profile,
                            &mut parallax,
                            &mut layer_visualizer,
                            index,
                        );
                    }
                }
            }
            ModulePointerEvent::Move { x, y } => {
                self.scrollbar
                    .note_pointer(x - self.rect.x0, y - self.rect.y0);
                // A live bar drag owns the pointer: follow the thumb, skip
                // the gizmo drag path entirely.
                if self.scrollbar.is_dragging() {
                    self.scrollbar_drag(x - self.rect.x0, y - self.rect.y0);
                    return;
                }
                self.gizmo_state.note_pointer(&self.gizmos, self.rect, x, y);
                if let Some(next_rect) = self.gizmo_state.drag_rect(x, y) {
                    self.rect = next_rect;
                    // Shrinking the panel under a scrolled offset keeps the
                    // offset valid so the list never parks past its end.
                    let max = self.max_scroll_rows();
                    if self.scroll.offset() > max {
                        self.scroll.to_end(max);
                    }
                }
                self.hovered_row = self.row_at(x, y);
            }
            ModulePointerEvent::Up { .. } => {
                self.scrollbar.on_up();
                self.gizmo_state.end_drag();
            }
            ModulePointerEvent::Enter => self.gizmo_state.set_hovered(true),
            ModulePointerEvent::Leave => {
                self.scrollbar.clear_pointer();
                self.gizmo_state.set_hovered(false);
                self.hovered_row = None;
            }
            ModulePointerEvent::Down { .. } => {}
        }
    }

    fn wants_pointer_capture(&self) -> bool {
        self.gizmo_state.wants_pointer_capture() || self.scrollbar.is_dragging()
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
        // A restored rect may be shorter than the row list; keep any
        // restored scroll offset valid for it.
        let max = self.max_scroll_rows();
        if self.scroll.offset() > max {
            self.scroll.to_end(max);
        }
        self.gizmo_state.set_seamless(state.is_seamless);
        self.hidden = state.is_hidden;
    }

    fn on_wheel(&mut self, x: i32, y: i32, _delta_x: f32, delta_y: f32) -> bool {
        // Re-sync the bar geometry before any interaction so panel resizes
        // keep the span honest.
        self.scrollbar.set_span(self.scrollbar_span());
        if let Some(index) = self.row_at(x, y) {
            let mut profile = self.profile.borrow_mut();
            let mut parallax = self.parallax.borrow_mut();
            let mut layer_visualizer = self.layer_visualizer.borrow_mut();
            self.apply_wheel(
                &mut profile,
                &mut parallax,
                &mut layer_visualizer,
                index,
                delta_y,
            );
            return true;
        }
        // Off the rows but over the panel's content band: scroll the row
        // list when the panel is shorter than its content. Wheeling a panel
        // that already shows everything falls through so the viewport
        // camera behavior keeps working.
        let (content_x, content_y) = PanelChrome::content_origin();
        let (content_width, _) = PanelChrome::content_size(self.rect);
        let local_x = x - self.rect.x0;
        let local_y = y - self.rect.y0;
        let over_content = self.rect.contains(x, y)
            && local_x >= content_x
            && local_x < content_x + content_width
            && local_y >= content_y
            && local_y <= PropertyRows::top_row_y(self.rect);
        if !over_content {
            return false;
        }
        self.scroll.wheel(delta_y, self.max_scroll_rows())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> ModuleRect {
        ModuleRect {
            x0: 10,
            y0: 10,
            x1: 33,
            // 14 tall: content 11 = 10 rows (scale/position/floor/parallax/
            // str/depth/layers/zoom/quality/visualizer) plus the reserved
            // bottom hint row.
            y1: 24,
        }
    }

    type ModuleFixture = (
        CameraPerspectiveModule,
        Rc<RefCell<PerspectiveProfile>>,
        Rc<RefCell<ParallaxProfile>>,
        Rc<RefCell<LayerVisualizerProfile>>,
        Rc<CameraDepthLink>,
        Rc<CameraLayersLink>,
        Rc<CameraZoomLink>,
    );

    fn module() -> ModuleFixture {
        make_module()
    }

    fn make_module() -> ModuleFixture {
        let profile = Rc::new(RefCell::new(PerspectiveProfile::default()));
        let parallax = Rc::new(RefCell::new(ParallaxProfile::default()));
        let layer_visualizer = Rc::new(RefCell::new(LayerVisualizerProfile::default()));
        let depth = CameraDepthLink::new();
        let layers = CameraLayersLink::new();
        let zoom = CameraZoomLink::new();
        let module = CameraPerspectiveModule::new(
            "camera_perspective",
            rect(),
            profile.clone(),
            parallax.clone(),
            layer_visualizer.clone(),
            depth.clone(),
            layers.clone(),
            zoom.clone(),
        );
        (
            module,
            profile,
            parallax,
            layer_visualizer,
            depth,
            layers,
            zoom,
        )
    }

    fn scale_row_y() -> i32 {
        // Screen-space: knob rows are module-local inside draw, events are
        // screen-space, so add the rect origin.
        rect().y0 + PropertyRows::top_row_y(rect())
    }

    fn quality_row_y() -> i32 {
        scale_row_y() - QUALITY_ROW as i32
    }

    fn visualizer_row_y() -> i32 {
        scale_row_y() - VISUALIZER_ROW as i32
    }

    fn gizmo_row_y() -> i32 {
        // Gizmo glyphs sit on the chrome's top border row: local y = height-1.
        rect().y0 + (rect().y1 - rect().y0) - 1
    }

    #[test]
    fn clicking_the_close_gizmo_hides_the_panel_and_recall_revives_it() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        assert!(!module.is_hidden());

        module.on_pointer_event(ModulePointerEvent::Click {
            x: rect().x0 + 3,
            y: gizmo_row_y(),
            button: ModulePointerButton::Left,
        });
        assert!(module.is_hidden(), "close gizmo must hide the panel");

        module.set_hidden(false);
        assert!(!module.is_hidden(), "bottom-bar recall must revive it");
    }

    #[test]
    fn move_gizmo_drag_relocates_the_panel_through_pointer_capture() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let before = module.rect();

        module.on_pointer_event(ModulePointerEvent::Click {
            x: rect().x0 + 1,
            y: gizmo_row_y(),
            button: ModulePointerButton::Left,
        });
        assert!(
            module.wants_pointer_capture(),
            "move drag must hold capture"
        );

        module.on_pointer_event(ModulePointerEvent::Move {
            x: rect().x0 + 4,
            y: gizmo_row_y() + 2,
        });
        assert_eq!(
            module.rect(),
            ModuleRect {
                x0: before.x0 + 3,
                y0: before.y0 + 2,
                x1: before.x1 + 3,
                y1: before.y1 + 2,
            }
        );

        module.on_pointer_event(ModulePointerEvent::Up { x: 0, y: 0 });
        assert!(!module.wants_pointer_capture(), "release must end the drag");
    }

    #[test]
    fn panel_ui_state_persists_rect_seamless_and_hidden() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        module.on_pointer_event(ModulePointerEvent::Click {
            x: rect().x0 + 7,
            y: gizmo_row_y(),
            button: ModulePointerButton::Left,
        });
        assert!(module.gizmo_state.is_seamless());

        let saved = module.persisted_ui_state().expect("ui state snapshot");
        let (mut revived, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) =
            make_module();
        revived.apply_persisted_ui_state(&saved);
        assert_eq!(revived.rect(), module.rect());
        assert!(revived.gizmo_state.is_seamless());
    }

    #[test]
    fn draw_output_is_anchored_at_the_module_rect_not_the_screen_origin() {
        // Regression: a group origin of (0,0) drew the panel at the screen's
        // bottom-left corner while hit-testing stayed at `self.rect`, so the
        // visible panel was dead to input.
        let (module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let group = module.draw();
        let origin = group.origin;
        assert_eq!((origin.x, origin.y), (rect().x0, rect().y0));
    }

    #[test]
    fn wheel_over_a_knob_row_fine_tunes_that_knob() {
        let (mut module, profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = scale_row_y();

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!((profile.borrow().scale_strength - 0.95).abs() < 1e-4);
        assert!(module.on_wheel(12, y, 0.0, -1.0));
        assert!((profile.borrow().scale_strength - 0.90).abs() < 1e-4);

        // The other knobs are untouched by scale-row wheels.
        assert!((profile.borrow().position_strength - 0.9).abs() < 1e-4);
        assert!((profile.borrow().near_floor_fraction - 0.28).abs() < 1e-4);
    }

    #[test]
    fn wheel_nudging_clamps_at_the_knob_range() {
        let (mut module, profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = scale_row_y();
        for _ in 0..80 {
            module.on_wheel(12, y, 0.0, 1.0);
        }
        assert!((profile.borrow().scale_strength - 2.0).abs() < 1e-4);
        for _ in 0..80 {
            module.on_wheel(12, y, 0.0, -1.0);
        }
        assert!((profile.borrow().scale_strength - 0.0).abs() < 1e-4);
    }

    #[test]
    fn quality_row_changes_the_bound_render_scale_and_clamps_to_user_range() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let quality = Rc::new(RefCell::new(RenderQualityProfile::default()));
        module = module.with_render_quality(quality.clone());

        module.on_wheel(12, quality_row_y(), 0.0, -1.0);
        assert_eq!(quality.borrow().render_scale_percent(), 95);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y: quality_row_y(),
            button: ModulePointerButton::Left,
        });
        assert_eq!(quality.borrow().render_scale_percent(), 100);
        for _ in 0..30 {
            module.on_wheel(12, quality_row_y(), 0.0, -1.0);
        }
        assert_eq!(quality.borrow().render_scale_percent(), 25);
    }

    #[test]
    fn clicking_a_knob_row_cycles_presets_and_wraps() {
        let (mut module, profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = scale_row_y();

        // Default 0.9 is a preset: the next click lands on 1.2.
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert!((profile.borrow().scale_strength - 1.2).abs() < 1e-4);
        for _ in 0..5 {
            module.on_pointer_event(ModulePointerEvent::Click {
                x: 12,
                y,
                button: ModulePointerButton::Left,
            });
        }
        // 1.5 -> 2.0 -> 0.0 -> 0.5 -> 0.9: wrapped back around.
        assert!((profile.borrow().scale_strength - 0.9).abs() < 1e-4);
    }

    #[test]
    fn wheel_off_the_knob_rows_falls_through_to_the_viewport() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        assert!(!module.on_wheel(12, rect().y0 + 1, 0.0, 1.0));
        // One line below the bottom (visualizer) row: still fall-through.
        assert!(!module.on_wheel(12, visualizer_row_y() - 1, 0.0, 1.0));
        assert!(!module.on_wheel(12, rect().y1 - 1, 0.0, 1.0));
    }

    fn short_rect() -> ModuleRect {
        // 9 tall: content 6 = 5 visible rows plus the reserved bottom hint
        // row, so the 9-row list overflows and scrolls.
        ModuleRect {
            x0: 10,
            y0: 10,
            x1: 33,
            y1: 19,
        }
    }

    #[test]
    fn wheel_right_of_a_rows_content_scrolls_the_list() {
        // J: rows span their contents, not the whole module — the band
        // right of the values (including the scrollbar column) is list
        // scroll space, not knob fine-tune space.
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        module.rect = short_rect();
        let top_row_screen_y = short_rect().y0 + PropertyRows::top_row_y(short_rect());
        // Local x 15 sits right of every row's rendered value span.
        assert!(module.on_wheel(short_rect().x0 + 15, top_row_screen_y, 0.0, -1.0));
        assert_eq!(module.scroll.offset(), 1);
        // Wheel back up returns the list to the top.
        assert!(module.on_wheel(short_rect().x0 + 15, top_row_screen_y, 0.0, 1.0));
        assert_eq!(module.scroll.offset(), 0);
    }

    #[test]
    fn overflowing_module_draws_a_full_height_bar_without_any_interaction() {
        // Regression (J 2026-10-11): the span math collapsed the track to
        // one cell, so only the bar's top cap rendered, and the draw path
        // used the constructor's stale zero span until the first pointer
        // event re-placed it. A short module must draw the full-height bar
        // straight out of the box, with the hint row bar-free.
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        module.rect = short_rect();
        let group = module.draw();
        let (bar_x, top, bottom) = match module.scrollbar_span() {
            ScrollbarSpan::Vertical { x, top, bottom } => (x, top, bottom),
            ScrollbarSpan::Horizontal { .. } => unreachable!(),
        };
        let local = |x: i32, y: i32| {
            group
                .iter_cells()
                .find(|cell| cell.position.x == x && cell.position.y == y)
                .and_then(|cell| match cell.graphic {
                    CellGraphic::Glyph(glyph) => Some(glyph),
                    _ => None,
                })
        };
        // The track covers the whole knob/value band, caps included.
        assert_eq!((top - bottom + 1) as usize, module.available_scroll_rows());
        assert_eq!(local(bar_x, top), Some('┳'));
        assert_eq!(local(bar_x, bottom), Some('┻'));
        for y in bottom..=top {
            assert!(local(bar_x, y).is_some(), "track cell missing at y {y}");
        }
        // The pinned hint row below the band stays bar-free.
        let hint_y = 1;
        assert!(!matches!(local(bar_x, hint_y), Some('┳' | '┻' | '┃' | '║')));
    }

    #[test]
    fn wheel_over_a_rows_content_still_fine_tunes_when_the_list_scrolls() {
        let (mut module, profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        module.rect = short_rect();
        let top_row_screen_y = short_rect().y0 + PropertyRows::top_row_y(short_rect());
        // Local x 12 is inside the scale row's rendered span (value ends
        // at local 13), so the wheel fine-tunes the knob, not the list.
        assert!(module.on_wheel(12, top_row_screen_y, 0.0, 1.0));
        assert!((profile.borrow().scale_strength - 0.95).abs() < 1e-4);
        assert_eq!(module.scroll.offset(), 0);
    }

    #[test]
    fn row_tooltips_hug_their_rendered_content() {
        let (module, _profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let hotspots = module.hotspots();
        // Local content starts at x 1; value_x is content_x + 9.
        let scale = hotspots
            .iter()
            .find(|h| h.title == "scale")
            .expect("scale row tooltip");
        assert_eq!(scale.rect.x0, rect().x0 + 1);
        assert_eq!(scale.rect.x1, rect().x0 + 13, "'1.00' ends at value_x + 3");
        let depth = hotspots
            .iter()
            .find(|h| h.title == "depth")
            .expect("depth row tooltip");
        assert_eq!(depth.rect.x1, rect().x0 + 10, "'0' ends at value_x");
    }

    #[test]
    fn clicks_right_of_a_rows_content_do_not_actuate_the_row() {
        let (mut module, _profile, _parallax, _layer_visualizer, depth, _layers, _zoom) = module();
        depth.set_current(5);
        let depth_y = scale_row_y() - DEPTH_ROW as i32;
        // Inside the rendered span (the value '0' cell): click re-centers.
        module.on_pointer_event(ModulePointerEvent::Click {
            x: rect().x0 + 10,
            y: depth_y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(depth.drain_pending(), -5);
        // Right padding past the value: the row is not the row there.
        depth.set_current(5);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: rect().x0 + 15,
            y: depth_y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(depth.drain_pending(), 0);
    }

    #[test]
    fn edits_land_in_the_shared_profile_the_host_binds() {
        let (mut module, profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let floor_y = scale_row_y() - 2;
        module.on_wheel(12, floor_y, 0.0, -1.0);
        assert!((profile.borrow().near_floor_fraction - 0.26).abs() < 1e-4);
        assert_eq!(module.profile(), profile);
    }

    #[test]
    fn draw_renders_knob_labels_and_live_values() {
        let (module, profile, _parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        profile.borrow_mut().scale_strength = 1.25;
        let group = module.draw();
        // Draw output is module-local: compare against the local top row.
        let label_row_y = PropertyRows::top_row_y(rect());
        let glyphs: Vec<(CellPoint, char)> = group
            .iter_cells()
            .filter_map(|cell| match &cell.graphic {
                CellGraphic::Glyph(glyph) => Some((cell.position, *glyph)),
                _ => None,
            })
            .collect();

        for (row_offset, label) in ["scale", "position", "floor"].iter().enumerate() {
            assert!(
                glyphs.iter().any(|(position, glyph)| {
                    position.y == label_row_y - row_offset as i32 && label.starts_with(*glyph)
                }),
                "missing {label}"
            );
        }
        // The live value renders, including the edited one.
        for expected in ['1', '.', '2', '5'] {
            assert!(glyphs
                .iter()
                .any(|(position, glyph)| { position.y == label_row_y && glyph == &expected }));
        }
    }

    fn row_screen_y(index: usize) -> i32 {
        rect().y0 + PropertyRows::top_row_y(rect()) - index as i32
    }

    #[test]
    fn clicking_the_parallax_row_toggles_it_and_seeds_a_usable_strength() {
        let (mut module, _profile, parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = row_screen_y(PARALLAX_TOGGLE_ROW);
        let x = rect().x0 + 3;

        module.on_pointer_event(ModulePointerEvent::Click {
            x,
            y,
            button: ModulePointerButton::Left,
        });
        let state = parallax.borrow();
        assert!(state.enabled, "click must enable parallax");
        assert!(state.strength > 0.0, "enabling must seed a usable strength");
        drop(state);

        module.on_pointer_event(ModulePointerEvent::Click {
            x,
            y,
            button: ModulePointerButton::Left,
        });
        assert!(
            !parallax.borrow().enabled,
            "second click must disable parallax"
        );
    }

    #[test]
    fn wheel_over_the_strength_row_fine_tunes_and_clamps() {
        let (mut module, _profile, parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = row_screen_y(PARALLAX_STRENGTH_ROW);

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        let strength = parallax.borrow().strength;
        assert!(
            (strength - 0.16).abs() < 1e-4,
            "default 0.15 + 0.01, got {strength}"
        );

        for _ in 0..80 {
            module.on_wheel(12, y, 0.0, 1.0);
        }
        assert!((parallax.borrow().strength - ParallaxProfile::MAX_STRENGTH).abs() < 1e-4);
    }

    #[test]
    fn clicking_the_strength_row_cycles_presets() {
        let (mut module, _profile, parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = row_screen_y(PARALLAX_STRENGTH_ROW);

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        // Default 0.15 is a preset: the next click lands on 0.25.
        assert!((parallax.borrow().strength - 0.25).abs() < 1e-4);
    }

    #[test]
    fn wheel_on_the_toggle_row_flips_parallax_without_touching_perspective() {
        let (mut module, profile, parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        let y = row_screen_y(PARALLAX_TOGGLE_ROW);

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(parallax.borrow().enabled);
        assert!((profile.borrow().scale_strength - 0.9).abs() < 1e-4);
    }

    #[test]
    fn draw_shows_the_parallax_state_and_strength() {
        let (module, _profile, parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        parallax.borrow_mut().enabled = true;
        parallax.borrow_mut().strength = 0.2;
        let group = module.draw();
        let label_row_y = PropertyRows::top_row_y(rect());
        let glyphs: Vec<(CellPoint, char)> = group
            .iter_cells()
            .filter_map(|cell| match &cell.graphic {
                CellGraphic::Glyph(glyph) => Some((cell.position, *glyph)),
                _ => None,
            })
            .collect();

        let row_text = |row_y: i32| -> String {
            let mut chars: Vec<(i32, char)> = glyphs
                .iter()
                .filter(|(position, _)| position.y == row_y)
                .map(|(position, glyph)| (position.x, *glyph))
                .collect();
            chars.sort_by_key(|(x, _)| *x);
            chars.into_iter().map(|(_, glyph)| glyph).collect()
        };
        let toggle_row = row_text(label_row_y - PARALLAX_TOGGLE_ROW as i32);
        assert!(toggle_row.contains("parallax"), "got {toggle_row:?}");
        assert!(toggle_row.contains("on"), "got {toggle_row:?}");
        let strength_row = row_text(label_row_y - PARALLAX_STRENGTH_ROW as i32);
        assert!(strength_row.contains("0.20"), "got {strength_row:?}");
    }

    #[test]
    fn panel_edits_land_in_the_shared_parallax_profile_the_host_binds() {
        let (module, _profile, parallax, _layer_visualizer, _depth, _layers, _zoom) = module();
        assert_eq!(module.parallax_profile(), parallax);
    }

    fn depth_row_screen_y() -> i32 {
        row_screen_y(DEPTH_ROW)
    }

    fn layers_row_screen_y() -> i32 {
        row_screen_y(LAYERS_ROW)
    }

    fn zoom_row_screen_y() -> i32 {
        row_screen_y(ZOOM_ROW)
    }

    #[test]
    fn wheel_over_the_layers_row_accumulates_host_drained_steps() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, layers, _zoom) = module();
        let y = layers_row_screen_y();

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(module.on_wheel(12, y, 0.0, -1.0));
        assert_eq!(layers.drain_pending(), 1, "two up, one down = +1 step");
        assert_eq!(layers.drain_pending(), 0, "drain must empty the queue");
    }

    #[test]
    fn clicking_the_layers_row_cycles_presets_through_the_link() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, layers, _zoom) = module();
        let y = layers_row_screen_y();

        // Host publishes the live radius (default 8 is a preset): the click
        // must queue the step delta onto the next preset.
        layers.set_current(8);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(layers.drain_pending(), 4, "8 -> 12");

        // And from the top preset it wraps to the smallest one.
        layers.set_current(MAX_VISIBLE_PLANE_RADIUS);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(
            layers.drain_pending(),
            -MAX_VISIBLE_PLANE_RADIUS,
            "512 -> 0"
        );
    }

    #[test]
    fn draw_shows_the_host_published_layer_count() {
        let (module, _profile, _parallax, _layer_visualizer, _depth, layers, _zoom) = module();
        layers.set_current(12);
        let group = module.draw();
        let label_row_y = PropertyRows::top_row_y(rect());
        let row_text = row_text_at(&group, label_row_y - LAYERS_ROW as i32);
        assert!(row_text.contains("layers"), "got {row_text:?}");
        assert!(row_text.contains("12"), "got {row_text:?}");
    }

    #[test]
    fn wheel_over_the_zoom_row_accumulates_host_drained_steps() {
        // J 2026-09-12: the zoom row drives the same camera zoom the − and +
        // keys drive — one multiplicative step per wheel notch.
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, zoom) = module();
        let y = zoom_row_screen_y();

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(module.on_wheel(12, y, 0.0, -1.0));
        assert_eq!(
            zoom.drain_pending(),
            CameraZoomCommand::Steps(1),
            "two up, one down = one zoom-in step"
        );
        assert_eq!(zoom.drain_pending(), CameraZoomCommand::None);
    }

    #[test]
    fn clicking_the_zoom_row_snaps_to_the_next_preset_through_the_link() {
        let (mut module, _profile, _parallax, _layer_visualizer, _depth, _layers, zoom) = module();
        let y = zoom_row_screen_y();

        zoom.set_current(1.0);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(
            zoom.drain_pending(),
            CameraZoomCommand::Set(2.0),
            "1.0 -> 2.0"
        );

        // From the top preset it wraps to the smallest one.
        zoom.set_current(4.0);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(
            zoom.drain_pending(),
            CameraZoomCommand::Set(0.05),
            "4.0 -> 0.05"
        );

        // A preset snap outranks any accumulated wheel steps for the frame.
        assert!(module.on_wheel(12, y, 0.0, 1.0));
        zoom.set_current(0.15);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(zoom.drain_pending(), CameraZoomCommand::Set(0.3));
        assert_eq!(
            zoom.drain_pending(),
            CameraZoomCommand::Steps(1),
            "the earlier queued wheel step still drains after the snap"
        );
        assert_eq!(zoom.drain_pending(), CameraZoomCommand::None);
    }

    #[test]
    fn draw_shows_the_host_published_zoom_between_layers_and_quality() {
        let (module, _profile, _parallax, _layer_visualizer, _depth, _layers, zoom) = module();
        zoom.set_current(0.15);
        let group = module.draw();
        let label_row_y = PropertyRows::top_row_y(rect());
        let zoom_text = row_text_at(&group, label_row_y - ZOOM_ROW as i32);
        assert!(zoom_text.contains("zoom"), "got {zoom_text:?}");
        assert!(zoom_text.contains("0.15"), "got {zoom_text:?}");
        let layers_text = row_text_at(&group, label_row_y - LAYERS_ROW as i32);
        let quality_text = row_text_at(&group, label_row_y - QUALITY_ROW as i32);
        assert!(
            layers_text.contains("layers") && quality_text.contains("quality"),
            "zoom must sit between the layers and quality rows"
        );
    }

    #[test]
    fn wheel_over_the_depth_row_accumulates_host_drained_steps() {
        let (mut module, profile, parallax, _layer_visualizer, depth, _layers, _zoom) = module();
        let y = depth_row_screen_y();

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert!(module.on_wheel(12, y, 0.0, -1.0));
        assert_eq!(depth.drain_pending(), 1, "two up, one down = +1 step");
        assert_eq!(depth.drain_pending(), 0, "drain must empty the queue");

        // The perspective/parallax rows are untouched by depth wheels.
        assert!((profile.borrow().scale_strength - 0.9).abs() < 1e-4);
        assert!(!parallax.borrow().enabled);
    }

    #[test]
    fn clicking_the_depth_row_asks_for_a_recenter_through_the_link() {
        let (mut module, _profile, _parallax, _layer_visualizer, depth, _layers, _zoom) = module();
        let y = depth_row_screen_y();

        // Host publishes a live depth, then the click must undo it.
        depth.set_current(6);
        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(depth.drain_pending(), -6);
    }

    #[test]
    fn draw_shows_the_host_published_depth() {
        let (module, _profile, _parallax, _layer_visualizer, depth, _layers, _zoom) = module();
        depth.set_current(-3);
        let group = module.draw();
        let label_row_y = PropertyRows::top_row_y(rect());
        let row_text = row_text_at(&group, label_row_y - DEPTH_ROW as i32);
        assert!(row_text.contains("depth"), "got {row_text:?}");
        assert!(row_text.contains("-3"), "got {row_text:?}");
    }

    #[test]
    fn clicking_the_visualizer_row_cycles_off_delta_on_and_wraps() {
        let (mut module, _profile, _parallax, layer_visualizer, _depth, _layers, _zoom) = module();
        let y = visualizer_row_y();
        assert_eq!(layer_visualizer.borrow().mode, LayerVisualizerMode::Off);

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(layer_visualizer.borrow().mode, LayerVisualizerMode::Delta);

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(layer_visualizer.borrow().mode, LayerVisualizerMode::On);

        module.on_pointer_event(ModulePointerEvent::Click {
            x: 12,
            y,
            button: ModulePointerButton::Left,
        });
        assert_eq!(
            layer_visualizer.borrow().mode,
            LayerVisualizerMode::Off,
            "On must wrap back to Off"
        );
    }

    #[test]
    fn wheel_on_the_visualizer_row_cycles_forward_up_and_backward_down() {
        let (mut module, _profile, _parallax, layer_visualizer, _depth, _layers, _zoom) = module();
        let y = visualizer_row_y();

        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert_eq!(layer_visualizer.borrow().mode, LayerVisualizerMode::Delta);
        assert!(module.on_wheel(12, y, 0.0, 1.0));
        assert_eq!(layer_visualizer.borrow().mode, LayerVisualizerMode::On);
        assert!(module.on_wheel(12, y, 0.0, -1.0));
        assert_eq!(layer_visualizer.borrow().mode, LayerVisualizerMode::Delta);
    }

    #[test]
    fn draw_shows_the_visualizer_mode_between_quality_and_nothing_else() {
        let (module, _profile, _parallax, layer_visualizer, _depth, _layers, _zoom) = module();
        layer_visualizer.borrow_mut().mode = LayerVisualizerMode::Delta;
        let group = module.draw();
        let label_row_y = PropertyRows::top_row_y(rect());
        let row_text = row_text_at(&group, label_row_y - VISUALIZER_ROW as i32);
        assert!(row_text.contains("visualize"), "got {row_text:?}");
        assert!(row_text.contains("delta"), "got {row_text:?}");
    }

    #[test]
    fn panel_edits_land_in_the_shared_layer_visualizer_profile_the_host_binds() {
        let (module, _profile, _parallax, layer_visualizer, _depth, _layers, _zoom) = module();
        assert_eq!(module.layer_visualizer_profile(), layer_visualizer);
    }

    fn row_text_at(group: &CellGroup, row_y: i32) -> String {
        let mut chars: Vec<(i32, char)> = group
            .iter_cells()
            .filter(|cell| cell.position.y == row_y)
            .filter_map(|cell| match &cell.graphic {
                CellGraphic::Glyph(glyph) => Some((cell.position.x, *glyph)),
                _ => None,
            })
            .collect();
        chars.sort_by_key(|(x, _)| *x);
        chars.into_iter().map(|(_, glyph)| glyph).collect()
    }
}
