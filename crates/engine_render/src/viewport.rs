use std::time::Duration;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const CLEAR_RGBA: [u8; 4] = [18, 23, 33, 255];
// Unlike vertex colors, the attachment clear value is already gamma encoded.
const CLEAR: wgpu::Color = wgpu::Color {
    r: CLEAR_RGBA[0] as f64 / 255.0,
    g: CLEAR_RGBA[1] as f64 / 255.0,
    b: CLEAR_RGBA[2] as f64 / 255.0,
    a: 1.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewportResize {
    Hidden,
    Unchanged,
    Replace([u32; 2]),
}

fn viewport_resize(current: [u32; 2], desired: [u32; 2], limit: u32) -> ViewportResize {
    if desired.contains(&0) || limit == 0 {
        return ViewportResize::Hidden;
    }
    let longest = desired[0].max(desired[1]);
    // Reduce both axes together so a capped texture remains proportional to the panel.
    let target = if longest > limit {
        desired.map(|n| {
            let rounded =
                (u64::from(n) * u64::from(limit) + u64::from(longest) / 2) / u64::from(longest);
            (rounded as u32).max(1)
        })
    } else {
        desired
    };
    if current == target {
        ViewportResize::Unchanged
    } else {
        ViewportResize::Replace(target)
    }
}

/// A gamma-coded unorm color attachment for sampling and its matching depth attachment.
pub struct ViewportTarget {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
}

impl ViewportTarget {
    /// The initial texel lets the UI register its texture id before the first layout.
    pub fn new(device: &wgpu::Device) -> Self {
        Self::allocate(device, [1, 1])
    }

    fn allocate(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let mut color_usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        if cfg!(test) {
            color_usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport gamma color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: color_usage,
            view_formats: &[],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            color_view: color.create_view(&Default::default()),
            depth_view: depth.create_view(&Default::default()),
            color,
        }
    }

    /// Does not modify the allocation when hidden or when its effective size is unchanged.
    /// Returns whether the UI must rebind its texture view.
    pub fn resize(&mut self, device: &wgpu::Device, desired: [u32; 2]) -> bool {
        let limit = device.limits().max_texture_dimension_2d;
        let ViewportResize::Replace(size) = viewport_resize(self.size(), desired, limit) else {
            return false;
        };
        *self = Self::allocate(device, size);
        true
    }

    pub fn color_view(&self) -> &wgpu::TextureView {
        &self.color_view
    }

    pub fn size(&self) -> [u32; 2] {
        [self.color.width(), self.color.height()]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    linear_color: [f32; 3],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_projection: [[f32; 4]; 4],
    cube_model: [[f32; 4]; 4],
}

/// TODO(Phase 5a): replace with the PBR renderer.
pub struct PreviewScene {
    cube_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    cube: wgpu::Buffer,
    grid: wgpu::Buffer,
    grid_count: u32,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    angle: f32,
}

impl PreviewScene {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport preview WGSL"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("shaders/color.wgsl"),
                    "\n",
                    include_str!("shaders/preview.wgsl")
                )
                .into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewport preview bindings"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<Uniforms>() as u64),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport preview pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport transforms"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewport preview transforms"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let cube = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("preview cube vertices"),
            contents: bytemuck::cast_slice(&cube_vertices()),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let grid_vertices = grid_vertices();
        let grid = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("preview grid vertices"),
            contents: bytemuck::cast_slice(&grid_vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        Self {
            cube_pipeline: make_pipeline(device, &pipeline_layout, &shader, true),
            grid_pipeline: make_pipeline(device, &pipeline_layout, &shader, false),
            cube,
            grid,
            grid_count: grid_vertices.len() as u32,
            uniform,
            bind_group,
            angle: 0.0,
        }
    }

    pub fn advance(&mut self, delta: Duration) {
        const RADIANS_PER_SECOND: f32 = 0.75;
        self.angle = (self.angle + delta.as_secs_f32() * RADIANS_PER_SECOND)
            .rem_euclid(std::f32::consts::TAU);
    }

    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &ViewportTarget,
        view_projection: Mat4,
    ) {
        let cube_model =
            Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)) * Mat4::from_rotation_y(self.angle);
        queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&Uniforms {
                view_projection: view_projection.to_cols_array_2d(),
                cube_model: cube_model.to_cols_array_2d(),
            }),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewport preview"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.color_view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(CLEAR),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_pipeline(&self.cube_pipeline);
        pass.set_vertex_buffer(0, self.cube.slice(..));
        pass.draw(0..36, 0..1);
        pass.set_pipeline(&self.grid_pipeline);
        pass.set_vertex_buffer(0, self.grid.slice(..));
        pass.draw(0..self.grid_count, 0..1);
    }
}

fn make_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    cube: bool,
) -> wgpu::RenderPipeline {
    const ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if cube { "preview cube" } else { "preview grid" }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(if cube { "vs_cube" } else { "vs_grid" }),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRS,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: if cube {
                wgpu::PrimitiveTopology::TriangleList
            } else {
                wgpu::PrimitiveTopology::LineList
            },
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: cube.then_some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_preview"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn cube_vertices() -> [Vertex; 36] {
    use Vec3 as V;
    // u × v points out of each face, so both triangles are CCW from outside.
    let faces = [
        (V::X, -V::Z, V::Y, [0.78, 0.07, 0.04]),
        (-V::X, V::Z, V::Y, [0.10, 0.68, 0.22]),
        (V::Y, V::Z, V::X, [0.92, 0.56, 0.05]),
        (-V::Y, V::X, V::Z, [0.47, 0.08, 0.70]),
        (V::Z, V::X, V::Y, [0.04, 0.38, 0.84]),
        (-V::Z, -V::X, V::Y, [0.05, 0.64, 0.67]),
    ];
    std::array::from_fn(|i| {
        let (normal, u, v, linear_color) = faces[i / 6];
        let corners = [-u - v, u - v, u + v, -u + v];
        Vertex {
            position: ((normal + corners[[0, 1, 2, 0, 2, 3][i % 6]]) * 0.5).to_array(),
            linear_color,
        }
    })
}

fn grid_vertices() -> Vec<Vertex> {
    const EXTENT: i32 = 10;
    let e = EXTENT as f32;
    let gray = [0.125, 0.15, 0.205];
    let x_axis = [0.82, 0.035, 0.045];
    let z_axis = [0.035, 0.21, 0.9];
    let mut grid = Vec::with_capacity(((2 * EXTENT + 1) * 4) as usize);
    for i in -EXTENT..=EXTENT {
        let n = i as f32;
        grid.extend([
            Vertex {
                position: [-e, 0.0, n],
                linear_color: if i == 0 { x_axis } else { gray },
            },
            Vertex {
                position: [e, 0.0, n],
                linear_color: if i == 0 { x_axis } else { gray },
            },
            Vertex {
                position: [n, 0.0, -e],
                linear_color: if i == 0 { z_axis } else { gray },
            },
            Vertex {
                position: [n, 0.0, e],
                linear_color: if i == 0 { z_axis } else { gray },
            },
        ]);
    }
    grid
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn resize_never_replaces_with_zero() {
        for size in [[0, 0], [0, 5], [5, 0]] {
            assert_eq!(viewport_resize([5, 5], size, 1024), ViewportResize::Hidden);
        }
    }

    #[test]
    fn clamping_preserves_proportions_and_skips_an_unchanged_allocation() {
        assert_eq!(
            viewport_resize([1, 1], [4000, 2000], 1024),
            ViewportResize::Replace([1024, 512])
        );
        assert_eq!(
            viewport_resize([1024, 512], [5000, 2500], 1024),
            ViewportResize::Unchanged
        );
        assert_eq!(
            viewport_resize([64, 64], [64, 64], 1024),
            ViewportResize::Unchanged
        );
        assert_eq!(
            viewport_resize([1, 1], [1, u32::MAX], 1024),
            ViewportResize::Replace([1, 1024])
        );
    }

    #[test]
    fn cube_triangles_have_outward_counterclockwise_winding() {
        for t in cube_vertices().as_chunks::<3>().0 {
            let [a, b, c] = std::array::from_fn(|i| Vec3::from_array(t[i].position));
            assert!((b - a).cross(c - a).dot(a) > 0.0);
        }
    }

    #[test]
    #[ignore = "requires a working native graphics adapter, but not a display server"]
    fn preview_scene_draws_a_cube_into_a_gamma_viewport() -> anyhow::Result<()> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        eprintln!("Viewport GPU adapter: {:?}", adapter.get_info());
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let scene = PreviewScene::new(&device);
        let mut viewport = ViewportTarget::new(&device);
        assert!(viewport.resize(&device, [64, 64]));
        assert!(!viewport.resize(&device, [0, 64]));
        assert_eq!(viewport.size(), [64, 64]);
        assert!(!viewport.resize(&device, [64, 64]));
        let size = viewport.color.size();
        let row_pitch = (size.width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport pixel readback"),
            size: u64::from(row_pitch) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        // A nearly horizontal view leaves the upper corners clear of the floor.
        let eye = Vec3::new(2.0, 1.35, 3.5);
        let view = Mat4::look_at_rh(eye, Vec3::Y * 0.5, Vec3::Y);
        let projection = Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 1000.0);
        scene.encode(&queue, &mut encoder, &viewport, projection * view);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &viewport.color,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: Some(size.height),
                },
            },
            size,
        );
        let submission = queue.submit([encoder.finish()]);
        let (tx, rx) = mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = tx.send(result);
        });
        device.poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(5)),
        })?;
        rx.recv_timeout(Duration::from_secs(5))??;
        let pixels = readback.get_mapped_range(..)?;
        let pixel = |x: usize, y: usize| {
            let offset = y * row_pitch as usize + x * 4;
            &pixels[offset..offset + 4]
        };
        assert_ne!(
            pixel(32, 32),
            &CLEAR_RGBA,
            "cube must cover the center pixel"
        );
        assert_eq!(
            pixel(0, 0),
            &CLEAR_RGBA,
            "untouched corner must match the gamma clear"
        );
        eprintln!(
            "Viewport bytes: center {:?}, upper corner {:?}",
            pixel(32, 32),
            pixel(0, 0)
        );
        let png_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/render-tests");
        std::fs::create_dir_all(&png_dir)?;
        let rgba: Vec<_> = pixels
            .chunks_exact(row_pitch as usize)
            .flat_map(|row| row[..(size.width * 4) as usize].iter().copied())
            .collect();
        image::save_buffer(
            png_dir.join("preview_scene_draws_a_cube_into_a_gamma_viewport.png"),
            &rgba,
            size.width,
            size.height,
            image::ColorType::Rgba8,
        )?;
        drop(pixels);
        readback.unmap();
        Ok(())
    }
}
