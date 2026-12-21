//! Zero-copy video: frames decoded with D3D11VA stay on the GPU.
//!
//! The decoder copies each frame, GPU to GPU, into a "slot": a shared D3D11 luma texture (R8/R16) and a shared chroma
//! texture (R8G8/R16G16), see `crates/hwdec/csrc/hwdec.c`. This module imports both into the renderer's Vulkan device
//! (`VK_KHR_external_memory_win32`), so the YUV shader reads the decoded picture where it is. Without it every 4K frame
//! (12–25 MB) was copied to RAM, copied again into a `Vec` and uploaded back to the GPU.
//!
//! The planes are shared as separate single-plane textures on purpose: an NV12/P010 texture imported whole came out
//! with its chroma misplaced above 2048 pixels of width on an Intel Arc (the Vulkan and D3D11 drivers disagree on where
//! the second plane starts), while single-plane textures of every size import exactly.
//!
//! - [`device_descriptor`]: the window's device asks for the optional features this needs when the adapter has them.
//! - [`ShareTarget`]: the renderer's device, detected once when the window is created ([`install`]). There is none
//!   with another backend, a driver that cannot import D3D11 textures, or `SNAPCUE_ZERO_COPY=0`; the direct player then
//!   keeps copying frames through RAM.
//! - [`SlotPool`] and [`SlotTextures`]: a slot is imported once and reused only when no frame that shows it is alive.
//! - [`verdict`] / [`set_verdict`]: the first frame of each format is drawn both ways (shared texture and RAM copy) and
//!   compared; a driver that imports a wrong picture turns zero copy off for the rest of the session.

use crate::gpu_video::YuvFormat;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc, Mutex,
};

/// Device features zero copy needs (all optional: they are requested only when the adapter has them).
fn wanted_features() -> wgpu::Features {
    // 16-bit norm textures are the planes of 10-bit (P010) frames.
    wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32 | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
}

/// `SNAPCUE_ZERO_COPY=0` keeps every frame on the RAM path (for comparisons and as an escape hatch).
fn disabled_by_env() -> bool {
    std::env::var("SNAPCUE_ZERO_COPY").is_ok_and(|value| value.trim() == "0")
}

fn trace_enabled() -> bool {
    std::env::var_os("SNAPCUE_TRACE").is_some()
}

/// The device egui creates for the window: the same limits as egui's default, plus the zero-copy features the
/// adapter offers on Vulkan.
pub fn device_descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
    let info = adapter.get_info();
    let base_limits =
        if info.backend == wgpu::Backend::Gl { wgpu::Limits::downlevel_webgl2_defaults() } else { wgpu::Limits::default() };
    let required_features = if cfg!(windows) && info.backend == wgpu::Backend::Vulkan && !disabled_by_env() {
        adapter.features() & wanted_features()
    } else {
        wgpu::Features::empty()
    };
    wgpu::DeviceDescriptor {
        label: Some("egui wgpu device"),
        required_features,
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d.min(8192),
            ..base_limits
        },
        ..Default::default()
    }
}

/// The renderer's device, able to import the decoder's shared textures.
pub struct ShareTarget {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// LUID of the adapter: the decoder must run on the same one.
    pub luid: i64,
    pub nv12: bool,
    pub p010: bool,
}

impl ShareTarget {
    /// Can frames of this format be shared?
    pub fn supports(&self, format: YuvFormat) -> bool {
        match format {
            YuvFormat::Nv12 => self.nv12,
            YuvFormat::P010 => self.p010,
        }
    }
}

static TARGET: Mutex<Option<Arc<ShareTarget>>> = Mutex::new(None);

/// The target the direct player shares its frames with, if zero copy is possible.
pub fn target() -> Option<Arc<ShareTarget>> {
    if disabled_by_env() {
        return None;
    }
    TARGET.lock().ok()?.clone()
}

/// Detects whether the window's device can import the decoder's textures and remembers it for the direct player.
pub fn install(adapter: &wgpu::Adapter, device: &wgpu::Device, queue: &wgpu::Queue) {
    let detected = detect(adapter, device, queue);
    if trace_enabled() {
        match &detected {
            Ok(target) => eprintln!(
                "[video] zero copy available (adapter LUID {:#x}, NV12 {}, P010 {})",
                target.luid, target.nv12, target.p010
            ),
            Err(reason) => eprintln!("[video] zero copy off: {reason}"),
        }
    }
    if let Ok(mut slot) = TARGET.lock() {
        *slot = detected.ok().map(Arc::new);
    }
}

/// Checks the backend, the features and the driver's import support for each format.
#[cfg(windows)]
pub fn detect(adapter: &wgpu::Adapter, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<ShareTarget, String> {
    use ash::vk;
    use wgpu::hal::api::Vulkan;

    if disabled_by_env() {
        return Err("SNAPCUE_ZERO_COPY=0".to_owned());
    }
    let features = device.features();
    if !features.contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32) {
        return Err(format!("the {:?} device cannot import external memory", adapter.get_info().backend));
    }
    // SAFETY: only read-only queries on the raw adapter; the guard is dropped at the end of the function.
    let hal_adapter = unsafe { adapter.as_hal::<Vulkan>() }.ok_or_else(|| "the renderer does not use Vulkan".to_owned())?;
    let shared = hal_adapter.shared_instance();
    if shared.instance_api_version() < vk::API_VERSION_1_1 {
        return Err("Vulkan 1.0 instance".to_owned());
    }
    let instance = shared.raw_instance();
    let physical = hal_adapter.raw_physical_device();

    let mut ids = vk::PhysicalDeviceIDProperties::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut ids);
    // SAFETY: valid instance and physical device of this adapter; Vulkan 1.1 checked above.
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    if ids.device_luid_valid == vk::FALSE {
        return Err("the Vulkan driver gives no adapter LUID".to_owned());
    }
    let luid = i64::from_le_bytes(ids.device_luid);

    let importable = |format: vk::Format| -> bool {
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::D3D11_TEXTURE);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
            .push_next(&mut external);
        let mut external_props = vk::ExternalImageFormatProperties::default();
        let mut props = vk::ImageFormatProperties2::default().push_next(&mut external_props);
        // SAFETY: valid instance and physical device; the structures live for the call.
        let ok = unsafe { instance.get_physical_device_image_format_properties2(physical, &info, &mut props) }.is_ok();
        ok && external_props
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
    };
    let nv12 = importable(vk::Format::R8_UNORM) && importable(vk::Format::R8G8_UNORM);
    let p010 = features.contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
        && importable(vk::Format::R16_UNORM)
        && importable(vk::Format::R16G16_UNORM);
    if !nv12 && !p010 {
        return Err("the Vulkan driver cannot import the planes of NV12 or P010 frames from D3D11".to_owned());
    }
    Ok(ShareTarget { device: device.clone(), queue: queue.clone(), luid, nv12, p010 })
}

#[cfg(not(windows))]
pub fn detect(_adapter: &wgpu::Adapter, _device: &wgpu::Device, _queue: &wgpu::Queue) -> Result<ShareTarget, String> {
    Err("zero copy needs D3D11 (Windows)".to_owned())
}

/// Result of comparing the first shared frame of a format with its RAM copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Unknown,
    Good,
    Broken,
}

static VERDICTS: [AtomicU8; 2] = [AtomicU8::new(0), AtomicU8::new(0)];

fn verdict_index(format: YuvFormat) -> usize {
    match format {
        YuvFormat::Nv12 => 0,
        YuvFormat::P010 => 1,
    }
}

pub fn verdict(format: YuvFormat) -> Verdict {
    match VERDICTS[verdict_index(format)].load(Ordering::Acquire) {
        1 => Verdict::Good,
        2 => Verdict::Broken,
        _ => Verdict::Unknown,
    }
}

pub fn set_verdict(format: YuvFormat, verdict: Verdict) {
    let value = match verdict {
        Verdict::Unknown => 0,
        Verdict::Good => 1,
        Verdict::Broken => 2,
    };
    VERDICTS[verdict_index(format)].store(value, Ordering::Release);
}

/// Which slots hold a frame that is still alive (in the player's history, on screen or kept for a parked tab).
pub struct SlotPool {
    busy: Mutex<Vec<bool>>,
}

impl SlotPool {
    pub fn new(slots: u32) -> Arc<Self> {
        Arc::new(Self { busy: Mutex::new(vec![false; slots as usize]) })
    }

    /// The lowest free slot (so only as many textures exist as frames are alive at once); `None` when all are busy.
    pub fn acquire(&self) -> Option<u32> {
        let mut busy = self.busy.lock().ok()?;
        let free = busy.iter().position(|b| !b)?;
        busy[free] = true;
        Some(free as u32)
    }

    pub fn release(&self, slot: u32) {
        if let Ok(mut busy) = self.busy.lock() {
            if let Some(b) = busy.get_mut(slot as usize) {
                *b = false;
            }
        }
    }

    #[cfg(test)]
    pub fn busy_count(&self) -> usize {
        self.busy.lock().map(|b| b.iter().filter(|x| **x).count()).unwrap_or(0)
    }
}

/// A decoded frame that lives in an imported slot. Dropping the last reference frees the slot.
pub struct GpuSurface {
    pub(crate) y_texture: wgpu::Texture,
    pub(crate) y_view: wgpu::TextureView,
    pub(crate) uv_view: wgpu::TextureView,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pool: Arc<SlotPool>,
    slot: u32,
}

impl GpuSurface {
    /// Size of the luma texture (the frame rounded up to even dimensions).
    pub fn texture_size(&self) -> (u32, u32) {
        let size = self.y_texture.size();
        (size.width, size.height)
    }
}

impl std::fmt::Debug for GpuSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuSurface").field("slot", &self.slot).field("size", &self.texture_size()).finish()
    }
}

impl Drop for GpuSurface {
    fn drop(&mut self) {
        self.pool.release(self.slot);
    }
}

struct Imported {
    generation: u32,
    y_texture: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
}

/// The slot textures one decoder imported, by slot (each one imported once per generation).
pub struct SlotTextures {
    target: Arc<ShareTarget>,
    pool: Arc<SlotPool>,
    slots: Vec<Option<Imported>>,
}

impl SlotTextures {
    pub fn new(target: Arc<ShareTarget>, pool: Arc<SlotPool>) -> Self {
        Self { target, pool, slots: Vec::new() }
    }

    pub fn target(&self) -> &Arc<ShareTarget> {
        &self.target
    }

    /// Only the decoder thread acquires slots. Other threads can only
    /// release them after the final presentation reference goes away.
    pub(crate) fn trim_idle(&mut self, keep: usize, decoder: &mut snapcue_hwdec::HwDecoder) {
        let mut allocated = self.allocated();
        for (index, entry) in self.slots.iter_mut().enumerate().rev() {
            if allocated <= keep {break}
            if entry.is_none() { continue }
            let free = self.pool.busy.lock().is_ok_and(|busy| busy.get(index) == Some(&false));
            if free {
                *entry = None;
                decoder.release_shared_slot(index as u32);
                allocated -= 1;
            }
        }
    }

    pub(crate) fn allocated(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn pool(&self) -> &Arc<SlotPool> {
        &self.pool
    }

    /// The surface for a frame the decoder left in `slot`: imports the slot's two textures the first time (or after
    /// the slot was recreated, a new `generation`). `size` is that of the luma texture; the chroma one is half. The
    /// slot must have been acquired from this pool; the surface frees it.
    pub fn surface(
        &mut self,
        slot: u32,
        generation: u32,
        handles: (isize, isize),
        format: YuvFormat,
        size: (u32, u32),
    ) -> Result<Arc<GpuSurface>, String> {
        let index = slot as usize;
        if self.slots.len() <= index {
            self.slots.resize_with(index + 1, || None);
        }
        let fresh = !matches!(&self.slots[index], Some(imported) if imported.generation == generation && imported.y_texture.size().width == size.0 && imported.y_texture.size().height == size.1);
        if fresh {
            self.slots[index] = None;
            let (y_format, uv_format) = match format {
                YuvFormat::Nv12 => (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm),
                YuvFormat::P010 => (wgpu::TextureFormat::R16Unorm, wgpu::TextureFormat::Rg16Unorm),
            };
            let y_texture = import(&self.target, handles.0, y_format, size)?;
            let uv_texture = import(&self.target, handles.1, uv_format, (size.0 / 2, size.1 / 2))?;
            let y_view = y_texture.create_view(&Default::default());
            let uv_view = uv_texture.create_view(&Default::default());
            self.slots[index] = Some(Imported { generation, y_texture, y_view, uv_view });
        }
        let imported = self.slots[index].as_ref().ok_or_else(|| "slot not imported".to_owned())?;
        Ok(Arc::new(GpuSurface {
            y_texture: imported.y_texture.clone(),
            y_view: imported.y_view.clone(),
            uv_view: imported.uv_view.clone(),
            device: self.target.device.clone(),
            queue: self.target.queue.clone(),
            pool: Arc::clone(&self.pool),
            slot,
        }))
    }
}

/// Imports one of the decoder's shared textures (NT handle) as a wgpu texture of the renderer's device.
#[cfg(windows)]
fn import(
    target: &ShareTarget,
    handle: isize,
    format: wgpu::TextureFormat,
    size: (u32, u32),
) -> Result<wgpu::Texture, String> {
    use wgpu::hal::api::Vulkan;

    let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("snapcue-shared-frame"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let raw = {
        // SAFETY: the device is the renderer's Vulkan device; the handle is the NT handle of a live D3D11 texture with
        // exactly this format and size on the same adapter (checked by LUID), owned by the decoder until after this call.
        let hal_device =
            unsafe { target.device.as_hal::<Vulkan>() }.ok_or_else(|| "the renderer does not use Vulkan".to_owned())?;
        unsafe {
            hal_device.texture_from_d3d11_shared_handle(
                windows_hal::Win32::Foundation::HANDLE(handle as *mut std::ffi::c_void),
                &hal_desc,
            )
        }
        .map_err(|e| format!("import of the shared texture failed: {e}"))?
    };
    let desc = wgpu::TextureDescriptor {
        label: Some("snapcue-shared-frame"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    };
    // SAFETY: `raw` was created on this device from `hal_desc`, which matches `desc`; its memory holds the decoded
    // frame (the decoder waited for the copy to finish).
    Ok(unsafe { target.device.create_texture_from_hal::<Vulkan>(raw, &desc) })
}

#[cfg(not(windows))]
fn import(
    _target: &ShareTarget,
    _handle: isize,
    _format: wgpu::TextureFormat,
    _size: (u32, u32),
) -> Result<wgpu::Texture, String> {
    Err("zero copy needs D3D11 (Windows)".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pool_hands_out_the_lowest_free_slot_and_takes_it_back() {
        let pool = SlotPool::new(3);
        assert_eq!(pool.acquire(), Some(0));
        assert_eq!(pool.acquire(), Some(1));
        assert_eq!(pool.acquire(), Some(2));
        assert_eq!(pool.acquire(), None, "all slots busy: the frame goes through RAM");
        pool.release(1);
        assert_eq!(pool.acquire(), Some(1));
        assert_eq!(pool.busy_count(), 3);
    }

    #[test]
    fn the_window_device_asks_only_for_features_the_adapter_has() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let desc = device_descriptor(&adapter);
        assert!(adapter.features().contains(desc.required_features));
        assert!(pollster::block_on(adapter.request_device(&desc)).is_ok(), "the device with those features opens");
    }
}
