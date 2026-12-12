use std::{
    cell::{Ref, RefCell, RefMut},
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context, Result};
use thaum_renderer_breath_fallback_clock::{FallbackBreathClock, FALLBACK_BREATH_TICK_DURATION};
use thaum_renderer_domain::{
    apply_debug_depth_post_effect_to_rgba, apply_debug_texture_post_effect_to_rgba,
    apply_debug_warble_post_effect_to_rgba, camera_rotation_for_camera,
    encode_relative_depth_to_post_effect_bus, layer_visualizer_tint,
    project_flat_2d_world_to_view_plane, project_rotating_3d_world_to_view_plane,
    projected_plane_is_visible, projected_plane_scale_factor, resolve_shaded_color,
    resolve_shaded_graphic, resolve_shaded_texture, resolve_shaded_warble, resolve_shaded_weight,
    Camera, CameraProjectedPoint, Cell, CellGroupIntakeBehavior, CellPoint, CellWeight,
    Composition, DataLanes, FacingRotation, GlyphCellProfile, GlyphFontSet, IndexColorClampEffect,
    IndexedColor, SideGraphic, SidedGraphic, SpriteAtlasSet, SpriteColorChannel, SpriteTileRaster,
    WorldPoint, GLYPH_TILE_HEIGHT, GLYPH_TILE_WIDTH,
};
use thaum_renderer_window_surface::GlyphAtlasSceneData;
pub use thaum_renderer_window_surface::{
    run_window_surface_with_dynamic_frame_provider, run_window_surface_with_frame_provider,
    SharedWindowSurfaceScene, SurfacePresentationTransform, SurfaceQuad, SurfaceSize,
    WindowSurfaceConfig, WindowSurfaceFrameContext, WindowSurfaceFrameOutput, WindowSurfaceInput,
    WindowSurfaceScene,
};

/// The render loop's last entered phase, as a readable name — the host
/// watchdog's breadcrumb for naming the exact stage a UI hang stuck in
/// (frame provider, scene upload, texture acquire, record, submit,
/// present) instead of just "the UI stopped".
pub fn render_phase_name() -> &'static str {
    thaum_renderer_window_surface::render_phase_name(thaum_renderer_window_surface::render_phase())
}

mod effect_quads;
mod scene_cache;

use scene_cache::BootSceneCache;

#[cfg(test)]
use effect_quads::cell_clip_size_for_surface;
use effect_quads::{
    cell_clip_size_for_surface_with_dimensions, glyph_cell_to_surface_quad,
    sprite_cell_to_surface_quad, GlyphAtlasPlacement,
};

const CELL_HEIGHT_CLIP_SPACE: f32 = 0.2;
const GLYPH_BINARY_ALPHA_THRESHOLD: u8 = 0x80;
const SPRITE_BINARY_ALPHA_THRESHOLD: u8 = 0x80;

/// `BootConfig::glyph_spriteset_id`'s reserved sentinel value: no sprite
/// batch override, so a cell renders through its typeface's own glyph
/// rasterization only. Never returned by `list_available_glyph_spriteset_ids`
/// (a UI-layer choice, project 04n3fq3e phase-9), so a real spriteset id can
/// never collide with it.
pub const NO_SPRITESET_OVERRIDE_ID: &str = "none";

#[derive(Debug, Clone)]
pub struct BootConfig {
    pub asset_root: PathBuf,
    /// The four-axis file profile reaches boot as three glyph-specific fields:
    /// the cell footprint, named typeface declaration, and named spriteset.
    pub glyph_cell_profile: GlyphCellProfile,
    pub glyph_typeface_id: String,
    pub glyph_spriteset_id: String,
    pub hot_reload: bool,
    pub index_color_clamp: IndexColorClampEffect,
    pub depth_of_field_post_effect: bool,
    pub motion_noise_post_effect: bool,
    pub depth_of_field_minimum_falloff_cells: f32,
    pub fog_span_cells: f32,
    pub surface_cull_bleed_cells: f32,
    pub debug_texture_post_effect: bool,
    pub debug_warble_post_effect: bool,
    pub debug_depth_post_effect: bool,
    pub window: WindowSurfaceConfig,
}

impl Default for BootConfig {
    fn default() -> Self {
        Self {
            asset_root: PathBuf::from("."),
            glyph_cell_profile: GlyphCellProfile::legacy_thaum_mono(),
            glyph_typeface_id: "thaum-mono".to_owned(),
            glyph_spriteset_id: "monothaum-atlas-v3".to_owned(),
            hot_reload: false,
            index_color_clamp: IndexColorClampEffect::default(),
            depth_of_field_post_effect: false,
            motion_noise_post_effect: true,
            depth_of_field_minimum_falloff_cells: 5.0,
            fog_span_cells: 5.0,
            surface_cull_bleed_cells: 2.0,
            debug_texture_post_effect: false,
            debug_warble_post_effect: false,
            debug_depth_post_effect: false,
            window: WindowSurfaceConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BootState {
    pub camera: Camera,
    pub composition: Composition,
    pub data_lanes: DataLanes,
    pub config: BootConfig,
    pub uses_fallback_breath: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GlyphFontSelection {
    typeface_id: String,
    cell_profile: GlyphCellProfile,
    spriteset_id: String,
}

#[derive(Default)]
struct RendererAssetCache {
    glyph_fonts: RefCell<Option<GlyphFontSet>>,
    glyph_selection: RefCell<Option<GlyphFontSelection>>,
    sprite_atlases: RefCell<Option<SpriteAtlasSet>>,
}

impl RendererAssetCache {
    /// A pure cell-profile nudge (same typeface, same spriteset) refits
    /// already-loaded font faces in memory instead of re-reading font files;
    /// a typeface or spriteset change always does a full reload (project
    /// 04n3fq3e phase-9: a live width/height drag must not re-read files
    /// every frame).
    fn ensure_glyph_fonts(
        &self,
        asset_root: &Path,
        selection: GlyphFontSelection,
        hot_reload: bool,
    ) -> Result<()> {
        let previous = self.glyph_selection.borrow().clone();
        let already_loaded = self.glyph_fonts.borrow().is_some();
        let identity_changed = previous.as_ref().is_none_or(|previous| {
            previous.typeface_id != selection.typeface_id
                || previous.spriteset_id != selection.spriteset_id
        });
        let profile_only_changed = !identity_changed
            && previous
                .as_ref()
                .is_some_and(|previous| previous.cell_profile != selection.cell_profile);

        if hot_reload || identity_changed || !already_loaded {
            let spriteset_id = (selection.spriteset_id != NO_SPRITESET_OVERRIDE_ID)
                .then(|| selection.spriteset_id.as_str());
            let loaded = GlyphFontSet::load_selected_from_asset_root(
                asset_root,
                &selection.typeface_id,
                selection.cell_profile,
                spriteset_id,
            )
            .map_err(anyhow::Error::msg)?;
            *self.glyph_fonts.borrow_mut() = Some(loaded);
            *self.glyph_selection.borrow_mut() = Some(selection);
        } else if profile_only_changed {
            let refit = self
                .glyph_fonts
                .borrow()
                .as_ref()
                .map(|fonts| fonts.with_cell_profile(selection.cell_profile));
            if let Some(refit) = refit {
                *self.glyph_fonts.borrow_mut() = Some(refit);
            }
            *self.glyph_selection.borrow_mut() = Some(selection);
        }
        Ok(())
    }

    fn glyph_fonts(&self) -> Ref<'_, Option<GlyphFontSet>> {
        self.glyph_fonts.borrow()
    }

    fn ensure_sprite_atlases(&self, asset_root: &Path, hot_reload: bool) {
        let already_loaded = self.sprite_atlases.borrow().is_some();
        if hot_reload || !already_loaded {
            *self.sprite_atlases.borrow_mut() =
                Some(SpriteAtlasSet::load_from_asset_root(asset_root));
        }
    }

    fn sprite_atlases(&self) -> RefMut<'_, Option<SpriteAtlasSet>> {
        self.sprite_atlases.borrow_mut()
    }
}

#[derive(Debug, Clone)]
struct ProjectedBootCell {
    world: WorldPoint,
    projected: CameraProjectedPoint,
    cell: Cell,
    applies_presentation_transform: bool,
}

#[derive(Debug, Clone)]
struct ProjectedBootPlane {
    plane: i32,
    cells: Vec<ProjectedBootCell>,
}

pub fn boot_renderer(config: BootConfig) -> Result<BootState> {
    boot_renderer_with_data_lanes(config, DataLanes::default())
}

pub fn boot_renderer_with_data_lanes(
    config: BootConfig,
    data_lanes: DataLanes,
) -> Result<BootState> {
    let uses_fallback_breath = !data_lanes.has_breath();

    Ok(BootState {
        camera: Camera::default(),
        composition: Composition::default(),
        data_lanes: resolve_boot_data_lanes(data_lanes),
        config,
        uses_fallback_breath,
    })
}

fn resolve_boot_data_lanes(mut data_lanes: DataLanes) -> DataLanes {
    data_lanes.set_fallback_breath_if_unset(FallbackBreathClock::default().current());
    data_lanes
}

pub fn run_renderer_window(config: BootConfig) -> Result<()> {
    let state = boot_renderer(config)?;
    run_renderer_window_with_state(state)
}

pub fn run_renderer_window_with_state(state: BootState) -> Result<()> {
    run_renderer_window_with_state_frame_provider(state, |_, _| Ok(()))
}

pub fn run_renderer_window_with_state_frame_provider(
    state: BootState,
    mut frame_provider: impl FnMut(&mut BootState, &WindowSurfaceFrameContext) -> Result<()> + 'static,
) -> Result<()> {
    let mut frame_state = state;
    let mut fallback_breath =
        FallbackBreathClock::new(frame_state.data_lanes.breath().unwrap_or(0));
    let mut last_tick = Instant::now();
    let window_config = frame_state.config.window.clone();
    let asset_cache = RendererAssetCache::default();
    let mut scene_cache = BootSceneCache::default();

    run_window_surface_with_dynamic_frame_provider(window_config, move |frame| {
        let now = Instant::now();
        if frame_state.uses_fallback_breath {
            while now.duration_since(last_tick) >= FALLBACK_BREATH_TICK_DURATION {
                fallback_breath.tick();
                last_tick += FALLBACK_BREATH_TICK_DURATION;
            }
            frame_state.data_lanes.set_breath(fallback_breath.current());
        }

        frame_provider(&mut frame_state, &frame)?;
        build_window_surface_scene_for_surface_with_scene_cache(
            &frame_state,
            frame.surface_size,
            &asset_cache,
            &mut scene_cache,
        )
        .map(|(scene, _)| {
            WindowSurfaceFrameOutput::new(scene, frame_state.config.window.internal_render_scale)
                .with_presentation_transform(SurfacePresentationTransform {
                    basis: frame_state.camera.presentation_residual_basis(),
                    // Frame interpolation is the old restrained tilt handoff,
                    // not a second projection system. World-depth perspective
                    // was already applied while staging these quads.
                    perspective: 0.0,
                })
        })
    })
}

pub fn build_window_surface_scene(state: &BootState) -> Result<WindowSurfaceScene> {
    build_window_surface_scene_for_surface(state, SurfaceSize::from(&state.config.window))
}

pub fn build_window_surface_scene_for_surface(
    state: &BootState,
    surface_size: SurfaceSize,
) -> Result<WindowSurfaceScene> {
    build_window_surface_scene_for_surface_with_cache(
        state,
        surface_size,
        &RendererAssetCache::default(),
    )
    .map(|(scene, _)| scene)
}

/// Scene build routed through a [`BootSceneCache`]: fingerprint hit returns
/// the cached scene untouched (revision preserved, so `update_scene` also
/// skips the GPU re-upload); miss rebuilds and bumps the revision. Returns
/// whether the scene was rebuilt.
pub fn build_window_surface_scene_for_surface_with_scene_cache(
    state: &BootState,
    surface_size: SurfaceSize,
    asset_cache: &RendererAssetCache,
    scene_cache: &mut BootSceneCache,
) -> Result<(SharedWindowSurfaceScene, bool)> {
    scene_cache.build_or_reuse(state, surface_size, || {
        build_window_surface_scene_for_surface_with_cache(state, surface_size, asset_cache)
            .map(|(scene, _)| scene)
    })
}

/// The camera-zoom-adjusted cell clip size used to render `state`'s
/// composition for a given surface size. A consumer converting a clip-space
/// cursor/click position into a world/cell coordinate (via
/// `thaum_renderer_domain::remap_surface_units_to_active_plane_world`) must
/// use this same value so hit-testing agrees with what was actually drawn.
pub fn cell_clip_size_for_state(state: &BootState, surface_size: SurfaceSize) -> [f32; 2] {
    let profile = state.config.glyph_cell_profile;
    let base =
        cell_clip_size_for_surface_with_dimensions(surface_size, profile.width(), profile.height());
    [base[0] * state.camera.zoom, base[1] * state.camera.zoom]
}

fn build_window_surface_scene_for_surface_with_cache(
    state: &BootState,
    surface_size: SurfaceSize,
    asset_cache: &RendererAssetCache,
) -> Result<(WindowSurfaceScene, bool)> {
    let visible_stack = thaum_renderer_domain::visible_plane_stack_for_camera(state.camera);
    let fog_nearest_depth_code = encode_relative_depth_to_post_effect_bus(visible_stack.min_plane);
    let fog_farthest_depth_code = encode_relative_depth_to_post_effect_bus(visible_stack.max_plane);
    let mut scene = WindowSurfaceScene {
        texture_breath: state.data_lanes.breath().unwrap_or(0),
        depth_of_field_enabled: state.config.depth_of_field_post_effect,
        motion_noise_enabled: state.config.motion_noise_post_effect,
        indexed_color_enabled: state.config.index_color_clamp.is_active(),
        indexed_color_palette: state.config.index_color_clamp.palette.clone(),
        depth_of_field_minimum_falloff_cells: state.config.depth_of_field_minimum_falloff_cells,
        fog_span_cells: 0.0,
        fog_nearest_depth_code,
        fog_farthest_depth_code,
        background_color: [
            state.config.window.clear_color[0] as f32,
            state.config.window.clear_color[1] as f32,
            state.config.window.clear_color[2] as f32,
            state.config.window.clear_color[3] as f32,
        ],
        ..WindowSurfaceScene::default()
    };
    if composition_contains_visible_glyphs(&state.composition) {
        asset_cache.ensure_glyph_fonts(
            &state.config.asset_root,
            GlyphFontSelection {
                typeface_id: state.config.glyph_typeface_id.clone(),
                cell_profile: state.config.glyph_cell_profile,
                spriteset_id: state.config.glyph_spriteset_id.clone(),
            },
            state.config.hot_reload,
        )?;
    }
    if composition_contains_visible_sprites(&state.composition) {
        asset_cache.ensure_sprite_atlases(&state.config.asset_root, state.config.hot_reload);
    }
    let glyph_fonts_borrow = asset_cache.glyph_fonts();
    let glyph_fonts = glyph_fonts_borrow.as_ref();
    let mut sprite_atlases_borrow = asset_cache.sprite_atlases();
    // Input remapping and scene assembly must derive the footprint from this
    // one BootConfig profile. Reading it back from a cached font set here
    // previously left cursor hit-testing on the legacy 12×16 footprint.
    let cell_clip_size = cell_clip_size_for_state(state, surface_size);

    // One atlas pass over the visible cells: every distinct (glyph, weight)
    // pair becomes one 12×16 tile in the scene's glyph atlas, and each glyph
    // cell emits exactly one whole-cell quad sampling that tile.
    let (glyph_atlas, glyph_placement) = build_glyph_atlas(
        state,
        cell_clip_size,
        glyph_fonts,
        sprite_atlases_borrow.as_mut(),
    )?;
    scene.glyph_atlas = glyph_atlas;

    // Backdrop quads first: screen-locked backdrop groups (see
    // `CellGroup::backdrop`) render behind every depth plane, so their
    // content sits behind all rendered characters regardless of depth.
    for projected_cell in stage_projected_backdrop_cells(state, cell_clip_size) {
        scene.quads.extend(project_cell_to_surface_quads(
            state.camera,
            projected_cell,
            state.data_lanes,
            sprite_atlases_borrow.as_mut(),
            cell_clip_size,
            &glyph_placement,
        )?);
    }

    for plane in
        group_projected_boot_cells_by_plane(stage_projected_boot_cells(state, cell_clip_size))
    {
        let _plane_index = plane.plane;
        for projected_cell in plane.cells {
            scene.quads.extend(project_cell_to_surface_quads(
                state.camera,
                projected_cell,
                state.data_lanes,
                sprite_atlases_borrow.as_mut(),
                cell_clip_size,
                &glyph_placement,
            )?);
        }
    }

    apply_depth_edge_fade_to_scene(
        &mut scene,
        effective_depth_edge_fade_span_cells(
            state.config.fog_span_cells,
            visible_stack.planes.len(),
        ),
        fog_nearest_depth_code,
        fog_farthest_depth_code,
    );

    if state.config.debug_warble_post_effect {
        apply_debug_warble_post_effect_to_scene(&mut scene);
    }
    if state.config.debug_texture_post_effect {
        apply_debug_texture_post_effect_to_scene(&mut scene);
    }
    if state.config.debug_depth_post_effect {
        apply_debug_depth_post_effect_to_scene(&mut scene);
    }

    dump_atlas_debug_if_requested(&scene);

    Ok((scene, true))
}

/// Temporary debug seam: `THAUM_ATLAS_DEBUG_PATH=path` writes the scene's
/// glyph atlas as a PGM plus one line per quad so atlas sampling bugs can be
/// diagnosed from a live run.
fn dump_atlas_debug_if_requested(scene: &WindowSurfaceScene) {
    let Some(path) = std::env::var_os("THAUM_ATLAS_DEBUG_PATH") else {
        return;
    };
    let Ok(mut out) = std::fs::File::create(&path) else {
        return;
    };
    use std::io::Write;
    let atlas = &scene.glyph_atlas;
    let columns = atlas.columns.max(1) as usize;
    let rows = atlas.rows.max(1) as usize;
    let tile_width = atlas.tile_width.max(1) as usize;
    let tile_height = atlas.tile_height.max(1) as usize;
    let _ = writeln!(
        out,
        "atlas {}x{} tiles={} quads={}",
        columns * tile_width,
        rows * tile_height,
        atlas.tiles.len(),
        scene.quads.len()
    );
    let _ = writeln!(out, "PGM {} {}", columns * tile_width, rows * tile_height);
    let mut image = vec![0u8; columns * rows * tile_width * tile_height];
    for (index, tile) in atlas.tiles.iter().enumerate() {
        let column = index % columns;
        let row = index / columns;
        for tile_row in 0..tile_height {
            let destination =
                (row * tile_height + tile_row) * columns * tile_width + column * tile_width;
            let source = tile_row * tile_width * 4;
            for column in 0..tile_width {
                image[destination + column] = tile.rgba[source + column * 4 + 3];
            }
        }
    }
    let _ = out.write_all(&image);
    for (index, quad) in scene.quads.iter().enumerate() {
        if quad.atlas_uv[0] < 0.0 {
            continue;
        }
        let _ = writeln!(
            out,
            "quad {} center={:?} size={:?} atlas_uv={:?} color={:?} bus={:?}",
            index,
            quad.center,
            quad.size,
            quad.atlas_uv,
            quad.color,
            [
                quad.post_effect_bus.texture_code,
                quad.post_effect_bus.warble_code,
                quad.post_effect_bus.depth_code
            ]
        );
    }
}

fn apply_debug_warble_post_effect_to_scene(scene: &mut WindowSurfaceScene) {
    for quad in &mut scene.quads {
        quad.color =
            apply_debug_warble_post_effect_to_rgba(quad.color, quad.post_effect_bus.warble_code);
    }
}

fn apply_debug_texture_post_effect_to_scene(scene: &mut WindowSurfaceScene) {
    for quad in &mut scene.quads {
        quad.color =
            apply_debug_texture_post_effect_to_rgba(quad.color, quad.post_effect_bus.texture_code);
    }
}

fn apply_debug_depth_post_effect_to_scene(scene: &mut WindowSurfaceScene) {
    for quad in &mut scene.quads {
        quad.color =
            apply_debug_depth_post_effect_to_rgba(quad.color, quad.post_effect_bus.depth_code);
    }
}

fn depth_edge_fade_amount_for_edge(distance_to_edge: f32, fade_span_cells: f32) -> f32 {
    if fade_span_cells <= 0.0 || distance_to_edge < 0.0 {
        return 0.0;
    }

    let span = fade_span_cells.max(1.0);
    if span <= 1.0 {
        return if distance_to_edge == 0.0 { 0.9 } else { 0.0 };
    }

    let normalized = ((span - 1.0 - distance_to_edge) / (span - 1.0)).clamp(0.0, 1.0);
    match normalized {
        n if n <= 0.0 => 0.0,
        n if n >= 1.0 => 0.9,
        n => {
            let anchors = [0.1_f32, 0.3, 0.6, 0.8, 0.9];
            let scaled = n * 4.0;
            let low_index = scaled.floor() as usize;
            let high_index = (low_index + 1).min(4);
            let local_t = scaled.fract();
            anchors[low_index] + (anchors[high_index] - anchors[low_index]) * local_t
        }
    }
}

fn effective_depth_edge_fade_span_cells(
    base_fade_span_cells: f32,
    visible_plane_count: usize,
) -> f32 {
    match visible_plane_count {
        0..=2 => 0.0,
        3 => base_fade_span_cells * (1.0 / 3.0),
        4 => base_fade_span_cells * (2.0 / 3.0),
        _ => base_fade_span_cells,
    }
}

fn apply_depth_edge_fade_to_scene(
    scene: &mut WindowSurfaceScene,
    fade_span_cells: f32,
    nearest_depth_code: u8,
    farthest_depth_code: u8,
) {
    for quad in &mut scene.quads {
        let depth_code = quad.post_effect_bus.depth_code;
        let distance_to_near_edge = depth_code as f32 - nearest_depth_code as f32;
        let distance_to_far_edge = farthest_depth_code as f32 - depth_code as f32;
        let fade_amount =
            depth_edge_fade_amount_for_edge(distance_to_near_edge, fade_span_cells).max(
                depth_edge_fade_amount_for_edge(distance_to_far_edge, fade_span_cells),
            );
        quad.color[3] *= 1.0 - fade_amount;
    }
}

fn composition_contains_visible_glyphs(composition: &Composition) -> bool {
    composition
        .groups
        .iter()
        .flat_map(|group| group.iter_cells())
        .any(|cell| cell.graphic.glyph_char().is_some())
}

fn composition_contains_visible_sprites(composition: &Composition) -> bool {
    composition
        .groups
        .iter()
        .flat_map(|group| group.iter_cells())
        .any(|cell| graphic_needs_sprite_atlas(&cell.graphic))
}

/// Sprite-backed looks need the atlas set loaded: direct Sprite cells, and
/// Sided cells whose declared side looks can win as a Sprite. Sided
/// resolution happens later at staging, so a Sprite-only pre-check misses
/// them and staging's first sprite raster panics with no atlases loaded.
fn graphic_needs_sprite_atlas(graphic: &thaum_renderer_domain::CellGraphic) -> bool {
    match graphic {
        thaum_renderer_domain::CellGraphic::Sprite(_) => true,
        thaum_renderer_domain::CellGraphic::Sided(sided) => sided_declares_sprite(sided),
        _ => false,
    }
}

/// A Sided declaration can resolve to a Sprite whenever any declared look
/// (base, facing tier, or orientation tier) is a Sprite. `same-as` aliases
/// need no check of their own: a missing alias target resolves to no side,
/// and a present target is itself a declared look that this scan covers.
fn sided_declares_sprite(sided: &SidedGraphic) -> bool {
    let look_is_sprite = |look: &SideGraphic| matches!(look, SideGraphic::Sprite(_));
    sided.base().is_some_and(look_is_sprite)
        || sided
            .facing_variant_map()
            .values()
            .any(|variant| matches!(variant, thaum_renderer_domain::FacingVariant::Look(look) if look_is_sprite(look)))
        || sided
            .orientation_variant_map()
            .values()
            .any(|variant| matches!(variant, thaum_renderer_domain::OrientationVariant::Look(look) if look_is_sprite(look)))
}

fn project_cell_to_surface_quads(
    camera: Camera,
    projected_cell: ProjectedBootCell,
    data_lanes: DataLanes,
    sprite_atlases: Option<&mut SpriteAtlasSet>,
    cell_clip_size: [f32; 2],
    glyph_placement: &GlyphAtlasPlacement,
) -> Result<Vec<SurfaceQuad>> {
    if !projected_cell.cell.graphic.is_visible() {
        return Ok(Vec::new());
    }

    let projected_cell_clip_size =
        projected_cell_clip_size_for_surface(camera, projected_cell.projected, cell_clip_size);
    let cell_center = projected_cell_center_for_surface(projected_cell.projected, cell_clip_size);
    let shaded_graphic = resolve_shaded_graphic(
        projected_cell.cell.graphic.clone(),
        &projected_cell.cell.shader_stack,
        projected_cell.world,
        data_lanes,
    );
    if !shaded_graphic.is_visible() {
        return Ok(Vec::new());
    }
    let shaded_weight = resolve_shaded_weight(
        projected_cell.cell.weight,
        &projected_cell.cell.shader_stack,
        projected_cell.world,
        data_lanes,
        // TODO(project 04n3fq3e phase-7): source from the active resolved
        // typeface's native weight count instead of this literal.
        3,
    );
    let shaded_texture = resolve_shaded_texture(
        projected_cell.cell.texture,
        &projected_cell.cell.shader_stack,
        projected_cell.world,
        data_lanes,
    );
    let shaded_warble = resolve_shaded_warble(
        projected_cell.cell.warble,
        &projected_cell.cell.shader_stack,
        projected_cell.world,
        data_lanes,
    );
    let depth_code = encode_relative_depth_to_post_effect_bus(projected_cell.projected.plane);
    let gate_id = post_effect_gate_id_for_world_point(projected_cell.world);

    if let Some(glyph) = shaded_graphic.glyph_char() {
        // One whole-cell quad sampling the glyph atlas; coverage is applied in
        // the quad-pass fragment shader. No per-texel quads, no ring quads.
        let mut quad = glyph_cell_to_surface_quad(
            glyph_placement,
            glyph,
            shaded_weight.as_index() as u32,
            cell_center,
            projected_cell_clip_size,
            layer_visualizer_tint(
                camera.layer_visualizer,
                projected_cell.projected.plane,
                resolve_shaded_color(
                    projected_cell.cell.color,
                    SpriteColorChannel::A,
                    IndexedColor::Material(thaum_renderer_domain::ColorBand::MediumLight),
                    &projected_cell.cell.shader_stack,
                ),
            ),
            shaded_texture,
            shaded_warble,
            depth_code,
            gate_id,
            projected_cell.world,
        )?;
        quad.presentation_transform = projected_cell.applies_presentation_transform;
        return Ok(vec![quad]);
    }

    if let Some(sprite) = shaded_graphic.sprite() {
        let sprite_atlases =
            sprite_atlases.context("visible sprite cells require loaded sprite atlases")?;
        let raster = sprite_atlases
            .rasterize_single_sprite_tile(
                sprite.atlas_relative_path(),
                shaded_weight,
                projected_cell.cell.color,
                &projected_cell.cell.shader_stack,
            )
            .map_err(anyhow::Error::msg)?;
        let mut rgba = sprite_raster_to_atlas_rgba(
            &raster,
            SPRITE_BINARY_ALPHA_THRESHOLD,
            glyph_placement.data.tile_width.max(1) as usize,
            glyph_placement.data.tile_height.max(1) as usize,
        );
        tint_rgba_bytes_with_layer_visualizer(
            &mut rgba,
            camera.layer_visualizer,
            projected_cell.projected.plane,
        );
        let mut quad = sprite_cell_to_surface_quad(
            glyph_placement,
            &rgba,
            cell_center,
            projected_cell_clip_size,
            shaded_texture,
            shaded_warble,
            depth_code,
            gate_id,
            projected_cell.world,
        )?;
        quad.presentation_transform = projected_cell.applies_presentation_transform;
        return Ok(vec![quad]);
    }

    Ok(Vec::new())
}

fn projected_cell_intersects_surface(
    camera: Camera,
    projected: CameraProjectedPoint,
    cell_clip_size: [f32; 2],
    bleed_cells: f32,
) -> bool {
    let projected_cell_clip_size =
        projected_cell_clip_size_for_surface(camera, projected, cell_clip_size);
    let cell_center = projected_cell_center_for_surface(projected, cell_clip_size);
    let half_width = projected_cell_clip_size[0] * 0.5;
    let half_height = projected_cell_clip_size[1] * 0.5;
    let bleed_width = projected_cell_clip_size[0] * bleed_cells.max(0.0);
    let bleed_height = projected_cell_clip_size[1] * bleed_cells.max(0.0);

    cell_center[0] + half_width >= -1.0 - bleed_width
        && cell_center[0] - half_width <= 1.0 + bleed_width
        && cell_center[1] + half_height >= -1.0 - bleed_height
        && cell_center[1] - half_height <= 1.0 + bleed_height
}

fn stage_projected_boot_cells(
    state: &BootState,
    cell_clip_size: [f32; 2],
) -> Vec<ProjectedBootCell> {
    stage_projected_boot_cells_with_backdrop(state, cell_clip_size, false)
}

/// Stages only backdrop groups (see `CellGroup::backdrop`): screen-locked
/// Flat2d groups whose quads render before every depth plane, so their
/// content sits behind all rendered characters regardless of depth. The
/// projection is the screen-locked HUD path and the projected plane stays
/// the focus plane, so backdrop cells keep full plane-0 cell size (no depth
/// scaling) while still culling against the surface.
fn stage_projected_backdrop_cells(
    state: &BootState,
    cell_clip_size: [f32; 2],
) -> Vec<ProjectedBootCell> {
    stage_projected_boot_cells_with_backdrop(state, cell_clip_size, true)
}

fn stage_projected_boot_cells_with_backdrop(
    state: &BootState,
    cell_clip_size: [f32; 2],
    want_backdrop: bool,
) -> Vec<ProjectedBootCell> {
    // Layered staging (overlap-policy, 2026-09-14): every visible cell from
    // every group stages in pass order. Cells from different groups that
    // share a projected position STACK — later groups paint on top via draw
    // order, with true alpha show-through from the quads beneath. Nothing
    // here overwrites a staged coordinate; cells whose shader hides them
    // this frame simply produce no quads downstream, letting lower layers
    // show through instead of blanking the position.
    let mut staged = Vec::new();

    for group_index in state.composition.pass_order.iter().copied() {
        let group = state
            .composition
            .groups
            .get(group_index)
            .unwrap_or_else(|| {
                panic!("composition pass_order references missing group index {group_index}")
            });
        // Backdrop groups stage through the dedicated backdrop pass only:
        // the plane pipeline must never see them, and the backdrop pass must
        // never see plane groups. Non-Flat2d or non-screen-locked groups
        // ignore the backdrop flag entirely.
        let group_is_backdrop = group.backdrop
            && group.intake_behavior == CellGroupIntakeBehavior::Flat2d
            && state.composition.flat_2d_screen_locked;
        if group_is_backdrop != want_backdrop {
            continue;
        }

        for cell in group.iter_cells() {
            // Sided cells resolve their side look here, at staging time: the
            // relative orientation (cell facing under group facing and the
            // camera) picks the side, and the winning graphic replaces the
            // cell's own graphic. Color and weight stay the cell's own: side
            // declarations are graphic-only. No declared side (or no Sided
            // graphic) leaves the cell as authored.
            let cell = if let Some(sided) = cell.graphic.sided() {
                let relative = FacingRotation::relative_rotation(
                    FacingRotation::from_facing(cell.facing),
                    FacingRotation::from_facing(group.facing),
                    camera_rotation_for_camera(state.camera.swing, state.camera.roll),
                );
                match sided.resolve(relative) {
                    Some(graphic) => cell.clone().apply_side_graphic(graphic),
                    None => cell.clone(),
                }
            } else {
                cell.clone()
            };
            let world = group.world_point_for(cell.position);
            let projected = match group.intake_behavior {
                CellGroupIntakeBehavior::Rotating3d => {
                    project_rotating_3d_world_to_view_plane(state.camera, world)
                }
                CellGroupIntakeBehavior::Flat2d if state.composition.flat_2d_screen_locked => {
                    // Opt-in screen-locked 2D layer: the group origin is a
                    // screen-space offset, not a world anchor, so it always
                    // projects relative to the camera's own focus target (the
                    // active render depth) instead of drifting as the camera
                    // pans between unrelated world anchors.
                    // `hud_pan_offset` is the one thing allowed to move it,
                    // so the 2D layer can be panned on its own.
                    let local = CellPoint {
                        x: group.origin.x + cell.position.x + state.camera.hud_pan_offset.x,
                        y: group.origin.y + cell.position.y + state.camera.hud_pan_offset.y,
                        z: group.origin.z + cell.position.z,
                    };
                    project_flat_2d_world_to_view_plane(
                        state.camera,
                        state.camera.focus_target,
                        local,
                    )
                }
                CellGroupIntakeBehavior::Flat2d => {
                    // Default world-anchored Flat2d: the group origin is a
                    // world anchor, so the content sits at its world position
                    // and drifts naturally with camera pans and swings.
                    project_flat_2d_world_to_view_plane(state.camera, group.origin, cell.position)
                }
            };

            if !projected_plane_is_visible(state.camera, projected.plane)
                || !projected_cell_intersects_surface(
                    state.camera,
                    projected,
                    cell_clip_size,
                    state.config.surface_cull_bleed_cells,
                )
            {
                continue;
            }

            staged.push(ProjectedBootCell {
                world,
                projected,
                cell: cell.clone(),
                applies_presentation_transform: matches!(
                    group.intake_behavior,
                    CellGroupIntakeBehavior::Rotating3d
                ),
            });
        }
    }

    staged
}

fn group_projected_boot_cells_by_plane(
    projected_cells: Vec<ProjectedBootCell>,
) -> Vec<ProjectedBootPlane> {
    let mut grouped = BTreeMap::<i32, Vec<ProjectedBootCell>>::new();

    for projected_cell in projected_cells {
        grouped
            .entry(projected_cell.projected.plane)
            .or_default()
            .push(projected_cell);
    }

    grouped
        .into_iter()
        .rev()
        .map(|(plane, cells)| ProjectedBootPlane { plane, cells })
        .collect()
}

fn projected_cell_clip_size_for_surface(
    camera: Camera,
    projected: CameraProjectedPoint,
    base_cell_clip_size: [f32; 2],
) -> [f32; 2] {
    let scale = projected_plane_scale_factor(camera, projected.plane);

    [
        base_cell_clip_size[0] * scale,
        base_cell_clip_size[1] * scale,
    ]
}

fn projected_cell_center_for_surface(
    projected: CameraProjectedPoint,
    cell_clip_size: [f32; 2],
) -> [f32; 2] {
    [
        projected.u * cell_clip_size[0],
        projected.v * cell_clip_size[1],
    ]
}

/// Collect every distinct visible (glyph, weight) pair on screen and lay the
/// tiles out row-major in the scene atlas. One tile per pair keeps the 12×16
/// typegrid uniform; per-frame rebuild is just a sort plus cached rasters.
fn build_glyph_atlas(
    state: &BootState,
    cell_clip_size: [f32; 2],
    glyph_fonts: Option<&GlyphFontSet>,
    mut sprite_atlases: Option<&mut SpriteAtlasSet>,
) -> Result<(GlyphAtlasSceneData, GlyphAtlasPlacement)> {
    let mut keys = std::collections::BTreeSet::new();
    let mut sprite_tiles = BTreeMap::<Vec<u8>, ()>::new();
    // The atlas covers every visible staged glyph, backdrop cells included:
    // backdrop quads sample the same atlas as plane quads.
    let mut all_staged_cells = stage_projected_boot_cells(state, cell_clip_size);
    all_staged_cells.extend(stage_projected_backdrop_cells(state, cell_clip_size));
    for projected_cell in all_staged_cells {
        if !projected_cell.cell.graphic.is_visible() {
            continue;
        }
        let shaded_graphic = resolve_shaded_graphic(
            projected_cell.cell.graphic.clone(),
            &projected_cell.cell.shader_stack,
            projected_cell.world,
            state.data_lanes,
        );
        if !shaded_graphic.is_visible() {
            continue;
        }
        let max_weight_index = glyph_fonts
            .map(|fonts| {
                fonts
                    .native_weight_count()
                    .saturating_sub(1)
                    .min(u8::MAX as usize) as u8
            })
            .unwrap_or(CellWeight::THREE.as_index() as u8);
        let shaded_weight = resolve_shaded_weight(
            projected_cell.cell.weight,
            &projected_cell.cell.shader_stack,
            projected_cell.world,
            state.data_lanes,
            max_weight_index,
        );
        if let Some(glyph) = shaded_graphic.glyph_char() {
            keys.insert((glyph, shaded_weight));
        } else if let Some(sprite) = shaded_graphic.sprite() {
            let atlases = sprite_atlases.as_deref_mut().context(
                "visible sprite cells require loaded sprite atlases while building the cell atlas",
            )?;
            let raster = atlases
                .rasterize_single_sprite_tile(
                    sprite.atlas_relative_path(),
                    shaded_weight,
                    projected_cell.cell.color,
                    &projected_cell.cell.shader_stack,
                )
                .map_err(anyhow::Error::msg)?;
            let profile = glyph_fonts
                .map(|fonts| fonts.cell_profile())
                .unwrap_or_else(thaum_renderer_domain::GlyphCellProfile::legacy_thaum_mono);
            sprite_tiles.insert(
                sprite_raster_to_atlas_rgba(
                    &raster,
                    SPRITE_BINARY_ALPHA_THRESHOLD,
                    profile.width(),
                    profile.height(),
                ),
                (),
            );
        }
    }

    let tile_count = keys.len() + sprite_tiles.len();
    if tile_count == 0 {
        return Ok((
            GlyphAtlasSceneData::default(),
            GlyphAtlasPlacement::default(),
        ));
    }

    let columns = ((tile_count as f64).sqrt().ceil() as usize).max(1);
    let rows = tile_count.div_ceil(columns).max(1);
    let mut tiles = Vec::with_capacity(tile_count);
    let mut placement = GlyphAtlasPlacement::default();
    for (slot, (glyph, weight)) in keys.into_iter().enumerate() {
        let fonts = glyph_fonts.context("visible glyph cells require loaded glyph fonts")?;
        let raster = fonts.rasterize_glyph_tile(glyph, weight);
        let rgba = raster
            .alpha
            .iter()
            .flat_map(|coverage| {
                [
                    255u8,
                    255u8,
                    255u8,
                    if *coverage >= GLYPH_BINARY_ALPHA_THRESHOLD {
                        255
                    } else {
                        0
                    },
                ]
            })
            .collect::<Vec<u8>>();
        tiles.push(thaum_renderer_window_surface::GlyphAtlasTile {
            glyph: glyph as u32,
            weight_index: weight.as_index() as u32,
            rgba: std::sync::Arc::new(rgba),
        });
        placement
            .slots
            .insert((glyph, weight.as_index() as u32), slot);
    }
    for (sprite_index, (rgba, _)) in sprite_tiles.into_iter().enumerate() {
        let slot = tiles.len();
        tiles.push(thaum_renderer_window_surface::GlyphAtlasTile {
            glyph: u32::MAX - sprite_index as u32,
            weight_index: 0,
            rgba: std::sync::Arc::new(rgba.clone()),
        });
        placement.sprite_slots.insert(rgba, slot);
    }

    let profile = glyph_fonts
        .map(|fonts| fonts.cell_profile())
        .unwrap_or_else(thaum_renderer_domain::GlyphCellProfile::legacy_thaum_mono);
    let atlas = GlyphAtlasSceneData {
        tile_width: profile.width() as u32,
        tile_height: profile.height() as u32,
        columns: columns as u32,
        rows: rows as u32,
        tiles,
    };
    placement.data = atlas.clone();
    Ok((atlas, placement))
}

/// Matches the previous sprite threshold behavior while moving the resolved
/// color field to one atlas tile sampled by a whole-cell quad.
fn sprite_raster_to_atlas_rgba(
    raster: &SpriteTileRaster,
    threshold: u8,
    target_width: usize,
    target_height: usize,
) -> Vec<u8> {
    let source_rgba: Vec<u8> = raster
        .colors
        .iter()
        .flat_map(|color| {
            let Some(color) = color else {
                return [0, 0, 0, 0];
            };
            let alpha = (color[3] * 255.0).round().clamp(0.0, 255.0) as u8;
            if alpha < threshold {
                return [0, 0, 0, 0];
            }
            [
                (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                alpha,
            ]
        })
        .collect();
    stretch_rgba_to_cell_profile(
        &source_rgba,
        raster.width,
        raster.height,
        target_width,
        target_height,
    )
}

/// Tints an already-stretched sprite RGBA buffer under the layer-visualizer
/// profile, pixel by pixel. A fully transparent pixel (alpha 0) is left
/// alone — there is no color there to tint, and tinting it would smuggle a
/// faint background-colored halo into otherwise-empty space.
fn tint_rgba_bytes_with_layer_visualizer(
    rgba: &mut [u8],
    profile: thaum_renderer_domain::LayerVisualizerProfile,
    depth: i32,
) {
    for pixel in rgba.chunks_exact_mut(4) {
        if pixel[3] == 0 {
            continue;
        }
        let color = [
            pixel[0] as f32 / 255.0,
            pixel[1] as f32 / 255.0,
            pixel[2] as f32 / 255.0,
            pixel[3] as f32 / 255.0,
        ];
        let tinted = layer_visualizer_tint(profile, depth, color);
        pixel[0] = (tinted[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[1] = (tinted[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[2] = (tinted[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixel[3] = (tinted[3].clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

/// Stretch the selected sprite raster into the active render-cell footprint.
/// Sprite-ratio mismatch is intentionally valid: unlike proportional glyphs,
/// sprites scale rather than clip.
fn stretch_rgba_to_cell_profile(
    source_rgba: &[u8],
    source_width: usize,
    source_height: usize,
    target_width: usize,
    target_height: usize,
) -> Vec<u8> {
    assert_eq!(source_rgba.len(), source_width * source_height * 4);
    let mut target = vec![0; target_width * target_height * 4];
    for y in 0..target_height {
        let source_y = y * source_height / target_height;
        for x in 0..target_width {
            let source_x = x * source_width / target_width;
            let source_index = (source_y * source_width + source_x) * 4;
            let target_index = (y * target_width + x) * 4;
            target[target_index..target_index + 4]
                .copy_from_slice(&source_rgba[source_index..source_index + 4]);
        }
    }
    target
}

fn post_effect_gate_id_for_world_point(world: WorldPoint) -> u16 {
    let mut hash = 0x811c9dc5u32;

    for coordinate in [world.x, world.y, world.z] {
        for byte in coordinate.to_le_bytes() {
            hash ^= byte as u32;
            hash = hash.wrapping_mul(0x01000193);
        }
    }

    ((hash >> 16) as u16) ^ (hash as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };
    use thaum_renderer_domain::{
        load_sided_declaration, project_world_to_view_plane, CameraRoll, CameraSwing, Cell,
        CellColor, CellFacing, CellGraphic, CellGroup, CellGroupFacing, CellGroupIntakeBehavior,
        CellMaterialId, CellPoint, CellWeight, DataLanes, FacingVariant, LayerVisualizerMode,
        LayerVisualizerProfile, SideGraphic, SidedGraphic, SpriteGraphic,
        CELL_SHADER_LIGHT_MINUS_2, CELL_SHADER_LIGHT_PLUS_2, CELL_SHADER_TEXTURE_SHIMMER,
        CELL_SHADER_VIVID_FLASH, CELL_SHADER_VIVID_FLASH_ALT, CELL_SHADER_WARBLE_DIAGONAL,
        CELL_SHADER_WEIGHT_SIN, VIVID_FLASH_BREATH_PERIOD,
    };

    fn staged_asset_root() -> PathBuf {
        if let Ok(path) = std::env::var("THAUM_RENDERER_ASSET_ROOT") {
            return PathBuf::from(path);
        }

        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../renderer-assets")
    }

    fn test_boot_asset_root(label: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("thaum-renderer-boot-{label}-{unique}"))
    }

    /// Stages a one-weight thaum-mono declaration under `asset_root`, backed
    /// by a real font file copied from the staged repo assets (fontdue needs
    /// valid font bytes, not a placeholder).
    fn stage_single_weight_thaum_mono(asset_root: &Path) {
        let typefaces_dir = asset_root.join("typefaces");
        fs::create_dir_all(&typefaces_dir).unwrap();
        fs::write(
            typefaces_dir.join("thaum-mono.json"),
            r#"{
                "format": "thaum-typeface-declaration",
                "version": 1,
                "spacing": "monospace",
                "weights": ["glyph-fonts/thaum-mono/ThaumMono-W80.ttf"]
            }"#,
        )
        .unwrap();

        let font_dir = asset_root.join("glyph-fonts/thaum-mono");
        fs::create_dir_all(&font_dir).unwrap();
        fs::copy(
            staged_asset_root().join("glyph-fonts/thaum-mono/ThaumMono-W80.ttf"),
            font_dir.join("ThaumMono-W80.ttf"),
        )
        .unwrap();
    }

    #[test]
    fn boot_renderer_seeds_fallback_breath_when_unset() {
        let state = boot_renderer(BootConfig::default()).unwrap();
        assert_eq!(state.data_lanes.breath(), Some(0));
        assert!(state.uses_fallback_breath);
    }

    #[test]
    fn selected_jetbrains_mono_profile_reloads_the_boot_glyph_atlas() {
        // JetBrains Mono is deliberately an external system/user font, never
        // bundled in the repository. Keep ordinary contributor test runs
        // portable while allowing this installed-font proof on its host.
        if !Path::new(
            "/home/j/.local/share/fonts/JetBrainsMono-2.304/fonts/ttf/JetBrainsMono-Regular.ttf",
        )
        .is_file()
        {
            return;
        }
        let state = BootState {
            camera: Camera::default(),
            composition: Composition::ordered(vec![CellGroup::from_cells(
                WorldPoint::origin(),
                [
                    Cell {
                        position: CellPoint { x: 0, y: 0, z: 0 },
                        graphic: CellGraphic::Glyph('J'),
                        weight: CellWeight::ZERO,
                        ..Cell::default()
                    },
                    Cell {
                        position: CellPoint { x: 1, y: 0, z: 0 },
                        graphic: CellGraphic::Glyph('J'),
                        weight: CellWeight::ONE,
                        ..Cell::default()
                    },
                    Cell {
                        position: CellPoint { x: 2, y: 0, z: 0 },
                        graphic: CellGraphic::Glyph('J'),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    },
                    Cell {
                        position: CellPoint { x: 3, y: 0, z: 0 },
                        graphic: CellGraphic::Glyph('J'),
                        weight: CellWeight::THREE,
                        ..Cell::default()
                    },
                ],
            )]),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                glyph_cell_profile: GlyphCellProfile::new(20, 24).unwrap(),
                glyph_typeface_id: "jetbrains-mono".to_owned(),
                glyph_spriteset_id: "monothaum-atlas-v3".to_owned(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert_eq!(scene.glyph_atlas.tile_width, 20);
        assert_eq!(scene.glyph_atlas.tile_height, 24);
        assert_eq!(scene.glyph_atlas.tiles.len(), 4);
        assert_eq!(
            scene
                .glyph_atlas
                .tiles
                .iter()
                .map(|tile| tile.weight_index)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn glyph_cache_reuses_loaded_faces_on_a_cell_profile_only_change() {
        let asset_root = test_boot_asset_root("glyph-cache-profile-nudge");
        stage_single_weight_thaum_mono(&asset_root);

        let cache = RendererAssetCache::default();
        let base_selection = GlyphFontSelection {
            typeface_id: "thaum-mono".to_owned(),
            cell_profile: GlyphCellProfile::legacy_thaum_mono(),
            spriteset_id: "monothaum-atlas-v3".to_owned(),
        };
        cache
            .ensure_glyph_fonts(&asset_root, base_selection.clone(), false)
            .unwrap();

        // Delete the font file a reload would need; a cell-profile-only
        // nudge must never touch it.
        fs::remove_file(asset_root.join("glyph-fonts/thaum-mono/ThaumMono-W80.ttf")).unwrap();

        let nudged_selection = GlyphFontSelection {
            cell_profile: GlyphCellProfile::new(17, 23).unwrap(),
            ..base_selection.clone()
        };
        cache
            .ensure_glyph_fonts(&asset_root, nudged_selection, false)
            .unwrap();
        assert_eq!(
            cache.glyph_fonts().as_ref().unwrap().cell_profile().width(),
            17
        );

        // A spriteset identity change still requires re-resolving the
        // typeface, so it now fails with the font file gone -- proving this
        // really is a distinct, reload-triggering path rather than always
        // reusing the cached set.
        let changed_identity = GlyphFontSelection {
            spriteset_id: "none".to_owned(),
            ..base_selection
        };
        assert!(cache
            .ensure_glyph_fonts(&asset_root, changed_identity, false)
            .is_err());
    }

    #[test]
    fn no_spriteset_override_sentinel_loads_without_a_spriteset_lookup() {
        let asset_root = test_boot_asset_root("glyph-cache-no-spriteset-override");
        stage_single_weight_thaum_mono(&asset_root);

        let cache = RendererAssetCache::default();
        let selection = GlyphFontSelection {
            typeface_id: "thaum-mono".to_owned(),
            cell_profile: GlyphCellProfile::legacy_thaum_mono(),
            spriteset_id: NO_SPRITESET_OVERRIDE_ID.to_owned(),
        };

        cache
            .ensure_glyph_fonts(&asset_root, selection, false)
            .unwrap();

        assert_eq!(
            cache.glyph_fonts().as_ref().unwrap().native_weight_count(),
            1
        );
    }

    #[test]
    fn sprite_cells_emit_one_atlas_quad_even_with_texture_effects() {
        let mut config = BootConfig::default();
        config.asset_root = staged_asset_root();
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Sprite(SpriteGraphic::new("proofs/grass.png")),
                        texture: thaum_renderer_domain::CellTexture::new(1),
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config,
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert_eq!(scene.quads.len(), 1, "no texel or buffer-ring geometry");
        assert_eq!(scene.glyph_atlas.tiles.len(), 1);
        assert!(scene.quads[0].atlas_uv[0] >= 0.0);
    }

    #[test]
    fn stick_declaration_resolves_through_staging_end_to_end() {
        // Load the canonical sample declaration from the asset root, put it
        // on a cell facing the default camera, and stage it: the declaration
        // file becomes runtime side looks with no hand-built wiring.
        let stick = load_sided_declaration(&staged_asset_root().join("sided/stick.json"))
            .expect("sample stick declaration loads");
        let stick_cell = Cell {
            position: CellPoint { x: 0, y: 0, z: 0 },
            facing: CellFacing::NegZ,
            graphic: CellGraphic::Sided(stick),
            // The cell's own color slot assignment: the declaration is
            // graphic-only, so this color survives side resolution.
            color: CellColor::Material(CellMaterialId::GrayScale),
            ..Cell::default()
        };
        let group = CellGroup::from_cells(WorldPoint::origin(), [stick_cell])
            .with_intake_behavior(CellGroupIntakeBehavior::Rotating3d);

        let build_state = |camera: Camera| BootState {
            camera,
            composition: Composition {
                groups: vec![group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        // Upright: the horizontal side shows the standing profile, and the
        // cell's own color slot assignment survives side resolution.
        let staged = stage_projected_boot_cells(&build_state(Camera::default()), cell_clip_size);
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].cell.graphic, CellGraphic::Glyph('┃'));
        assert_eq!(
            staged[0].cell.color,
            CellColor::Material(CellMaterialId::GrayScale)
        );

        // Camera rolled a quarter turn: the stick lies over, so the same
        // cell now stages the lying profile.
        let rolled = build_state(Camera {
            roll: CameraRoll::Deg90,
            ..Camera::default()
        });
        let staged = stage_projected_boot_cells(&rolled, cell_clip_size);
        assert_eq!(staged[0].cell.graphic, CellGraphic::Glyph('━'));
    }

    #[test]
    fn sided_cells_resolve_their_side_graphic_at_staging_time() {
        let sided_cell = Cell {
            position: CellPoint { x: 0, y: 0, z: 0 },
            // Front toward the default camera: relative facing is PosZ, so
            // the PosZ side is the one the viewer sees.
            facing: CellFacing::NegZ,
            graphic: CellGraphic::Sided(SidedGraphic::new().with_facing_variant(
                CellFacing::PosZ,
                FacingVariant::Look(SideGraphic::Glyph('F')),
            )),
            color: CellColor::Flat([1.0, 0.0, 0.0, 1.0]),
            weight: CellWeight::THREE,
            shader_stack: vec![CELL_SHADER_WEIGHT_SIN],
            ..Cell::default()
        };
        let group = CellGroup::from_cells(WorldPoint::origin(), [sided_cell])
            .with_intake_behavior(CellGroupIntakeBehavior::Rotating3d);

        let build_state = |camera: Camera| BootState {
            camera,
            composition: Composition {
                groups: vec![group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        // Default camera (views from North): the relative orientation is the
        // identity, so the PosZ side wins and replaces the cell's graphic.
        // Color, weight, and shader stack stay the cell's own.
        let staged = stage_projected_boot_cells(&build_state(Camera::default()), cell_clip_size);
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].cell.graphic, CellGraphic::Glyph('F'));
        assert_eq!(staged[0].cell.color, CellColor::Flat([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(staged[0].cell.weight, CellWeight::THREE);
        assert_eq!(staged[0].cell.shader_stack, vec![CELL_SHADER_WEIGHT_SIN]);

        // Viewed from East the PosZ side is not facing the camera, and with
        // no base declared the staged cell keeps its (unrenderable) Sided
        // graphic instead of inventing art.
        let from_east = build_state(Camera {
            swing: CameraSwing::PosX,
            ..Camera::default()
        });
        let staged = stage_projected_boot_cells(&from_east, cell_clip_size);
        assert_eq!(staged.len(), 1);
        assert!(staged[0].cell.graphic.sided().is_some());
    }
    #[test]
    fn stage_projected_boot_cells_keeps_flat_2d_modules_screen_locked_across_camera_pan_and_swing()
    {
        let module_group = CellGroup::from_cells(
            WorldPoint { x: 5, y: 2, z: 0 },
            [Cell {
                position: CellPoint { x: 1, y: 1, z: 0 },
                graphic: CellGraphic::Glyph('A'),
                ..Cell::default()
            }],
        )
        .with_intake_behavior(CellGroupIntakeBehavior::Flat2d);

        let build_state = |camera: Camera| BootState {
            camera,
            composition: Composition {
                groups: vec![module_group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: true,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        let at_origin = build_state(Camera::default());
        let panned = build_state(Camera {
            focus_target: WorldPoint {
                x: 40,
                y: -17,
                z: 6,
            },
            ..Camera::default()
        });
        let swung = build_state(Camera {
            focus_target: WorldPoint {
                x: 40,
                y: -17,
                z: 6,
            },
            swing: CameraSwing::PosX,
            ..Camera::default()
        });

        let origin_staged = stage_projected_boot_cells(&at_origin, cell_clip_size);
        let panned_staged = stage_projected_boot_cells(&panned, cell_clip_size);
        let swung_staged = stage_projected_boot_cells(&swung, cell_clip_size);

        assert_eq!(origin_staged.len(), 1);
        assert_eq!(origin_staged[0].projected, panned_staged[0].projected);
        assert_eq!(origin_staged[0].projected, swung_staged[0].projected);
        assert_eq!(swung_staged[0].projected.plane, 0);
    }

    #[test]
    fn stage_projected_boot_cells_hud_pan_offset_moves_flat_2d_but_not_rotating_3d_cells() {
        let module_group = CellGroup::from_cells(
            WorldPoint { x: 5, y: 2, z: 0 },
            [Cell {
                position: CellPoint { x: 1, y: 1, z: 0 },
                graphic: CellGraphic::Glyph('A'),
                ..Cell::default()
            }],
        )
        .with_intake_behavior(CellGroupIntakeBehavior::Flat2d);
        let scene_group = CellGroup::from_cells(
            WorldPoint { x: 1, y: 1, z: 0 },
            [Cell {
                position: CellPoint { x: 1, y: 1, z: 0 },
                graphic: CellGraphic::Glyph('B'),
                ..Cell::default()
            }],
        );

        let build_state = |camera: Camera| BootState {
            camera,
            composition: Composition {
                groups: vec![module_group.clone(), scene_group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: true,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        let at_rest = stage_projected_boot_cells(&build_state(Camera::default()), cell_clip_size);
        let panned = stage_projected_boot_cells(
            &build_state(Camera {
                hud_pan_offset: CellPoint { x: 3, y: -2, z: 0 },
                ..Camera::default()
            }),
            cell_clip_size,
        );

        let flat_at_rest = at_rest
            .iter()
            .find(|c| c.cell.graphic == CellGraphic::Glyph('A'))
            .unwrap();
        let flat_panned = panned
            .iter()
            .find(|c| c.cell.graphic == CellGraphic::Glyph('A'))
            .unwrap();
        let scene_at_rest = at_rest
            .iter()
            .find(|c| c.cell.graphic == CellGraphic::Glyph('B'))
            .unwrap();
        let scene_panned = panned
            .iter()
            .find(|c| c.cell.graphic == CellGraphic::Glyph('B'))
            .unwrap();

        assert_eq!(flat_panned.projected.u, flat_at_rest.projected.u + 3.0);
        assert_eq!(flat_panned.projected.v, flat_at_rest.projected.v - 2.0);
        assert_eq!(scene_panned.projected, scene_at_rest.projected);
    }

    #[test]
    fn stage_projected_boot_cells_default_flat_2d_is_world_anchored() {
        // Without the screen-lock opt-in, Flat2d groups are world-anchored:
        // panning the camera moves the Flat2d content across the screen just
        // like any other world content (the repo-space viewer's default).
        let module_group = CellGroup::from_cells(
            WorldPoint { x: 5, y: 2, z: 0 },
            [Cell {
                position: CellPoint { x: 1, y: 1, z: 0 },
                graphic: CellGraphic::Glyph('A'),
                ..Cell::default()
            }],
        )
        .with_intake_behavior(CellGroupIntakeBehavior::Flat2d);

        let build_state = |camera: Camera| BootState {
            camera,
            composition: Composition {
                groups: vec![module_group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        let at_origin = stage_projected_boot_cells(&build_state(Camera::default()), cell_clip_size);
        let panned = stage_projected_boot_cells(
            &build_state(Camera {
                focus_target: WorldPoint { x: 3, y: 1, z: 2 },
                ..Camera::default()
            }),
            cell_clip_size,
        );

        assert_eq!(at_origin.len(), 1);
        assert_eq!(panned.len(), 1);
        assert_ne!(panned[0].projected, at_origin[0].projected);
        // The anchor sits behind the focus plane after the pan, so the Flat2d
        // content rides the world's plane spread too.
        assert_ne!(panned[0].projected.plane, at_origin[0].projected.plane);
    }

    #[test]
    fn stage_projected_boot_cells_stages_flash_layers_in_pass_order() {
        // Document cell, then the two flash halves above it. Layered staging
        // keeps every layer present in pass order every frame; which layer
        // actually produces quads is quad-time visibility (a flash half in
        // its off phase yields no quads, so the layers beneath show through
        // — no blank state).
        let scene_group = CellGroup::from_cells(
            WorldPoint::origin(),
            [Cell {
                position: CellPoint::origin(),
                graphic: CellGraphic::Glyph('S'),
                ..Cell::default()
            }],
        );
        let alt_group = CellGroup::from_cells(
            WorldPoint::origin(),
            [Cell {
                position: CellPoint::origin(),
                graphic: CellGraphic::Glyph('V'),
                shader_stack: vec![CELL_SHADER_VIVID_FLASH_ALT],
                ..Cell::default()
            }],
        );
        let flash_group = CellGroup::from_cells(
            WorldPoint::origin(),
            [Cell {
                position: CellPoint::origin(),
                graphic: CellGraphic::Glyph('F'),
                shader_stack: vec![CELL_SHADER_VIVID_FLASH],
                ..Cell::default()
            }],
        );
        let build_state = |data_lanes: DataLanes| BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![scene_group.clone(), alt_group.clone(), flash_group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes,
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        // Every phase stages all three layers, document cell at the bottom,
        // last-pass flash half on top.
        let lit = stage_projected_boot_cells(
            &build_state(DataLanes::with_breath(VIVID_FLASH_BREATH_PERIOD)),
            cell_clip_size,
        );
        assert_eq!(lit.len(), 3);
        assert_eq!(lit[0].cell.graphic, CellGraphic::Glyph('S'));
        assert_eq!(lit[1].cell.graphic, CellGraphic::Glyph('V'));
        assert_eq!(lit[2].cell.graphic, CellGraphic::Glyph('F'));

        // Off half: same three layers; the FLASH half produces no quads this
        // frame, so the ALT half beneath it is what renders.
        let off =
            stage_projected_boot_cells(&build_state(DataLanes::with_breath(0)), cell_clip_size);
        assert_eq!(off.len(), 3);
        assert_eq!(off[1].cell.graphic, CellGraphic::Glyph('V'));
        assert_eq!(off[2].cell.graphic, CellGraphic::Glyph('F'));

        // Off half with an empty ALT half: the document cell shows through.
        let empty_alt_group = CellGroup::from_cells(
            WorldPoint::origin(),
            [Cell {
                position: CellPoint::origin(),
                graphic: CellGraphic::None,
                shader_stack: vec![CELL_SHADER_VIVID_FLASH_ALT],
                ..Cell::default()
            }],
        );
        let reveal_state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![scene_group.clone(), empty_alt_group, flash_group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::with_breath(0),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let revealed = stage_projected_boot_cells(&reveal_state, cell_clip_size);
        // All layers still stage with the empty ALT half in the middle; the
        // document cell is what produces quads this frame.
        assert_eq!(revealed.len(), 3);
        assert_eq!(revealed[0].cell.graphic, CellGraphic::Glyph('S'));
        assert_eq!(revealed[1].cell.graphic, CellGraphic::None);
        assert_eq!(revealed[2].cell.graphic, CellGraphic::Glyph('F'));
    }

    #[test]
    fn stage_projected_boot_cells_stacks_rotating_3d_and_flat_2d_at_the_same_projection() {
        let scene_group = CellGroup::from_cells(
            WorldPoint::origin(),
            [Cell {
                position: CellPoint::origin(),
                graphic: CellGraphic::Glyph('S'),
                ..Cell::default()
            }],
        );
        let module_group = CellGroup::from_cells(
            WorldPoint::origin(),
            [Cell {
                position: CellPoint::origin(),
                graphic: CellGraphic::Glyph('M'),
                ..Cell::default()
            }],
        )
        .with_intake_behavior(CellGroupIntakeBehavior::Flat2d);
        let build_state = |camera: Camera| BootState {
            camera,
            composition: Composition {
                groups: vec![scene_group.clone(), module_group.clone()],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: true,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };
        let cell_clip_size =
            cell_clip_size_for_surface(SurfaceSize::from(&BootConfig::default().window));

        let overlapping =
            stage_projected_boot_cells(&build_state(Camera::default()), cell_clip_size);
        let separated = stage_projected_boot_cells(
            &build_state(Camera {
                hud_pan_offset: CellPoint { x: 2, y: 0, z: 0 },
                ..Camera::default()
            }),
            cell_clip_size,
        );

        // Same projection: both layers stage, flat 2d module on top of the
        // rotating 3d scene cell (pass order).
        assert_eq!(overlapping.len(), 2);
        assert_eq!(overlapping[0].cell.graphic, CellGraphic::Glyph('S'));
        assert_eq!(overlapping[1].cell.graphic, CellGraphic::Glyph('M'));
        assert_eq!(separated.len(), 2);
        assert!(separated
            .iter()
            .any(|cell| cell.cell.graphic == CellGraphic::Glyph('M')));
        assert!(separated
            .iter()
            .any(|cell| cell.cell.graphic == CellGraphic::Glyph('S')));
    }

    #[test]
    fn boot_renderer_preserves_app_provided_breath_on_boot() {
        let state =
            boot_renderer_with_data_lanes(BootConfig::default(), DataLanes::with_breath(37))
                .unwrap();

        assert_eq!(state.data_lanes.breath(), Some(37));
        assert!(!state.uses_fallback_breath);
    }

    #[test]
    fn stage_projected_boot_cells_keeps_projected_plane_truth() {
        let state = BootState {
            camera: Camera {
                focus_target: WorldPoint { x: 1, y: 0, z: 0 },
                swing: CameraSwing::PosX,
                ..Camera::default()
            },
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [
                        Cell {
                            position: CellPoint { x: 0, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('A'),
                            ..Cell::default()
                        },
                        Cell {
                            position: CellPoint { x: 3, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('B'),
                            ..Cell::default()
                        },
                    ],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };

        let staged = stage_projected_boot_cells(
            &state,
            cell_clip_size_for_surface(SurfaceSize::from(&state.config.window)),
        );
        assert_eq!(staged.len(), 2);
        assert_eq!(staged[0].projected.plane, -1);
        assert_eq!(staged[1].projected.plane, 2);
    }

    #[test]
    fn stage_projected_boot_cells_filters_planes_outside_camera_window() {
        let state = BootState {
            camera: Camera {
                visible_plane_radius: 1,
                ..Camera::default()
            },
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [
                        Cell {
                            position: CellPoint { x: 0, y: 0, z: -2 },
                            graphic: CellGraphic::Glyph('A'),
                            ..Cell::default()
                        },
                        Cell {
                            position: CellPoint { x: 0, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('B'),
                            ..Cell::default()
                        },
                        Cell {
                            position: CellPoint { x: 0, y: 0, z: 2 },
                            graphic: CellGraphic::Glyph('C'),
                            ..Cell::default()
                        },
                    ],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };

        let staged = stage_projected_boot_cells(
            &state,
            cell_clip_size_for_surface(SurfaceSize::from(&state.config.window)),
        );
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].projected.plane, 0);
    }

    #[test]
    fn stage_projected_boot_cells_filters_cells_outside_surface_xy_bounds() {
        let mut config = BootConfig::default();
        config.window.width = 1280;
        config.window.height = 720;
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [
                        Cell {
                            position: CellPoint { x: 0, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('A'),
                            ..Cell::default()
                        },
                        Cell {
                            position: CellPoint { x: 30, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('B'),
                            ..Cell::default()
                        },
                    ],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config,
            uses_fallback_breath: false,
        };

        let staged = stage_projected_boot_cells(
            &state,
            cell_clip_size_for_surface(SurfaceSize::from(&state.config.window)),
        );
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].world, WorldPoint::origin());
    }

    #[test]
    fn build_window_surface_scene_for_surface_uses_live_surface_size_for_xy_culling() {
        let mut config = BootConfig::default();
        config.window.width = 1280;
        config.window.height = 720;
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [
                        Cell {
                            position: CellPoint { x: 0, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('A'),
                            ..Cell::default()
                        },
                        Cell {
                            position: CellPoint { x: 10, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('B'),
                            ..Cell::default()
                        },
                    ],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config,
            uses_fallback_breath: false,
        };

        let wide_staged = stage_projected_boot_cells(
            &state,
            cell_clip_size_for_surface(SurfaceSize {
                width: 1280,
                height: 720,
            }),
        );
        let narrow_staged = stage_projected_boot_cells(
            &state,
            cell_clip_size_for_surface(SurfaceSize {
                width: 640,
                height: 720,
            }),
        );

        assert!(wide_staged.len() > narrow_staged.len());
    }

    #[test]
    fn effective_depth_edge_fade_turns_off_for_tiny_plane_counts() {
        assert_eq!(effective_depth_edge_fade_span_cells(5.0, 1), 0.0);
        assert_eq!(effective_depth_edge_fade_span_cells(5.0, 2), 0.0);
        assert!((effective_depth_edge_fade_span_cells(5.0, 3) - (5.0 / 3.0)).abs() < 0.0001);
        assert!((effective_depth_edge_fade_span_cells(5.0, 4) - (10.0 / 3.0)).abs() < 0.0001);
        assert_eq!(effective_depth_edge_fade_span_cells(5.0, 5), 5.0);
    }

    #[test]
    fn group_projected_boot_cells_by_plane_orders_far_planes_before_near_planes() {
        let grouped = group_projected_boot_cells_by_plane(vec![
            ProjectedBootCell {
                world: WorldPoint { x: 3, y: 0, z: 0 },
                projected: CameraProjectedPoint {
                    u: 3.5,
                    v: -0.5,
                    plane: 1,
                },
                cell: Cell {
                    graphic: CellGraphic::Glyph('C'),
                    ..Cell::default()
                },
                applies_presentation_transform: true,
            },
            ProjectedBootCell {
                world: WorldPoint { x: 1, y: 0, z: 0 },
                projected: CameraProjectedPoint {
                    u: -1.0,
                    v: 0.0,
                    plane: -2,
                },
                cell: Cell {
                    graphic: CellGraphic::Glyph('A'),
                    ..Cell::default()
                },
                applies_presentation_transform: true,
            },
            ProjectedBootCell {
                world: WorldPoint { x: 4, y: 1, z: 0 },
                projected: CameraProjectedPoint {
                    u: 4.5,
                    v: 0.5,
                    plane: 1,
                },
                cell: Cell {
                    graphic: CellGraphic::Glyph('D'),
                    ..Cell::default()
                },
                applies_presentation_transform: true,
            },
        ]);

        assert_eq!(
            grouped.iter().map(|plane| plane.plane).collect::<Vec<_>>(),
            vec![1, -2]
        );
        assert_eq!(grouped[0].cells.len(), 2);
        assert_eq!(grouped[1].cells.len(), 1);
    }

    #[test]
    fn build_window_surface_scene_skips_cells_without_graphics() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        graphic: CellGraphic::None,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig::default(),
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert!(scene.quads.is_empty());
    }

    #[test]
    fn backdrop_groups_render_before_every_depth_plane() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![
                    // A far-plane world cell: if backdrop groups staged
                    // through the plane pipeline, this far plane would draw
                    // before a plane-0 backdrop and cover it.
                    CellGroup::from_cells(
                        WorldPoint::origin(),
                        [Cell {
                            position: CellPoint { x: 0, y: 0, z: 6 },
                            graphic: CellGraphic::Glyph('F'),
                            color: CellColor::Flat([1.0, 0.0, 0.0, 1.0]),
                            ..Cell::default()
                        }],
                    ),
                    // The screen-locked backdrop cell.
                    CellGroup::from_cells(
                        WorldPoint::origin(),
                        [Cell {
                            graphic: CellGraphic::Glyph('B'),
                            color: CellColor::Flat([0.0, 1.0, 0.0, 1.0]),
                            ..Cell::default()
                        }],
                    )
                    .with_intake_behavior(CellGroupIntakeBehavior::Flat2d)
                    .as_backdrop(),
                ],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: true,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert!(scene.quads.len() >= 2);
        // The backdrop quad is the scene's first quad, ahead of the far
        // plane's: green backdrop first, the red far-plane cell after it.
        assert!(scene.quads[0].color[1] > 0.9 && scene.quads[0].color[0] < 0.1);
        assert!(scene.quads[1..]
            .iter()
            .any(|quad| quad.color[0] > 0.9 && quad.color[1] < 0.1));
    }

    #[test]
    fn ratio_mismatched_sprite_rgba_stretches_to_the_active_cell_profile() {
        let source = [255, 0, 0, 255, 0, 0, 255, 255];
        let stretched = stretch_rgba_to_cell_profile(&source, 2, 1, 4, 2);
        assert_eq!(stretched.len(), 4 * 2 * 4);
        for row in stretched.chunks_exact(4 * 4) {
            assert_eq!(&row[0..4], &[255, 0, 0, 255]);
            assert_eq!(&row[4..8], &[255, 0, 0, 255]);
            assert_eq!(&row[8..12], &[0, 0, 255, 255]);
            assert_eq!(&row[12..16], &[0, 0, 255, 255]);
        }
    }

    #[test]
    fn staged_thaum_mono_font_rasterizes_into_a_non_empty_12x16_tile() {
        let fonts = GlyphFontSet::load_from_asset_root(&staged_asset_root()).unwrap();
        let raster = fonts.rasterize_glyph_tile('A', CellWeight::TWO);

        assert_eq!(raster.width, GLYPH_TILE_WIDTH);
        assert_eq!(raster.height, GLYPH_TILE_HEIGHT);
        assert!(raster.coverage_count() > 0);
    }

    #[test]
    fn staged_thaum_mono_tester_glyphs_rasterize_for_all_weights() {
        let fonts = GlyphFontSet::load_from_asset_root(&staged_asset_root()).unwrap();

        for glyph in ['█', '▓', '▒', '░'] {
            for weight in [
                CellWeight::ZERO,
                CellWeight::ONE,
                CellWeight::TWO,
                CellWeight::THREE,
            ] {
                let raster = fonts.rasterize_glyph_tile(glyph, weight);
                assert_eq!(raster.width, GLYPH_TILE_WIDTH);
                assert_eq!(raster.height, GLYPH_TILE_HEIGHT);
                assert!(
                    raster.coverage_count() > 0,
                    "expected non-empty raster for glyph {glyph} at weight {:?}",
                    weight
                );
            }
        }
    }

    #[test]
    fn staged_thaum_mono_weight_variants_change_glyph_coverage() {
        let fonts = GlyphFontSet::load_from_asset_root(&staged_asset_root()).unwrap();
        let coverages = [
            fonts
                .rasterize_glyph_tile('A', CellWeight::ZERO)
                .coverage_count(),
            fonts
                .rasterize_glyph_tile('A', CellWeight::ONE)
                .coverage_count(),
            fonts
                .rasterize_glyph_tile('A', CellWeight::TWO)
                .coverage_count(),
            fonts
                .rasterize_glyph_tile('A', CellWeight::THREE)
                .coverage_count(),
        ];

        assert!(
            coverages.windows(2).any(|pair| pair[0] != pair[1]),
            "expected at least one Thaum Mono weight change to alter glyph coverage; got {coverages:?}"
        );
    }

    #[test]
    fn staged_thaum_mono_block_glyph_uses_most_of_the_12x16_tile() {
        let fonts = GlyphFontSet::load_from_asset_root(&staged_asset_root()).unwrap();
        let raster = fonts.rasterize_glyph_tile('█', CellWeight::TWO);
        let (min_x, min_y, max_x, max_y) = raster.coverage_bounds().unwrap();

        assert!(
            min_x <= 1,
            "expected block glyph to reach near the left edge; got {min_x}"
        );
        assert!(
            min_y <= 1,
            "expected block glyph to reach near the top edge; got {min_y}"
        );
        assert!(
            max_x >= 10,
            "expected block glyph to reach near the right edge; got {max_x}"
        );
        assert!(
            max_y >= 14,
            "expected block glyph to reach near the bottom edge; got {max_y}"
        );
    }

    #[test]
    fn build_window_surface_scene_projects_real_glyph_pixels_relative_to_camera_focus() {
        let state = BootState {
            camera: Camera {
                position: WorldPoint::origin(),
                focus_target: WorldPoint { x: 1, y: 2, z: 0 },
                swing: CameraSwing::PosZ,
                ..Camera::default()
            },
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint { x: 2, y: 4, z: 0 },
                    [Cell {
                        position: CellPoint { x: 1, y: -1, z: 0 },
                        graphic: CellGraphic::Glyph('A'),
                        weight: CellWeight::THREE,
                        color: CellColor::Material(CellMaterialId::GrayScale),
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert!(!scene.quads.is_empty());
        let cell_clip_size = cell_clip_size_for_surface(SurfaceSize::from(&state.config.window));
        // Whole-cell quads remain centered on the projected cell. Their
        // vertical footprint gains one atlas source texel to cover zoomed-out
        // raster seams between typegrid rows.
        let glyph_row_overlap = 1.0 + 1.0 / scene.glyph_atlas.tile_height as f32;
        assert!(scene.quads.iter().all(|quad| {
            quad.size[0] == cell_clip_size[0]
                && quad.size[1] == cell_clip_size[1] * glyph_row_overlap
        }));
        assert!(scene
            .quads
            .iter()
            .all(|quad| quad.center[0] >= 0.12656249 && quad.center[0] <= 0.21093749));
        assert!(scene
            .quads
            .iter()
            .all(|quad| quad.center[1] >= 0.1 && quad.center[1] <= 0.3));
    }

    #[test]
    fn build_window_surface_scene_uses_flat_color_directly_for_real_glyphs() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('@'),
                        color: CellColor::Flat([0.2, 0.4, 0.8, 1.0]),
                        weight: CellWeight::ONE,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert!(!scene.quads.is_empty());
        assert!(scene
            .quads
            .iter()
            .all(|quad| quad.color[0] == 0.2 && quad.color[1] == 0.4 && quad.color[2] == 0.8));
        assert!(scene.quads.iter().all(|quad| quad.color[3] == 1.0));
    }

    #[test]
    fn build_window_surface_scene_uses_medium_light_band_for_material_glyphs() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('#'),
                        color: CellColor::Material(CellMaterialId::GrayScale),
                        weight: CellWeight::ZERO,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert!(!scene.quads.is_empty());
        assert!(scene.quads.iter().all(|quad| {
            quad.color[0] == 0xa8 as f32 / 255.0
                && quad.color[1] == 0xa8 as f32 / 255.0
                && quad.color[2] == 0xa8 as f32 / 255.0
                && quad.color[3] == 1.0
        }));
    }

    #[test]
    fn real_glyph_scene_quads_keep_horizontal_typegrid_metric_with_vertical_row_overlap() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('█'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        assert_eq!(scene.quads.len(), 1);
        let first_quad = scene.quads.first().unwrap();
        // One quad per cell preserves the 12-column horizontal metric, while
        // the vertical extent includes exactly one extra source row of bleed.
        let screen_pixel_width = first_quad.size[0] * state.config.window.width as f32 / 12.0;
        let screen_pixel_height = first_quad.size[1] * state.config.window.height as f32 / 16.0;
        assert!(
            (screen_pixel_height - screen_pixel_width * 17.0 / 16.0).abs() < 0.0001,
            "the 16px glyph tile gains one texel of vertical overlap"
        );
    }

    #[test]
    fn build_window_surface_scene_projects_a_real_cell_through_group_facing_and_composition() {
        let baseline = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };
        let faced = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint { x: 0, y: 0, z: 1 },
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    }],
                )
                .with_facing(CellGroupFacing::PosX)],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let baseline_scene = build_window_surface_scene(&baseline).unwrap();
        let faced_scene = build_window_surface_scene(&faced).unwrap();

        assert_eq!(baseline_scene.quads.len(), faced_scene.quads.len());
        assert!(baseline_scene
            .quads
            .iter()
            .zip(faced_scene.quads.iter())
            .all(|(baseline, faced)| faced.center[0] > baseline.center[0]));
    }

    #[test]
    fn projected_cell_center_for_surface_uses_projection_u_and_v() {
        let camera = Camera {
            focus_target: WorldPoint { x: 1, y: -2, z: 3 },
            swing: CameraSwing::PosX,
            ..Camera::default()
        };
        let world = WorldPoint { x: 4, y: 5, z: -1 };
        let projected = project_world_to_view_plane(camera, world);
        let center = projected_cell_center_for_surface(projected, [0.1, 0.2]);

        assert_eq!(projected.plane, 3);
        assert!(center[0] > 0.05 && center[0] < 0.35);
        assert!(center[1] > 0.3 && center[1] < 1.6);
    }

    #[test]
    fn build_window_surface_scene_projects_world_z_into_visible_screen_offset() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint { x: 0, y: 0, z: 2 },
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('█'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        let mut baseline_state = state.clone();
        if let Some(group) = baseline_state.composition.groups.first_mut() {
            group.origin = WorldPoint::origin();
        }
        let baseline_scene = build_window_surface_scene(&baseline_state).unwrap();

        // World z lands as a visible plane change: the cell center projects
        // identically but the plane's scale factor grows the cell footprint.
        assert_eq!(scene.quads.len(), 1);
        assert_eq!(baseline_scene.quads.len(), 1);
        assert_eq!(scene.quads[0].center, baseline_scene.quads[0].center);
        assert_ne!(scene.quads[0].size, baseline_scene.quads[0].size);
    }

    #[test]
    fn build_window_surface_scene_stacks_exact_world_xyz_overlap_as_layered_quads() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![
                    CellGroup::from_cells(
                        WorldPoint::origin(),
                        [Cell {
                            position: CellPoint::origin(),
                            graphic: CellGraphic::Glyph('█'),
                            color: CellColor::Flat([1.0, 0.0, 0.0, 1.0]),
                            ..Cell::default()
                        }],
                    ),
                    CellGroup::from_cells(
                        WorldPoint { x: -1, y: 0, z: 0 },
                        [Cell {
                            position: CellPoint { x: 1, y: 0, z: 0 },
                            graphic: CellGraphic::Glyph('█'),
                            color: CellColor::Flat([0.0, 1.0, 0.0, 1.0]),
                            ..Cell::default()
                        }],
                    ),
                ],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        // Exact world-xyz overlap layers: both cells reach the scene as
        // whole-cell quads in pass order — red beneath, green on top, the
        // green showing through wherever the red quad lets it.
        assert_eq!(scene.quads.len(), 2);
        assert_eq!(scene.quads[0].color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(scene.quads[1].color, [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn build_window_surface_scene_applies_weight_sin_to_real_glyph_tiles() {
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::ONE,
                        shader_stack: vec![CELL_SHADER_WEIGHT_SIN],
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::with_breath(2),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();
        // Weight sin resolves the cell's weight through the atlas key set: the
        // scene carries one whole-cell quad whose tile is the *shaded* weight.
        assert_eq!(scene.quads.len(), 1);
        assert_eq!(scene.glyph_atlas.tiles.len(), 1);
        let tile = &scene.glyph_atlas.tiles[0];
        assert_eq!(tile.glyph, 'A' as u32);
        assert_eq!(tile.weight_index, CellWeight::TWO.as_index() as u32);
        assert!((scene.quads[0].atlas_uv[0] - tile_slot_u(&scene.glyph_atlas, 0)).abs() < 1e-6);
    }

    fn tile_slot_u(atlas: &GlyphAtlasSceneData, slot: usize) -> f32 {
        let columns = atlas.columns.max(1) as usize;
        let tile_width = atlas.tile_width.max(1) as usize;
        ((slot % columns) * tile_width) as f32 / (columns * tile_width) as f32
    }

    #[test]
    fn build_window_surface_scene_applies_texture_debug_post_effect_to_real_glyph_tiles() {
        let baseline_state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::with_breath(2),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };
        let textured_state = BootState {
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        shader_stack: vec![CELL_SHADER_TEXTURE_SHIMMER],
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            config: BootConfig {
                debug_texture_post_effect: true,
                ..baseline_state.config.clone()
            },
            ..baseline_state.clone()
        };

        let baseline_scene = build_window_surface_scene(&baseline_state).unwrap();
        let textured_scene = build_window_surface_scene(&textured_state).unwrap();

        assert!(textured_scene.quads.len() >= baseline_scene.quads.len());
        assert!(textured_scene
            .quads
            .iter()
            .filter(|quad| quad.color[3] > 0.0)
            .all(|quad| quad.color[0] == 0.0 && quad.color[1] == 0.0 && quad.color[2] == 1.0));
        assert!(textured_scene
            .quads
            .iter()
            .all(|quad| quad.post_effect_bus.texture_code != 0));
    }

    #[test]
    fn build_window_surface_scene_shifts_glyph_color_through_a_light_shader() {
        let build_state = |shader_stack: Vec<u32>| BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Material(CellMaterialId::GrayScale),
                        weight: CellWeight::TWO,
                        shader_stack,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let normal = build_window_surface_scene(&build_state(Vec::new())).unwrap();
        let brighter =
            build_window_surface_scene(&build_state(vec![CELL_SHADER_LIGHT_PLUS_2])).unwrap();
        let darker =
            build_window_surface_scene(&build_state(vec![CELL_SHADER_LIGHT_MINUS_2])).unwrap();

        let lit_quad = |scene: &WindowSurfaceScene| {
            scene
                .quads
                .iter()
                .find(|quad| quad.color[3] > 0.0)
                .expect("the glyph paints at least one visible quad")
                .color
        };
        let normal_color = lit_quad(&normal);
        let brighter_color = lit_quad(&brighter);
        let darker_color = lit_quad(&darker);

        assert!(
            brighter_color[0] > normal_color[0],
            "CELL_SHADER_LIGHT_PLUS_2 should brighten the glyph's material color"
        );
        assert!(
            darker_color[0] < normal_color[0],
            "CELL_SHADER_LIGHT_MINUS_2 should darken the glyph's material color"
        );
    }

    #[test]
    fn build_window_surface_scene_tints_non_focus_depth_cells_under_the_layer_visualizer() {
        let build_state = |group_world: WorldPoint, layer_visualizer: LayerVisualizerProfile| {
            let mut camera = Camera::default();
            camera.layer_visualizer = layer_visualizer;
            BootState {
                camera,
                composition: Composition {
                    groups: vec![CellGroup::from_cells(
                        group_world,
                        [Cell {
                            position: CellPoint::origin(),
                            graphic: CellGraphic::Glyph('A'),
                            color: CellColor::Material(CellMaterialId::GrayScale),
                            weight: CellWeight::TWO,
                            ..Cell::default()
                        }],
                    )],
                    pass_order: Vec::new(),
                    revision: 0,
                    flat_2d_screen_locked: false,
                }
                .with_natural_pass_order(),
                data_lanes: DataLanes::default(),
                config: BootConfig {
                    asset_root: staged_asset_root(),
                    ..BootConfig::default()
                },
                uses_fallback_breath: false,
            }
        };
        let lit_quad = |scene: &WindowSurfaceScene| {
            scene
                .quads
                .iter()
                .find(|quad| quad.color[3] > 0.0)
                .expect("the glyph paints at least one visible quad")
                .color
        };
        let on_profile = LayerVisualizerProfile {
            mode: LayerVisualizerMode::On,
            delta_strength: 0.0,
            background: [1.0, 1.0, 1.0, 1.0],
        };

        let off_focus_plane = WorldPoint { x: 0, y: 0, z: 4 };
        let untinted = lit_quad(
            &build_window_surface_scene(&build_state(
                off_focus_plane,
                LayerVisualizerProfile::default(),
            ))
            .unwrap(),
        );
        let tinted = lit_quad(
            &build_window_surface_scene(&build_state(off_focus_plane, on_profile)).unwrap(),
        );
        assert_ne!(
            tinted, untinted,
            "a non-focus-plane cell must tint toward the background under layer-visualizer On"
        );
        assert!(
            tinted[0] > untinted[0] && tinted[1] > untinted[1] && tinted[2] > untinted[2],
            "tinting toward a white background must brighten every channel"
        );

        let on_focus_plane = WorldPoint::origin();
        let focus_untinted = lit_quad(
            &build_window_surface_scene(&build_state(
                on_focus_plane,
                LayerVisualizerProfile::default(),
            ))
            .unwrap(),
        );
        let focus_still_untinted = lit_quad(
            &build_window_surface_scene(&build_state(on_focus_plane, on_profile)).unwrap(),
        );
        assert_eq!(
            focus_untinted, focus_still_untinted,
            "the focus plane itself must never tint, even under layer-visualizer On"
        );
    }

    #[test]
    fn build_window_surface_scene_emits_texture_footprint_quads_for_textured_glyph_tiles() {
        let baseline_state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::with_breath(2),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };
        let textured_state = BootState {
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        shader_stack: vec![CELL_SHADER_TEXTURE_SHIMMER],
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            ..baseline_state.clone()
        };

        let baseline_scene = build_window_surface_scene(&baseline_state).unwrap();
        let textured_scene = build_window_surface_scene(&textured_state).unwrap();

        // Bus-driven texture needs zero extra geometry: both scenes carry one
        // whole-cell quad per glyph; the textured cell's quad carries its
        // texture code on the bus instead of footprint/ring quads.
        assert_eq!(textured_scene.quads.len(), baseline_scene.quads.len());
        assert_eq!(textured_scene.quads.len(), 1);
        assert_ne!(textured_scene.quads[0].post_effect_bus.texture_code, 0);
        assert_eq!(baseline_scene.quads[0].post_effect_bus.texture_code, 0);
    }

    #[test]
    fn build_window_surface_scene_applies_warble_debug_post_effect_to_real_glyph_tiles() {
        let baseline_state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::with_breath(2),
            config: BootConfig {
                asset_root: staged_asset_root(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };
        let warbled_state = BootState {
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        shader_stack: vec![CELL_SHADER_WARBLE_DIAGONAL],
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            config: BootConfig {
                debug_warble_post_effect: true,
                ..baseline_state.config.clone()
            },
            ..baseline_state.clone()
        };

        let baseline_scene = build_window_surface_scene(&baseline_state).unwrap();
        let warbled_scene = build_window_surface_scene(&warbled_state).unwrap();

        // Warble rides the bus like texture: same one-quad-per-cell geometry,
        // warble code carried per cell, debug recolor still applied per quad.
        assert_eq!(warbled_scene.quads.len(), baseline_scene.quads.len());
        assert_eq!(warbled_scene.quads.len(), 1);
        assert!(warbled_scene
            .quads
            .iter()
            .all(|quad| quad.color[0] == 1.0 && quad.color[1] == 0.0 && quad.color[2] == 0.0));
        assert!(warbled_scene
            .quads
            .iter()
            .all(|quad| quad.post_effect_bus.warble_code != 0));
    }

    #[test]
    fn build_window_surface_scene_applies_index_color_clamp_after_other_post_effects() {
        let palette = vec![[0x20, 0x40, 0x80, 0xff]];
        let state = BootState {
            camera: Camera::default(),
            composition: Composition {
                groups: vec![CellGroup::from_cells(
                    WorldPoint::origin(),
                    [Cell {
                        position: CellPoint::origin(),
                        graphic: CellGraphic::Glyph('A'),
                        color: CellColor::Flat([1.0, 1.0, 1.0, 1.0]),
                        weight: CellWeight::TWO,
                        shader_stack: vec![CELL_SHADER_TEXTURE_SHIMMER],
                        ..Cell::default()
                    }],
                )],
                pass_order: Vec::new(),
                revision: 0,
                flat_2d_screen_locked: false,
            }
            .with_natural_pass_order(),
            data_lanes: DataLanes::with_breath(2),
            config: BootConfig {
                asset_root: staged_asset_root(),
                debug_texture_post_effect: true,
                index_color_clamp: IndexColorClampEffect::new(palette.clone()),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let scene = build_window_surface_scene(&state).unwrap();

        assert!(!scene.quads.is_empty());
        assert!(scene.indexed_color_enabled);
        assert_eq!(scene.indexed_color_palette, palette);
        assert!(scene
            .quads
            .iter()
            .any(|quad| quad.post_effect_bus.texture_code != 0));
    }

    #[test]
    fn build_window_surface_scene_carries_depth_of_field_toggle() {
        let disabled_state = BootState {
            camera: Camera::default(),
            composition: Composition::default(),
            data_lanes: DataLanes::with_breath(0),
            config: BootConfig {
                asset_root: staged_asset_root(),
                depth_of_field_post_effect: false,
                depth_of_field_minimum_falloff_cells: 5.0,
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };
        let enabled_state = BootState {
            config: BootConfig {
                depth_of_field_post_effect: true,
                depth_of_field_minimum_falloff_cells: 7.0,
                ..disabled_state.config.clone()
            },
            ..disabled_state.clone()
        };

        assert!(
            !build_window_surface_scene(&disabled_state)
                .unwrap()
                .depth_of_field_enabled
        );
        assert_eq!(
            build_window_surface_scene(&disabled_state)
                .unwrap()
                .depth_of_field_minimum_falloff_cells,
            5.0
        );
        assert!(
            build_window_surface_scene(&enabled_state)
                .unwrap()
                .depth_of_field_enabled
        );
        assert_eq!(
            build_window_surface_scene(&enabled_state)
                .unwrap()
                .depth_of_field_minimum_falloff_cells,
            7.0
        );
    }

    #[test]
    fn cell_clip_size_compensates_for_wide_surface_aspect_ratio() {
        let clip_size = cell_clip_size_for_surface(SurfaceSize {
            width: 1280,
            height: 720,
        });

        assert_eq!(clip_size[1], CELL_HEIGHT_CLIP_SPACE);
        assert!((clip_size[0] - 0.084375).abs() < 0.0001);
    }

    #[test]
    fn cell_clip_size_for_state_uses_the_active_profile_and_camera_zoom() {
        let surface_size = SurfaceSize {
            width: 1280,
            height: 720,
        };
        let mut state = BootState {
            camera: Camera::default(),
            composition: Composition::default(),
            data_lanes: DataLanes::default(),
            config: BootConfig {
                glyph_cell_profile: GlyphCellProfile::new(20, 24).unwrap(),
                ..BootConfig::default()
            },
            uses_fallback_breath: false,
        };

        let base = cell_clip_size_for_state(&state, surface_size);
        assert_eq!(
            base,
            cell_clip_size_for_surface_with_dimensions(surface_size, 20, 24)
        );
        state.camera.zoom *= 2.0;
        let zoomed = cell_clip_size_for_state(&state, surface_size);

        assert_eq!(zoomed[0], base[0] * 2.0);
        assert_eq!(zoomed[1], base[1] * 2.0);
    }
}
