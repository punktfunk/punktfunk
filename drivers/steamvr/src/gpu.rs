//! The Vulkan device the driver writes frames on. It is made while the driver loads: vrserver
//! makes its own instance later, and Steam's overlay layer crashes when two are made at once.
//!
//! The device is the GPU SteamVR renders on. SteamVR names its GPU by the first eight bytes of
//! the Vulkan `deviceUUID`, read as a little-endian number from the headset's
//! `Prop_GraphicsAdapterLuid_Uint64` (vrcompositor logs it as "HMD deviceUUID"). The driver picks
//! a discrete GPU before an integrated one and never a software one, then sets that property to
//! its own GPU, so SteamVR follows the driver's choice.

use pf_vr_proto::msg::FormatModifier;
use pf_vr_proto::{XB24, XB30};
use std::ffi::CStr;
use std::sync::Mutex;

use ash::vk;

/// The pool formats as Vulkan sees them: DRM `XB24` is R8G8B8X8 in memory, `XB30` a 32-bit word
/// with red in its low ten bits.
pub const FORMATS: [(u32, vk::Format); 2] = [
    (XB24, vk::Format::R8G8B8A8_UNORM),
    (XB30, vk::Format::A2B10G10R10_UNORM_PACK32),
];

const DEVICE_EXTENSIONS: [&CStr; 4] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::image_drm_format_modifier::NAME,
    ash::khr::external_semaphore_fd::NAME,
];

pub struct Gpu {
    _entry: ash::Entry,
    pub instance: ash::Instance,
    pub pdev: vk::PhysicalDevice,
    pub dev: ash::Device,
    /// The one queue. Every submit takes this lock: a queue is externally synchronised.
    pub queue: Mutex<vk::Queue>,
    pub family: u32,
    /// Where an image goes to other processes and comes back from: `VK_QUEUE_FAMILY_FOREIGN_EXT`
    /// when the device has it.
    pub foreign: u32,
    pub semaphore_fd: ash::khr::external_semaphore_fd::Device,
    pub memory_fd: ash::khr::external_memory_fd::Device,
    pub uuid: [u8; 16],
    pub name: String,
    /// The queue's global priority, when the driver granted one above the default.
    pub class: Option<vk::QueueGlobalPriorityKHR>,
    /// What the driver can render into, for the host's pool.
    pub caps: Vec<FormatModifier>,
}

impl Gpu {
    pub fn new() -> Result<Gpu, String> {
        // SAFETY: loads the system's Vulkan loader; `new`, and then the `Gpu`, hold the library
        // until every object made through it is destroyed.
        let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("load libvulkan: {e}"))?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"punktfunk-vr-driver")
            .api_version(vk::API_VERSION_1_3);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        // SAFETY: `info` and what it points to live across the call.
        let instance = unsafe { entry.create_instance(&info, None) }
            .map_err(|e| format!("create a vulkan instance: {e}"))?;
        // SAFETY: `instance` is live; the call fails or hands back a whole `Gpu` that owns it.
        match unsafe { Self::on(entry.clone(), instance.clone()) } {
            Ok(gpu) => Ok(gpu),
            Err(e) => {
                // SAFETY: nothing made from `instance` survived the failed setup. The call runs
                // the loader's code: `entry` still holds that library, as `on` got only a clone.
                unsafe { instance.destroy_instance(None) };
                Err(e)
            }
        }
    }

    /// # Safety
    /// `instance` is live and owned by the result; on an error the caller destroys it.
    unsafe fn on(entry: ash::Entry, instance: ash::Instance) -> Result<Gpu, String> {
        // SAFETY: plain queries on a live instance and its physical devices.
        let Picked {
            pdev,
            uuid,
            name,
            family,
        } = unsafe { pick(&instance)? };
        // SAFETY: as above.
        let available = unsafe { instance.enumerate_device_extension_properties(pdev) }
            .map_err(|e| format!("list device extensions: {e}"))?;
        let has = |name: &CStr| {
            available
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(name))
        };
        // A software device in a test has no lent buffers; it blends without their extension.
        let missing = DEVICE_EXTENSIONS.iter().find(|n| !has(n));
        if let Some(missing) = missing.filter(|_| !cfg!(test)) {
            return Err(format!("vulkan device lacks {}", missing.to_string_lossy()));
        }
        let foreign = has(ash::ext::queue_family_foreign::NAME);
        let there = DEVICE_EXTENSIONS.iter().filter(|n| has(n));
        let mut names: Vec<_> = there.map(|n| n.as_ptr()).collect();
        if foreign {
            names.push(ash::ext::queue_family_foreign::NAME.as_ptr());
        }
        let global = [
            ash::khr::global_priority::NAME,
            ash::ext::global_priority::NAME,
        ]
        .into_iter()
        .find(|&n| has(n));
        if let Some(ext) = global {
            names.push(ext.as_ptr());
        }
        // The copy runs in the frame's budget beside a game that may fill the GPU: ask for the
        // highest class the driver grants, as the compositor does.
        let classes = [
            vk::QueueGlobalPriorityKHR::REALTIME,
            vk::QueueGlobalPriorityKHR::HIGH,
        ];
        let mut ladder = classes.iter().take(if global.is_some() { 2 } else { 0 });
        let priority = [1.0];
        let (dev, class) = loop {
            let class = ladder.next().copied();
            let mut global_info = vk::DeviceQueueGlobalPriorityCreateInfoKHR::default()
                .global_priority(class.unwrap_or(vk::QueueGlobalPriorityKHR::MEDIUM));
            let mut queue = vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priority);
            if class.is_some() {
                queue = queue.push_next(&mut global_info);
            }
            let queues = [queue];
            let mut v12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
            let mut v13 = vk::PhysicalDeviceVulkan13Features::default()
                .dynamic_rendering(true)
                .inline_uniform_block(true);
            let features = vk::PhysicalDeviceFeatures::default()
                .shader_sampled_image_array_dynamic_indexing(true);
            let names = if class.is_some() {
                &names[..]
            } else {
                &names[..names.len() - usize::from(global.is_some())]
            };
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(names)
                .enabled_features(&features)
                .push_next(&mut v12)
                .push_next(&mut v13);
            // SAFETY: `info` and everything it points to live across the call.
            match unsafe { instance.create_device(pdev, &info, None) } {
                Ok(dev) => break (dev, class),
                Err(
                    vk::Result::ERROR_NOT_PERMITTED_KHR | vk::Result::ERROR_INITIALIZATION_FAILED,
                ) if class.is_some() => {}
                Err(e) => return Err(format!("create the vulkan device: {e}")),
            }
        };
        // SAFETY: queue 0 of `family` was asked for above.
        let queue = unsafe { dev.get_device_queue(family, 0) };
        let semaphore_fd = ash::khr::external_semaphore_fd::Device::new(&instance, &dev);
        let memory_fd = ash::khr::external_memory_fd::Device::new(&instance, &dev);
        let mut gpu = Gpu {
            _entry: entry,
            instance,
            pdev,
            semaphore_fd,
            memory_fd,
            dev,
            queue: Mutex::new(queue),
            family,
            foreign: match foreign {
                true => vk::QUEUE_FAMILY_FOREIGN_EXT,
                false => vk::QUEUE_FAMILY_EXTERNAL,
            },
            uuid,
            name,
            class,
            caps: Vec::new(),
        };
        gpu.caps = gpu.attachable();
        Ok(gpu)
    }

    /// The number SteamVR names its GPU by.
    pub fn adapter_id(&self) -> u64 {
        u64::from_le_bytes(self.uuid[..8].try_into().unwrap_or_default())
    }

    /// Per pool format, every single-plane modifier this device takes as a colour attachment
    /// and imports from a dmabuf.
    fn attachable(&self) -> Vec<FormatModifier> {
        let mut caps = Vec::new();
        for (fourcc, format) in FORMATS {
            let mut mods = [vk::DrmFormatModifierPropertiesEXT::default(); 64];
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
                .drm_format_modifier_properties(&mut mods);
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            // SAFETY: a plain query; `mods` outlives it and `list` names its length.
            unsafe {
                self.instance
                    .get_physical_device_format_properties2(self.pdev, format, &mut props)
            };
            let n = list.drm_format_modifier_count as usize;
            for m in &mods[..n.min(mods.len())] {
                let attach = m
                    .drm_format_modifier_tiling_features
                    .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT);
                if m.drm_format_modifier_plane_count == 1
                    && attach
                    && self.importable(format, m.drm_format_modifier)
                {
                    caps.push(FormatModifier::new(fourcc, m.drm_format_modifier));
                }
            }
        }
        caps.truncate(pf_vr_proto::msg::MAX_CAPS);
        caps
    }

    fn importable(&self, format: vk::Format, modifier: u64) -> bool {
        let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
            .drm_format_modifier(modifier)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut ext = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .push_next(&mut ext)
            .push_next(&mut drm);
        let mut ext_props = vk::ExternalImageFormatProperties::default();
        let mut props = vk::ImageFormatProperties2::default().push_next(&mut ext_props);
        // SAFETY: a plain query; every chained struct outlives it.
        let ok = unsafe {
            self.instance
                .get_physical_device_image_format_properties2(self.pdev, &info, &mut props)
        }
        .is_ok();
        ok && ext_props
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: every object made on the device holds an `Arc<Gpu>`, so none is left. The
        // frame path keeps the `Gpu` for good while a copy may still run, so no work is left.
        unsafe {
            self.dev.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// How much a device type is worth: a discrete GPU first, never a software one but in a test.
fn rank(ty: vk::PhysicalDeviceType) -> Option<u8> {
    match ty {
        vk::PhysicalDeviceType::DISCRETE_GPU => Some(3),
        vk::PhysicalDeviceType::INTEGRATED_GPU => Some(2),
        vk::PhysicalDeviceType::VIRTUAL_GPU => Some(1),
        vk::PhysicalDeviceType::CPU if cfg!(test) => Some(0),
        _ => None,
    }
}

/// The device to render on, with a graphics queue family.
struct Picked {
    pdev: vk::PhysicalDevice,
    uuid: [u8; 16],
    name: String,
    family: u32,
}

/// # Safety
/// `instance` is live.
unsafe fn pick(instance: &ash::Instance) -> Result<Picked, String> {
    // SAFETY: plain queries on a live instance, per the contract.
    unsafe {
        let devices = instance
            .enumerate_physical_devices()
            .map_err(|e| format!("list vulkan devices: {e}"))?;
        let mut best: Option<(u8, Picked)> = None;
        for pdev in devices {
            let mut id = vk::PhysicalDeviceIDProperties::default();
            let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
            instance.get_physical_device_properties2(pdev, &mut props);
            let p = props.properties;
            let Some(rank) = rank(p.device_type) else {
                continue;
            };
            if p.api_version < vk::API_VERSION_1_3 {
                continue;
            }
            let family = instance
                .get_physical_device_queue_family_properties(pdev)
                .iter()
                .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS));
            let Some(family) = family else {
                continue;
            };
            let name = p
                .device_name_as_c_str()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if best.as_ref().is_none_or(|(r, _)| rank > *r) {
                let family = family as u32;
                let uuid = id.device_uuid;
                best = Some((
                    rank,
                    Picked {
                        pdev,
                        uuid,
                        name,
                        family,
                    },
                ));
            }
        }
        best.map(|(_, picked)| picked)
            .ok_or_else(|| "no vulkan 1.3 gpu with a graphics queue".to_string())
    }
}
