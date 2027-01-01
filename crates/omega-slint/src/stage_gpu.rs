use crate::character_3d::{face_shade, CharacterGeometry, FaceFill, StageCharacter, Vec3};
use crate::{HudState, MainWindow};
use bytemuck::{Pod, Zeroable};
use image::RgbaImage;
use slint::wgpu_30::{wgpu, WGPUConfiguration, WGPUSettings};
use slint::{ComponentHandle, GraphicsAPI, Image, RenderingState};
use std::sync::{Arc, Mutex};

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const STAGE_SIZE: wgpu::Extent3d = wgpu::Extent3d {
    width: StageCharacter::SPRITE_W,
    height: StageCharacter::SPRITE_H,
    depth_or_array_layers: 1,
};

/// The order matters on Windows: try Vulkan before starting Direct3D 12.
fn preferred_backends() -> &'static [wgpu::Backends] {
    if cfg!(target_os = "macos") {
        &[wgpu::Backends::METAL]
    } else if cfg!(windows) {
        &[wgpu::Backends::VULKAN, wgpu::Backends::DX12]
    } else {
        &[wgpu::Backends::VULKAN]
    }
}

pub fn select_backend() -> bool {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return false;
    }
    for &backends in preferred_backends() {
        let mut settings = WGPUSettings::default();
        settings.backends = backends;
        settings.power_preference = wgpu::PowerPreference::LowPower;
        match slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("femtovg-wgpu".into())
            .require_wgpu_30(WGPUConfiguration::Automatic(settings))
            .select()
        {
            Ok(()) => {
                eprintln!("Omega graphics: selected {backends:?}");
                return true;
            }
            Err(error) => eprintln!("Omega graphics: {backends:?} unavailable: {error}"),
        }
    }
    std::env::set_var("SLINT_BACKEND", "winit-software");
    false
}

#[derive(Clone, Default)]
pub struct StageGpu(Arc<Mutex<Option<GpuContext>>>);

struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Option<Renderer>,
}

impl StageGpu {
    pub fn present_texture(&self, ui: &MainWindow, texture: wgpu::Texture) {
        let current = self.0.lock().unwrap().as_ref().is_some_and(|context| {
            context
                .renderer
                .as_ref()
                .is_some_and(|renderer| renderer.color == texture)
        });
        if !current {
            return;
        }
        let hud = ui.global::<HudState>();
        if hud.get_stage_char_image().to_wgpu_30_texture().as_ref() != Some(&texture) {
            let image = Image::try_from(texture).expect("stage color texture format and usages");
            hud.set_stage_char_image(image);
        }
        // The texture contents can change while the Slint image property stays the same.
        ui.window().request_redraw();
    }

    pub fn attach(window: &MainWindow) -> Self {
        let gpu = Self::default();
        if std::env::var_os("OMEGA_STAGE_CPU").is_some() {
            return gpu;
        }

        let state = gpu.0.clone();
        let ui = window.as_weak();
        let _ = window
            .window()
            .set_rendering_notifier(move |event, api| match (event, api) {
                (RenderingState::RenderingSetup, GraphicsAPI::WGPU30 { device, queue, .. }) => {
                    *state.lock().unwrap() = Some(GpuContext {
                        device: device.clone(),
                        queue: queue.clone(),
                        renderer: None,
                    });
                }
                (RenderingState::RenderingTeardown, GraphicsAPI::WGPU30 { .. }) => {
                    *state.lock().unwrap() = None;
                    if let Some(ui) = ui.upgrade() {
                        ui.global::<HudState>()
                            .set_stage_char_image(Image::default());
                    }
                }
                _ => {}
            });
        gpu
    }

    pub fn render(&self, stage: &StageCharacter) -> Option<wgpu::Texture> {
        let mut guard = self.0.lock().unwrap();
        let GpuContext {
            device,
            queue,
            renderer,
        } = guard.as_mut()?;
        let max = device.limits().max_texture_dimension_2d;
        if std::iter::once(&stage.skin)
            .chain(stage.cape.as_ref())
            .any(|image| image.width() > max || image.height() > max)
        {
            return None;
        }
        let renderer = renderer.get_or_insert_with(|| {
            eprintln!("Omega 3D preview: wgpu");
            Renderer::new(device)
        });
        renderer.render(device, queue, stage);
        Some(renderer.color.clone())
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 4],
    uv: [f32; 2],
    rgba: [f32; 4],
    material: u32,
}

struct Mesh<'a> {
    vertices: &'a mut Vec<Vertex>,
    skin: &'a RgbaImage,
    tint: [f32; 3],
    projection_scale: [f32; 2],
}

impl CharacterGeometry for Mesh<'_> {
    fn draw_quad_camera(
        &mut self,
        p0: Vec3,
        p1: Vec3,
        p2: Vec3,
        p3: Vec3,
        fill: FaceFill<'_>,
        double_sided: bool,
    ) {
        let Some(shade) = face_shade(p0, p1, p3, double_sided) else {
            return;
        };
        let (uv, mut rgba, material) = match fill {
            FaceFill::Texture {
                img,
                u0,
                v0,
                u1,
                v1,
                flip_x,
            } => {
                let (left, right) = if flip_x { (u1, u0) } else { (u0, u1) };
                let right = left + (right - left) * 0.999;
                let bottom = v0 + (v1 - v0) * 0.999;
                let uv = [[left, v0], [right, v0], [right, bottom], [left, bottom]];
                (uv, [1.0; 4], u32::from(!std::ptr::eq(img, self.skin)))
            }
            FaceFill::Solid(color) => ([[0.0; 2]; 4], color.map(|c| f32::from(c) / 255.0), 2),
        };
        for (color, tint) in rgba.iter_mut().zip(self.tint) {
            *color *= shade * tint;
        }

        let points = [p0, p1, p2, p3];
        self.vertices.extend([0, 1, 2, 0, 2, 3].map(|i| {
            let p = points[i];
            let depth = (-p.z).max(0.2);
            Vertex {
                position: [
                    p.x * self.projection_scale[0],
                    p.y * self.projection_scale[1],
                    depth - 0.2,
                    depth,
                ],
                uv: uv[i],
                rgba,
                material,
            }
        }));
    }
}

struct SkinTextures {
    skin: RgbaImage,
    cape: Option<RgbaImage>,
    bindings: wgpu::BindGroup,
}

struct Renderer {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth: wgpu::TextureView,
    pipeline: wgpu::RenderPipeline,
    textures: Option<SkinTextures>,
    vertices: Vec<Vertex>,
    vertex_buffer: wgpu::Buffer,
}

impl Renderer {
    fn new(device: &wgpu::Device) -> Self {
        let color_usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        #[cfg(test)]
        let color_usage = color_usage | wgpu::TextureUsages::COPY_SRC;
        let color = create_texture(device, STAGE_SIZE, COLOR_FORMAT, color_usage);
        let color_view = color.create_view(&Default::default());
        let depth = create_texture(
            device,
            STAGE_SIZE,
            DEPTH_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Omega character shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("stage_gpu.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Omega character pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: None,
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x2, 2 => Float32x4, 3 => Uint32],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: None,
                compilation_options: Default::default(),
                targets: &[Some(COLOR_FORMAT.into())],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let vertices = Vec::with_capacity(1536);
        let vertex_buffer = Self::vertex_buffer(device, vertices.capacity());
        Self {
            color,
            color_view,
            depth,
            pipeline,
            textures: None,
            vertices,
            vertex_buffer,
        }
    }

    fn vertex_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Omega character vertices"),
            size: (capacity * std::mem::size_of::<Vertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, stage: &StageCharacter) {
        if !self
            .textures
            .as_ref()
            .is_some_and(|textures| textures.skin == stage.skin && textures.cape == stage.cape)
        {
            let skin = upload_texture(device, queue, Some(&stage.skin));
            let cape = upload_texture(device, queue, stage.cape.as_ref());
            self.textures = Some(SkinTextures {
                skin: stage.skin.clone(),
                cape: stage.cape.clone(),
                bindings: device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Omega character textures"),
                    layout: &self.pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&skin),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&cape),
                        },
                    ],
                }),
            });
        }

        let scale = 1.0 / (StageCharacter::SPRITE_FOV.to_radians() * 0.5).tan();
        self.vertices.clear();
        stage.draw_sprite(&mut Mesh {
            vertices: &mut self.vertices,
            skin: &stage.skin,
            tint: stage.pose.tint(),
            projection_scale: [
                scale * STAGE_SIZE.height as f32 / STAGE_SIZE.width as f32,
                scale,
            ],
        });
        let vertex_bytes = bytemuck::cast_slice(&self.vertices);
        if vertex_bytes.len() as u64 > self.vertex_buffer.size() {
            self.vertex_buffer = Self::vertex_buffer(device, self.vertices.capacity());
        }
        if !vertex_bytes.is_empty() {
            queue.write_buffer(&self.vertex_buffer, 0, vertex_bytes);
        }

        let mut commands = device.create_command_encoder(&Default::default());
        {
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.textures.as_ref().unwrap().bindings, &[]);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            pass.draw(0..self.vertices.len() as u32, 0..1);
        }
        queue.submit([commands.finish()]);
    }
}

fn create_texture(
    device: &wgpu::Device,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Omega character texture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: Option<&RgbaImage>,
) -> wgpu::TextureView {
    let (width, height, data) = image
        .filter(|img| img.width() > 0 && img.height() > 0)
        .map_or((1, 1, &[0; 4][..]), |img| {
            (img.width(), img.height(), img.as_raw().as_slice())
        });
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = create_texture(
        device,
        size,
        COLOR_FORMAT,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );
    texture.create_view(&Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn read_frame(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
        let row = STAGE_SIZE.width * 4;
        let stride = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Omega test readback"),
            size: u64::from(stride * STAGE_SIZE.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            STAGE_SIZE,
        );
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |result| {
            tx.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        readback
            .get_mapped_range(..)
            .unwrap()
            .chunks_exact(stride as usize)
            .flat_map(|bytes| bytes[..row as usize].iter().copied())
            .collect()
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires a wgpu graphics adapter"]
    async fn stage_gpu_matches_software_and_measures_batch_render_time() {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = preferred_backends()[0];
        let instance = wgpu::Instance::new(descriptor);
        let adapter = instance.request_adapter(&Default::default()).await.unwrap();
        let info = adapter.get_info();
        eprintln!("Testing {:?} on {}", info.backend, info.name);
        let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
        let mut gpu = Renderer::new(&device);
        let alex = image::load_from_memory(include_bytes!("../assets/skins/alex.png"))
            .unwrap()
            .to_rgba8();
        let steve = image::load_from_memory(include_bytes!("../assets/skins/steve.png"))
            .unwrap()
            .to_rgba8();
        let cape = RgbaImage::from_pixel(64, 32, image::Rgba([34, 218, 97, 190]));
        let mut stage = StageCharacter::new(alex, true, Some(cape), true);
        stage.pose.l_elbow = 0.6;
        stage.pose.r_knee = 0.55;
        for (frame, yaw) in [0.15, 2.9, -1.4, 0.0].into_iter().enumerate() {
            stage.pose.rot_y = yaw;
            stage.pose.damage_flash = frame == 1;
            stage.pose.dizzy_phase = (frame == 2).then_some(1.2);
            if frame == 2 {
                stage.skin = image::imageops::crop_imm(&steve, 0, 0, 64, 32).to_image();
                stage.is_alex = false;
                stage.cape = None;
                stage.pose.crown_equipped = false;
            }
            gpu.render(&device, &queue, &stage);
            let gpu_pixels = read_frame(&device, &queue, &gpu.color);
            let mut covered = 0;
            let mut close = 0;
            for (gpu, cpu) in gpu_pixels
                .chunks_exact(4)
                .zip(stage.render_sprite().chunks_exact(4))
            {
                if cpu[3] > 0 || gpu[3] > 0 {
                    covered += 1;
                    if cpu[3] == gpu[3] && cpu.iter().zip(gpu).all(|(&a, &b)| a.abs_diff(b) <= 2) {
                        close += 1;
                    }
                }
            }
            eprintln!("Frame {frame}: {close}/{covered} covered pixels match within 2 levels");
            assert!(covered > 8_000 && close * 100 >= covered * 97);
        }

        // Compare the same animated pose sequence, with the device already initialized.
        // End the GPU batch after its work actually completes, with no readback in either batch.
        const FRAMES: u32 = 180;
        let pose = |stage: &mut StageCharacter, frame: u32| {
            stage.pose.rot_y = frame as f32 * 0.07;
            stage.pose.l_elbow = (frame as f32 * 0.13).sin();
        };
        let started = Instant::now();
        for frame in 0..FRAMES {
            pose(&mut stage, frame);
            std::hint::black_box(stage.render_sprite());
        }
        let software = started.elapsed();
        let started = Instant::now();
        for frame in 0..FRAMES {
            pose(&mut stage, frame);
            gpu.render(&device, &queue, &stage);
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let hardware = started.elapsed();
        eprintln!("{FRAMES} frames: CPU {software:?}; wgpu {hardware:?}");
    }
}
