//! Textures exported as dma-bufs: wgpu draws into a Vulkan image whose memory the toolkit (GTK's
//! GdkDmabufTexture) composites directly, with no copy through the CPU.
//!
//! The images are linear RGBA8 (DRM_FORMAT_ABGR8888 with the linear modifier), the format every driver and GTK
//! accept. Tiled layouts with format modifiers would be faster on some GPUs; that's a later step.

use crate::{Gpu, FORMAT};
use ash::vk;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

/// DRM_FORMAT_ABGR8888: bytes R, G, B, A in memory, i.e. wgpu's Rgba8Unorm.
pub const FOURCC: u32 = u32::from_le_bytes(*b"AB24");
pub const MODIFIER_LINEAR: u64 = 0;

/// The device extensions exporting memory as a dma-buf needs.
fn extensions() -> [&'static std::ffi::CStr; 2] {
    [ash::khr::external_memory_fd::NAME, ash::ext::external_memory_dma_buf::NAME]
}

/// A Vulkan GPU opened with dma-buf export, or None when there's no Vulkan driver or it can't export.
/// OBLYN_NO_DMABUF=1 turns it off, to try the read-back path on a machine that has it.
pub fn gpu() -> Option<Gpu> {
    if std::env::var_os("OBLYN_NO_DMABUF").is_some() {
        return None;
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .ok()?;
    unsafe {
        let hal = adapter.as_hal::<wgpu::hal::api::Vulkan>()?;
        let raw_instance = hal.shared_instance().raw_instance();
        let supported = raw_instance.enumerate_device_extension_properties(hal.raw_physical_device()).ok()?;
        let has = |name: &std::ffi::CStr| supported.iter().any(|e| e.extension_name_as_c_str() == Ok(name));
        if !extensions().iter().all(|e| has(e)) {
            return None;
        }
        let open = hal
            .open_with_callback(
                wgpu::Features::empty(),
                &wgpu::Limits::default(),
                &wgpu::MemoryHints::default(),
                Some(Box::new(|args: wgpu::hal::vulkan::CreateDeviceCallbackArgs| {
                    args.extensions.extend(extensions());
                })),
            )
            .ok()?;
        drop(hal);
        let (device, queue) = adapter.create_device_from_hal(open, &wgpu::DeviceDescriptor::default()).ok()?;
        Some(Gpu { device, queue, dmabuf: true, adapter_name: adapter.get_info().name })
    }
}

/// What the toolkit needs to import the texture: the fd stays open for as long as this lives.
pub struct Export {
    pub fd: OwnedFd,
    pub stride: u32,
    pub offset: u32,
}

/// A texture to draw into and its dma-buf. Allocated with room to spare, so a growing window reuses it for a while;
/// a frame uses the top-left corner.
pub struct SharedTexture {
    pub texture: wgpu::Texture,
    pub export: Arc<Export>,
    pub width: u32,
    pub height: u32,
}

/// Rounds a size up to the next multiple of 256, so resizing by a few pixels doesn't reallocate.
pub fn padded(size: u32) -> u32 {
    size.max(1).div_ceil(256) * 256
}

impl SharedTexture {
    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Option<SharedTexture> {
        if !gpu.dmabuf {
            return None;
        }
        unsafe {
            let hal = gpu.device.as_hal::<wgpu::hal::api::Vulkan>()?;
            let raw = hal.raw_device().clone();
            let instance = hal.shared_instance().raw_instance();
            let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::ImageCreateInfo::default()
                .push_next(&mut external)
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk::Format::R8G8B8A8_UNORM)
                .extent(vk::Extent3D { width, height, depth: 1 })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::LINEAR)
                .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED);
            let image = raw.create_image(&info, None).ok()?;
            let req = raw.get_image_memory_requirements(image);
            let props = instance.get_physical_device_memory_properties(hal.raw_physical_device());
            let Some(type_index) = (0..props.memory_type_count).find(|&i| {
                req.memory_type_bits & (1 << i) != 0
                    && props.memory_types[i as usize].property_flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            }) else {
                raw.destroy_image(image, None);
                return None;
            };
            let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(type_index)
                .push_next(&mut export)
                .push_next(&mut dedicated);
            let Ok(memory) = raw.allocate_memory(&alloc, None) else {
                raw.destroy_image(image, None);
                return None;
            };
            let release = {
                let raw = raw.clone();
                move || {
                    raw.destroy_image(image, None);
                    raw.free_memory(memory, None);
                }
            };
            if raw.bind_image_memory(image, memory, 0).is_err() {
                release();
                return None;
            }
            let layout = raw.get_image_subresource_layout(
                image,
                vk::ImageSubresource { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 },
            );
            let fd_api = ash::khr::external_memory_fd::Device::new(instance, &raw);
            let fd = match fd_api.get_memory_fd(
                &vk::MemoryGetFdInfoKHR::default().memory(memory).handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
            ) {
                Ok(fd) => OwnedFd::from_raw_fd(fd),
                Err(_) => {
                    release();
                    return None;
                }
            };
            let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
            let hal_texture = hal.texture_from_raw(
                image,
                &wgpu::hal::TextureDescriptor {
                    label: Some("oblyn dma-buf"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUses::COLOR_TARGET | wgpu::TextureUses::COPY_SRC,
                    memory_flags: wgpu::hal::MemoryFlags::empty(),
                    view_formats: vec![],
                },
                // wgpu frees the image and its memory when the texture goes; the fd keeps the memory alive for
                // whoever imported it until they close their copy.
                Some(Box::new(release)),
                wgpu::hal::vulkan::TextureMemory::External,
            );
            drop(hal);
            let texture = gpu.device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("oblyn dma-buf"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                },
                wgpu::TextureUses::UNINITIALIZED,
            );
            Some(SharedTexture {
                texture,
                export: Arc::new(Export { fd, stride: layout.row_pitch as u32, offset: layout.offset as u32 }),
                width,
                height,
            })
        }
    }
}
