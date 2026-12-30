//! The SYS load. It copies data within the card on Vulkan's copy-only queue and checks every byte. Data goes back and
//! forth between two buffers many times, so a single flipped bit survives until the next check. One queue makes one
//! full-speed stream of large copies or textures.
//!
//! Every copy shifts the data by one step (`STEP`), and what goes past the end comes in at the start. So a copy
//! always writes something other than what was there before, and a copy that is skipped or incomplete leaves wrong
//! data behind.

use super::{emit, hash, stop_requested, Fatal, Reason};
use ash::{vk, Device};
use serde_json::json;
use std::time::Instant;

const MIB: u64 = 1 << 20;
/// How long one job runs before the next takes over with new data.
const JOB_SECS: f64 = 5.0;
/// Copy for this long between checks.
const CHECK_EVERY_SECS: f64 = 0.4;
/// One piece of GPU work. Windows resets the driver after 2 seconds, so stay far below that.
const SUBMIT_SECS: f64 = 0.04;
const MAX_DETAILS: usize = 6;
/// How far every copy shifts the data, in bytes. Whether a copy fails can depend on the data and on a bit's position
/// within 32 bytes. With a step this long the same 32 bytes stay together, in the same order. It is also a whole
/// number of the texture's rows.
const STEP: u64 = 64 << 10;

#[derive(Clone, Copy)]
enum Job {
    /// Whole-buffer copies of this many bytes.
    Linear(u64),
    /// Buffer to texture and back; width and height in pixels of 4 bytes.
    Texture(u32, u32),
}

impl Job {
    fn bytes(self) -> u64 {
        match self {
            Job::Linear(n) => n,
            Job::Texture(w, h) => w as u64 * h as u64 * 4,
        }
    }
    fn name(self) -> String {
        match self {
            Job::Linear(n) => format!("linear {} MiB", n / MIB),
            Job::Texture(..) => format!("texture {} MiB", self.bytes() / MIB),
        }
    }
}

type VkResult<T> = Result<T, vk::Result>;

pub fn run() -> Result<(), Fatal> {
    let jobs = if crate::variables::SYS_TINY.is_set() { [Job::Linear(16 * MIB), Job::Texture(1024, 1024)] } else { [Job::Linear(256 * MIB), Job::Texture(2048, 2048)] };
    let inject = super::inject_fault("sys");
    // The data that the copies are compared with, with room for the largest job. It is allocated once, before the
    // load is ready, so that the load is left out on a PC that has no memory for it.
    let most = jobs.iter().map(|job| job.bytes()).max().unwrap_or(0);
    let mut want: Vec<u32> = Vec::new();
    want.try_reserve_exact((most / 4) as usize).map_err(|_| Fatal::unavailable(Reason::OutOfMemory, format!("the PC has no memory for {} MiB of data to compare the copies with", most / MIB)))?;
    want.resize((most / 4) as usize, 0);
    unsafe {
        let entry = crate::loads::vulkan()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
        let instance = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None).map_err(|e| Fatal::unavailable(Reason::NoVulkan, format!("Vulkan didn't start ({e:?})")))?;
        let cards = crate::loads::vulkan_cards(&instance)?;
        let card = *cards.iter().find(|c| instance.get_physical_device_properties(**c).vendor_id == 0x10de).ok_or_else(|| Fatal::unavailable(Reason::NoCard, "Vulkan found no NVIDIA card"))?;
        let card_name = instance.get_physical_device_properties(card).device_name_as_c_str().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

        // The queue family that can only copy uses the copy engine. Other families would do the copies on other
        // hardware.
        use vk::QueueFlags as Q;
        let other_work = Q::GRAPHICS | Q::COMPUTE | Q::VIDEO_DECODE_KHR | Q::VIDEO_ENCODE_KHR | Q::OPTICAL_FLOW_NV;
        let families = instance.get_physical_device_queue_family_properties(card);
        let family = families.iter().position(|f| f.queue_flags.contains(Q::TRANSFER) && !f.queue_flags.intersects(other_work))
            .ok_or_else(|| Fatal::unavailable(Reason::CardNotSupported, format!("{card_name} has no copy-only queue in Vulkan, so the copy engine can't be tested")))? as u32;
        let queue_info = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
        let device = instance.create_device(card, &vk::DeviceCreateInfo::default().queue_create_infos(&queue_info), None).map_err(|e| Fatal::vulkan_set_up(format!("Vulkan couldn't open {card_name}"), e))?;
        let ctx = Ctx { device: &device, memory: instance.get_physical_device_memory_properties(card), family, queue: device.get_device_queue(family, 0) };

        let mut lanes = Vec::new();
        for job in jobs {
            lanes.push(Lane::new(&ctx, job).map_err(|e| Fatal::vulkan_set_up(format!("couldn't set up {}", job.name()), e))?);
        }
        emit(json!({"type": "ready", "info": format!("copy-only queue family {family} on {card_name}")}));

        let mut round = 0u32;
        while !stop_requested() {
            for lane in &lanes {
                // New data for every job, since whether a copy fails can depend on the data.
                let seed = 0x1234567u32.wrapping_mul(round + 1);
                lane.run(&mut want[..lane.words], seed, inject && round == 0).map_err(|e| Fatal::driver(format!("Vulkan error during {}: {e:?} ({e})", lane.job.name())))?;
                round += 1;
                if stop_requested() {
                    break;
                }
            }
        }
        device.device_wait_idle().ok();
    }
    Ok(())
}

struct Ctx<'a> {
    device: &'a Device,
    memory: vk::PhysicalDeviceMemoryProperties,
    family: u32,
    queue: vk::Queue,
}

impl Ctx<'_> {
    unsafe fn allocate(&self, needs: vk::MemoryRequirements, wanted: &[vk::MemoryPropertyFlags]) -> VkResult<vk::DeviceMemory> {
        for flags in wanted {
            for i in 0..self.memory.memory_type_count {
                if needs.memory_type_bits >> i & 1 == 1 && self.memory.memory_types[i as usize].property_flags.contains(*flags) {
                    return self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(i), None);
                }
            }
        }
        Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
    }

    /// A buffer on the card, or one the CPU can read and write (`host`).
    unsafe fn buffer(&self, bytes: u64, host: bool) -> VkResult<(vk::Buffer, vk::DeviceMemory)> {
        use vk::MemoryPropertyFlags as F;
        let info = vk::BufferCreateInfo::default().size(bytes).usage(vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST);
        let buffer = self.device.create_buffer(&info, None)?;
        let visible = F::HOST_VISIBLE | F::HOST_COHERENT;
        let wanted: &[F] = if host { &[visible | F::HOST_CACHED, visible] } else { &[F::DEVICE_LOCAL] };
        let memory = self.allocate(self.device.get_buffer_memory_requirements(buffer), wanted)?;
        self.device.bind_buffer_memory(buffer, memory, 0)?;
        Ok((buffer, memory))
    }
}

/// One job with its buffers and recorded commands. Buffers A and B are on the card. The CPU fills and checks them
/// through `staging`.
struct Lane<'a> {
    ctx: &'a Ctx<'a>,
    job: Job,
    a: vk::Buffer,
    b: vk::Buffer,
    texture: Option<vk::Image>,
    /// Both halves of the staging buffer, as 32-bit words: a copy of A, then a copy of B.
    staging: *mut u32,
    words: usize,
    /// Fills A from the first half of staging and copies A to B, shifted by one step.
    upload: vk::CommandBuffer,
    /// Copies A and B into the two halves of staging.
    download: vk::CommandBuffer,
    /// Copies B to A and A to B, as many times as fit in one submit.
    chain: vk::CommandBuffer,
    fence: vk::Fence,
}

impl<'a> Lane<'a> {
    unsafe fn new(ctx: &'a Ctx<'a>, job: Job) -> VkResult<Lane<'a>> {
        let d = ctx.device;
        let n = job.bytes();
        let (a, _) = ctx.buffer(n, false)?;
        let (b, _) = ctx.buffer(n, false)?;
        let (staging_buffer, staging_memory) = ctx.buffer(2 * n, true)?;
        let staging = d.map_memory(staging_memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())? as *mut u32;
        let mut texture = None;
        if let Job::Texture(width, height) = job {
            let info = vk::ImageCreateInfo::default().image_type(vk::ImageType::TYPE_2D).format(vk::Format::R32_UINT).extent(vk::Extent3D { width, height, depth: 1 })
                .mip_levels(1).array_layers(1).samples(vk::SampleCountFlags::TYPE_1).tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST);
            let image = d.create_image(&info, None)?;
            let memory = ctx.allocate(d.get_image_memory_requirements(image), &[vk::MemoryPropertyFlags::DEVICE_LOCAL])?;
            d.bind_image_memory(image, memory, 0)?;
            texture = Some(image);
        }
        let pool = d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)?;
        let cb = d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(3))?;
        let fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
        let lane = Lane { ctx, job, a, b, texture, staging, words: (n / 4) as usize, upload: cb[0], download: cb[1], chain: cb[2], fence };

        let whole = [vk::BufferCopy::default().size(n)];
        d.begin_command_buffer(lane.upload, &vk::CommandBufferBeginInfo::default())?;
        d.cmd_copy_buffer(lane.upload, staging_buffer, a, &whole);
        lane.copy(lane.upload, a, b);
        d.end_command_buffer(lane.upload)?;

        d.begin_command_buffer(lane.download, &vk::CommandBufferBeginInfo::default())?;
        lane.wait_for_copies(lane.download, vk::PipelineStageFlags::TRANSFER, READ_WRITE);
        d.cmd_copy_buffer(lane.download, a, staging_buffer, &whole);
        d.cmd_copy_buffer(lane.download, b, staging_buffer, &[vk::BufferCopy { src_offset: 0, dst_offset: n, size: n }]);
        lane.wait_for_copies(lane.download, vk::PipelineStageFlags::HOST, vk::AccessFlags::HOST_READ);
        d.end_command_buffer(lane.download)?;
        Ok(lane)
    }

    /// Makes what follows in `cb` wait for the copies recorded before it.
    unsafe fn wait_for_copies(&self, cb: vk::CommandBuffer, next_stage: vk::PipelineStageFlags, next_access: vk::AccessFlags) {
        let barrier = [vk::MemoryBarrier::default().src_access_mask(READ_WRITE).dst_access_mask(next_access)];
        self.ctx.device.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, next_stage, vk::DependencyFlags::empty(), &barrier, &[], &[]);
    }

    /// Records one copy from `from` to `to`, shifted by one step: directly, or through the texture.
    unsafe fn copy(&self, cb: vk::CommandBuffer, from: vk::Buffer, to: vk::Buffer) {
        let d = self.ctx.device;
        self.wait_for_copies(cb, vk::PipelineStageFlags::TRANSFER, READ_WRITE);
        let (Job::Texture(width, height), Some(image)) = (self.job, self.texture) else {
            let rest = self.job.bytes() - STEP;
            d.cmd_copy_buffer(cb, from, to, &[vk::BufferCopy { src_offset: 0, dst_offset: STEP, size: rest }, vk::BufferCopy { src_offset: rest, dst_offset: 0, size: STEP }]);
            return;
        };
        use vk::ImageLayout as L;
        let colour = vk::ImageAspectFlags::COLOR;
        // Rows of the texture, from `row` on, and where they are in the buffer.
        let rows = |row: u32, count: u32, buffer_offset: u64| vk::BufferImageCopy::default().buffer_offset(buffer_offset)
            .image_subresource(vk::ImageSubresourceLayers { aspect_mask: colour, mip_level: 0, base_array_layer: 0, layer_count: 1 })
            .image_offset(vk::Offset3D { x: 0, y: row as i32, z: 0 }).image_extent(vk::Extent3D { width, height: count, depth: 1 });
        let step = (STEP / (width as u64 * 4)) as u32;
        let change_layout = |old, new| {
            let barrier = [vk::ImageMemoryBarrier::default().src_access_mask(READ_WRITE).dst_access_mask(READ_WRITE).old_layout(old).new_layout(new).image(image)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED).dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(vk::ImageSubresourceRange { aspect_mask: colour, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1 })];
            d.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &barrier);
        };
        change_layout(L::UNDEFINED, L::TRANSFER_DST_OPTIMAL);
        d.cmd_copy_buffer_to_image(cb, from, image, L::TRANSFER_DST_OPTIMAL, &[rows(0, height, 0)]);
        change_layout(L::TRANSFER_DST_OPTIMAL, L::TRANSFER_SRC_OPTIMAL);
        d.cmd_copy_image_to_buffer(cb, image, L::TRANSFER_SRC_OPTIMAL, to, &[rows(0, height - step, STEP), rows(height - step, step, 0)]);
    }

    /// Records `pairs` round trips (B to A, A to B) into the chain.
    unsafe fn record_chain(&self, pairs: u32) -> VkResult<()> {
        let d = self.ctx.device;
        d.begin_command_buffer(self.chain, &vk::CommandBufferBeginInfo::default())?;
        for _ in 0..pairs {
            self.copy(self.chain, self.b, self.a);
            self.copy(self.chain, self.a, self.b);
        }
        d.end_command_buffer(self.chain)
    }

    /// Runs recorded commands and waits for them. Returns the seconds it took.
    unsafe fn submit(&self, cb: vk::CommandBuffer) -> VkResult<f64> {
        let d = self.ctx.device;
        let start = Instant::now();
        let list = [cb];
        d.queue_submit(self.ctx.queue, &[vk::SubmitInfo::default().command_buffers(&list)], self.fence)?;
        d.wait_for_fences(&[self.fence], true, 20_000_000_000)?;
        let secs = start.elapsed().as_secs_f64();
        d.reset_fences(&[self.fence])?;
        Ok(secs)
    }

    /// Copies for `JOB_SECS` with data made from `seed`, checking as it goes. The data is put into `want`, which has
    /// one word for each of the job's. `inject` flips one bit, to show that the check works.
    unsafe fn run(&self, want: &mut [u32], seed: u32, inject: bool) -> VkResult<()> {
        want.iter_mut().zip(0u32..).for_each(|(word, i)| *word = hash(i ^ seed));
        let want = &*want;
        // Puts the data into the first half of staging, where the upload takes it from.
        let stage = || std::ptr::copy_nonoverlapping(want.as_ptr(), self.staging, self.words);
        stage();
        if inject {
            *self.staging.add(self.words / 3) ^= 1 << 11;
        }
        self.submit(self.upload)?;

        // Time one round trip, then put as many in a submit as fit in SUBMIT_SECS.
        self.record_chain(1)?;
        self.submit(self.chain)?;
        let one = self.submit(self.chain)?;
        let steps_around = self.job.bytes() / STEP;
        let pairs = pairs_for(SUBMIT_SECS / one, steps_around);
        self.record_chain(pairs)?;
        // How many steps the data in A has been shifted since the upload: two for each round trip. B is one step
        // ahead.
        let mut moved = 2 * 2;
        let bytes_per_submit = self.job.bytes() as f64 * 2.0 * pairs as f64 * if self.texture.is_some() { 2.0 } else { 1.0 };

        let job_start = Instant::now();
        let mut checked = false;
        while job_start.elapsed().as_secs_f64() < JOB_SECS && !stop_requested() {
            let (segment, mut bytes, mut secs) = (Instant::now(), 0.0, 0.0);
            while segment.elapsed().as_secs_f64() < CHECK_EVERY_SECS {
                secs += self.submit(self.chain)?;
                moved += 2 * pairs as u64;
                bytes += bytes_per_submit;
            }
            if !self.check(want, moved)? {
                stage();
                self.submit(self.upload)?;
                moved = 0;
            }
            checked = true;
            emit(json!({"type": "progress", "speed": bytes / secs / 1e9, "job": self.job.name()}));
        }
        // A stop while the job was set up leaves the copies of the set-up, which no check has seen. They are checked
        // before the job ends.
        if !checked {
            self.check(want, moved)?;
        }
        Ok(())
    }

    /// Reads both buffers back and compares them with `want`. Since the upload, the data in A has been shifted by
    /// `moved` steps, and that in B by one more. Wrong words are reported. Returns whether all of it was right.
    unsafe fn check(&self, want: &[u32], moved: u64) -> VkResult<bool> {
        let words = self.words;
        self.submit(self.download)?;
        let staging = std::slice::from_raw_parts(self.staging, words * 2);
        let [in_a, in_b] = [moved, moved + 1].map(|steps| (steps % (self.job.bytes() / STEP) * STEP / 4) as usize);
        if is_moved(&staging[..words], want, in_a) && is_moved(&staging[words..], want, in_b) {
            return Ok(true);
        }
        // The wrong words are counted, and the first few are kept: where each is, what it is and what it should be. A
        // copy of all that was read would take as much of the PC's memory again as both buffers.
        let (mut count, mut first) = (0u64, Vec::new());
        for (buffer, by) in [in_a, in_b].into_iter().enumerate() {
            for wrong in wrong_words(&staging[buffer * words..][..words], want, by) {
                count += 1;
                if first.len() < MAX_DETAILS {
                    first.push((buffer, wrong));
                }
            }
        }
        // Read both buffers again, to see whether the wrong data is stored on the card. If this read fails, the wrong
        // data is reported first.
        let again = self.submit(self.download);
        let details: Vec<_> = first.into_iter().map(|(buffer, (at, got, expected))| {
            let second = *self.staging.add(buffer * words + at);
            json!({"buffer": if buffer == 0 { "A" } else { "B" }, "byte": at * 4, "got": format!("{got:08x}"), "want": format!("{expected:08x}"), "flipped": format!("{:08x}", got ^ expected),
                "second_read": if again.is_err() { "failed" } else if second == expected { "correct" } else if second == got { "same, so it is stored" } else { "different" }})
        }).collect();
        emit(json!({"type": "error", "count": count, "what": format!("{count} wrong 32-bit words after on-card copies ({})", self.job.name()), "details": details}));
        again?;
        Ok(false)
    }
}

/// Whether `got` is `want` shifted by this many words, with the end of it at the start.
fn is_moved(got: &[u32], want: &[u32], by: usize) -> bool {
    let (rest, end) = want.split_at(want.len() - by);
    got[by..] == *rest && got[..by] == *end
}

/// The words of `got` that aren't those of `want` shifted by this many words: where each is, what it is, and what it
/// should be.
fn wrong_words<'a>(got: &'a [u32], want: &'a [u32], by: usize) -> impl Iterator<Item = (usize, u32, u32)> + 'a {
    let (rest, end) = want.split_at(want.len() - by);
    got.iter().zip(end.iter().chain(rest)).enumerate().filter(|(_, (got, want))| got != want).map(|(at, (got, want))| (at, *got, *want))
}

/// How many round trips to put in one submit, of those that fit in its time. Never a number that brings the data back
/// to where it was, since a submit that did nothing would then leave the right data.
fn pairs_for(fit: f64, steps_around: u64) -> u32 {
    let pairs = fit.clamp(1.0, 2000.0) as u32;
    if (2 * pairs as u64).is_multiple_of(steps_around) { pairs - 1 } else { pairs }
}

const READ_WRITE: vk::AccessFlags = vk::AccessFlags::from_raw(vk::AccessFlags::TRANSFER_READ.as_raw() | vk::AccessFlags::TRANSFER_WRITE.as_raw());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_submit_brings_the_data_back_to_where_it_was() {
        for job in [Job::Linear(256 * MIB), Job::Texture(2048, 2048), Job::Linear(16 * MIB), Job::Texture(1024, 1024)] {
            let steps_around = job.bytes() / STEP;
            for fit in 0..2100 {
                let pairs = pairs_for(fit as f64 + 0.5, steps_around) as u64;
                assert!(pairs >= 1 && pairs <= fit.max(1) && !(2 * pairs).is_multiple_of(steps_around), "{}: {pairs} of {fit}", job.name());
            }
            if let Job::Texture(width, height) = job {
                assert!(STEP.is_multiple_of(width as u64 * 4) && STEP / (width as u64 * 4) < height as u64, "a step is whole rows");
            }
        }
    }

    #[test]
    fn data_that_has_moved_on_is_told_from_data_that_has_not() {
        let want = [1, 2, 3, 4, 5];
        assert!(is_moved(&[1, 2, 3, 4, 5], &want, 0) && is_moved(&[4, 5, 1, 2, 3], &want, 2) && is_moved(&[2, 3, 4, 5, 1], &want, 4));
        assert!(!is_moved(&[1, 2, 3, 4, 5], &want, 2) && !is_moved(&[4, 5, 1, 2, 9], &want, 2) && !is_moved(&[9, 5, 1, 2, 3], &want, 2));
        // The words that are wrong: where, what is there, and what should be.
        let wrong = |got: &[u32], by| wrong_words(got, &want, by).collect::<Vec<_>>();
        assert_eq!((wrong(&[1, 2, 3, 4, 5], 0), wrong(&[4, 5, 1, 2, 3], 2)), (vec![], vec![]));
        assert_eq!(wrong(&[9, 5, 1, 2, 7], 2), vec![(0usize, 9u32, 4u32), (4, 7, 3)]);
        assert_eq!(wrong(&[1, 2, 3, 4, 5], 2).len(), 5);
    }
}
