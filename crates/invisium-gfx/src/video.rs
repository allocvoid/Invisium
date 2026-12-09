//! Video pictures: NV12 (a full-size Y plane and a half-size interleaved UV plane) to RGB.
//!
//! The same conversion runs on the CPU (`nv12_to_rgba`, for tests and screenshots) and on the
//! GPU (`Renderer::create_video_image` / `update_video_image`), both from `yuv_to_rgb`.

/// Which YCbCr colour matrix the frame was encoded with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

/// Whether the samples use the studio ("limited", Y 16-235, C 16-240) or the full 0-255 range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvRange {
    Limited,
    Full,
}

/// One NV12 picture borrowed from the caller. Rows may be padded (`*_stride` bytes apart).
/// The UV plane holds `ceil(width / 2)` interleaved U,V pairs per row, `ceil(height / 2)` rows.
#[derive(Clone, Copy, Debug)]
pub struct Nv12<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub y_stride: usize,
    pub uv: &'a [u8],
    pub uv_stride: usize,
}

impl Nv12<'_> {
    /// Whether the planes are large enough for the stated size and strides. Never panics.
    pub fn is_valid(&self) -> bool {
        let (w, h) = (self.width as usize, self.height as usize);
        if w == 0 || h == 0 {
            return false;
        }
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let need = |stride: usize, rows: usize, row: usize| -> Option<usize> {
            if stride < row {
                return None;
            }
            stride.checked_mul(rows - 1)?.checked_add(row)
        };
        match (need(self.y_stride, h, w), need(self.uv_stride, ch, cw * 2)) {
            (Some(ny), Some(nuv)) => self.y.len() >= ny && self.uv.len() >= nuv,
            _ => false,
        }
    }
}

/// The affine map from texture-normalised samples to RGB: `rgb[i] = m[i][0]*y + m[i][1]*u +
/// m[i][2]*v + m[i][3]`, where `y`, `u`, `v` are the stored bytes divided by 255. The result
/// is to be clamped to 0..1.
pub fn yuv_to_rgb(matrix: YuvMatrix, range: YuvRange) -> [[f32; 4]; 3] {
    let (kr, kb) = match matrix {
        YuvMatrix::Bt601 => (0.299f64, 0.114f64),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
        YuvMatrix::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    // Y' = ys * y + yo; C = cs * c + co.
    let (ys, yo, cs, co) = match range {
        YuvRange::Limited => (255.0 / 219.0, -16.0 / 219.0, 255.0 / 224.0, -128.0 / 224.0),
        YuvRange::Full => (1.0, 0.0, 1.0, -128.0 / 255.0),
    };
    let rows = [
        (0.0, 2.0 * (1.0 - kr)),
        (-2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg),
        (2.0 * (1.0 - kb), 0.0),
    ];
    rows.map(|(au, av)| [ys as f32, (au * cs) as f32, (av * cs) as f32, (yo + (au + av) * co) as f32])
}

/// Convert an NV12 picture to opaque RGBA8 (straight alpha, ready for `create_image`).
/// `None` when the planes are too small for the size and strides.
pub fn nv12_to_rgba(frame: &Nv12, matrix: YuvMatrix, range: YuvRange) -> Option<Vec<u8>> {
    if !frame.is_valid() {
        return None;
    }
    let (w, h) = (frame.width as usize, frame.height as usize);
    let m = yuv_to_rgb(matrix, range);
    let mut out = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    for row in 0..h {
        let yrow = &frame.y[row * frame.y_stride..row * frame.y_stride + w];
        let uvrow = &frame.uv[(row / 2) * frame.uv_stride..];
        let orow = &mut out[row * w * 4..(row + 1) * w * 4];
        for (col, (&yb, px)) in yrow.iter().zip(orow.chunks_exact_mut(4)).enumerate() {
            let y = yb as f32 / 255.0;
            let u = uvrow[(col / 2) * 2] as f32 / 255.0;
            let v = uvrow[(col / 2) * 2 + 1] as f32 / 255.0;
            for c in 0..3 {
                px[c] = to8(m[c][0] * y + m[c][1] * u + m[c][2] * v + m[c][3]);
            }
            px[3] = 255;
        }
    }
    Some(out)
}

// ── Renderer side: in-place image updates and two-plane video images ──

use crate::{ImageEntry, ImageId, Renderer};
use std::collections::HashMap;

const CONVERT_SHADER: &str = r#"
struct Coeffs { r: vec4<f32>, g: vec4<f32>, b: vec4<f32> };
@group(0) @binding(0) var ytex: texture_2d<f32>;
@group(0) @binding(1) var uvtex: texture_2d<f32>;
@group(0) @binding(2) var<uniform> k: Coeffs;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let c = vec2<i32>(p.xy);
    let uv = textureLoad(uvtex, c / 2, 0).rg;
    let s = vec4<f32>(textureLoad(ytex, c, 0).r, uv.x, uv.y, 1.0);
    let rgb = vec3<f32>(dot(k.r, s), dot(k.g, s), dot(k.b, s));
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
"#;

/// The conversion pipeline (built on first use) and the planes of every video image.
#[derive(Default)]
pub(crate) struct VideoState {
    pipeline: Option<(wgpu::RenderPipeline, wgpu::BindGroupLayout)>,
    pub(crate) entries: HashMap<ImageId, VideoEntry>,
}

pub(crate) struct VideoEntry {
    width: u32,
    height: u32,
    y: wgpu::Texture,
    uv: wgpu::Texture,
    coeffs: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// The RGB result: the same texture the image's draw bind group samples.
    target: wgpu::TextureView,
}

fn premultiply(rgba: &[u8]) -> Vec<u8> {
    let mut pm = rgba.to_vec();
    for px in pm.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
    pm
}

impl Renderer {
    /// Replace the pixels of an image made by `create_image` (or a video image) without making
    /// a new texture. The size must be the image's own; `rgba` is straight-alpha RGBA8,
    /// `width * height * 4` bytes. Returns false (and changes nothing) otherwise.
    pub fn update_image(&mut self, id: ImageId, width: u32, height: u32, rgba: &[u8]) -> bool {
        let Some(entry) = self.images.get(&id) else { return false };
        let size = entry._texture.size();
        if (size.width, size.height) != (width, height)
            || entry._texture.format() != wgpu::TextureFormat::Rgba8Unorm
            || rgba.len() as u64 != width as u64 * height as u64 * 4
        {
            return false;
        }
        let pm = premultiply(rgba);
        self.queue.write_texture(
            entry._texture.as_image_copy(),
            &pm,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            size,
        );
        true
    }

    fn video_pipeline(&mut self) -> &(wgpu::RenderPipeline, wgpu::BindGroupLayout) {
        let device = &self.device;
        self.video.pipeline.get_or_insert_with(|| {
            let tex = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("invisium-gfx video"),
                entries: &[
                    tex(0),
                    tex(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("invisium-gfx video"),
                bind_group_layouts: &[&bgl],
                push_constant_ranges: &[],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("invisium-gfx video"),
                source: wgpu::ShaderSource::Wgsl(CONVERT_SHADER.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("invisium-gfx video"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });
            (pipeline, bgl)
        })
    }

    /// A `width x height` video image: it draws through `Item::Image` like any image and shows
    /// nothing (transparent) until the first `update_video_image`. Invalid sizes yield an id
    /// that draws nothing.
    pub fn create_video_image(&mut self, width: u32, height: u32) -> ImageId {
        let id = self.next_image.get();
        self.next_image.set(id.wrapping_add(1).max(1));
        if width == 0 || height == 0 || width > self.max_texture || height > self.max_texture {
            return id;
        }
        let texture = |label, w: u32, h: u32, format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let rgb = texture(
            "invisium-gfx video rgb",
            width,
            height,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let plane = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let y = texture("invisium-gfx video y", width, height, wgpu::TextureFormat::R8Unorm, plane);
        let uv = texture("invisium-gfx video uv", width.div_ceil(2), height.div_ceil(2), wgpu::TextureFormat::Rg8Unorm, plane);
        let coeffs = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("invisium-gfx video coeffs"),
            size: 48,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let y_view = y.create_view(&Default::default());
        let uv_view = uv.create_view(&Default::default());
        let bgl = self.video_pipeline().1.clone();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("invisium-gfx video"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&y_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&uv_view) },
                wgpu::BindGroupEntry { binding: 2, resource: coeffs.as_entire_binding() },
            ],
        });
        let target = rgb.create_view(&Default::default());
        let draw_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("invisium-gfx image"),
            layout: &self.bgl1,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&target) }],
        });
        let px = width as usize * height as usize;
        let bytes = px * 4 + px + width.div_ceil(2) as usize * height.div_ceil(2) as usize * 2;
        self.images.insert(id, ImageEntry { bind_group: draw_group, bytes, _texture: rgb });
        self.video.entries.insert(id, VideoEntry { width, height, y, uv, coeffs, bind_group, target });
        id
    }

    /// Show a new NV12 picture in a video image made by `create_video_image`, converting it to
    /// RGB on the GPU with `matrix` and `range`. The picture must have the image's size.
    /// Returns false (and changes nothing) for an unknown id, another size or short planes.
    pub fn update_video_image(&mut self, id: ImageId, frame: &Nv12, matrix: YuvMatrix, range: YuvRange) -> bool {
        let Some(v) = self.video.entries.get(&id) else { return false };
        if (frame.width, frame.height) != (v.width, v.height) || !frame.is_valid() {
            return false;
        }
        let (Ok(ys), Ok(uvs)) = (u32::try_from(frame.y_stride), u32::try_from(frame.uv_stride)) else { return false };
        let (cw, ch) = (v.width.div_ceil(2), v.height.div_ceil(2));
        let one = |w, h| wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let layout = |bpr| wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: None };
        self.queue.write_texture(v.y.as_image_copy(), frame.y, layout(ys), one(v.width, v.height));
        self.queue.write_texture(v.uv.as_image_copy(), frame.uv, layout(uvs), one(cw, ch));
        let k = yuv_to_rgb(matrix, range);
        let flat: Vec<f32> = k.iter().flatten().copied().collect();
        self.queue.write_buffer(&v.coeffs, 0, bytemuck::cast_slice(&flat));
        let v = &self.video.entries[&id];
        let Some((pipeline, _)) = self.video.pipeline.as_ref() else { return false };
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("invisium-gfx video") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("invisium-gfx video"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &v.target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &v.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        true
    }
}
