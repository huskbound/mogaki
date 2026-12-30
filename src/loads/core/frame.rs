//! What the Core load draws: a frame built like a game's, in eleven passes, with a compute job beside it.
//!
//!  1. placing objects   compute: where this frame's rocks, ground patches and lights are
//!  2. ray scene         the tree that rays are traced against, rebuilt from where the rocks are now
//!  3. shadow map        raster, depth only, seen from the sun
//!  4. geometry          raster into three targets, with filtered and block-compressed textures and an alpha test
//!  5. light lists       compute: every screen tile looks through all the lights for those that reach it
//!  6. hash grid         compute: scattered atomic updates of a grid far larger than the L2 cache
//!  7. lighting          compute over every pixel, many times over (see below)
//!  8. smoke             raster: thousands of overlapping transparent squares, blended
//!  9. glow              raster: the picture halved five times and added back up
//! 10. final image       compute: blend with the frame before and map to 8 bits a colour
//! 11. check sums        compute: everything the frame produced, added up for every square of 64 x 64 pixels
//!
//! Lighting is the heaviest pass, as in many games. It does shadow look-ups, filtered textures, a loop over the
//! tile's lights, scattered grid reads, and a march across the depth buffer that ends early. Then it follows paths of
//! rays from every pixel: up to three rays, each from where the one before hit, with a ray towards the sun and grid
//! reads at every hit. A path ends with the first ray that hits nothing. The rays are traced against shapes made for
//! them (`make_ray_scene`), not against what is drawn: smaller rocks where the drawn ones are, and a ground of its
//! own, which lies under the drawn one nearly everywhere. So most paths start in the air above that ground and are
//! one ray that hits nothing. On a card that can't trace rays from a shader, pass 2 does nothing and lighting has no
//! paths.
//!
//! The job is on a queue of its own if the card has one, like a game's async compute, so that the card works on job
//! and frame at once. It alternates between reads that miss the cache and bursts of arithmetic (gpu/core/job.comp).
//!
//! Every frame is drawn twice in a row from the same state, and its job is run twice. The check sums of the two must
//! be equal. If they differ, the card computed the same thing twice and got two answers: wrong data. There is a sum
//! for each kind of output, in the order the passes make them, and the lit picture is added up straight after the
//! lighting pass, so a difference shows which pass it came from. Each drawing adds its results up twice. If those two
//! sums differ, the error was in the adding up.
//!
//! The second drawing skips the update of the hash grid, which would change what the next drawing sees, and the build
//! of the ray scene, which the driver may do differently each time. The check doesn't cover those two steps. What
//! every read of the grid and every ray brings back goes into the lit picture, and through it into the check. Of a
//! word read from the grid, only the lowest ten bits go in, as a small part of a pixel's colour: a wrong bit in such
//! a word changes the sums only if it is one of those ten and the pixel's rounding keeps it.
//!
//! Everything in a frame follows from its seed, its frame number, its weight and size, and the sizes chosen at the
//! start.

use super::gpu::{Blend, Buf, Gpu, Img, Raster, VkResult};
use super::sizing::{self, Mix, JOB_SHARE, MAX_RAYS, MAX_SHADE, RAYS_SHARE};
use crate::loads::{hash, stop_requested};
use ash::vk;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

macro_rules! spirv {
    ($name:literal) => {
        include_bytes!(concat!("../../../gpu/core/", $name, ".spv")).as_slice()
    };
}

pub const PASSES: [&str; 11] = ["placing objects", "ray scene", "shadow map", "geometry", "light lists", "hash grid", "lighting", "smoke", "glow", "final image", "check sums"];
/// The checkpoint number of the job, for the driver's report on a lost card.
const JOB_MARK: usize = 101;

/// The text for a checkpoint number.
pub fn pass_name(number: usize) -> String {
    match number {
        JOB_MARK => "the job beside the frame".to_string(),
        _ => number.checked_sub(1).and_then(|i| PASSES.get(i)).map_or(format!("checkpoint {number}"), |name| name.to_string()),
    }
}

/// The most that the job's rounds are multiplied by, on a card too fast for the largest job.
const MAX_JOB_ROUNDS: u32 = 16;
/// How long frames are drawn before the first is timed, and for each timing.
const WARM_UP_SECS: f64 = 0.3;
const TIMING_SECS: f64 = 0.1;
/// Drawings that can be on the card or waiting for it at once: two frames, each drawn twice.
const SLOTS: usize = 4;
/// Bytes of frame data per slot. A multiple of every alignment a card may ask for.
const SLOT_BYTES: u64 = 512;
const MAX_ROCKS: u32 = 16384;
const MAX_PATCHES_ACROSS: u32 = 32;
const MAX_LIGHTS: u32 = 16384;
const TILE: u32 = 16;
const TILE_LIGHTS: u32 = 64;
const TEX_LAYERS: u32 = 8;
const BC_LAYERS: u32 = 4;
const BLOOM_LEVELS: usize = 5;
/// Instances per draw call. Small, for many draw calls a frame, as in a game.
const ROCK_BATCH: u32 = 128;
const PATCH_BATCH: u32 = 64;
const SMOKE_BATCH: u32 = 4096;
/// The check sums of a drawing: one per kind of output and per square of 64 x 64 pixels of the picture. The kinds are
/// in the order the frame makes them, so the first one that differs is where the wrong value came from. `lighting` is
/// the lit picture before the smoke is blended in, and `smoke` the same picture after it.
const SUM_KINDS: [&str; 7] = ["geometry", "surfaces", "lighting", "smoke", "glow", "history", "final image"];
/// The most squares across and the most rows of squares (a picture of up to 4096 x 2048), as in sums.comp.
const SQUARES_ACROSS: usize = 64;
const SQUARE_ROWS: usize = 32;
const SQUARES: usize = SQUARES_ACROSS * SQUARE_ROWS;
/// One set of sums. Every drawing adds its results up twice, into two sets, to tell an error in the adding up from an
/// error in what was drawn.
const SET_WORDS: usize = SUM_KINDS.len() * SQUARES;
const SUM_WORDS: usize = 2 * SET_WORDS;
/// The most squares listed in an error's details. The count covers all of them.
const SQUARES_NAMED: usize = 16;
const JOB_SUM_WORDS: usize = 32;

/// How many squares a picture of this size is cut into. Those at its right and lower edges can be smaller.
fn squares_in(width: u32, height: u32) -> usize {
    (width.div_ceil(64) * height.div_ceil(64)) as usize
}

/// Describes how two drawings of a frame differ, from their sums. `first` and `second` are each drawing's two sets,
/// `job` is how many of the job's sums differ, and `squares` how many squares the picture has. None if nothing
/// differs. A square where one drawing's own two sets disagree is reported as an error in the adding up.
fn describe_difference(first: [&[u32]; 2], second: [&[u32]; 2], job: usize, squares: usize) -> Option<(String, Value)> {
    let (mut drawn, mut added) = (Vec::new(), Vec::new());
    let (mut details, mut added_details) = (serde_json::Map::new(), serde_json::Map::new());
    let entry = |found: &[usize]| {
        let at: Vec<[usize; 2]> = found.iter().take(SQUARES_NAMED).map(|s| [s % SQUARES_ACROSS, s / SQUARES_ACROSS]).collect();
        json!({"squares": found.len(), "at": at})
    };
    let count = |n: usize| if n == 1 { "1 square".to_string() } else { format!("{n} squares") };
    for (k, kind) in SUM_KINDS.iter().enumerate() {
        let at = |square: usize| k * SQUARES + square;
        let unsure = |square: &usize| first[0][at(*square)] != first[1][at(*square)] || second[0][at(*square)] != second[1][at(*square)];
        let in_adding: Vec<usize> = (0..SQUARES).filter(unsure).collect();
        let in_drawing: Vec<usize> = (0..SQUARES).filter(|s| !unsure(s) && first[0][at(*s)] != second[0][at(*s)]).collect();
        if !in_drawing.is_empty() {
            drawn.push(format!("{kind} ({})", count(in_drawing.len())));
            details.insert(kind.to_string(), entry(&in_drawing));
        }
        if !in_adding.is_empty() {
            added.push(format!("{kind} ({})", count(in_adding.len())));
            added_details.insert(kind.to_string(), entry(&in_adding));
        }
    }
    let mut parts = Vec::new();
    if !drawn.is_empty() {
        parts.push(format!("The same frame drawn twice gave two results. They differ in: {}. The picture has {squares} squares of 64 x 64 pixels.", drawn.join(", ")));
    }
    if job > 0 {
        parts.push(format!("The job beside the frame, run twice, gave two results: {job} of its {JOB_SUM_WORDS} sums differ."));
        details.insert("job".to_string(), json!(job));
    }
    if !added.is_empty() {
        parts.push(format!("A drawing's results, added up twice, gave two sums for: {}.", added.join(", ")));
        details.insert("adding up".to_string(), Value::Object(added_details));
    }
    (!parts.is_empty()).then(|| (parts.join(" "), Value::Object(details)))
}

/// The job's shapes, one of them picked for each frame: arithmetic steps in a burst, and rounds of reads and a burst
/// per element.
const JOB_SHAPES: [(u32, u32); 4] = [(4, 16), (16, 12), (64, 8), (256, 4)];
/// A frame that isn't finished after this long counts as a stall. Frames are sized to take a few hundredths of a
/// second.
const STALL_SECS: f64 = 10.0;
// After a stop the load gives up on a frame this soon, which has to be before the engine ends it by force.
const _: () = assert!(STALL_SECS < crate::engine::STOP_SECS);
/// A frame that doesn't finish is waited for this long in all, so that the driver can report an error.
const GIVE_UP_SECS: f64 = 40.0;
/// How often the load checks on a frame that it waits for.
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// Whether to give up on a frame that hasn't come back after `secs`. After a stop request that is as soon as it
/// counts as a stall, without waiting longer for the driver's report.
fn given_up_on(secs: f64, stopping: bool) -> bool {
    secs >= if stopping { STALL_SECS } else { GIVE_UP_SECS }
}

/// The most elements a job can have on a card that takes `groups` work groups in a dispatch's first direction: the
/// usual number, or what that many groups of 64 hold if that is less.
fn most_job_elements(usual: u32, groups: u32) -> u32 {
    usual.min(groups.saturating_mul(64))
}

/// What the load says when it is ready if the hash grid or the job's pool is smaller than usual. Each is given as
/// its usual number of words and the number it has; a word is four bytes. None if both have their usual size.
fn smaller_sizes(grid: (u32, u32), pool: (u32, u32)) -> Option<String> {
    let mib = |words: u32| words as f64 * 4.0 / 1_048_576.0;
    let parts: Vec<String> = [("a hash grid", grid), ("a pool for the job", pool)].iter().filter(|(_, (usual, has))| has != usual)
        .map(|(what, (usual, has))| format!("{what} of {} MiB in place of {} MiB", mib(*has), mib(*usual))).collect();
    (!parts.is_empty()).then(|| format!("With {}", parts.join(" and ")))
}

const ALL_STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw() | vk::ShaderStageFlags::COMPUTE.as_raw());

/// How big everything is. `tiny` is for running the load on a software Vulkan driver.
pub struct Sizes {
    pub width: u32,
    pub height: u32,
    texture: u32,
    shadow: u32,
    /// Cells of the hash grid, a power of two. Four bytes each.
    grid_cells: u32,
    sphere_level: u32,
    patch_quads: u32,
    /// Counts in a heavy frame at scale 1.
    rocks: f32,
    lights: f32,
    particles: f32,
    /// Words in the pool that the job reads from, a power of two, and the most elements a job can have.
    pool_words: u32,
    job_max: u32,
    /// The ray scene: rocks of 20 * 4^ray_level triangles, and a ground of ray_ground_quads x ray_ground_quads
    /// squares.
    ray_level: u32,
    ray_ground_quads: u32,
}

impl Sizes {
    pub fn normal() -> Sizes {
        Sizes { width: 2560, height: 1440, texture: 2048, shadow: 4096, grid_cells: 1 << 26, sphere_level: 4, patch_quads: 64, rocks: 1200.0, lights: 2048.0, particles: 24000.0, pool_words: 1 << 25, job_max: 1 << 22, ray_level: 6, ray_ground_quads: 512 }
    }
    pub fn tiny() -> Sizes {
        Sizes { width: 320, height: 180, texture: 128, shadow: 256, grid_cells: 1 << 16, sphere_level: 2, patch_quads: 8, rocks: 60.0, lights: 64.0, particles: 300.0, pool_words: 1 << 16, job_max: 1 << 12, ray_level: 3, ray_ground_quads: 32 }
    }
}

/// What a frame is made from, besides the sizes and the mix chosen at the start.
#[derive(Clone, Copy)]
pub struct FrameParams {
    pub seed: u32,
    pub frame: u32,
    /// 1 is the heaviest frame. Less means fewer objects, lights and smoke, fewer looks and ray paths at each pixel,
    /// and a smaller job.
    pub weight: f32,
    /// The part of the render targets' width and height that is drawn, up to 1.
    pub res: f32,
}

pub enum Trouble {
    /// Vulkan reported an error while this frame was being drawn or waited for.
    Vulkan(vk::Result, u64),
    /// A frame took far too long. `finished` is whether it came back in the end.
    Stalled { frame: u64, secs: f64, finished: bool },
    /// The two drawings of this frame differed, and Vulkan then said that the card is lost when it was asked about it.
    /// `what` is how they differed.
    LostAfterDiffering { frame: u64, what: String },
    /// The two drawings of this frame differed, and Vulkan then gave no answer about the card in time. `secs` is how
    /// long the frame and the question were waited for together.
    SilentAfterDiffering { frame: u64, secs: f64, what: String },
    /// The two drawings of a frame, or the two runs of its job, gave different results.
    Differs { frame: u64, what: String, details: Value },
    /// The load was asked to stop while it sized itself. Nothing went wrong.
    Stopped,
}

/// What the start-up measurement found.
pub struct Calibration {
    /// Milliseconds for one drawing of a heavy frame with its job.
    pub drawing_ms: f64,
    /// Milliseconds per pass of that drawing. Empty if the card has no timer.
    pub passes: Vec<f64>,
}

/// The frame data that every shader reads: `Frame` in gpu/core/common.glsl.
#[repr(C)]
#[derive(Clone, Copy)]
struct FrameData {
    view_proj: Mat,
    inv_view_proj: Mat,
    light_view_proj: Mat,
    camera_pos: [f32; 4],
    camera_right: [f32; 4],
    camera_up: [f32; 4],
    sun_dir: [f32; 4],
    size: [f32; 4],
    full: [f32; 4],
    seed: u32,
    frame: u32,
    rocks: u32,
    patches: u32,
    lights: u32,
    particles: u32,
    grid_mask: u32,
    tiles_x: u32,
    tiles_y: u32,
    patches_across: u32,
    time: f32,
    shadow_used: f32,
    shade: u32,
    rays: u32,
    spare: [u32; 2],
}

struct Mesh {
    indices: u32,
    first_index: u32,
    vertex_offset: i32,
}

struct Pipelines {
    animate: vk::Pipeline,
    cull: vk::Pipeline,
    scatter: vk::Pipeline,
    light: vk::Pipeline,
    resolve: vk::Pipeline,
    sums: vk::Pipeline,
    job: vk::Pipeline,
    job_sums: vk::Pipeline,
    texgen: vk::Pipeline,
    gridfill: vk::Pipeline,
    shadow: vk::Pipeline,
    gbuffer: vk::Pipeline,
    smoke: vk::Pipeline,
    bloom_down: vk::Pipeline,
    bloom_up: vk::Pipeline,
}

/// What rays are traced against, on a card that can trace them.
struct RayScene {
    /// The tree over all the rocks and the ground. Rebuilt for every frame.
    tree: vk::AccelerationStructureKHR,
    /// The card's addresses of the rocks' places, which the build reads, and of the build's working memory.
    placed_address: u64,
    scratch_address: u64,
    /// The shader that writes the places.
    place: vk::Pipeline,
}

/// A frame on its way to or on the card: the slots of its two drawings.
struct Pending {
    slots: [usize; 2],
    frame: u64,
    /// How many squares its picture has: fewer than the render targets if the frame is a smaller one.
    squares: usize,
}

pub struct Renderer {
    pub gpu: &'static Gpu,
    sizes: Sizes,
    /// Multiplies the counts of objects, lights and smoke.
    pub scale: f32,
    /// How many times the lighting pass looks at each pixel of a heavy frame.
    pub shade: u32,
    /// Ray paths per pixel of a heavy frame, in sixteenths. 0 on a card that can't trace rays.
    pub rays: u32,
    ray_scene: Option<RayScene>,
    /// Elements in a heavy frame's job, and what its rounds are multiplied by.
    pub job_elements: u32,
    pub job_rounds: u32,
    grid_mask: u32,
    pool_mask: u32,
    layout: vk::PipelineLayout,
    /// The shared resources, twice: the two sets swap which history image is read and which is written.
    sets: [vk::DescriptorSet; 2],
    bloom_down_sets: Vec<vk::DescriptorSet>,
    bloom_up_sets: Vec<vk::DescriptorSet>,
    job_layout: vk::PipelineLayout,
    job_set: vk::DescriptorSet,
    pipelines: Pipelines,
    frame_data: Buf,
    vertices: Buf,
    indices: Buf,
    /// The check sums of each slot's drawing and job, on the card, and the copies that the CPU reads.
    sums: Buf,
    sums_read: Buf,
    job_sums: Buf,
    job_sums_read: Buf,
    rock: Mesh,
    patch: Mesh,
    albedo: Img,
    normal: Img,
    id: Img,
    depth: Img,
    shadow: Img,
    hdr: Img,
    bloom: Vec<Img>,
    final_image: Img,
    commands: Vec<vk::CommandBuffer>,
    fences: Vec<vk::Fence>,
    job_commands: Vec<vk::CommandBuffer>,
    job_fences: Vec<vk::Fence>,
    pending: VecDeque<Pending>,
    timer: Option<vk::QueryPool>,
    completed: u64,
    /// Damage the second drawing of the next frame, to show that the check works.
    damage_next: bool,
    /// The test goes on after errors: a frame whose drawings differ is kept in `found`.
    pub keep_going: bool,
    pub found: Vec<(u64, String, Value)>,
    /// The frames of the test are being drawn. Before that the load prepares itself, and has no speed to report.
    pub in_the_test: bool,
    /// `STRESS_CORE_NO_JOB`: frames without the job beside them.
    pub no_job: bool,
    /// The part of a drawing's time that the ray paths are sized for: `RAYS_SHARE`, or `STRESS_CORE_RAYS_SHARE`.
    rays_share: f64,
    /// `STRESS_CORE_STILL_SCENE`: the ray scene is built only when the number of rocks changes, not for every frame.
    pub still_scene: bool,
    /// How many rocks the ray scene was last built for.
    tree_rocks: std::cell::Cell<u32>,
}

enum Res {
    Accel(vk::AccelerationStructureKHR),
    Uniform(vk::Buffer, u64),
    Storage(vk::Buffer),
    Sampled(vk::ImageView, vk::Sampler),
    Image(vk::ImageView),
}

impl Renderer {
    pub unsafe fn new(gpu: &'static Gpu, sizes: Sizes) -> VkResult<Renderer> {
        let sizes = Sizes { job_max: most_job_elements(sizes.job_max, gpu.max_work_groups), ..sizes };
        let d = &gpu.device;
        use vk::BufferUsageFlags as BU;
        use vk::DescriptorType as DT;
        use vk::ImageUsageFlags as IU;

        // Layouts, shared by all pipelines but the job's.
        let mut kinds = vec![
            (0, DT::UNIFORM_BUFFER_DYNAMIC), (1, DT::STORAGE_BUFFER), (2, DT::STORAGE_BUFFER), (3, DT::STORAGE_BUFFER), (4, DT::STORAGE_BUFFER), (5, DT::STORAGE_BUFFER),
            (6, DT::COMBINED_IMAGE_SAMPLER), (7, DT::COMBINED_IMAGE_SAMPLER), (8, DT::COMBINED_IMAGE_SAMPLER), (9, DT::COMBINED_IMAGE_SAMPLER), (10, DT::COMBINED_IMAGE_SAMPLER),
            (11, DT::COMBINED_IMAGE_SAMPLER), (12, DT::COMBINED_IMAGE_SAMPLER), (13, DT::STORAGE_IMAGE), (14, DT::COMBINED_IMAGE_SAMPLER), (15, DT::COMBINED_IMAGE_SAMPLER),
            (16, DT::STORAGE_IMAGE), (17, DT::COMBINED_IMAGE_SAMPLER), (18, DT::STORAGE_IMAGE), (19, DT::STORAGE_IMAGE), (20, DT::STORAGE_BUFFER),
        ];
        if gpu.rays.is_some() {
            kinds.extend([(21, DT::ACCELERATION_STRUCTURE_KHR), (22, DT::STORAGE_BUFFER), (23, DT::STORAGE_BUFFER)]);
        }
        let bindings: Vec<_> = kinds.iter().map(|(binding, kind)| vk::DescriptorSetLayoutBinding::default().binding(*binding).descriptor_type(*kind).descriptor_count(1).stage_flags(ALL_STAGES)).collect();
        let shared_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
        let source_binding = [vk::DescriptorSetLayoutBinding::default().binding(0).descriptor_type(DT::COMBINED_IMAGE_SAMPLER).descriptor_count(1).stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let source_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&source_binding), None)?;
        let set_layouts = [shared_layout, source_layout];
        let push = [vk::PushConstantRange { stage_flags: ALL_STAGES, offset: 0, size: 16 }];
        let layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts).push_constant_ranges(&push), None)?;
        // The job's own layout: three buffers and seven numbers.
        let job_bindings: Vec<_> = (0..3).map(|binding| vk::DescriptorSetLayoutBinding::default().binding(binding).descriptor_type(DT::STORAGE_BUFFER).descriptor_count(1).stage_flags(vk::ShaderStageFlags::COMPUTE)).collect();
        let job_set_layout = [d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&job_bindings), None)?];
        let job_push = [vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::COMPUTE, offset: 0, size: 28 }];
        let job_layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&job_set_layout).push_constant_ranges(&job_push), None)?;

        let (rgba8, rgba16f, depth_format) = (vk::Format::R8G8B8A8_UNORM, vk::Format::R16G16B16A16_SFLOAT, vk::Format::D32_SFLOAT);
        let gbuffer_formats = [rgba8, vk::Format::A2B10G10R10_UNORM_PACK32, vk::Format::R32_UINT];
        let lit_format = [rgba16f];
        let scene = |frag, colors, depth_bias, cull_back| Raster { vert: spirv!("scene.vert"), frag, positions: true, colors, depth: Some(depth_format), depth_write: true, blend: Blend::Off, cull_back, depth_bias };
        let screen = |frag, blend| Raster { vert: spirv!("fullscreen.vert"), frag: Some(frag), positions: false, colors: &lit_format, depth: None, depth_write: false, blend, cull_back: false, depth_bias: false };
        let pipelines = Pipelines {
            animate: gpu.compute_pipeline(layout, spirv!("animate.comp"))?,
            cull: gpu.compute_pipeline(layout, spirv!("cull.comp"))?,
            scatter: gpu.compute_pipeline(layout, spirv!("scatter.comp"))?,
            light: gpu.compute_pipeline(layout, if gpu.rays.is_some() { spirv!("light_rt.comp") } else { spirv!("light.comp") })?,
            resolve: gpu.compute_pipeline(layout, spirv!("resolve.comp"))?,
            sums: gpu.compute_pipeline(layout, spirv!("sums.comp"))?,
            job: gpu.compute_pipeline(job_layout, spirv!("job.comp"))?,
            job_sums: gpu.compute_pipeline(job_layout, spirv!("job_sums.comp"))?,
            texgen: gpu.compute_pipeline(layout, spirv!("texgen.comp"))?,
            gridfill: gpu.compute_pipeline(layout, spirv!("gridfill.comp"))?,
            shadow: gpu.raster_pipeline(layout, &scene(None, &[], true, false))?,
            gbuffer: gpu.raster_pipeline(layout, &scene(Some(spirv!("gbuffer.frag")), &gbuffer_formats, false, true))?,
            smoke: gpu.raster_pipeline(layout, &Raster { vert: spirv!("particle.vert"), frag: Some(spirv!("particle.frag")), positions: false, colors: &lit_format, depth: Some(depth_format), depth_write: false, blend: Blend::Over, cull_back: false, depth_bias: false })?,
            bloom_down: gpu.raster_pipeline(layout, &screen(spirv!("bloom_down.frag"), Blend::Off))?,
            bloom_up: gpu.raster_pipeline(layout, &screen(spirv!("bloom_up.frag"), Blend::Add))?,
        };

        // Buffers.
        let (w, h) = (sizes.width, sizes.height);
        let tiles = (w.div_ceil(TILE) * h.div_ceil(TILE)) as u64;
        let frame_data = gpu.buffer(SLOT_BYTES * SLOTS as u64, BU::UNIFORM_BUFFER, true)?;
        let instances = gpu.buffer((MAX_ROCKS + MAX_PATCHES_ACROSS * MAX_PATCHES_ACROSS) as u64 * 48, BU::STORAGE_BUFFER, false)?;
        let lights = gpu.buffer(MAX_LIGHTS as u64 * 32, BU::STORAGE_BUFFER, false)?;
        let tile_counts = gpu.buffer(tiles * 4, BU::STORAGE_BUFFER, false)?;
        let moved = BU::STORAGE_BUFFER | BU::TRANSFER_SRC | BU::TRANSFER_DST;
        let sums = gpu.buffer((SLOTS * SUM_WORDS * 4) as u64, moved, false)?;
        let sums_read = gpu.buffer((SLOTS * SUM_WORDS * 4) as u64, BU::TRANSFER_DST, true)?;
        let job_sums = gpu.buffer((SLOTS * JOB_SUM_WORDS * 4) as u64, moved, false)?;
        let job_sums_read = gpu.buffer((SLOTS * JOB_SUM_WORDS * 4) as u64, BU::TRANSFER_DST, true)?;
        let job_results = gpu.buffer(sizes.job_max as u64 * 4, BU::STORAGE_BUFFER, false)?;
        let tile_lists = gpu.buffer(tiles * TILE_LIGHTS as u64 * 4, BU::STORAGE_BUFFER, false)?;
        // The hash grid is the largest buffer. If the driver has no room for it, a quarter of the size is used.
        let mut grid_cells = sizes.grid_cells;
        while grid_cells as u64 * 4 > gpu.max_storage_bytes && grid_cells > 1 << 16 {
            grid_cells /= 2;
        }
        let grid = match gpu.buffer(grid_cells as u64 * 4, BU::STORAGE_BUFFER, false) {
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY) if grid_cells > 1 << 20 => {
                grid_cells /= 4;
                gpu.buffer(grid_cells as u64 * 4, BU::STORAGE_BUFFER, false)?
            }
            other => other?,
        };
        // The job's pool, in the same way.
        let mut pool_words = sizes.pool_words;
        while pool_words as u64 * 4 > gpu.max_storage_bytes && pool_words > 1 << 16 {
            pool_words /= 2;
        }
        let pool = match gpu.buffer(pool_words as u64 * 4, BU::STORAGE_BUFFER, false) {
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY) if pool_words > 1 << 20 => {
                pool_words /= 4;
                gpu.buffer(pool_words as u64 * 4, BU::STORAGE_BUFFER, false)?
            }
            other => other?,
        };

        let ray_scene = make_ray_scene(gpu, &sizes, layout)?;

        // The two meshes share a vertex and an index buffer.
        let (mut positions, mut triangles) = icosphere(sizes.sphere_level);
        let rock = Mesh { indices: triangles.len() as u32, first_index: 0, vertex_offset: 0 };
        let (patch_positions, patch_triangles) = flat_grid(sizes.patch_quads);
        let patch = Mesh { indices: patch_triangles.len() as u32, first_index: triangles.len() as u32, vertex_offset: positions.len() as i32 };
        positions.extend(patch_positions);
        triangles.extend(patch_triangles);
        let (vertex_bytes, index_bytes) = (positions.len() as u64 * 12, triangles.len() as u64 * 4);
        let vertices = gpu.buffer(vertex_bytes, BU::VERTEX_BUFFER | BU::TRANSFER_DST, false)?;
        let indices = gpu.buffer(index_bytes, BU::INDEX_BUFFER | BU::TRANSFER_DST, false)?;

        // Images.
        let target = IU::COLOR_ATTACHMENT | IU::SAMPLED | IU::TRANSFER_DST;
        let depth_usage = IU::DEPTH_STENCIL_ATTACHMENT | IU::SAMPLED | IU::TRANSFER_DST;
        let albedo = gpu.image(gbuffer_formats[0], w, h, 1, 1, target)?;
        let normal = gpu.image(gbuffer_formats[1], w, h, 1, 1, target)?;
        let id = gpu.image(gbuffer_formats[2], w, h, 1, 1, target)?;
        let depth = gpu.image(depth_format, w, h, 1, 1, depth_usage)?;
        let shadow = gpu.image(depth_format, sizes.shadow, sizes.shadow, 1, 1, depth_usage)?;
        let hdr = gpu.image(rgba16f, w, h, 1, 1, target | IU::STORAGE)?;
        let history = [gpu.image(rgba16f, w, h, 1, 1, IU::SAMPLED | IU::STORAGE | IU::TRANSFER_DST)?, gpu.image(rgba16f, w, h, 1, 1, IU::SAMPLED | IU::STORAGE | IU::TRANSFER_DST)?];
        let mut bloom = Vec::new();
        for level in 1..=BLOOM_LEVELS as u32 {
            bloom.push(gpu.image(rgba16f, (w >> level).max(1), (h >> level).max(1), 1, 1, target)?);
        }
        let final_image = gpu.image(rgba8, w, h, 1, 1, IU::STORAGE | IU::SAMPLED | IU::TRANSFER_SRC | IU::TRANSFER_DST)?;
        let texture_mips = sizes.texture.ilog2() + 1;
        let textures = gpu.image(rgba8, sizes.texture, sizes.texture, texture_mips, TEX_LAYERS, IU::SAMPLED | IU::STORAGE | IU::TRANSFER_SRC | IU::TRANSFER_DST)?;
        let textures_top = gpu.view(&textures, 0, 1)?;
        let compressed = if gpu.block_compression {
            Some(gpu.image(vk::Format::BC1_RGB_UNORM_BLOCK, sizes.texture, sizes.texture, sizes.texture.ilog2() - 1, BC_LAYERS, IU::SAMPLED | IU::TRANSFER_DST)?)
        } else {
            None
        };

        // Descriptor sets.
        let filtered = gpu.sampler(true, true, 16.0, false)?;
        let nearest = gpu.sampler(false, false, 1.0, false)?;
        let smooth = gpu.sampler(true, false, 1.0, false)?;
        let shadow_compare = gpu.sampler(true, false, 1.0, true)?;
        let set_count = 3 + 2 * BLOOM_LEVELS as u32;
        let pool_sizes = [
            vk::DescriptorPoolSize { ty: DT::UNIFORM_BUFFER_DYNAMIC, descriptor_count: 2 },
            vk::DescriptorPoolSize { ty: DT::STORAGE_BUFFER, descriptor_count: 19 },
            vk::DescriptorPoolSize { ty: DT::COMBINED_IMAGE_SAMPLER, descriptor_count: 20 + 2 * BLOOM_LEVELS as u32 },
            vk::DescriptorPoolSize { ty: DT::STORAGE_IMAGE, descriptor_count: 8 },
            vk::DescriptorPoolSize { ty: DT::ACCELERATION_STRUCTURE_KHR, descriptor_count: 2 },
        ];
        let pool_sizes = &pool_sizes[..if gpu.rays.is_some() { 5 } else { 4 }];
        let descriptor_pool = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(set_count).pool_sizes(pool_sizes), None)?;
        let allocate = |layout: vk::DescriptorSetLayout, count: usize| d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(descriptor_pool).set_layouts(&vec![layout; count]));
        let shared = allocate(shared_layout, 2)?;
        for (i, set) in shared.iter().enumerate() {
            let detail = compressed.as_ref().map_or(textures.view, |c| c.view);
            write_set(gpu, *set, &[
                (0, Res::Uniform(frame_data.buffer, std::mem::size_of::<FrameData>() as u64)),
                (1, Res::Storage(instances.buffer)), (2, Res::Storage(lights.buffer)), (3, Res::Storage(tile_counts.buffer)), (4, Res::Storage(tile_lists.buffer)), (5, Res::Storage(grid.buffer)),
                (6, Res::Sampled(textures.view, filtered)), (7, Res::Sampled(detail, filtered)),
                (8, Res::Sampled(albedo.view, nearest)), (9, Res::Sampled(normal.view, nearest)), (10, Res::Sampled(id.view, nearest)), (11, Res::Sampled(depth.view, nearest)),
                (12, Res::Sampled(shadow.view, shadow_compare)), (13, Res::Image(hdr.view)), (14, Res::Sampled(hdr.view, nearest)),
                (15, Res::Sampled(history[i].view, nearest)), (16, Res::Image(history[1 - i].view)),
                (17, Res::Sampled(bloom[0].view, smooth)), (18, Res::Image(final_image.view)), (19, Res::Image(textures_top)), (20, Res::Storage(sums.buffer)),
            ]);
            if let Some((scene, placed, shapes)) = &ray_scene {
                write_set(gpu, *set, &[(21, Res::Accel(scene.tree)), (22, Res::Storage(placed.buffer)), (23, Res::Storage(shapes.buffer))]);
            }
        }
        let job_set = allocate(job_set_layout[0], 1)?[0];
        write_set(gpu, job_set, &[(0, Res::Storage(pool.buffer)), (1, Res::Storage(job_results.buffer)), (2, Res::Storage(job_sums.buffer))]);
        // Going down, each level is made from the next larger one (level 0 from the lit picture). Going up, from the
        // next smaller one.
        let bloom_down_sets = allocate(source_layout, BLOOM_LEVELS)?;
        let bloom_up_sets = allocate(source_layout, BLOOM_LEVELS - 1)?;
        for (i, set) in bloom_down_sets.iter().enumerate() {
            write_set(gpu, *set, &[(0, Res::Sampled(if i == 0 { hdr.view } else { bloom[i - 1].view }, smooth))]);
        }
        for (i, set) in bloom_up_sets.iter().enumerate() {
            write_set(gpu, *set, &[(0, Res::Sampled(bloom[i + 1].view, smooth))]);
        }

        // Fill what is filled only once: meshes, image contents, textures.
        let staging_bytes = (vertex_bytes + index_bytes).max(compressed.as_ref().map_or(0, bc_bytes));
        let staging = gpu.buffer(staging_bytes, BU::TRANSFER_SRC, true)?;
        std::ptr::copy_nonoverlapping(positions.as_ptr() as *const u8, staging.ptr, vertex_bytes as usize);
        std::ptr::copy_nonoverlapping(triangles.as_ptr() as *const u8, staging.ptr.add(vertex_bytes as usize), index_bytes as usize);
        let colour_images: Vec<&Img> = [&albedo, &normal, &id, &hdr, &history[0], &history[1], &final_image, &textures].into_iter().chain(bloom.iter()).collect();
        gpu.once(|cb| {
            d.cmd_copy_buffer(cb, staging.buffer, vertices.buffer, &[vk::BufferCopy { src_offset: 0, dst_offset: 0, size: vertex_bytes }]);
            d.cmd_copy_buffer(cb, staging.buffer, indices.buffer, &[vk::BufferCopy { src_offset: vertex_bytes, dst_offset: 0, size: index_bytes }]);
            for img in colour_images.iter().copied().chain(compressed.iter()).chain([&depth, &shadow]) {
                gpu.make_usable(cb, img);
            }
            for img in &colour_images {
                let range = vk::ImageSubresourceRange { aspect_mask: vk::ImageAspectFlags::COLOR, base_mip_level: 0, level_count: img.mips, base_array_layer: 0, layer_count: img.layers };
                d.cmd_clear_color_image(cb, img.image, vk::ImageLayout::GENERAL, &vk::ClearColorValue::default(), &[range]);
            }
            for img in [&depth, &shadow] {
                let range = vk::ImageSubresourceRange { aspect_mask: vk::ImageAspectFlags::DEPTH, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1 };
                d.cmd_clear_depth_stencil_image(cb, img.image, vk::ImageLayout::GENERAL, &vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 }, &[range]);
            }
        })?;
        if let Some(compressed) = &compressed {
            // Any 64 bits are a valid block of this format, so hashed numbers make a texture.
            let words = std::slice::from_raw_parts_mut(staging.ptr as *mut u32, (bc_bytes(compressed) / 4) as usize);
            words.iter_mut().enumerate().for_each(|(i, word)| *word = hash(i as u32 ^ 0xb5297a4d));
            let mut regions = Vec::new();
            let mut offset = 0u64;
            for mip in 0..compressed.mips {
                let side = compressed.width >> mip;
                regions.push(vk::BufferImageCopy::default().buffer_offset(offset).image_extent(vk::Extent3D { width: side, height: side, depth: 1 })
                    .image_subresource(vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: mip, base_array_layer: 0, layer_count: BC_LAYERS }));
                offset += (side as u64 / 4) * (side as u64 / 4) * 8 * BC_LAYERS as u64;
            }
            gpu.once(|cb| d.cmd_copy_buffer_to_image(cb, staging.buffer, compressed.image, vk::ImageLayout::GENERAL, &regions))?;
        }

        // The job's pool, filled on the job's queue, a row of words at a time.
        let fill = gpu.compute_pipeline(job_layout, spirv!("job_fill.comp"))?;
        let row = pool_words.min(1 << 20);
        gpu.once_as_job(|cb| {
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, fill);
            d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, job_layout, 0, &[job_set], &[]);
            for r in 0..pool_words / row {
                d.cmd_push_constants(cb, job_layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes_of(&[0x1b873593, r, 0, 0, pool_words - 1, row, 0]));
                d.cmd_dispatch(cb, row.div_ceil(64), 1, 1);
            }
        })?;

        let buffers = |pool: vk::CommandPool| d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(SLOTS as u32));
        let (commands, job_commands) = (buffers(gpu.pool)?, buffers(gpu.job_pool)?);
        let (mut fences, mut job_fences) = (Vec::new(), Vec::new());
        for _ in 0..SLOTS {
            fences.push(d.create_fence(&vk::FenceCreateInfo::default(), None)?);
            job_fences.push(d.create_fence(&vk::FenceCreateInfo::default(), None)?);
        }
        let timer = if gpu.tick_ns > 0.0 {
            Some(d.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(PASSES.len() as u32 + 1), None)?)
        } else {
            None
        };

        let renderer = Renderer {
            sizes, scale: 1.0, shade: 1, rays: 0, ray_scene: ray_scene.map(|(scene, _, _)| scene), job_elements: 0, job_rounds: 1, grid_mask: grid_cells - 1, pool_mask: pool_words - 1, layout, sets: [shared[0], shared[1]], bloom_down_sets, bloom_up_sets,
            job_layout, job_set, pipelines, frame_data, vertices, indices, sums, sums_read, job_sums, job_sums_read,
            rock, patch, albedo, normal, id, depth, shadow, hdr, bloom, final_image, commands, fences, job_commands, job_fences, pending: VecDeque::new(), timer, completed: 0, damage_next: false, keep_going: false, found: Vec::new(), in_the_test: false, no_job: false, rays_share: RAYS_SHARE, still_scene: false, tree_rocks: std::cell::Cell::new(u32::MAX), gpu,
        };
        renderer.make_textures(&textures)?;
        Ok(renderer)
    }

    /// Fills the noise textures on the card and makes their smaller copies.
    unsafe fn make_textures(&self, textures: &Img) -> VkResult<()> {
        let (gpu, d) = (self.gpu, &self.gpu.device);
        self.write_frame_data(0, &self.frame_data_for(&FrameParams { seed: 0, frame: 0, weight: 1.0, res: 1.0 }));
        for layer in 0..TEX_LAYERS {
            gpu.once(|cb| {
                d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, self.pipelines.texgen);
                d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &[self.sets[0]], &[0]);
                d.cmd_push_constants(cb, self.layout, ALL_STAGES, 0, &bytes_of(&[layer, 0x7e57_ab1e, 0, 0]));
                d.cmd_dispatch(cb, textures.width.div_ceil(8), textures.height.div_ceil(8), 1);
            })?;
        }
        gpu.once(|cb| {
            for mip in 1..textures.mips {
                gpu.barrier(cb);
                let layers = |mip_level| vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level, base_array_layer: 0, layer_count: TEX_LAYERS };
                let corner = |level: u32| vk::Offset3D { x: (textures.width >> level).max(1) as i32, y: (textures.height >> level).max(1) as i32, z: 1 };
                let blit = [vk::ImageBlit { src_subresource: layers(mip - 1), src_offsets: [vk::Offset3D::default(), corner(mip - 1)], dst_subresource: layers(mip), dst_offsets: [vk::Offset3D::default(), corner(mip)] }];
                d.cmd_blit_image(cb, textures.image, vk::ImageLayout::GENERAL, textures.image, vk::ImageLayout::GENERAL, &blit, vk::Filter::LINEAR);
            }
        })
    }

    /// Fills the hash grid with new data for a new segment. No frame may be in flight.
    pub unsafe fn reseed(&self, seed: u32) -> VkResult<()> {
        let (gpu, d) = (self.gpu, &self.gpu.device);
        self.write_frame_data(0, &self.frame_data_for(&FrameParams { seed, frame: 0, weight: 1.0, res: 1.0 }));
        let cells = self.grid_mask as u64 + 1;
        let groups_x = cells.div_ceil(64).min(4096) as u32;
        let row = groups_x * 64;
        gpu.once(|cb| {
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, self.pipelines.gridfill);
            d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &[self.sets[0]], &[0]);
            d.cmd_push_constants(cb, self.layout, ALL_STAGES, 0, &bytes_of(&[seed, row, 0, 0]));
            d.cmd_dispatch(cb, groups_x, cells.div_ceil(row as u64) as u32, 1);
        })
    }

    pub fn completed(&self) -> u64 {
        self.completed
    }

    /// What to say when the load is ready if the hash grid or the job's pool is smaller than usual, as it is where
    /// the driver had no room for the usual one. None if both have their usual size.
    pub fn smaller_than_usual(&self) -> Option<String> {
        smaller_sizes((self.sizes.grid_cells, self.grid_mask + 1), (self.sizes.pool_words, self.pool_mask + 1))
    }

    /// Sets the part of a drawing's time that the ray paths are sized for.
    pub fn set_rays_share(&mut self, share: f64) {
        self.rays_share = share.clamp(0.02, 0.95);
    }

    /// Makes the second drawing of the next frame differ from the first in one bit of the sun's direction.
    pub fn damage_next_frame(&mut self) {
        self.damage_next = true;
    }

    /// How many of each thing a frame has, and how much of the targets it draws.
    fn frame_data_for(&self, p: &FrameParams) -> FrameData {
        let s = &self.sizes;
        let amount = self.scale * p.weight;
        let count = |base: f32, most: u32| (base * amount).round().clamp(1.0, most as f32) as u32;
        let patches_across = (16.0 * (self.scale.min(4.0) * p.weight).sqrt()).round().clamp(2.0, MAX_PATCHES_ACROSS as f32) as u32;
        let res = p.res.clamp(0.05, 1.0);
        let (w, h) = (((s.width as f32 * res).round() as u32).clamp(16, s.width), ((s.height as f32 * res).round() as u32).clamp(16, s.height));

        // The camera circles the scene. Its time starts over after an hour of frames at 60 a second.
        let time = (p.frame % 216_000) as f32 / 60.0;
        let angle = time * 0.15 + (hash(p.seed) >> 8) as f32 * (std::f32::consts::TAU / 16_777_216.0);
        let eye = [95.0 * angle.cos(), 38.0 + 10.0 * (time * 0.3).sin(), 95.0 * angle.sin()];
        let (view, right, up) = look_at(eye, [0.0, 6.0, 0.0]);
        let view_proj = mul(&perspective(60f32.to_radians(), w as f32 / h as f32, 0.5, 700.0), &view);
        let sun_dir = normalize([-0.5, -1.0, -0.3]);
        let (light_view, _, _) = look_at([-sun_dir[0] * 250.0, -sun_dir[1] * 250.0, -sun_dir[2] * 250.0], [0.0, 0.0, 0.0]);
        let light_view_proj = mul(&ortho(150.0, 150.0, 1.0, 500.0), &light_view);
        FrameData {
            view_proj, inv_view_proj: inverse(&view_proj), light_view_proj,
            camera_pos: [eye[0], eye[1], eye[2], 1.0], camera_right: [right[0], right[1], right[2], 0.0], camera_up: [up[0], up[1], up[2], 0.0],
            sun_dir: [sun_dir[0], sun_dir[1], sun_dir[2], 0.0],
            size: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
            full: [s.width as f32, s.height as f32, 1.0 / s.width as f32, 1.0 / s.height as f32],
            seed: p.seed, frame: p.frame, rocks: count(s.rocks, MAX_ROCKS), patches: patches_across * patches_across, lights: count(s.lights, MAX_LIGHTS), particles: count(s.particles, 2_000_000),
            grid_mask: self.grid_mask, tiles_x: w.div_ceil(TILE), tiles_y: h.div_ceil(TILE), patches_across, time, shadow_used: res.max(0.25),
            shade: ((self.shade as f32 * p.weight).round() as u32).clamp(1, MAX_SHADE),
            rays: if self.rays == 0 { 0 } else { ((self.rays as f32 * p.weight).round() as u32).clamp(1, MAX_RAYS) }, spare: [0; 2],
        }
    }

    unsafe fn write_frame_data(&self, slot: usize, data: &FrameData) {
        std::ptr::copy_nonoverlapping(data as *const FrameData as *const u8, self.frame_data.ptr.add(slot * SLOT_BYTES as usize), std::mem::size_of::<FrameData>());
    }

    /// The numbers that the job's shaders get: seed, job, steps, rounds, pool mask, elements, and where its sums
    /// start.
    fn job_numbers(&self, seed: u32, job: u32, shape: usize, elements: u32, slot: usize) -> [u32; 7] {
        let (steps, rounds) = JOB_SHAPES[shape % JOB_SHAPES.len()];
        [seed, job, steps, rounds * self.job_rounds, self.pool_mask, elements, (slot * JOB_SUM_WORDS) as u32]
    }

    /// The job that goes with a frame. Its shape changes from frame to frame.
    fn job_for(&self, p: &FrameParams, slot: usize) -> [u32; 7] {
        let elements = if self.job_elements == 0 { 0 } else { ((self.job_elements as f32 * p.weight) as u32).clamp(64, self.sizes.job_max) };
        self.job_numbers(p.seed, p.frame, hash(p.seed ^ p.frame.wrapping_mul(0x9e3779b9)) as usize, elements, slot)
    }

    /// Starts a frame: two drawings of it, each with its job. If `in_flight` frames are already on their way, waits
    /// for the oldest first. With `in_flight` above 1 the card always has the next frame waiting and never idles.
    pub unsafe fn submit(&mut self, p: &FrameParams, frame: u64, in_flight: usize, timed: bool) -> Result<(), Trouble> {
        while self.pending.len() >= in_flight.clamp(1, SLOTS / 2) {
            self.wait_for_oldest()?;
        }
        let mut free = (0..SLOTS).filter(|s| !self.pending.iter().any(|p| p.slots.contains(s)));
        let slots = [free.next().expect("a free slot"), free.next().expect("a second free slot")];
        let mut data = self.frame_data_for(p);
        let squares = squares_in(data.size[0] as u32, data.size[1] as u32);
        for (nth, slot) in slots.into_iter().enumerate() {
            if nth == 1 && std::mem::take(&mut self.damage_next) {
                data.sun_dir[0] = f32::from_bits(data.sun_dir[0].to_bits() ^ 1 << 12);
            }
            self.write_frame_data(slot, &data);
            let d = &self.gpu.device;
            let (cb, job_cb) = ([self.commands[slot]], [self.job_commands[slot]]);
            // The job first, so that it is already running while the frame is drawn.
            let started = self.record_job(job_cb[0], &self.job_for(p, slot))
                .and_then(|()| d.queue_submit(self.gpu.job_queue, &[vk::SubmitInfo::default().command_buffers(&job_cb)], self.job_fences[slot]))
                .and_then(|()| self.record(cb[0], slot, &data, nth == 1, timed && nth == 0))
                .and_then(|()| d.queue_submit(self.gpu.queue, &[vk::SubmitInfo::default().command_buffers(&cb)], self.fences[slot]));
            started.map_err(|e| Trouble::Vulkan(e, frame))?;
        }
        self.pending.push_back(Pending { slots, frame, squares });
        Ok(())
    }

    /// Waits until the card has finished every frame that was started.
    pub unsafe fn finish(&mut self) -> Result<(), Trouble> {
        while !self.pending.is_empty() {
            self.wait_for_oldest()?;
        }
        Ok(())
    }

    unsafe fn wait_for_oldest(&mut self) -> Result<(), Trouble> {
        let Some(oldest) = self.pending.front() else { return Ok(()) };
        let (slots, frame, squares) = (oldest.slots, oldest.frame, oldest.squares);
        let fences = [self.fences[slots[0]], self.job_fences[slots[0]], self.fences[slots[1]], self.job_fences[slots[1]]];
        let secs = match self.wait_for(&fences, 0.0) {
            Ok(secs) => secs,
            Err((None, secs)) => return Err(Trouble::Stalled { frame, secs, finished: false }),
            Err((Some(e), _)) => return Err(Trouble::Vulkan(e, frame)),
        };
        self.gpu.device.reset_fences(&fences).map_err(|e| Trouble::Vulkan(e, frame))?;
        self.pending.pop_front();
        self.completed += 2;
        if secs >= STALL_SECS {
            return Err(Trouble::Stalled { frame, secs, finished: true });
        }
        let Some((what, details)) = self.difference(slots, squares) else { return Ok(()) };
        // A driver may call a frame done that was on the card when the card was lost. What came back of such a frame
        // means nothing, so Vulkan is asked about the card before two drawings that differ are called wrong data.
        // Only a lost card, or no answer in time, takes their place. With any other answer, such as that memory ran
        // out, the card is still there, and it drew what differed.
        match self.ask_about_the_card(secs) {
            Err((None, secs)) => return Err(Trouble::SilentAfterDiffering { frame, secs, what }),
            Err((Some(vk::Result::ERROR_DEVICE_LOST), _)) => return Err(Trouble::LostAfterDiffering { frame, what }),
            Ok(()) | Err((Some(_), _)) => {}
        }
        if self.keep_going {
            self.found.push((frame, what, details));
            Ok(())
        } else {
            Err(Trouble::Differs { frame, what, details })
        }
    }

    /// Waits until the card has finished what these fences stand for, and returns how many seconds that took. The
    /// error is Vulkan's, or None with the seconds waited if the card didn't finish in the time it is given. `waited`
    /// seconds of that time are used up already, and are part of the seconds returned.
    unsafe fn wait_for(&self, fences: &[vk::Fence], waited: f64) -> Result<f64, (Option<vk::Result>, f64)> {
        let mut waiting = Instant::now();
        loop {
            let turn = Instant::now();
            let result = self.gpu.device.wait_for_fences(fences, true, LOOK_EVERY.as_nanos() as u64);
            // If the wait took far longer than its time limit, the PC was asleep. That time doesn't count.
            if turn.elapsed() > 4 * LOOK_EVERY {
                waiting += turn.elapsed() - LOOK_EVERY;
            }
            let secs = waited + waiting.elapsed().as_secs_f64();
            match result {
                Ok(()) => return Ok(secs),
                Err(vk::Result::TIMEOUT) if given_up_on(secs, stop_requested()) => return Err((None, secs)),
                // A sign of life. Without it the engine would end the load before the driver reports an error. In
                // the test it says speed 0, which is the speed of a card that doesn't answer. While the load prepares
                // itself it says none: the engine would show a speed from then as the test's first.
                Err(vk::Result::TIMEOUT) if self.in_the_test => crate::loads::emit(json!({"type": "progress", "speed": 0.0})),
                Err(vk::Result::TIMEOUT) => crate::loads::emit(json!({"type": "progress"})),
                Err(e) => return Err((Some(e), secs)),
            }
        }
    }

    /// Asks Vulkan whether the card is still there: hands the frames' queue no work with a fence, which the card
    /// answers when everything handed over before is done. A lost card answers the hand-over or the wait with an
    /// error. The frame and the question together have the time limits of a frame: `waited` is how long the frame
    /// took. So a load that is asked to stop while it waits for a frame still says what it found in the time that it
    /// is given for stopping. An answer that comes counts if the question alone took less than a stalled frame.
    unsafe fn ask_about_the_card(&self, waited: f64) -> Result<(), (Option<vk::Result>, f64)> {
        let d = &self.gpu.device;
        let fence = d.create_fence(&vk::FenceCreateInfo::default(), None).map_err(|e| (Some(e), 0.0))?;
        if let Err(e) = d.queue_submit(self.gpu.queue, &[], fence) {
            d.destroy_fence(fence, None);
            return Err((Some(e), 0.0));
        }
        // A fence that the card hasn't answered may still be in use, so it is removed only after the answer.
        let secs = self.wait_for(&[fence], waited)?;
        d.destroy_fence(fence, None);
        if secs - waited >= STALL_SECS { Err((None, secs)) } else { Ok(()) }
    }

    /// Compares the check sums of a frame's two drawings and of its job's two runs.
    unsafe fn difference(&self, slots: [usize; 2], squares: usize) -> Option<(String, Value)> {
        let set = |slot: usize, copy: usize| std::slice::from_raw_parts(self.sums_read.ptr.add((slot * SUM_WORDS + copy * SET_WORDS) * 4) as *const u32, SET_WORDS);
        let job = |slot: usize| std::slice::from_raw_parts(self.job_sums_read.ptr.add(slot * JOB_SUM_WORDS * 4) as *const u32, JOB_SUM_WORDS);
        let job_sums = job(slots[0]).iter().zip(job(slots[1])).filter(|(a, b)| a != b).count();
        describe_difference([set(slots[0], 0), set(slots[0], 1)], [set(slots[1], 0), set(slots[1], 1)], job_sums, squares)
    }

    /// Milliseconds for one drawing of this frame with its job: the median of the frames drawn in `secs`, so that
    /// single frames slowed by another program don't count.
    unsafe fn time_drawing(&mut self, p: &FrameParams, secs: f64) -> Result<f64, Trouble> {
        self.submit(p, 0, 1, false)?;
        self.finish()?;
        let (start, mut took) = (Instant::now(), Vec::new());
        while took.len() < 3 || start.elapsed().as_secs_f64() < secs {
            // The sizing is many such timings, and most of the time that the load takes to get ready. A stop ends
            // it here, between two frames, so that the load ends in the time it has for that.
            if stop_requested() {
                return Err(Trouble::Stopped);
            }
            let frame = Instant::now();
            self.submit(p, 0, 1, false)?;
            self.finish()?;
            took.push(frame.elapsed().as_secs_f64() * 1000.0);
        }
        took.sort_unstable_by(f64::total_cmp);
        Ok(took[took.len() / 2] / 2.0)
    }

    /// Milliseconds for a job of `elements` with nothing else on the card: the best of four.
    unsafe fn time_job(&mut self, seed: u32, elements: u32) -> Result<f64, Trouble> {
        let job = self.job_numbers(seed, 0, 2, elements, 0);
        let mut best = f64::MAX;
        for _ in 0..4 {
            let start = Instant::now();
            self.gpu.once_as_job(|cb| self.job_commands_into(cb, &job)).map_err(|e| Trouble::Vulkan(e, 0))?;
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(best)
    }

    fn set_mix(&mut self, mix: Mix) {
        (self.scale, self.shade, self.rays) = (mix.scale, mix.shade, mix.rays);
    }

    /// Sizes the heavy frame for this card (`sizing::size`), then a job that would take its share of that time alone.
    /// Every segment's record has these numbers.
    pub unsafe fn calibrate(&mut self, seed: u32) -> Result<Calibration, Trouble> {
        let heavy = FrameParams { seed, frame: 0, weight: 1.0, res: 1.0 };
        (self.job_elements, self.job_rounds) = (0, 1);
        let rays_share = self.ray_scene.is_some().then_some(self.rays_share);
        // The first frames bring the card's clock up.
        self.set_mix(Mix { scale: 1.0, shade: 1, rays: 0 });
        self.time_drawing(&heavy, WARM_UP_SECS)?;
        let (mix, target_ms) = sizing::size(rays_share, |mix| {
            self.set_mix(mix);
            self.time_drawing(&heavy, TIMING_SECS)
        })?;
        self.set_mix(mix);

        // The job: time a trial, subtract the time of an empty job, and size it from that. Corrected once if it came
        // out too long.
        if !self.no_job {
            let job_ms = JOB_SHARE * target_ms;
            let trial = (self.sizes.job_max / 4).max(64);
            let empty = self.time_job(seed, 0)?;
            let per_element = ((self.time_job(seed, trial)? - empty) / trial as f64).max(1e-7);
            let wanted = job_ms / per_element;
            self.job_rounds = ((wanted / self.sizes.job_max as f64).ceil() as u32).clamp(1, MAX_JOB_ROUNDS);
            self.job_elements = ((wanted / self.job_rounds as f64) as u32).clamp(64, self.sizes.job_max);
            let took = self.time_job(seed, self.job_elements)? - empty;
            if took > 1.5 * job_ms {
                self.job_elements = ((self.job_elements as f64 * job_ms / took) as u32).max(64);
            }
        }

        let drawing_ms = self.time_drawing(&heavy, WARM_UP_SECS)?;
        self.submit(&heavy, 0, 1, true)?;
        self.finish()?;
        self.completed = 0;
        let mut passes = Vec::new();
        if let Some(timer) = self.timer {
            let mut ticks = [0u64; PASSES.len() + 1];
            self.gpu.device.get_query_pool_results(timer, 0, &mut ticks, vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT).map_err(|e| Trouble::Vulkan(e, 0))?;
            passes = ticks.windows(2).map(|pair| pair[1].wrapping_sub(pair[0]) as f64 * self.gpu.tick_ns / 1e6).collect();
        }
        Ok(Calibration { drawing_ms, passes })
    }

    /// Records the job: clear its sums, run it, add its results up, and copy the sums to where the CPU reads them.
    unsafe fn job_commands_into(&self, cb: vk::CommandBuffer, job: &[u32; 7]) {
        let (gpu, d) = (self.gpu, &self.gpu.device);
        let compute = vk::PipelineBindPoint::COMPUTE;
        let (elements, place) = (job[5], job[6] as u64 * 4);
        let bytes = (JOB_SUM_WORDS * 4) as u64;
        gpu.checkpoint(cb, JOB_MARK);
        d.cmd_fill_buffer(cb, self.job_sums.buffer, place, bytes, 0);
        d.cmd_bind_descriptor_sets(cb, compute, self.job_layout, 0, &[self.job_set], &[]);
        d.cmd_push_constants(cb, self.job_layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes_of(job));
        if elements > 0 {
            d.cmd_bind_pipeline(cb, compute, self.pipelines.job);
            d.cmd_dispatch(cb, elements.div_ceil(64), 1, 1);
            gpu.barrier(cb);
            d.cmd_bind_pipeline(cb, compute, self.pipelines.job_sums);
            d.cmd_dispatch(cb, elements.div_ceil(64 * 64), 1, 1);
        }
        gpu.barrier(cb);
        d.cmd_copy_buffer(cb, self.job_sums.buffer, self.job_sums_read.buffer, &[vk::BufferCopy { src_offset: place, dst_offset: place, size: bytes }]);
        gpu.show_the_cpu(cb);
    }

    unsafe fn record_job(&self, cb: vk::CommandBuffer, job: &[u32; 7]) -> VkResult<()> {
        let d = &self.gpu.device;
        d.reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())?;
        d.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
        self.job_commands_into(cb, job);
        d.end_command_buffer(cb)
    }

    /// Records one drawing of a frame. `repeat` is the second drawing, which skips the hash grid's update and the ray
    /// scene's build.
    unsafe fn record(&self, cb: vk::CommandBuffer, slot: usize, f: &FrameData, repeat: bool, timed: bool) -> VkResult<()> {
        let (gpu, d, p) = (self.gpu, &self.gpu.device, &self.pipelines);
        let (compute, graphics) = (vk::PipelineBindPoint::COMPUTE, vk::PipelineBindPoint::GRAPHICS);
        let (w, h) = (f.size[0] as u32, f.size[1] as u32);
        let timer = self.timer.filter(|_| timed);
        // Starts pass `number` (from 0, as in PASSES).
        let start = |number: u32| {
            if number > 0 {
                gpu.barrier(cb);
            }
            if let Some(timer) = timer {
                d.cmd_write_timestamp(cb, vk::PipelineStageFlags::BOTTOM_OF_PIPE, timer, number);
            }
            gpu.checkpoint(cb, number as usize + 1);
        };
        let push = |numbers: [u32; 4]| d.cmd_push_constants(cb, self.layout, ALL_STAGES, 0, &bytes_of(&numbers));
        let area = |width: u32, height: u32| {
            d.cmd_set_viewport(cb, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: width as f32, height: height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(cb, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } }]);
        };
        let attachment = |view: vk::ImageView, load: vk::AttachmentLoadOp, clear: vk::ClearValue| {
            vk::RenderingAttachmentInfo::default().image_view(view).image_layout(vk::ImageLayout::GENERAL).load_op(load).store_op(vk::AttachmentStoreOp::STORE).clear_value(clear)
        };
        let begin = |colors: &[vk::RenderingAttachmentInfo], depth: Option<&vk::RenderingAttachmentInfo>, width: u32, height: u32| {
            let mut info = vk::RenderingInfo::default().render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } }).layer_count(1).color_attachments(colors);
            if let Some(depth) = depth {
                info = info.depth_attachment(depth);
            }
            d.cmd_begin_rendering(cb, &info);
            area(width, height);
        };
        let draw_scene = || {
            d.cmd_bind_vertex_buffers(cb, 0, &[self.vertices.buffer], &[0]);
            d.cmd_bind_index_buffer(cb, self.indices.buffer, 0, vk::IndexType::UINT32);
            for (mesh, batch, first, count) in [(&self.rock, ROCK_BATCH, 0, f.rocks), (&self.patch, PATCH_BATCH, f.rocks, f.patches)] {
                let mut done = 0;
                while done < count {
                    let n = batch.min(count - done);
                    d.cmd_draw_indexed(cb, mesh.indices, n, mesh.first_index, mesh.vertex_offset, first + done);
                    done += n;
                }
            }
        };
        let far = vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } };
        let black = vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } };
        let nothing = vk::ClearValue { color: vk::ClearColorValue { uint32: [u32::MAX; 4] } };
        use vk::AttachmentLoadOp as Load;

        d.reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())?;
        d.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
        if let Some(timer) = timer {
            d.cmd_reset_query_pool(cb, timer, 0, PASSES.len() as u32 + 1);
        }
        let set = [self.sets[(f.frame & 1) as usize]];
        let offset = [(slot as u64 * SLOT_BYTES) as u32];
        d.cmd_bind_descriptor_sets(cb, compute, self.layout, 0, &set, &offset);
        d.cmd_bind_descriptor_sets(cb, graphics, self.layout, 0, &set, &offset);
        // Clear this drawing's check sums. They are added up twice, at two points of the drawing (see sums.comp).
        let (place, bytes) = ((slot * SUM_WORDS * 4) as u64, (SUM_WORDS * 4) as u64);
        d.cmd_fill_buffer(cb, self.sums.buffer, place, bytes, 0);
        let add_up = |when: u32| {
            d.cmd_bind_pipeline(cb, compute, p.sums);
            for copy in 0..2 {
                gpu.barrier(cb);
                push([(slot * SUM_WORDS + copy * SET_WORDS) as u32, when, 0, 0]);
                d.cmd_dispatch(cb, w.div_ceil(64), h.div_ceil(64).min(SQUARE_ROWS as u32), 1);
            }
        };

        start(0); // placing objects
        d.cmd_bind_pipeline(cb, compute, p.animate);
        push([0, 0, 0, 0]);
        d.cmd_dispatch(cb, (f.rocks + f.patches).div_ceil(64), 1, 1);
        push([1, 0, 0, 0]);
        d.cmd_dispatch(cb, f.lights.div_ceil(64), 1, 1);

        start(1); // ray scene
        if let (Some(scene), Some(accel), false) = (&self.ray_scene, &gpu.rays, repeat || (self.still_scene && self.tree_rocks.get() == f.rocks)) {
            self.tree_rocks.set(f.rocks);
            d.cmd_bind_pipeline(cb, compute, scene.place);
            d.cmd_dispatch(cb, (f.rocks + 1).div_ceil(64), 1, 1);
            gpu.barrier(cb);
            build_tree(accel, cb, vk::AccelerationStructureTypeKHR::TOP_LEVEL, &placed_geometry(scene.placed_address), f.rocks + 1, scene.tree, scene.scratch_address);
        }

        start(2); // shadow map
        let shadow_side = ((self.shadow.width as f32 * f.shadow_used) as u32).clamp(1, self.shadow.width);
        begin(&[], Some(&attachment(self.shadow.view, Load::CLEAR, far)), shadow_side, shadow_side);
        d.cmd_bind_pipeline(cb, graphics, p.shadow);
        push([0, 0, 0, 0]);
        draw_scene();
        d.cmd_end_rendering(cb);

        start(3); // geometry
        let targets = [attachment(self.albedo.view, Load::CLEAR, black), attachment(self.normal.view, Load::CLEAR, black), attachment(self.id.view, Load::CLEAR, nothing)];
        begin(&targets, Some(&attachment(self.depth.view, Load::CLEAR, far)), w, h);
        d.cmd_bind_pipeline(cb, graphics, p.gbuffer);
        push([1, 0, 0, 0]);
        draw_scene();
        d.cmd_end_rendering(cb);

        start(4); // light lists
        d.cmd_bind_pipeline(cb, compute, p.cull);
        d.cmd_dispatch(cb, (f.tiles_x * f.tiles_y).div_ceil(64), 1, 1);

        if !repeat {
            start(5); // hash grid
            d.cmd_bind_pipeline(cb, compute, p.scatter);
            d.cmd_dispatch(cb, w.div_ceil(16), h.div_ceil(16), 1);
        }

        start(6); // lighting
        d.cmd_bind_pipeline(cb, compute, p.light);
        d.cmd_dispatch(cb, w.div_ceil(8), h.div_ceil(8), 1);
        add_up(0);

        start(7); // smoke
        begin(&[attachment(self.hdr.view, Load::LOAD, black)], Some(&attachment(self.depth.view, Load::LOAD, far)), w, h);
        d.cmd_bind_pipeline(cb, graphics, p.smoke);
        let mut drawn = 0;
        while drawn < f.particles {
            let n = SMOKE_BATCH.min(f.particles - drawn);
            d.cmd_draw(cb, 6, n, 0, drawn);
            drawn += n;
        }
        d.cmd_end_rendering(cb);

        start(8); // glow
        let level_size = |level: usize| ((w >> (level + 1)).max(1), (h >> (level + 1)).max(1));
        d.cmd_bind_pipeline(cb, graphics, p.bloom_down);
        for level in 0..BLOOM_LEVELS {
            if level > 0 {
                gpu.barrier(cb);
            }
            let (lw, lh) = level_size(level);
            begin(&[attachment(self.bloom[level].view, Load::DONT_CARE, black)], None, lw, lh);
            d.cmd_bind_descriptor_sets(cb, graphics, self.layout, 1, &[self.bloom_down_sets[level]], &[]);
            push([(level == 0) as u32, 0, 0, 0]);
            d.cmd_draw(cb, 3, 1, 0, 0);
            d.cmd_end_rendering(cb);
        }
        d.cmd_bind_pipeline(cb, graphics, p.bloom_up);
        for level in (0..BLOOM_LEVELS - 1).rev() {
            gpu.barrier(cb);
            let (lw, lh) = level_size(level);
            begin(&[attachment(self.bloom[level].view, Load::LOAD, black)], None, lw, lh);
            d.cmd_bind_descriptor_sets(cb, graphics, self.layout, 1, &[self.bloom_up_sets[level]], &[]);
            d.cmd_draw(cb, 3, 1, 0, 0);
            d.cmd_end_rendering(cb);
        }

        start(9); // final image
        d.cmd_bind_pipeline(cb, compute, p.resolve);
        d.cmd_dispatch(cb, w.div_ceil(8), h.div_ceil(8), 1);

        start(10); // check sums
        add_up(1);
        gpu.barrier(cb);
        d.cmd_copy_buffer(cb, self.sums.buffer, self.sums_read.buffer, &[vk::BufferCopy { src_offset: place, dst_offset: place, size: bytes }]);
        gpu.show_the_cpu(cb);
        if let Some(timer) = timer {
            d.cmd_write_timestamp(cb, vk::PipelineStageFlags::BOTTOM_OF_PIPE, timer, PASSES.len() as u32);
        }
        d.end_command_buffer(cb)
    }

    /// Reads the last finished picture back: width, height, and four bytes per pixel.
    pub unsafe fn picture(&self) -> VkResult<(u32, u32, Vec<u8>)> {
        let (w, h) = (self.final_image.width, self.final_image.height);
        let bytes = w as u64 * h as u64 * 4;
        let staging = self.gpu.buffer(bytes, vk::BufferUsageFlags::TRANSFER_DST, true)?;
        let region = [vk::BufferImageCopy::default().image_extent(vk::Extent3D { width: w, height: h, depth: 1 })
            .image_subresource(vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 })];
        self.gpu.once(|cb| {
            self.gpu.device.cmd_copy_image_to_buffer(cb, self.final_image.image, vk::ImageLayout::GENERAL, staging.buffer, &region);
            self.gpu.show_the_cpu(cb);
        })?;
        Ok((w, h, std::slice::from_raw_parts(staging.ptr, bytes as usize).to_vec()))
    }
}

/// Bytes of all mip levels and layers of a block-compressed texture: 8 bytes per block of 4 x 4 pixels.
fn bc_bytes(img: &Img) -> u64 {
    (0..img.mips).map(|mip| ((img.width >> mip) as u64 / 4).pow(2) * 8 * img.layers as u64).sum()
}

fn bytes_of(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|n| n.to_ne_bytes()).collect()
}

unsafe fn write_set(gpu: &Gpu, set: vk::DescriptorSet, items: &[(u32, Res)]) {
    use vk::DescriptorType as DT;
    let general = vk::ImageLayout::GENERAL;
    let buffers: Vec<_> = items.iter().map(|(_, res)| match res {
        Res::Uniform(buffer, range) => vk::DescriptorBufferInfo { buffer: *buffer, offset: 0, range: *range },
        Res::Storage(buffer) => vk::DescriptorBufferInfo { buffer: *buffer, offset: 0, range: vk::WHOLE_SIZE },
        _ => vk::DescriptorBufferInfo::default(),
    }).collect();
    let images: Vec<_> = items.iter().map(|(_, res)| match res {
        Res::Sampled(view, sampler) => vk::DescriptorImageInfo { sampler: *sampler, image_view: *view, image_layout: general },
        Res::Image(view) => vk::DescriptorImageInfo { sampler: vk::Sampler::null(), image_view: *view, image_layout: general },
        _ => vk::DescriptorImageInfo::default(),
    }).collect();
    let trees: Vec<_> = items.iter().map(|(_, res)| match res {
        Res::Accel(tree) => [*tree],
        _ => [vk::AccelerationStructureKHR::null()],
    }).collect();
    let mut tree_infos: Vec<_> = trees.iter().map(|tree| vk::WriteDescriptorSetAccelerationStructureKHR::default().acceleration_structures(tree)).collect();
    let writes: Vec<_> = items.iter().zip(tree_infos.iter_mut()).enumerate().map(|(i, ((binding, res), tree_info))| {
        let write = vk::WriteDescriptorSet::default().dst_set(set).dst_binding(*binding);
        match res {
            Res::Accel(..) => {
                let mut write = write.descriptor_type(DT::ACCELERATION_STRUCTURE_KHR).push_next(tree_info);
                write.descriptor_count = 1;
                write
            }
            Res::Uniform(..) => write.descriptor_type(DT::UNIFORM_BUFFER_DYNAMIC).buffer_info(std::slice::from_ref(&buffers[i])),
            Res::Storage(..) => write.descriptor_type(DT::STORAGE_BUFFER).buffer_info(std::slice::from_ref(&buffers[i])),
            Res::Sampled(..) => write.descriptor_type(DT::COMBINED_IMAGE_SAMPLER).image_info(std::slice::from_ref(&images[i])),
            Res::Image(..) => write.descriptor_type(DT::STORAGE_IMAGE).image_info(std::slice::from_ref(&images[i])),
        }
    }).collect();
    gpu.device.update_descriptor_sets(&writes, &[]);
}

/// The build flags of each kind of tree. The shapes are built once and traced often, the scene is built every frame.
fn tree_flags(ty: vk::AccelerationStructureTypeKHR) -> vk::BuildAccelerationStructureFlagsKHR {
    if ty == vk::AccelerationStructureTypeKHR::TOP_LEVEL { vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_BUILD } else { vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE }
}

/// Allocates a tree over `geometry` with up to `count` entries. Returns it, and the address of its build's working
/// memory.
unsafe fn make_tree(gpu: &Gpu, accel: &ash::khr::acceleration_structure::Device, ty: vk::AccelerationStructureTypeKHR, geometry: &[vk::AccelerationStructureGeometryKHR; 1], count: u32) -> VkResult<(vk::AccelerationStructureKHR, u64)> {
    use vk::BufferUsageFlags as BU;
    let info = vk::AccelerationStructureBuildGeometryInfoKHR::default().ty(ty).flags(tree_flags(ty)).mode(vk::BuildAccelerationStructureModeKHR::BUILD).geometries(geometry);
    let mut needs = vk::AccelerationStructureBuildSizesInfoKHR::default();
    accel.get_acceleration_structure_build_sizes(vk::AccelerationStructureBuildTypeKHR::DEVICE, &info, &[count], &mut needs);
    let storage = gpu.buffer(needs.acceleration_structure_size, BU::ACCELERATION_STRUCTURE_STORAGE_KHR | BU::SHADER_DEVICE_ADDRESS, false)?;
    let tree = accel.create_acceleration_structure(&vk::AccelerationStructureCreateInfoKHR::default().buffer(storage.buffer).size(needs.acceleration_structure_size).ty(ty), None)?;
    let scratch = gpu.buffer(needs.build_scratch_size + gpu.scratch_alignment, BU::STORAGE_BUFFER | BU::SHADER_DEVICE_ADDRESS, false)?;
    Ok((tree, gpu.address(&scratch).next_multiple_of(gpu.scratch_alignment)))
}

/// Records the build of a tree over the first `count` entries of `geometry`.
unsafe fn build_tree(accel: &ash::khr::acceleration_structure::Device, cb: vk::CommandBuffer, ty: vk::AccelerationStructureTypeKHR, geometry: &[vk::AccelerationStructureGeometryKHR; 1], count: u32, tree: vk::AccelerationStructureKHR, scratch_address: u64) {
    let info = vk::AccelerationStructureBuildGeometryInfoKHR::default().ty(ty).flags(tree_flags(ty)).mode(vk::BuildAccelerationStructureModeKHR::BUILD).geometries(geometry)
        .dst_acceleration_structure(tree).scratch_data(vk::DeviceOrHostAddressKHR { device_address: scratch_address });
    let range = [vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(count)];
    accel.cmd_build_acceleration_structures(cb, &[info], &[&range]);
}

/// The input for building the scene's tree: a list of placed shapes at this address.
fn placed_geometry(address: u64) -> [vk::AccelerationStructureGeometryKHR<'static>; 1] {
    let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default().array_of_pointers(false).data(vk::DeviceOrHostAddressConstKHR { device_address: address });
    [vk::AccelerationStructureGeometryKHR::default().geometry_type(vk::GeometryTypeKHR::INSTANCES).geometry(vk::AccelerationStructureGeometryDataKHR { instances }).flags(vk::GeometryFlagsKHR::OPAQUE)]
}

/// Makes the ray scene: four shapes of rock and the ground, each with a tree over its triangles that is built here,
/// and a tree over all the placed rocks that is rebuilt for every frame. Also returns the two buffers that the
/// placing shader needs: the places, and the addresses of the shapes. None on a card that can't trace rays.
unsafe fn make_ray_scene(gpu: &'static Gpu, sizes: &Sizes, layout: vk::PipelineLayout) -> VkResult<Option<(RayScene, Buf, Buf)>> {
    use vk::BufferUsageFlags as BU;
    let Some(accel) = &gpu.rays else { return Ok(None) };
    let input = BU::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR | BU::SHADER_DEVICE_ADDRESS;
    let bottom = vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL;
    let mut meshes = Vec::new();
    for shape in 0..4 {
        // A rock: a sphere pushed in and out, differently for each shape.
        let (mut points, triangles) = icosphere(sizes.ray_level);
        let k = shape as f32;
        for p in &mut points {
            let bump = (p[0] * (5.0 + k) + k).sin() * (p[1] * 4.0 - k).sin() + 0.5 * (p[2] * 11.0 + k).sin() * (p[0] * 13.0).sin() + 0.2 * (p[1] * 31.0).sin() * (p[2] * 29.0 + k).sin();
            let r = 0.5 * (0.75 + 0.2 * bump);
            *p = [p[0] * r, p[1] * r, p[2] * r];
        }
        meshes.push((points, triangles));
    }
    // The ground: as wide as the scene, with hills.
    let (mut points, triangles) = flat_grid(sizes.ray_ground_quads);
    for p in &mut points {
        let (x, z) = ((p[0] - 0.5) * 200.0, (p[2] - 0.5) * 200.0);
        *p = [x, 4.0 * (x * 0.07).sin() * (z * 0.05).cos() + 1.5 * (x * 0.31 + z * 0.17).sin(), z];
    }
    meshes.push((points, triangles));

    let shapes = gpu.buffer(meshes.len() as u64 * 8, BU::STORAGE_BUFFER, true)?;
    for (i, (points, triangles)) in meshes.iter().enumerate() {
        let (vertices, indices) = (gpu.buffer(points.len() as u64 * 12, input, true)?, gpu.buffer(triangles.len() as u64 * 4, input, true)?);
        std::ptr::copy_nonoverlapping(points.as_ptr() as *const u8, vertices.ptr, points.len() * 12);
        std::ptr::copy_nonoverlapping(triangles.as_ptr() as *const u8, indices.ptr, triangles.len() * 4);
        let data = vk::AccelerationStructureGeometryTrianglesDataKHR::default().vertex_format(vk::Format::R32G32B32_SFLOAT).vertex_stride(12).max_vertex(points.len() as u32 - 1)
            .vertex_data(vk::DeviceOrHostAddressConstKHR { device_address: gpu.address(&vertices) })
            .index_type(vk::IndexType::UINT32).index_data(vk::DeviceOrHostAddressConstKHR { device_address: gpu.address(&indices) });
        let geometry = [vk::AccelerationStructureGeometryKHR::default().geometry_type(vk::GeometryTypeKHR::TRIANGLES).geometry(vk::AccelerationStructureGeometryDataKHR { triangles: data }).flags(vk::GeometryFlagsKHR::OPAQUE)];
        let count = triangles.len() as u32 / 3;
        let (tree, scratch_address) = make_tree(gpu, accel, bottom, &geometry, count)?;
        gpu.once(|cb| build_tree(accel, cb, bottom, &geometry, count, tree, scratch_address))?;
        let address = accel.get_acceleration_structure_device_address(&vk::AccelerationStructureDeviceAddressInfoKHR::default().acceleration_structure(tree));
        (shapes.ptr as *mut u64).add(i).write_unaligned(address);
    }

    let most = MAX_ROCKS + 1;
    let placed = gpu.buffer(most as u64 * 64, BU::STORAGE_BUFFER | input, false)?;
    let placed_address = gpu.address(&placed);
    let (tree, scratch_address) = make_tree(gpu, accel, vk::AccelerationStructureTypeKHR::TOP_LEVEL, &placed_geometry(placed_address), most)?;
    let place = gpu.compute_pipeline(layout, spirv!("tlas.comp"))?;
    Ok(Some((RayScene { tree, placed_address, scratch_address, place }, placed, shapes)))
}

/// A sphere of 20 * 4^level triangles, wound counter-clockwise seen from outside.
fn icosphere(level: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let t = (1.0 + 5f32.sqrt()) / 2.0;
    let mut points: Vec<[f32; 3]> = [[-1.0, t, 0.0], [1.0, t, 0.0], [-1.0, -t, 0.0], [1.0, -t, 0.0], [0.0, -1.0, t], [0.0, 1.0, t], [0.0, -1.0, -t], [0.0, 1.0, -t], [t, 0.0, -1.0], [t, 0.0, 1.0], [-t, 0.0, -1.0], [-t, 0.0, 1.0]]
        .iter().map(|p| normalize(*p)).collect();
    let mut triangles: Vec<[u32; 3]> = vec![[0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
        [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1]];
    for _ in 0..level {
        let mut middles = std::collections::HashMap::new();
        let mut middle = |a: u32, b: u32, points: &mut Vec<[f32; 3]>| {
            *middles.entry((a.min(b), a.max(b))).or_insert_with(|| {
                let (p, q) = (points[a as usize], points[b as usize]);
                points.push(normalize([p[0] + q[0], p[1] + q[1], p[2] + q[2]]));
                points.len() as u32 - 1
            })
        };
        let mut finer = Vec::with_capacity(triangles.len() * 4);
        for [a, b, c] in triangles {
            let (ab, bc, ca) = (middle(a, b, &mut points), middle(b, c, &mut points), middle(c, a, &mut points));
            finer.extend([[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
        }
        triangles = finer;
    }
    (points, triangles.into_iter().flatten().collect())
}

/// A flat square of `quads` x `quads` squares over 0..1 in x and z, wound counter-clockwise seen from above.
fn flat_grid(quads: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let across = quads + 1;
    let points = (0..across * across).map(|i| [(i % across) as f32 / quads as f32, 0.0, (i / across) as f32 / quads as f32]).collect();
    let mut triangles = Vec::with_capacity((quads * quads * 6) as usize);
    for z in 0..quads {
        for x in 0..quads {
            let (a, b, c, d) = (z * across + x, z * across + x + 1, (z + 1) * across + x, (z + 1) * across + x + 1);
            triangles.extend([a, c, b, b, c, d]);
        }
    }
    (points, triangles)
}

// Matrices are stored column by column, as the shaders read them.
type Mat = [f32; 16];

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / length, v[1] / length, v[2] / length]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// a * b: applies b first.
fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut m = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            m[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
        }
    }
    m
}

/// A view from `eye` towards `target` with y up. Also returns the directions to the viewer's right and up.
fn look_at(eye: [f32; 3], target: [f32; 3]) -> (Mat, [f32; 3], [f32; 3]) {
    let forward = normalize([target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]]);
    let right = normalize(cross(forward, [0.0, 1.0, 0.0]));
    let up = cross(right, forward);
    let m = [right[0], up[0], -forward[0], 0.0, right[1], up[1], -forward[1], 0.0, right[2], up[2], -forward[2], 0.0, -dot(right, eye), -dot(up, eye), dot(forward, eye), 1.0];
    (m, right, up)
}

/// Vulkan's conventions: y points down on screen and depth runs from 0 (near) to 1 (far).
fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat {
    let f = 1.0 / (fov_y / 2.0).tan();
    let mut m = [0.0; 16];
    m[0] = f / aspect;
    m[5] = -f;
    m[10] = far / (near - far);
    m[11] = -1.0;
    m[14] = near * far / (near - far);
    m
}

fn ortho(half_width: f32, half_height: f32, near: f32, far: f32) -> Mat {
    let mut m = [0.0; 16];
    m[0] = 1.0 / half_width;
    m[5] = -1.0 / half_height;
    m[10] = 1.0 / (near - far);
    m[14] = near / (near - far);
    m[15] = 1.0;
    m
}

fn inverse(m: &Mat) -> Mat {
    let mut inv = [0.0f32; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15] + m[9] * m[7] * m[14] + m[13] * m[6] * m[11] - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15] - m[8] * m[7] * m[14] - m[12] * m[6] * m[11] + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15] + m[8] * m[7] * m[13] + m[12] * m[5] * m[11] - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14] - m[8] * m[6] * m[13] - m[12] * m[5] * m[10] + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15] - m[9] * m[3] * m[14] - m[13] * m[2] * m[11] + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15] + m[8] * m[3] * m[14] + m[12] * m[2] * m[11] - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15] - m[8] * m[3] * m[13] - m[12] * m[1] * m[11] + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14] + m[8] * m[2] * m[13] + m[12] * m[1] * m[10] - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15] + m[5] * m[3] * m[14] + m[13] * m[2] * m[7] - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15] - m[4] * m[3] * m[14] - m[12] * m[2] * m[7] + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15] + m[4] * m[3] * m[13] + m[12] * m[1] * m[7] - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14] - m[4] * m[2] * m[13] - m[12] * m[1] * m[6] + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11] - m[5] * m[3] * m[10] - m[9] * m[2] * m[7] + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11] + m[4] * m[3] * m[10] + m[8] * m[2] * m[7] - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11] - m[4] * m[3] * m[9] - m[8] * m[1] * m[7] + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10] + m[4] * m[2] * m[9] + m[8] * m[1] * m[6] - m[8] * m[2] * m[5];
    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    inv.map(|x| x / det)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_that_does_not_come_back_is_no_clean_end() {
        // While the test runs, the driver gets up to 40 seconds to report an error.
        assert!(!given_up_on(39.0, false) && given_up_on(40.0, false));
        // After a stop request, a frame on its way is still waited for, and counts as a stall from 10 seconds on.
        assert!(!given_up_on(0.5, true) && !given_up_on(9.5, true) && given_up_on(10.0, true) && given_up_on(25.0, true));
    }

    #[test]
    fn a_smaller_grid_or_pool_is_said() {
        assert_eq!(smaller_sizes((1 << 26, 1 << 26), (1 << 25, 1 << 25)), None);
        assert_eq!(smaller_sizes((1 << 26, 1 << 24), (1 << 25, 1 << 25)).unwrap(), "With a hash grid of 64 MiB in place of 256 MiB");
        assert_eq!(smaller_sizes((1 << 26, 1 << 24), (1 << 25, 1 << 23)).unwrap(), "With a hash grid of 64 MiB in place of 256 MiB and a pool for the job of 32 MiB in place of 128 MiB");
        assert_eq!(smaller_sizes((1 << 16, 1 << 16), (1 << 16, 1 << 15)).unwrap(), "With a pool for the job of 0.125 MiB in place of 0.25 MiB");
    }

    #[test]
    fn the_largest_job_fits_the_work_groups_that_the_card_takes() {
        // Vulkan promises 65,535 groups in a dispatch's first direction. The usual largest job is one group more.
        assert_eq!(most_job_elements(1 << 22, 65535), 65535 * 64);
        // A card that takes more keeps the usual size, and so does the small job on the software driver.
        assert_eq!(most_job_elements(1 << 22, i32::MAX as u32), 1 << 22);
        assert_eq!(most_job_elements(1 << 12, 65535), 1 << 12);
    }

    #[test]
    fn meshes_have_the_sizes_the_shaders_count_on() {
        let (points, triangles) = icosphere(4);
        assert_eq!((points.len(), triangles.len()), (2562, 5120 * 3));
        // Triangle numbers must fit the 13 bits that the geometry pass has for them.
        assert!(triangles.len() / 3 <= 8192);
        let (points, triangles) = flat_grid(64);
        assert_eq!((points.len(), triangles.len()), (65 * 65, 64 * 64 * 6));
        assert!(triangles.len() / 3 <= 8192);
    }

    #[test]
    fn a_smaller_picture_has_fewer_squares() {
        assert_eq!(squares_in(2560, 1440), 920);
        assert_eq!(squares_in(1280, 720), 240);
        assert_eq!((squares_in(64, 64), squares_in(65, 64), squares_in(16, 16)), (1, 2, 1));
    }

    #[test]
    fn a_difference_is_told_by_kind_and_square() {
        let clean = vec![7u32; SET_WORDS];
        assert!(describe_difference([&clean, &clean], [&clean, &clean], 0, 920).is_none());

        // The second drawing's final image is wrong in one square, in both of its sets.
        let final_image = SUM_KINDS.iter().position(|k| *k == "final image").unwrap();
        let mut wrong = clean.clone();
        wrong[final_image * SQUARES + 13 * SQUARES_ACROSS + 5] ^= 1;
        let (what, details) = describe_difference([&clean, &clean], [&wrong, &wrong], 0, 920).unwrap();
        assert_eq!(what, "The same frame drawn twice gave two results. They differ in: final image (1 square). The picture has 920 squares of 64 x 64 pixels.");
        assert_eq!(details, json!({"final image": {"squares": 1, "at": [[5, 13]]}}));

        // One of a drawing's two sets is off: the error is in the adding up, not in the drawing.
        let (what, details) = describe_difference([&clean, &wrong], [&clean, &clean], 0, 920).unwrap();
        assert_eq!(what, "A drawing's results, added up twice, gave two sums for: final image (1 square).");
        assert_eq!(details, json!({"adding up": {"final image": {"squares": 1, "at": [[5, 13]]}}}));

        // The job alone, and then all kinds at once.
        let (what, details) = describe_difference([&clean, &clean], [&clean, &clean], 3, 920).unwrap();
        assert_eq!(what, "The job beside the frame, run twice, gave two results: 3 of its 32 sums differ.");
        assert_eq!(details, json!({"job": 3}));
        let mut lit = wrong.clone();
        for square in 0..40 {
            lit[2 * SQUARES + square] += 1;
        }
        let (what, details) = describe_difference([&clean, &clean], [&lit, &lit], 1, 920).unwrap();
        assert!(what.contains("They differ in: lighting (40 squares), final image (1 square).") && what.contains("1 of its 32 sums"));
        assert_eq!(details["lighting"]["squares"], 40);
        assert_eq!(details["lighting"]["at"].as_array().unwrap().len(), SQUARES_NAMED);
    }

    #[test]
    fn triangles_face_outwards() {
        let (points, triangles) = icosphere(2);
        for t in triangles.chunks(3) {
            let (a, b, c) = (points[t[0] as usize], points[t[1] as usize], points[t[2] as usize]);
            let n = cross([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            assert!(dot(n, a) > 0.0);
        }
        let (points, triangles) = flat_grid(4);
        for t in triangles.chunks(3) {
            let (a, b, c) = (points[t[0] as usize], points[t[1] as usize], points[t[2] as usize]);
            let n = cross([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            assert!(n[1] > 0.0);
        }
    }

    #[test]
    fn a_matrix_times_its_inverse_changes_nothing() {
        let (view, _, _) = look_at([95.0, 38.0, 12.0], [0.0, 6.0, 0.0]);
        let m = mul(&perspective(1.0, 16.0 / 9.0, 0.5, 700.0), &view);
        let product = mul(&m, &inverse(&m));
        for (i, x) in product.iter().enumerate() {
            assert!((x - if i % 5 == 0 { 1.0 } else { 0.0 }).abs() < 1e-3, "{product:?}");
        }
    }

    /// The members of the block `Frame` in a compiled shader, each with its offset in bytes. Empty if the shader has
    /// no such block.
    fn frame_block(spirv: &[u8]) -> Vec<(String, u32)> {
        let words: Vec<u32> = spirv.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect();
        assert_eq!(words[0], 0x0723_0203, "not SPIR-V");
        let text = |words: &[u32]| String::from_utf8(words.iter().flat_map(|word| word.to_le_bytes()).take_while(|byte| *byte != 0).collect()).unwrap();
        // After a header of five words come the instructions. Each starts with its length in words and its number:
        // 5 names a type, 6 names a member of one, and 72 with 35 gives a member its offset.
        let (mut at, mut block, mut names, mut offsets) = (5, None, Vec::new(), Vec::new());
        while at < words.len() {
            let (length, instruction) = ((words[at] >> 16) as usize, words[at] & 0xffff);
            let has = &words[at + 1..at + length];
            match instruction {
                5 if text(&has[1..]) == "Frame" => block = Some(has[0]),
                6 => names.push((has[0], has[1], text(&has[2..]))),
                72 if has[2] == 35 => offsets.push((has[0], has[1], has[3])),
                _ => {}
            }
            at += length;
        }
        let offset_of = |member: u32| offsets.iter().find(|(of, nth, _)| Some(*of) == block && *nth == member).expect("an offset for every member").2;
        names.iter().filter(|(of, ..)| Some(*of) == block).map(|(_, member, name)| (name.clone(), offset_of(*member))).collect()
    }

    #[test]
    fn the_frame_data_is_laid_out_as_the_shaders_read_it() {
        macro_rules! places {
            ($($field:ident),*) => { vec![$((stringify!($field).to_string(), std::mem::offset_of!(FrameData, $field) as u32)),*] };
        }
        let mut here = places!(view_proj, inv_view_proj, light_view_proj, camera_pos, camera_right, camera_up, sun_dir, size, full, seed, frame, rocks, patches, lights, particles, grid_mask, tiles_x, tiles_y, patches_across, time, shadow_used, shade, rays);
        // The shaders have the two spare words as two members.
        let spare = std::mem::offset_of!(FrameData, spare) as u32;
        here.extend([("spare1".to_string(), spare), ("spare2".to_string(), spare + 4)]);
        assert_eq!(spare as usize + 8, std::mem::size_of::<FrameData>());

        // Every compiled shader that has the frame data has it with these names at these places.
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gpu/core");
        let mut with_it = 0;
        for file in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).filter(|file| file.extension().is_some_and(|ending| ending == "spv")) {
            let there = frame_block(&std::fs::read(&file).unwrap());
            if !there.is_empty() {
                assert_eq!(there, here, "{:?}", file.file_name().unwrap());
                with_it += 1;
            }
        }
        assert!(with_it >= 10, "only {with_it} compiled shaders have the frame data");
        assert_eq!(std::mem::size_of::<FrameData>(), 352);
        assert!(std::mem::size_of::<FrameData>() as u64 <= SLOT_BYTES);
    }
}
