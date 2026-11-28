//! The upscaler on the GPU (wgpu: Vulkan, Metal, DX12).
//!
//! Tensors live in storage buffers as f32 holding values already rounded to
//! f16, laid out HWC with a one-pixel zero border. Buffers are created
//! zeroed and kernels only write the interior, so the borders stay zero.

use std::sync::mpsc;

use wgpu::util::DeviceExt;

use crate::error::{Error, Result};
use crate::model::{Model, Op, IN_H, IN_W, OUT_H, OUT_W};
use crate::shaders::{self, Conv};

pub const INPUT_BYTES: usize = IN_W * IN_H * 3;
pub const OUTPUT_BYTES: usize = OUT_W * OUT_H * 3;

/// Number of frames that can be in flight at once.
const SLOTS: usize = 2;

struct Pass {
    pipeline: wgpu::ComputePipeline,
    bind_group: wgpu::BindGroup,
    workgroups: (u32, u32, u32),
}

/// One U-Net layer: (layer index, input, input shape, output, output shape, skip).
type Step<'a> = (
    usize,
    &'a wgpu::Buffer,
    Shape,
    &'a wgpu::Buffer,
    Shape,
    Option<&'a wgpu::Buffer>,
);

struct Slot {
    input: wgpu::Buffer,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    passes: Vec<Pass>,
}

pub struct Upscaler {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: String,
    slots: Vec<Slot>,
}

/// A frame submitted to the GPU, to be collected with [`Upscaler::finish`].
#[must_use]
pub struct Pending {
    slot: usize,
    done: mpsc::Receiver<std::result::Result<(), wgpu::BufferAsyncError>>,
}

/// Interior size and channel count of a bordered tensor.
#[derive(Clone, Copy)]
struct Shape {
    w: usize,
    h: usize,
    c: usize,
}

impl Shape {
    fn bytes(self) -> u64 {
        ((self.w + 2) * (self.h + 2) * self.c * 4) as u64
    }
}

impl Upscaler {
    pub fn new(model: &Model) -> Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        desc.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| Error::Gpu(format!("no suitable GPU adapter: {e}")))?;
        let info = adapter.get_info();
        let limits = wgpu::Limits {
            max_storage_buffers_per_shader_stage: 8,
            max_storage_buffer_binding_size: 128 << 20,
            max_buffer_size: 256 << 20,
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ndve"),
            required_limits: limits,
            ..Default::default()
        }))
        .map_err(|e| Error::Gpu(e.to_string()))?;

        let mut up = Upscaler {
            device,
            queue,
            adapter: format!("{} ({:?})", info.name, info.backend),
            slots: Vec::new(),
        };
        let shared = up.shared_buffers(model);
        for _ in 0..SLOTS {
            let slot = up.build_slot(model, &shared);
            up.slots.push(slot);
        }
        Ok(up)
    }

    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    fn buffer_init(&self, label: &str, data: &[f32]) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(data),
                usage: wgpu::BufferUsages::STORAGE,
            })
    }

    fn storage(&self, label: &str, size: u64) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn shared_buffers(&self, model: &Model) -> Shared {
        let unorm8: Vec<f32> = (0..256).map(|i| i as f32 / 255.0).collect();
        let unorm10: Vec<f32> = (0..1024).map(|i| i as f32 / 1023.0).collect();
        Shared {
            weights: model
                .layers
                .iter()
                .map(|l| {
                    (
                        self.buffer_init(l.name, &l.weights),
                        self.buffer_init(l.name, &l.bias),
                    )
                })
                .collect(),
            w1: self.buffer_init("rs_w1", &model.resampler_w1),
            w2: self.buffer_init("rs_w2", &model.resampler_w2),
            dither: self.buffer_init("dither", &model.dither),
            unorm8: self.buffer_init("unorm8", &unorm8),
            unorm10: self.buffer_init("unorm10", &unorm10),
        }
    }

    fn pass(
        &self,
        label: &str,
        source: String,
        buffers: &[&wgpu::Buffer],
        workgroups: (u32, u32, u32),
    ) -> Pass {
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
        let entries: Vec<wgpu::BindGroupEntry> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        Pass {
            pipeline,
            bind_group,
            workgroups,
        }
    }

    fn build_slot(&self, model: &Model, shared: &Shared) -> Slot {
        let input = self.storage("input", INPUT_BYTES as u64);
        let output = self.storage("output", OUTPUT_BYTES as u64);
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: OUTPUT_BYTES as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let full = Shape {
            w: 960,
            h: 540,
            c: 16,
        };
        let half = Shape {
            w: 480,
            h: 270,
            c: 32,
        };
        let quarter = Shape {
            w: 240,
            h: 135,
            c: 64,
        };
        let t = |s: Shape, label: &str| self.storage(label, s.bytes());
        let x0 = t(full, "x0");
        let a = t(full, "a");
        let s16 = t(full, "s16");
        let b32 = t(half, "b32");
        let s32 = t(half, "s32");
        let c64 = t(quarter, "c64");
        let d64 = t(quarter, "d64");
        let c64b = t(quarter, "c64b");
        let b32u = t(half, "b32u");
        let e32 = t(half, "e32");
        let au = t(full, "au");
        let x0f = t(full, "x0f");
        let picture = self.storage("picture", (IN_W * IN_H * 3 * 4) as u64);
        let luma = self.storage("luma", (IN_W * IN_H * 4) as u64);
        let delta = self.storage("delta", (OUT_W * OUT_H * 4) as u64);

        let groups = |w: usize, h: usize, gx: usize, gy: usize| {
            (w.div_ceil(gx) as u32, h.div_ceil(gy) as u32, 1)
        };
        let mut passes = vec![self.pass(
            "pack",
            shaders::pack(),
            &[&input, &shared.unorm8, &x0],
            groups(960, 540, 16, 16),
        )];

        // (layer index, input, input shape, output, output shape, skip)
        let plan: [Step; 11] = [
            (0, &x0, full, &a, full, None),
            (1, &a, full, &s16, full, None),
            (2, &s16, full, &b32, half, None),
            (3, &b32, half, &s32, half, None),
            (4, &s32, half, &c64, quarter, None),
            (5, &c64, quarter, &d64, quarter, None),
            (6, &d64, quarter, &c64b, quarter, None),
            (7, &c64b, quarter, &b32u, half, Some(&s32)),
            (8, &b32u, half, &e32, half, None),
            (9, &e32, half, &au, full, Some(&s16)),
            (10, &au, full, &x0f, full, None),
        ];
        for (i, src, ins, dst, outs, skip) in plan {
            let layer = &model.layers[i];
            let (w, b) = &shared.weights[i];
            let c = Conv {
                op: layer.op,
                k: layer.k,
                n: layer.n,
                in_w: ins.w,
                out_w: outs.w,
                out_h: outs.h,
                v: vec4_groups(layer.n),
            };
            let pass = match layer.op {
                Op::Conv | Op::Down => self.pass(
                    layer.name,
                    shaders::conv(&c),
                    &[src, w, b, dst],
                    c.workgroups(),
                ),
                Op::Up => self.pass(
                    layer.name,
                    shaders::up(&c),
                    &[src, w, b, skip.unwrap(), dst],
                    c.workgroups(),
                ),
            };
            passes.push(pass);
        }
        let (w, b) = &shared.weights[11];
        passes.push(self.pass(
            "out16",
            shaders::out16(),
            &[
                &x0f,
                w,
                b,
                &input,
                &shared.unorm8,
                &shared.unorm10,
                &picture,
                &luma,
            ],
            groups(960, 540, 8, 8),
        ));
        passes.push(self.pass(
            "resampler",
            shaders::resampler(),
            &[&luma, &shared.w1, &shared.w2, &delta],
            ((OUT_W / 8) as u32, (OUT_H / 8) as u32, 1),
        ));
        passes.push(self.pass(
            "final",
            shaders::finish(),
            &[&picture, &delta, &shared.dither, &output],
            groups(OUT_W / 4, OUT_H, 64, 4),
        ));
        Slot {
            input,
            output,
            readback,
            passes,
        }
    }

    /// Starts processing one 1920x1080 RGB8 frame in `slot` (0..SLOTS).
    pub fn submit(&self, slot: usize, rgb: &[u8]) -> Result<Pending> {
        if rgb.len() != INPUT_BYTES {
            return Err(Error::Video(format!(
                "frame has {} bytes, expected {INPUT_BYTES}",
                rgb.len()
            )));
        }
        let s = &self.slots[slot];
        self.queue.write_buffer(&s.input, 0, rgb);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut cp = enc.begin_compute_pass(&Default::default());
            for p in &s.passes {
                cp.set_pipeline(&p.pipeline);
                cp.set_bind_group(0, &p.bind_group, &[]);
                cp.dispatch_workgroups(p.workgroups.0, p.workgroups.1, p.workgroups.2);
            }
        }
        enc.copy_buffer_to_buffer(&s.output, 0, &s.readback, 0, OUTPUT_BYTES as u64);
        self.queue.submit([enc.finish()]);
        let (tx, rx) = mpsc::channel();
        s.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        Ok(Pending { slot, done: rx })
    }

    /// Waits for a submitted frame and copies the 2560x1440 RGB8 result.
    pub fn finish(&self, pending: Pending, out: &mut [u8]) -> Result<()> {
        loop {
            if let Ok(r) = pending.done.try_recv() {
                r.map_err(|e| Error::Gpu(e.to_string()))?;
                break;
            }
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|e| Error::Gpu(e.to_string()))?;
        }
        let s = &self.slots[pending.slot];
        {
            let view = s
                .readback
                .slice(..)
                .get_mapped_range()
                .map_err(|e| Error::Gpu(e.to_string()))?;
            out.copy_from_slice(&view);
        }
        s.readback.unmap();
        Ok(())
    }

    /// Processes one frame synchronously.
    pub fn run(&self, rgb: &[u8], out: &mut [u8]) -> Result<()> {
        let p = self.submit(0, rgb)?;
        self.finish(p, out)
    }

    pub const SLOTS: usize = SLOTS;

    /// Runs each pass of one frame on its own and returns (label, seconds).
    /// Diagnostic only: synchronisation makes the total higher than normal.
    pub fn profile(&self, rgb: &[u8]) -> Result<Vec<(String, f64)>> {
        let s = &self.slots[0];
        self.queue.write_buffer(&s.input, 0, rgb);
        let mut out = Vec::new();
        for (i, p) in s.passes.iter().enumerate() {
            let t = std::time::Instant::now();
            let mut enc = self.device.create_command_encoder(&Default::default());
            {
                let mut cp = enc.begin_compute_pass(&Default::default());
                cp.set_pipeline(&p.pipeline);
                cp.set_bind_group(0, &p.bind_group, &[]);
                cp.dispatch_workgroups(p.workgroups.0, p.workgroups.1, p.workgroups.2);
            }
            self.queue.submit([enc.finish()]);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|e| Error::Gpu(e.to_string()))?;
            out.push((format!("pass {i}"), t.elapsed().as_secs_f64()));
        }
        Ok(out)
    }
}

/// vec4 groups each thread computes (tunable: more groups means fewer
/// redundant input reads but more registers).
fn vec4_groups(n: usize) -> usize {
    let v: usize = std::env::var("NX2_NDVE_V")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let mut v = v.clamp(1, n / 4);
    while !(n / 4).is_multiple_of(v) {
        v -= 1;
    }
    v
}

struct Shared {
    weights: Vec<(wgpu::Buffer, wgpu::Buffer)>,
    w1: wgpu::Buffer,
    w2: wgpu::Buffer,
    dither: wgpu::Buffer,
    unorm8: wgpu::Buffer,
    unorm10: wgpu::Buffer,
}
