//! Vulkan code for the Core load: opening the card, memory, images, pipelines, and the driver's report after a fault.
//!
//! Every image stays in the layout GENERAL, for which NVIDIA's driver does no extra work, and a full barrier
//! separates the passes.

use crate::loads::{Fatal, Reason};
use ash::{vk, Device, Entry, Instance};
use std::ffi::{c_char, c_void, CStr};

pub type VkResult<T> = Result<T, vk::Result>;

pub struct Gpu {
    _entry: Entry,
    _instance: Instance,
    pub device: Device,
    pub card_name: String,
    memory: vk::PhysicalDeviceMemoryProperties,
    pub queue: vk::Queue,
    pub pool: vk::CommandPool,
    /// The queue for the job that runs beside the frames, and a pool for its commands. A queue of its own if the card
    /// has one (`own_job_queue`), so that the job and the frame run on the card at the same time.
    pub job_queue: vk::Queue,
    pub job_pool: vk::CommandPool,
    pub own_job_queue: bool,
    /// Nanoseconds per tick of the card's timer, or 0 if it has none.
    pub tick_ns: f64,
    pub block_compression: bool,
    /// The most bytes of a buffer that a shader can use at once.
    pub max_storage_bytes: u64,
    /// The most work groups that a dispatch can have in its first direction.
    pub max_work_groups: u32,
    /// `STRESS_VK_VALIDATE` is set, but Vulkan's validation layer isn't installed: the load runs without it.
    pub no_validation_layer: bool,
    /// For building the ray scene, if the card can trace rays in a shader.
    pub rays: Option<ash::khr::acceleration_structure::Device>,
    /// The alignment the card needs for the working memory of such a build.
    pub scratch_alignment: u64,
    fault: Option<ash::ext::device_fault::Device>,
    checkpoints: Option<ash::nv::device_diagnostic_checkpoints::Device>,
}

pub struct Buf {
    pub buffer: vk::Buffer,
    /// The CPU's address of the buffer, for buffers made with `host`.
    pub ptr: *mut u8,
}

pub struct Img {
    pub image: vk::Image,
    /// All mip levels and layers.
    pub view: vk::ImageView,
    pub format: vk::Format,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub layers: u32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Blend {
    Off,
    /// What is drawn is added to what was there.
    Add,
    /// What is drawn covers what was there by its alpha. Colours are premultiplied by alpha.
    Over,
}

pub struct Raster<'a> {
    pub vert: &'a [u8],
    pub frag: Option<&'a [u8]>,
    /// One vec3 per vertex at location 0. Without it the vertex shader makes its own positions.
    pub positions: bool,
    pub colors: &'a [vk::Format],
    pub depth: Option<vk::Format>,
    pub depth_write: bool,
    pub blend: Blend,
    pub cull_back: bool,
    /// Pushes depth back a little, for the shadow map.
    pub depth_bias: bool,
}

unsafe extern "system" fn on_validation_message(severity: vk::DebugUtilsMessageSeverityFlagsEXT, _kind: vk::DebugUtilsMessageTypeFlagsEXT, data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>, _: *mut c_void) -> vk::Bool32 {
    let message = CStr::from_ptr((*data).p_message).to_string_lossy();
    eprintln!("VALIDATION {severity:?}: {message}");
    vk::FALSE
}

impl Gpu {
    /// Opens the first NVIDIA card. `STRESS_ANY_CARD` allows any card, and `STRESS_VK_VALIDATE` turns on Vulkan's
    /// validation layer.
    pub unsafe fn open() -> Result<Gpu, Fatal> {
        let entry = crate::loads::vulkan()?;
        let mut validate = crate::variables::VK_VALIDATE.is_set();
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let layers: Vec<*const c_char> = if validate { vec![c"VK_LAYER_KHRONOS_validation".as_ptr()] } else { Vec::new() };
        let instance_extensions: Vec<*const c_char> = if validate { vec![ash::ext::debug_utils::NAME.as_ptr()] } else { Vec::new() };
        let instance_info = vk::InstanceCreateInfo::default().application_info(&app).enabled_layer_names(&layers).enabled_extension_names(&instance_extensions);
        let instance = match entry.create_instance(&instance_info, None) {
            // The layer isn't installed. Vulkan is there, so the load runs without the layer.
            Err(vk::Result::ERROR_LAYER_NOT_PRESENT) if validate => {
                validate = false;
                entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)
            }
            other => other,
        }.map_err(|e| Fatal::unavailable(Reason::NoVulkan, format!("Vulkan didn't start ({e:?})")))?;
        let no_validation_layer = crate::variables::VK_VALIDATE.is_set() && !validate;
        if validate {
            let info = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
                .message_type(vk::DebugUtilsMessageTypeFlagsEXT::GENERAL | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE)
                .pfn_user_callback(Some(on_validation_message));
            let _ = ash::ext::debug_utils::Instance::new(&entry, &instance).create_debug_utils_messenger(&info, None);
        }

        let any_card = crate::variables::ANY_CARD.is_set();
        let cards = crate::loads::vulkan_cards(&instance)?;
        let card = cards.iter().copied().find(|c| any_card || instance.get_physical_device_properties(*c).vendor_id == 0x10de).ok_or_else(|| Fatal::unavailable(Reason::NoCard, "Vulkan found no NVIDIA card"))?;
        let properties = instance.get_physical_device_properties(card);
        let card_name = properties.device_name_as_c_str().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if properties.api_version < vk::API_VERSION_1_3 {
            return Err(Fatal::unavailable(Reason::DriverTooOld, format!("the driver of {card_name} is too old for this load (it needs Vulkan 1.3)")));
        }

        let extensions_there = crate::loads::vulkan_list(|count, list| (instance.fp_v1_0().enumerate_device_extension_properties)(card, std::ptr::null(), count, list))
            .map_err(|e| Fatal::vulkan_set_up(format!("Vulkan couldn't list what {card_name} supports"), e.answer))?;
        let has = |name: &CStr| extensions_there.iter().any(|e| e.extension_name_as_c_str().is_ok_and(|n| n == name));
        let fault_name = ash::ext::device_fault::NAME;
        let checkpoints_name = ash::nv::device_diagnostic_checkpoints::NAME;

        // Tracing rays from a shader needs three extensions and three features.
        let ray_names = [ash::khr::acceleration_structure::NAME, ash::khr::ray_query::NAME, ash::khr::deferred_host_operations::NAME];
        let has_rays = ray_names.iter().all(|name| has(name)) && !crate::variables::CORE_NO_RAYS.is_set();

        let mut there12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut there13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut there_fault = vk::PhysicalDeviceFaultFeaturesEXT::default();
        let mut there_accel = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default();
        let mut there_query = vk::PhysicalDeviceRayQueryFeaturesKHR::default();
        let mut there = vk::PhysicalDeviceFeatures2::default().push_next(&mut there12).push_next(&mut there13);
        if has(fault_name) {
            there = there.push_next(&mut there_fault);
        }
        if has_rays {
            there = there.push_next(&mut there_accel).push_next(&mut there_query);
        }
        instance.get_physical_device_features2(card, &mut there);
        let basic = there.features;
        let missing: Vec<&str> = [(basic.sampler_anisotropy, "anisotropic filtering"), (basic.geometry_shader, "geometry shaders"), (there13.dynamic_rendering, "dynamic rendering")]
            .iter().filter(|(there, _)| *there == vk::FALSE).map(|(_, name)| *name).collect();
        if !missing.is_empty() {
            return Err(Fatal::unavailable(Reason::CardNotSupported, format!("{card_name} lacks {} in Vulkan", missing.join(" and "))));
        }
        let block_compression = basic.texture_compression_bc == vk::TRUE;
        let use_fault = has(fault_name) && there_fault.device_fault == vk::TRUE;
        let use_checkpoints = has(checkpoints_name);
        let use_rays = has_rays && there12.buffer_device_address == vk::TRUE && there_accel.acceleration_structure == vk::TRUE && there_query.ray_query == vk::TRUE;
        let mut accel_limits = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
        if use_rays {
            let mut limits = vk::PhysicalDeviceProperties2::default().push_next(&mut accel_limits);
            instance.get_physical_device_properties2(card, &mut limits);
        }

        use vk::QueueFlags as Q;
        let families = instance.get_physical_device_queue_family_properties(card);
        let family = families.iter().position(|f| f.queue_flags.contains(Q::GRAPHICS | Q::COMPUTE)).ok_or_else(|| Fatal::unavailable(Reason::CardNotSupported, format!("{card_name} has no queue for graphics and compute in Vulkan")))?;
        let tick_ns = if families[family].timestamp_valid_bits > 0 { properties.limits.timestamp_period as f64 } else { 0.0 };

        let features = vk::PhysicalDeviceFeatures::default().sampler_anisotropy(true).geometry_shader(true).texture_compression_bc(block_compression);
        let mut want12 = vk::PhysicalDeviceVulkan12Features::default().buffer_device_address(use_rays);
        let mut want13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
        let mut want_fault = vk::PhysicalDeviceFaultFeaturesEXT::default().device_fault(true);
        let mut want_accel = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default().acceleration_structure(true);
        let mut want_query = vk::PhysicalDeviceRayQueryFeaturesKHR::default().ray_query(true);
        let mut want = vk::PhysicalDeviceFeatures2::default().features(features).push_next(&mut want12).push_next(&mut want13);
        let mut extensions: Vec<*const c_char> = Vec::new();
        if use_rays {
            want = want.push_next(&mut want_accel).push_next(&mut want_query);
            extensions.extend(ray_names.iter().map(|name| name.as_ptr()));
        }
        if use_fault {
            want = want.push_next(&mut want_fault);
            extensions.push(fault_name.as_ptr());
        }
        if use_checkpoints {
            extensions.push(checkpoints_name.as_ptr());
        }
        // The job's queue: one that does compute but not graphics if the card has it, else a second queue of the
        // frames' family, else the frames' queue.
        let compute_only = families.iter().position(|f| f.queue_flags.contains(Q::COMPUTE) && !f.queue_flags.contains(Q::GRAPHICS));
        let (job_family, job_index) = match compute_only {
            Some(other) => (other, 0),
            None if families[family].queue_count > 1 => (family, 1),
            None => (family, 0),
        };
        let own_job_queue = (job_family, job_index) != (family, 0);
        let priorities = [1.0f32; 2];
        let mut queue_info = vec![vk::DeviceQueueCreateInfo::default().queue_family_index(family as u32).queue_priorities(&priorities[..if job_family == family && job_index == 1 { 2 } else { 1 }])];
        if job_family != family {
            queue_info.push(vk::DeviceQueueCreateInfo::default().queue_family_index(job_family as u32).queue_priorities(&priorities[..1]));
        }
        let device_info = vk::DeviceCreateInfo::default().queue_create_infos(&queue_info).enabled_extension_names(&extensions).push_next(&mut want);
        let device = instance.create_device(card, &device_info, None).map_err(|e| Fatal::vulkan_set_up(format!("Vulkan couldn't open {card_name}"), e))?;
        let pool_info = vk::CommandPoolCreateInfo::default().queue_family_index(family as u32).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let pool = device.create_command_pool(&pool_info, None).map_err(|e| Fatal::vulkan_set_up(format!("Vulkan couldn't prepare {card_name}"), e))?;
        let job_pool = device.create_command_pool(&pool_info.queue_family_index(job_family as u32), None).map_err(|e| Fatal::vulkan_set_up(format!("Vulkan couldn't prepare {card_name}"), e))?;
        Ok(Gpu {
            memory: instance.get_physical_device_memory_properties(card),
            queue: device.get_device_queue(family as u32, 0),
            rays: use_rays.then(|| ash::khr::acceleration_structure::Device::new(&instance, &device)),
            scratch_alignment: (accel_limits.min_acceleration_structure_scratch_offset_alignment as u64).max(1),
            fault: use_fault.then(|| ash::ext::device_fault::Device::new(&instance, &device)),
            checkpoints: use_checkpoints.then(|| ash::nv::device_diagnostic_checkpoints::Device::new(&instance, &device)),
            job_queue: device.get_device_queue(job_family as u32, job_index),
            _entry: entry, _instance: instance, device, card_name, pool, job_pool, own_job_queue, tick_ns, block_compression,
            max_storage_bytes: properties.limits.max_storage_buffer_range as u64,
            max_work_groups: properties.limits.max_compute_work_group_count[0],
            no_validation_layer,
        })
    }

    /// `addressed`: the memory is for a buffer that a shader or a build uses by its address on the card.
    unsafe fn allocate(&self, needs: vk::MemoryRequirements, wanted: &[vk::MemoryPropertyFlags], addressed: bool) -> VkResult<vk::DeviceMemory> {
        for flags in wanted {
            for i in 0..self.memory.memory_type_count {
                if needs.memory_type_bits >> i & 1 == 1 && self.memory.memory_types[i as usize].property_flags.contains(*flags) {
                    let mut with_address = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
                    let mut info = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(i);
                    if addressed {
                        info = info.push_next(&mut with_address);
                    }
                    return self.device.allocate_memory(&info, None);
                }
            }
        }
        Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
    }

    /// The address on the card of a buffer made with the usage SHADER_DEVICE_ADDRESS.
    pub unsafe fn address(&self, buf: &Buf) -> u64 {
        self.device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buf.buffer))
    }

    /// A buffer on the card, or one the CPU can read and write (`host`).
    pub unsafe fn buffer(&self, bytes: u64, usage: vk::BufferUsageFlags, host: bool) -> VkResult<Buf> {
        use vk::MemoryPropertyFlags as F;
        let buffer = self.device.create_buffer(&vk::BufferCreateInfo::default().size(bytes).usage(usage), None)?;
        let visible = F::HOST_VISIBLE | F::HOST_COHERENT;
        let wanted: &[F] = if host { &[visible | F::HOST_CACHED, visible] } else { &[F::DEVICE_LOCAL] };
        let memory = self.allocate(self.device.get_buffer_memory_requirements(buffer), wanted, usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS))?;
        self.device.bind_buffer_memory(buffer, memory, 0)?;
        let ptr = if host { self.device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())? as *mut u8 } else { std::ptr::null_mut() };
        Ok(Buf { buffer, ptr })
    }

    /// An image on the card, with a view of all of it.
    pub unsafe fn image(&self, format: vk::Format, width: u32, height: u32, mips: u32, layers: u32, usage: vk::ImageUsageFlags) -> VkResult<Img> {
        let info = vk::ImageCreateInfo::default().image_type(vk::ImageType::TYPE_2D).format(format).extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(mips).array_layers(layers).samples(vk::SampleCountFlags::TYPE_1).tiling(vk::ImageTiling::OPTIMAL).usage(usage);
        let image = self.device.create_image(&info, None)?;
        let memory = self.allocate(self.device.get_image_memory_requirements(image), &[vk::MemoryPropertyFlags::DEVICE_LOCAL], false)?;
        self.device.bind_image_memory(image, memory, 0)?;
        let mut img = Img { image, view: vk::ImageView::null(), format, width, height, mips, layers };
        img.view = self.view(&img, 0, mips)?;
        Ok(img)
    }

    /// A view of some mip levels of an image, all layers.
    pub unsafe fn view(&self, img: &Img, first_mip: u32, mips: u32) -> VkResult<vk::ImageView> {
        let range = vk::ImageSubresourceRange { aspect_mask: aspect(img.format), base_mip_level: first_mip, level_count: mips, base_array_layer: 0, layer_count: img.layers };
        let kind = if img.layers > 1 { vk::ImageViewType::TYPE_2D_ARRAY } else { vk::ImageViewType::TYPE_2D };
        self.device.create_image_view(&vk::ImageViewCreateInfo::default().image(img.image).view_type(kind).format(img.format).subresource_range(range), None)
    }

    pub unsafe fn sampler(&self, linear: bool, repeat: bool, anisotropy: f32, compare: bool) -> VkResult<vk::Sampler> {
        let filter = if linear { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
        let address = if repeat { vk::SamplerAddressMode::REPEAT } else { vk::SamplerAddressMode::CLAMP_TO_EDGE };
        let info = vk::SamplerCreateInfo::default().mag_filter(filter).min_filter(filter)
            .mipmap_mode(if linear { vk::SamplerMipmapMode::LINEAR } else { vk::SamplerMipmapMode::NEAREST })
            .address_mode_u(address).address_mode_v(address).address_mode_w(address).max_lod(vk::LOD_CLAMP_NONE)
            .anisotropy_enable(anisotropy > 1.0).max_anisotropy(anisotropy.max(1.0))
            .compare_enable(compare).compare_op(vk::CompareOp::LESS_OR_EQUAL);
        self.device.create_sampler(&info, None)
    }

    unsafe fn shader(&self, spirv: &[u8]) -> VkResult<vk::ShaderModule> {
        let words = ash::util::read_spv(&mut std::io::Cursor::new(spirv)).map_err(|_| vk::Result::ERROR_INITIALIZATION_FAILED)?;
        self.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
    }

    pub unsafe fn compute_pipeline(&self, layout: vk::PipelineLayout, spirv: &[u8]) -> VkResult<vk::Pipeline> {
        let stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(self.shader(spirv)?).name(c"main");
        let info = [vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout)];
        self.device.create_compute_pipelines(vk::PipelineCache::null(), &info, None).map(|p| p[0]).map_err(|(_, e)| e)
    }

    pub unsafe fn raster_pipeline(&self, layout: vk::PipelineLayout, r: &Raster) -> VkResult<vk::Pipeline> {
        let mut stages = vec![vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(self.shader(r.vert)?).name(c"main")];
        if let Some(frag) = r.frag {
            stages.push(vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(self.shader(frag)?).name(c"main"));
        }
        let bindings = [vk::VertexInputBindingDescription { binding: 0, stride: 12, input_rate: vk::VertexInputRate::VERTEX }];
        let attributes = [vk::VertexInputAttributeDescription { location: 0, binding: 0, format: vk::Format::R32G32B32_SFLOAT, offset: 0 }];
        let mut vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        if r.positions {
            vertex_input = vertex_input.vertex_binding_descriptions(&bindings).vertex_attribute_descriptions(&attributes);
        }
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).line_width(1.0)
            .cull_mode(if r.cull_back { vk::CullModeFlags::BACK } else { vk::CullModeFlags::NONE }).front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .depth_bias_enable(r.depth_bias).depth_bias_constant_factor(1.5).depth_bias_slope_factor(2.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default().depth_test_enable(r.depth.is_some()).depth_write_enable(r.depth_write).depth_compare_op(vk::CompareOp::LESS);
        use vk::BlendFactor as B;
        let attachment = match r.blend {
            Blend::Off => vk::PipelineColorBlendAttachmentState::default(),
            Blend::Add => vk::PipelineColorBlendAttachmentState::default().blend_enable(true).src_color_blend_factor(B::ONE).dst_color_blend_factor(B::ONE).src_alpha_blend_factor(B::ONE).dst_alpha_blend_factor(B::ONE),
            Blend::Over => vk::PipelineColorBlendAttachmentState::default().blend_enable(true).src_color_blend_factor(B::ONE).dst_color_blend_factor(B::ONE_MINUS_SRC_ALPHA).src_alpha_blend_factor(B::ONE).dst_alpha_blend_factor(B::ONE_MINUS_SRC_ALPHA),
        }.color_write_mask(vk::ColorComponentFlags::RGBA);
        let attachments = vec![attachment; r.colors.len()];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        let mut targets = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(r.colors).depth_attachment_format(r.depth.unwrap_or(vk::Format::UNDEFINED));
        let info = [vk::GraphicsPipelineCreateInfo::default().stages(&stages).vertex_input_state(&vertex_input).input_assembly_state(&assembly).viewport_state(&viewport)
            .rasterization_state(&raster).multisample_state(&multisample).depth_stencil_state(&depth).color_blend_state(&blend).dynamic_state(&dynamic).layout(layout).push_next(&mut targets)];
        self.device.create_graphics_pipelines(vk::PipelineCache::null(), &info, None).map(|p| p[0]).map_err(|(_, e)| e)
    }

    /// Records commands, runs them and waits until the card has finished them.
    pub unsafe fn once(&self, record: impl FnOnce(vk::CommandBuffer)) -> VkResult<()> {
        self.once_on(self.queue, self.pool, record)
    }

    /// The same on the job's queue.
    pub unsafe fn once_as_job(&self, record: impl FnOnce(vk::CommandBuffer)) -> VkResult<()> {
        self.once_on(self.job_queue, self.job_pool, record)
    }

    unsafe fn once_on(&self, queue: vk::Queue, pool: vk::CommandPool, record: impl FnOnce(vk::CommandBuffer)) -> VkResult<()> {
        let d = &self.device;
        let cb = d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1))?;
        d.begin_command_buffer(cb[0], &vk::CommandBufferBeginInfo::default())?;
        record(cb[0]);
        d.end_command_buffer(cb[0])?;
        let fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
        d.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&cb)], fence)?;
        d.wait_for_fences(&[fence], true, 120_000_000_000)?;
        d.destroy_fence(fence, None);
        d.free_command_buffers(pool, &cb);
        Ok(())
    }

    /// Makes what follows in `cb` wait for everything recorded before it.
    pub unsafe fn barrier(&self, cb: vk::CommandBuffer) {
        let all = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
        let barrier = [vk::MemoryBarrier::default().src_access_mask(all).dst_access_mask(all)];
        self.device.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::ALL_COMMANDS, vk::DependencyFlags::empty(), &barrier, &[], &[]);
    }

    /// Makes data copied before it readable by the CPU. Waiting for the fence alone doesn't guarantee that.
    pub unsafe fn show_the_cpu(&self, cb: vk::CommandBuffer) {
        let barrier = [vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ)];
        self.device.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST, vk::DependencyFlags::empty(), &barrier, &[], &[]);
    }

    /// Puts a new image into the layout GENERAL, which it keeps.
    pub unsafe fn make_usable(&self, cb: vk::CommandBuffer, img: &Img) {
        let range = vk::ImageSubresourceRange { aspect_mask: aspect(img.format), base_mip_level: 0, level_count: img.mips, base_array_layer: 0, layer_count: img.layers };
        let barrier = [vk::ImageMemoryBarrier::default().dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE).old_layout(vk::ImageLayout::UNDEFINED).new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED).dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED).image(img.image).subresource_range(range)];
        self.device.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::ALL_COMMANDS, vk::DependencyFlags::empty(), &[], &[], &barrier);
    }

    /// Marks the start of pass `number` (from 1), so that the driver can report after a fault how far the card got.
    pub unsafe fn checkpoint(&self, cb: vk::CommandBuffer, number: usize) {
        if let Some(checkpoints) = &self.checkpoints {
            checkpoints.cmd_set_checkpoint(cb, number as *const c_void);
        }
    }

    /// What the driver reports after the card was lost: the passes it reached last, and its fault report. Empty if
    /// the driver offers neither. `name` gives the text for a checkpoint's number.
    pub unsafe fn describe_loss(&self, name: &dyn Fn(usize) -> String) -> String {
        let mut parts = Vec::new();
        if let Some(checkpoints) = &self.checkpoints {
            let get = checkpoints.fp().get_queue_checkpoint_data_nv;
            let mut reached = Vec::new();
            for queue in [Some(self.queue), self.own_job_queue.then_some(self.job_queue)].into_iter().flatten() {
                let mut count = 0u32;
                get(queue, &mut count, std::ptr::null_mut());
                let mut data = vec![vk::CheckpointDataNV::default(); count as usize];
                if count > 0 {
                    get(queue, &mut count, data.as_mut_ptr());
                }
                reached.extend(data.iter().take(count as usize).map(|d| format!("{} ({:?})", name(d.p_checkpoint_marker as usize), d.stage)));
            }
            if !reached.is_empty() {
                parts.push(format!("Last passes the card reached: {}.", reached.join(", ")));
            }
        }
        if let Some(fault) = &self.fault {
            let get = fault.fp().get_device_fault_info_ext;
            let mut counts = vk::DeviceFaultCountsEXT::default();
            if get(self.device.handle(), &mut counts, std::ptr::null_mut()) == vk::Result::SUCCESS {
                let mut addresses = vec![vk::DeviceFaultAddressInfoEXT::default(); counts.address_info_count as usize];
                let mut vendor = vec![vk::DeviceFaultVendorInfoEXT::default(); counts.vendor_info_count as usize];
                counts.vendor_binary_size = 0;
                let mut info = vk::DeviceFaultInfoEXT {
                    p_address_infos: if addresses.is_empty() { std::ptr::null_mut() } else { addresses.as_mut_ptr() },
                    p_vendor_infos: if vendor.is_empty() { std::ptr::null_mut() } else { vendor.as_mut_ptr() },
                    ..Default::default()
                };
                let result = get(self.device.handle(), &mut counts, &mut info);
                if result == vk::Result::SUCCESS || result == vk::Result::INCOMPLETE {
                    let mut report = vec![format!("\"{}\"", text(&info.description))];
                    for a in addresses.iter().take(counts.address_info_count as usize) {
                        report.push(format!("address {:?} {:#x} (precision {:#x})", a.address_type, a.reported_address, a.address_precision));
                    }
                    for v in vendor.iter().take(counts.vendor_info_count as usize) {
                        report.push(format!("\"{}\" code {:#x} data {:#x}", text(&v.description), v.vendor_fault_code, v.vendor_fault_data));
                    }
                    parts.push(format!("The driver's fault report: {}.", report.join("; ")));
                }
            }
        }
        parts.join(" ")
    }
}

fn text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn aspect(format: vk::Format) -> vk::ImageAspectFlags {
    if format == vk::Format::D32_SFLOAT { vk::ImageAspectFlags::DEPTH } else { vk::ImageAspectFlags::COLOR }
}
