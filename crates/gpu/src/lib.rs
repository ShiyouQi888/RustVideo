//! Minimal GPU video presenter: decoded frames are converted to RGBA8, uploaded to a sampled
//! texture, drawn by WGSL, and presented through a wgpu surface.

use minifb::{Key, KeyRepeat};
use minifb::{Scale, ScaleMode, Window, WindowOptions};
use rv_frame::VideoFrame;
use rv_platform::surface::WindowSurface;

#[derive(Debug)]
pub struct GpuError(String);
impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for GpuError {}

pub struct GpuWindow {
    window_surface: WindowSurface,
    adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    bind_layout: wgpu::BindGroupLayout,
    texture: Option<wgpu::Texture>,
    bind_group: Option<wgpu::BindGroup>,
    size: (usize, usize),
}

impl GpuWindow {
    pub fn new(title: &str, width: usize, height: usize) -> Result<Self, GpuError> {
        let window = Window::new(
            title,
            width.max(1),
            height.max(1),
            WindowOptions {
                resize: true,
                scale: Scale::X1,
                scale_mode: ScaleMode::Stretch,
                ..WindowOptions::default()
            },
        )
        .map_err(err)?;
        let size = window.get_size();
        let (instance, window_surface) = WindowSurface::new(window).map_err(err)?;
        let surface = window_surface.surface();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(err)?;
        let adapter_name = adapter.get_info().name;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .map_err(err)?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
                )
            })
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.0.max(1) as u32,
            height: size.1.max(1) as u32,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video texture layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("video shader"), source: wgpu::ShaderSource::Wgsl(r#"
struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> Out { var p = array<vec2<f32>, 3>(vec2(-1.0,-1.0),vec2(3.0,-1.0),vec2(-1.0,3.0)); var o: Out; o.pos=vec4(p[i],0.0,1.0); o.uv=vec2((p[i].x+1.0)*0.5,1.0-(p[i].y+1.0)*0.5); return o; }
@group(0) @binding(0) var img: texture_2d<f32>; @group(0) @binding(1) var samp: sampler;
@fragment fn fs(i: Out) -> @location(0) vec4<f32> { return textureSample(img,samp,i.uv); }
"#.into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video pipeline layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            window_surface,
            adapter_name,
            device,
            queue,
            config,
            pipeline,
            sampler,
            bind_layout,
            texture: None,
            bind_group: None,
            size,
        })
    }
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }
    pub fn is_open(&self) -> bool {
        self.window_surface.window().is_open()
    }
    pub fn is_key_pressed(&self, key: Key) -> bool {
        self.window_surface
            .window()
            .is_key_pressed(key, KeyRepeat::No)
    }
    pub fn set_title(&mut self, title: &str) {
        self.window_surface.window_mut().set_title(title);
    }
    pub fn show_frame(&mut self, frame: &VideoFrame) -> Result<(), GpuError> {
        self.window_surface.window_mut().update();
        let (w, h) = self.window_surface.window().get_size();
        if w == 0 || h == 0 {
            return Ok(());
        }
        let surface = self.window_surface.surface();
        if (w, h) != self.size {
            self.size = (w, h);
            self.config.width = w as u32;
            self.config.height = h as u32;
            surface.configure(&self.device, &self.config);
        }
        if self
            .texture
            .as_ref()
            .is_none_or(|t| t.size().width != frame.width || t.size().height != frame.height)
        {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("decoded video frame"),
                size: wgpu::Extent3d {
                    width: frame.width.max(1),
                    height: frame.height.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                texture_binding_view_dimension: None,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            self.bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("video texture bindings"),
                layout: &self.bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            }));
            self.texture = Some(texture);
        }
        let rgba = frame.to_rgba8();
        let texture = self
            .texture
            .as_ref()
            .ok_or_else(|| GpuError("texture unavailable".into()))?;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(frame.width * 4),
                rows_per_image: Some(frame.height),
            },
            wgpu::Extent3d {
                width: frame.width,
                height: frame.height,
                depth_or_array_layers: 1,
            },
        );
        let output = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(v)
            | wgpu::CurrentSurfaceTexture::Suboptimal(v) => v,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                surface.configure(&self.device, &self.config);
                return Ok(());
            }
            other => return Err(err(format!("surface unavailable: {other:?}"))),
        };
        let view = output.texture.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("video frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(
                0,
                self.bind_group
                    .as_ref()
                    .ok_or_else(|| GpuError("bindings unavailable".into()))?,
                &[],
            );
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(Some(enc.finish()));
        self.queue.present(output);
        Ok(())
    }
}
fn err(e: impl std::fmt::Display) -> GpuError {
    GpuError(e.to_string())
}
