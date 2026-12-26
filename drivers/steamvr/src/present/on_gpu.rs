//! `shaders/blend.frag` on a device, held to `footprint.rs`, its model on the processor. A
//! software device does; `VK_DRIVER_FILES` picks one. SteamVR and a host are not needed:
//! `cargo test -p punktfunk-vr-driver --lib -- --ignored on_gpu_`. [`how_long_a_copy_takes`]
//! measures the pass and wants the card itself.

use super::tests::{colour_range, run_once};
use super::*;
use crate::colour::{scrgb_to_pq, srgb_decode, srgb_encode};
use crate::footprint::{self, light, Picture};
use crate::squeeze::tests::{shape_of, view, whole as whole_of};
use pf_vr_proto::shape::FLAT;
use pf_vr_proto::{XB24, XB30};

const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const SRGB: vk::Format = vk::Format::R8G8B8A8_SRGB;
const CODES: vk::Format = vk::Format::R8G8B8A8_UNORM;
/// A float texel of code 128 is light 1.0.
const HALF: f32 = 128.0;
/// The part of a texture by which a device may round the width of a footprint.
const ROUNDS: f32 = 1e-6;

/// A layer: for each eye its texture, the same picture for the model, and the region it shows.
type Drawn = [(Arc<Texture>, Arc<Picture>, [f32; 4]); 2];

struct Rig {
    gpu: Arc<Gpu>,
    frames: Arc<Frames>,
    handles: AtomicU64,
}

/// `v`, a multiple of 1/128 under 2, as a half float.
fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    match v {
        0.0 => 0,
        _ => (((bits >> 23) - 112) << 10 | bits >> 13 & 0x3ff) as u16,
    }
}

impl Rig {
    fn new() -> Rig {
        let gpu = Arc::new(Gpu::new().unwrap());
        println!("on {}", gpu.name);
        let frames = Frames::new(gpu.clone(), Arc::default()).unwrap();
        Rig {
            gpu,
            frames,
            handles: AtomicU64::new(1),
        }
    }

    /// The first memory type of `bits` that has `flags`.
    fn memory_with(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> u32 {
        let gpu = &self.gpu;
        // SAFETY: the instance and its device are live.
        let props = unsafe { gpu.instance.get_physical_device_memory_properties(gpu.pdev) };
        let has = |&i: &u32| {
            let own = props.memory_types[i as usize].property_flags;
            bits >> i & 1 == 1 && own.contains(flags)
        };
        (0..props.memory_type_count).find(has).unwrap()
    }

    /// An image with its memory and view. The memory is the card's own, as SteamVR's textures and
    /// the host's buffers are: a card reads any other at a tenth of the speed.
    ///
    /// # Safety
    /// The caller owns what comes back.
    unsafe fn image(
        &self,
        format: vk::Format,
        [width, height]: [u32; 2],
        usage: vk::ImageUsageFlags,
    ) -> (vk::Image, vk::DeviceMemory, vk::ImageView) {
        let dev = &self.gpu.dev;
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(usage);
        let card = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        // SAFETY: the device is live; every object made goes to the caller.
        unsafe {
            let image = dev.create_image(&info, None).unwrap();
            let needs = dev.get_image_memory_requirements(image);
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(self.memory_with(needs.memory_type_bits, card));
            let memory = dev.allocate_memory(&alloc, None).unwrap();
            dev.bind_image_memory(image, memory, 0).unwrap();
            let view = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(colour_range());
            (image, memory, dev.create_image_view(&view, None).unwrap())
        }
    }

    /// Runs `record` with a mapped buffer that holds `bytes`, and hands back what it holds then.
    fn with_buffer(
        &self,
        bytes: &[u8],
        record: impl FnOnce(vk::CommandBuffer, vk::Buffer),
    ) -> Vec<u8> {
        let dev = &self.gpu.dev;
        let usage = vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let info = vk::BufferCreateInfo::default()
            .size(bytes.len() as u64)
            .usage(usage);
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        // SAFETY: the device is live, the mapping holds `bytes.len()` bytes, `run_once` waits for
        // the GPU, and everything made here is destroyed before the return.
        unsafe {
            let buffer = dev.create_buffer(&info, None).unwrap();
            let needs = dev.get_buffer_memory_requirements(buffer);
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(self.memory_with(needs.memory_type_bits, host));
            let memory = dev.allocate_memory(&alloc, None).unwrap();
            dev.bind_buffer_memory(buffer, memory, 0).unwrap();
            let mapped = dev
                .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .unwrap()
                .cast::<u8>();
            mapped.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            run_once(&self.gpu, |cmd| record(cmd, buffer));
            let mut out = vec![0; bytes.len()];
            out.as_mut_ptr()
                .copy_from_nonoverlapping(mapped, bytes.len());
            dev.destroy_buffer(buffer, None);
            dev.free_memory(memory, None);
            out
        }
    }

    /// Moves a whole image to the layout `to`, out of the queue family and the layout it is in.
    fn moves(
        &self,
        cmd: vk::CommandBuffer,
        image: vk::Image,
        (family, from): (u32, vk::ImageLayout),
        to: vk::ImageLayout,
    ) {
        let access = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
        let barrier = [vk::ImageMemoryBarrier::default()
            .image(image)
            .old_layout(from)
            .new_layout(to)
            .src_queue_family_index(family)
            .dst_queue_family_index(self.gpu.family)
            .src_access_mask(access)
            .dst_access_mask(access)
            .subresource_range(colour_range())];
        let all = vk::PipelineStageFlags::ALL_COMMANDS;
        let none = vk::DependencyFlags::empty();
        // SAFETY: `cmd` is recording and `image` is live.
        unsafe {
            self.gpu
                .dev
                .cmd_pipeline_barrier(cmd, all, all, none, &[], &[], &barrier);
        }
    }

    /// A texture of `format` whose texels have the codes `of` names, and the model's copy of it.
    fn texture(
        &self,
        format: vk::Format,
        size: [u32; 2],
        of: impl Fn(u32, u32) -> [u8; 4],
    ) -> (Arc<Texture>, Arc<Picture>) {
        let codes: Vec<[u8; 4]> = (0..size[0] * size[1])
            .map(|i| of(i % size[0], i / size[0]))
            .collect();
        let bytes: Vec<u8> = match format {
            FLOAT => {
                let halves = codes.iter().flatten();
                halves
                    .flat_map(|&c| half(f32::from(c) / HALF).to_ne_bytes())
                    .collect()
            }
            _ => codes.iter().flatten().copied().collect(),
        };
        let texels = codes.iter().map(|t| {
            let [r, g, b, a] = t.map(|c| f32::from(c) / if format == FLOAT { HALF } else { 255.0 });
            match format {
                SRGB => [srgb_decode(r), srgb_decode(g), srgb_decode(b), a],
                _ => [r, g, b, a],
            }
        });
        let picture = Picture {
            size: size.map(|v| v as usize),
            texels: texels.collect(),
            codes: format == CODES,
        };
        (self.upload(format, size, &bytes), Arc::new(picture))
    }

    /// A texture of `format` whose texels, row by row, are `bytes`.
    fn upload(&self, format: vk::Format, size: [u32; 2], bytes: &[u8]) -> Arc<Texture> {
        // SAFETY: the texture below owns the image; the copy ends before the return.
        let (image, memory, view) = unsafe { self.image(format, size, TEXTURE_USAGE) };
        self.with_buffer(bytes, |cmd, buffer| {
            let dst = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
            let ours = self.gpu.family;
            self.moves(cmd, image, (ours, vk::ImageLayout::UNDEFINED), dst);
            // SAFETY: `cmd` is recording; the buffer holds every texel.
            unsafe {
                self.gpu
                    .dev
                    .cmd_copy_buffer_to_image(cmd, buffer, image, dst, &[whole(size)]);
            }
            self.moves(cmd, image, (ours, dst), vk::ImageLayout::GENERAL);
        });
        let handle = self.handles.fetch_add(1, Ordering::Relaxed);
        Arc::new(Texture {
            gpu: self.gpu.clone(),
            handle,
            pid: 1,
            set: [handle; 3],
            image,
            memory,
            view,
            size: size.map(|v| v as f32),
            format,
            srgb_codes: format == CODES,
            steamvrs: false,
            wait: Mutex::new(Wait::Missing),
        })
    }

    /// One texture that both eyes show the same `region` of.
    fn layer(
        &self,
        format: vk::Format,
        size: [u32; 2],
        region: [f32; 4],
        of: impl Fn(u32, u32) -> [u8; 4],
    ) -> Drawn {
        let (texture, picture) = self.texture(format, size, of);
        [0, 1].map(|_| (texture.clone(), picture.clone(), region))
    }

    /// A buffer for a frame of `view`, as the host lends one.
    fn target(&self, fourcc: u32, view: View) -> Targets {
        let size = [view.stream[0] as u32 * 2, view.stream[1] as u32];
        let format = FORMATS.iter().find(|f| f.0 == fourcc).unwrap().1;
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
        Targets {
            gpu: self.gpu.clone(),
            view,
            generation: 1,
            fourcc,
            width: size[0],
            height: size[1],
            // SAFETY: the targets own the image.
            buffers: vec![unsafe { self.image(format, size, usage) }],
        }
    }

    /// Runs the driver's own copy to its end, with what `before` and `after` hold around it.
    fn copy(
        &self,
        targets: &Targets,
        s: &Squeeze,
        layers: &[Eyes],
        [before, after]: [&[vk::CommandBuffer]; 2],
    ) {
        let slot = lock(&self.frames.ring).slots[0].clone();
        let (dev, queue) = (&self.gpu.dev, *lock(&self.gpu.queue));
        // SAFETY: one test thread uses the slot, and it waits for the copy's fence.
        unsafe {
            let pq = targets.fourcc == XB30;
            self.frames
                .record(&slot, targets, 0, layers, pq, s)
                .unwrap();
            let cmds = [before, &[slot.cmd], after].concat();
            let submit = vk::SubmitInfo::default().command_buffers(&cmds);
            dev.queue_submit(queue, &[submit], slot.fence).unwrap();
            dev.wait_for_fences(&[slot.fence], true, 120_000_000_000)
                .unwrap();
        }
        free(&self.gpu, &slot);
    }

    /// What the driver's own copy writes into a lent buffer: per pixel of both eyes, side by side,
    /// red, green and blue from 0 to 1.
    fn draw(&self, fourcc: u32, view: View, s: &Squeeze, layers: &[Drawn]) -> Vec<[f32; 3]> {
        let targets = self.target(fourcc, view);
        let eyes: Vec<Eyes> = layers
            .iter()
            .map(|l| [0, 1].map(|e| (l[e].0.clone(), l[e].2)))
            .collect();
        self.copy(&targets, s, &eyes, [&[], &[]]);
        let size = [targets.width, targets.height];
        let image = targets.buffers[0].0;
        let empty = vec![0; (size[0] * size[1] * 4) as usize];
        let got = self.with_buffer(&empty, |cmd, buffer| {
            let general = vk::ImageLayout::GENERAL;
            let src = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
            // As the host takes a lent buffer: out of the queue family it was released to.
            self.moves(cmd, image, (self.gpu.foreign, general), src);
            // SAFETY: `cmd` is recording; the buffer holds every pixel.
            unsafe {
                self.gpu
                    .dev
                    .cmd_copy_image_to_buffer(cmd, image, src, buffer, &[whole(size)]);
            }
        });
        let words = got
            .chunks_exact(4)
            .map(|w| u32::from_ne_bytes(w.try_into().unwrap()));
        let (bits, most) = if fourcc == XB30 { (10, 1023) } else { (8, 255) };
        words
            .map(|w| [0, 1, 2].map(|c| (w >> (c * bits) & most) as f32 / most as f32))
            .collect()
    }

    /// Draws `layers` and holds every `step`-th pixel to the model. A bilinear read places itself
    /// to 1/256 of a texel, and the buffer rounds: a hundredth of white covers both. Where a
    /// footprint is about one texel wide, the model's reading of either side will do.
    fn check(&self, what: &str, fourcc: u32, v: View, s: &Squeeze, layers: &[Drawn], step: usize) {
        let stream = v.stream.map(|p| p as u32);
        let got = self.draw(fourcc, v, s, layers);
        let encode = |l: [f32; 3]| match fourcc {
            XB30 => scrgb_to_pq(l),
            _ => l.map(srgb_encode),
        };
        let round = if fourcc == XB30 {
            1.0 / 1023.0
        } else {
            1.0 / 255.0
        };
        for (at, got) in got.iter().enumerate().step_by(step) {
            let (x, y) = (at as u32 % (stream[0] * 2), at as u32 / (stream[0] * 2));
            let (eye, pixel) = ((x / stream[0]) as usize, [x % stream[0], y]);
            let own: Vec<_> = layers.iter().map(|l| (&*l[eye].1, l[eye].2)).collect();
            let near = |wider| {
                let want = light(s, eye, &own, pixel, wider);
                let low = encode(want.map(|l| l - 0.01));
                let high = encode(want.map(|l| l + 0.01));
                (0..3).all(|c| (low[c] - round..=high[c] + round).contains(&got[c]))
            };
            let sides = [-ROUNDS, ROUNDS];
            assert!(
                near([0.0; 2]) || sides.iter().any(|&x| sides.iter().any(|&y| near([x, y]))),
                "{what}, eye {eye} pixel {pixel:?}: {got:?}, light {:?}",
                light(s, eye, &own, pixel, [0.0; 2])
            );
        }
    }
}

fn whole([width, height]: [u32; 2]) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1),
        )
        .image_extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
}

/// Codes with no pattern.
fn noise(x: u32, y: u32) -> [u8; 4] {
    footprint::noise(x as usize, y as usize).map(|v| (v * 255.0).round() as u8)
}

/// A view with a tenth of a PS VR2's stream: the footprints are as large as the real ones.
fn small(strongest: Shape) -> View {
    View {
        stream: [200.0, 204.0],
        ..view(strongest)
    }
}

/// Every format, both kinds of buffer, shapes from none to the strongest, regions that are whole,
/// half and upside down, overlays of any alpha, and games up to 45 texels a pixel, past the cap.
#[test]
#[ignore = "needs a Vulkan device"]
fn on_gpu_the_shader_draws_its_model() {
    let rig = Rig::new();
    const PARTS: [f32; 4] = [0.07, 0.95, 0.81, 0.02];
    for (strongest, game) in [
        ([1.0; 2], [245, 250]),
        ([0.8; 2], [312, 298]),
        ([1.0; 2], [356, 339]),
        ([1.0; 2], [436, 415]),
        ([0.0, 1.0], [150, 415]),
        ([1.0; 2], [2000, 3000]),
        (FLAT, [200, 204]),
        (FLAT, [300, 260]),
        (FLAT, [900, 700]),
        ([0.0, 1.0], [300, 260]),
    ] {
        let v = small(strongest);
        for format in [SRGB, CODES, FLOAT] {
            for region in [WHOLE, PARTS] {
                let scene = rig.layer(format, game, region, noise);
                let over = rig.layer(format, [333, 200], [0.0, 1.0, 1.0, 0.0], |x, y| noise(y, x));
                let shape = shape_of(v, Scene::of([(game.map(|g| g as f32), region); 2]));
                let s = v.squeeze(shape);
                let what = format!("{game:?} {format:?} {region:?} shape {shape:?}");
                rig.check(&what, XB24, v, &s, std::slice::from_ref(&scene), 1);
                rig.check(&format!("{what}, overlay"), XB30, v, &s, &[scene, over], 7);
            }
        }
    }
}

/// A process keeps the shape of its largest picture while it draws smaller ones. A pixel in the
/// middle then shows less than one texel.
#[test]
#[ignore = "needs a Vulkan device"]
fn on_gpu_a_held_shape_draws_its_model() {
    let rig = Rig::new();
    let v = small([1.0; 2]);
    let now = Instant::now();
    let mut shapes = Shapes::default();
    let (made, _) = shapes.of(v, 1, whole_of([436.0, 415.0]), now);
    for game in [[356, 339], [200, 204], [90, 77]] {
        let (shape, moved) = shapes.of(v, 1, whole_of(game.map(|g| g as f32)), now);
        assert!(shape == made && !moved, "{game:?}: {shape:?}");
        let s = v.squeeze(shape);
        for format in [SRGB, CODES, FLOAT] {
            let scene = rig.layer(format, game, WHOLE, noise);
            let what = format!("{game:?} {format:?} held {shape:?}");
            rig.check(&what, XB24, v, &s, &[scene], 1);
        }
    }
}

/// The real sizes, where a place in a texture has the fewest bits left.
#[test]
#[ignore = "needs a Vulkan device"]
fn on_gpu_the_shader_draws_its_model_at_full_size() {
    let rig = Rig::new();
    let v = view([1.0; 2]);
    let s = v.squeeze(shape_of(v, whole_of([3561.0, 3390.0])));
    for format in [SRGB, FLOAT] {
        let (texture, picture) = rig.texture(format, [7122, 3390], noise);
        let eye = |region| (texture.clone(), picture.clone(), region);
        let scene = [eye([0.0, 0.0, 0.5, 1.0]), eye([0.5, 0.0, 1.0, 1.0])];
        rig.check(&format!("{format:?}"), XB24, v, &s, &[scene], 101);
    }
}

/// Each row holds a line one texel wide, a texel further in each row, so the whole width is swept.
/// The stream gets the line's light to a hundredth, wherever it stands. The light is as strong as
/// the buffer can hold there, and the mean of eight strengths takes the buffer's rounding out.
#[test]
#[ignore = "needs a Vulkan device"]
fn on_gpu_a_thin_line_keeps_its_light() {
    let rig = Rig::new();
    const GAME: u32 = 356;
    let v = View {
        stream: [200.0, GAME as f32],
        ..view([1.0, 0.0])
    };
    let shape = shape_of(v, whole_of([GAME as f32; 2]));
    let s = v.squeeze(shape);
    for eye in 0..2 {
        let prints: Vec<[f32; 2]> = (0..200)
            .map(|x| footprint::footprint(&s, eye, 0, [0.0, GAME as f32], x as f32))
            .collect();
        // The narrowest footprint the line touches, up to what a float texel here holds.
        let width = |x: u32| {
            let touches = |p: &&[f32; 2]| p[0] < x as f32 + 1.0 && p[1] > x as f32;
            let widths = prints.iter().filter(touches).map(|p| p[1] - p[0]);
            widths.fold(1.9, f32::min)
        };
        let mut sums = vec![0.0; GAME as usize];
        for strength in 0..8 {
            let code = |x: u32| ((0.8 + 0.02 * strength as f32) * width(x) * HALF).round() as u8;
            let line = |x, y| {
                if x == y {
                    [code(x), code(x), code(x), 128]
                } else {
                    [0; 4]
                }
            };
            let scene = rig.layer(FLOAT, [GAME; 2], WHOLE, line);
            let got = rig.draw(XB24, v, &s, &[scene]);
            for (y, sum) in sums.iter_mut().enumerate() {
                let row = prints.iter().enumerate();
                let light =
                    row.map(|(x, p)| srgb_decode(got[y * 400 + eye * 200 + x][0]) * (p[1] - p[0]));
                *sum += light.sum::<f32>() / (f32::from(code(y as u32)) / HALF) / 8.0;
            }
        }
        let worst = sums.iter().fold(0.0, |m: f32, l| m.max((l - 1.0).abs()));
        println!("eye {eye}, shape {shape:?}: a line's light is off by {worst:.4} at most");
        assert!(worst < 0.01, "{sums:?}");
    }
}

/// Two eyes in one texture, one dark and one bright. Neither shows a trace of the other. The last
/// read of a picture smaller than the stream's would reach across without its clamp.
#[test]
#[ignore = "needs a Vulkan device"]
fn on_gpu_reads_stay_in_their_own_eye() {
    let rig = Rig::new();
    for (strongest, width) in [
        ([1.0; 2], 300),
        ([1.0; 2], 712),
        ([0.8; 2], 624),
        ([1.0; 2], 9000),
        ([0.0, 1.0], 600),
    ] {
        let v = small(strongest);
        let eye = [width as f32 / 2.0, 339.0];
        let s = v.squeeze(shape_of(v, whole_of(eye)));
        for format in [SRGB, CODES, FLOAT] {
            let bright = |x, _| [if x < width / 2 { 0 } else { 255 }; 4];
            let (texture, picture) = rig.texture(format, [width, 339], bright);
            let eye = |region| (texture.clone(), picture.clone(), region);
            let scene = [eye([0.0, 0.0, 0.5, 1.0]), eye([0.5, 0.0, 1.0, 1.0])];
            for (at, px) in rig.draw(XB24, v, &s, &[scene]).iter().enumerate() {
                let want = [[0.0; 3], [1.0; 3]][at / 200 % 2];
                assert_eq!(*px, want, "{width} {format:?} pixel {}", at % 400);
            }
        }
    }
}

/// Numbers that are none end each loop at once or at its cap, and the next frame is sound.
#[test]
#[ignore = "needs a Vulkan device"]
fn on_gpu_absurd_numbers_end() {
    let rig = Rig::new();
    let v = small([1.0; 2]);
    let good = v.squeeze([1.0; 2]);
    let scene = rig.layer(SRGB, [356, 339], WHOLE, noise);
    for bad in [f32::NAN, f32::INFINITY, -1e38, 0.0] {
        for s in [
            Squeeze {
                flat_window: [[bad; 4]; 2],
                ..good
            },
            Squeeze {
                curve_window: [[bad; 4]; 2],
                ..good
            },
            Squeeze {
                k_squared: [bad; 2],
                ..good
            },
            Squeeze {
                stream: [bad; 2],
                ..good
            },
        ] {
            rig.draw(XB24, v, &s, std::slice::from_ref(&scene));
        }
    }
    rig.check("after them", XB24, v, &good, &[scene], 1);
}

/// The GPU's own time for the driver's copy of both eyes into a PS VR2's frame of 4000×2040, by
/// timestamps before and after it. Each case runs a second to warm the card up, then 200 times.
/// The pictures are noise, which no card can store smaller than it is. Prints a line per case.
#[test]
#[ignore = "a measurement, for the card itself"]
fn how_long_a_copy_takes() {
    let rig = Rig::new();
    let (dev, pdev) = (&rig.gpu.dev, rig.gpu.pdev);
    println!("queue class {:?}", rig.gpu.class);
    let info = vk::QueryPoolCreateInfo::default()
        .query_type(vk::QueryType::TIMESTAMP)
        .query_count(2);
    // SAFETY: the device is live. Slots 1 and 2 are idle through the test, so their command buffers
    // are its own.
    let (queries, period, [before, after]) = unsafe {
        let queries = dev.create_query_pool(&info, None).unwrap();
        let limits = rig.gpu.instance.get_physical_device_properties(pdev).limits;
        let cmds = [1, 2].map(|i| lock(&rig.frames.ring).slots[i].cmd);
        for (at, cmd) in cmds.into_iter().enumerate() {
            dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
                .unwrap();
            if at == 0 {
                dev.cmd_reset_query_pool(cmd, queries, 0, 2);
            }
            let done = vk::PipelineStageFlags::BOTTOM_OF_PIPE;
            dev.cmd_write_timestamp(cmd, done, queries, at as u32);
            dev.end_command_buffer(cmd).unwrap();
        }
        (queries, limits.timestamp_period, cmds)
    };
    let gpu_us = || {
        let mut ticks = [0u64; 2];
        let flags = vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT;
        // SAFETY: both queries were written by the copy that just ended.
        unsafe { dev.get_query_pool_results(queries, 0, &mut ticks, flags) }.unwrap();
        ((ticks[1] - ticks[0]) as f32 * period / 1000.0).round() as u32
    };
    // Bytes with no pattern. In a float picture each value stays under 2, so none is infinite.
    let mut state = 1u64;
    let codes: Vec<u8> = (0..4362 * 4152)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_ne_bytes()
        })
        .collect();
    let floats: Vec<u8> = codes
        .iter()
        .enumerate()
        .map(|(i, b)| if i % 2 == 1 { b & 0x3f } else { *b })
        .collect();
    let picture = |format, [width, height]: [u32; 2], shift: usize| {
        let (bytes, texel) = match format {
            FLOAT => (&floats, 8),
            _ => (&codes, 4),
        };
        let bytes = &bytes[shift * texel..][..(width * height) as usize * texel - shift * texel];
        let bytes = [bytes, &bytes[..shift * texel]].concat();
        (rig.upload(format, [width, height], &bytes), WHOLE)
    };
    let over = [0, 1].map(|e| picture(SRGB, [1920, 1080], e));
    for (format, fourcc) in [(SRGB, XB24), (CODES, XB24), (FLOAT, XB30)] {
        for (strongest, game) in [
            (FLAT, [2448, 2496]),
            (FLAT, [3118, 2976]),
            ([0.8; 2], [3118, 2976]),
            ([1.0; 2], [3561, 3390]),
            ([1.0; 2], [4362, 4152]),
        ] {
            let v = view(strongest);
            let targets = rig.target(fourcc, v);
            let scene = [0, 1].map(|e| picture(format, game, e));
            let shape = shape_of(v, whole_of(game.map(|g| g as f32)));
            let s = v.squeeze(shape);
            for layers in [vec![scene.clone()], vec![scene.clone(), over.clone()]] {
                let copy = || {
                    rig.copy(&targets, &s, &layers, [&[before], &[after]]);
                    gpu_us()
                };
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(1) {
                    copy();
                }
                let mut us: Vec<u32> = (0..200).map(|_| copy()).collect();
                us.sort_unstable();
                let [p50, p99, worst] = marks(&us);
                let reads = if s.once == 1 { "one read" } else { "averaged" };
                println!(
                    "{format:?} {game:?} strongest {strongest:?} shape {shape:.3?} {reads}, {} \
                     layers: p50 {p50} us, p99 {p99} us, worst {worst} us",
                    layers.len()
                );
            }
        }
    }
    // SAFETY: the device is idle, so no command buffer that names the pool is still running, and
    // nothing reads the pool after this line.
    unsafe {
        dev.device_wait_idle().unwrap();
        dev.destroy_query_pool(queries, None);
    }
}
