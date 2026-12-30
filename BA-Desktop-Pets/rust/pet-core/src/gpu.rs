mod interop;
mod wgl;
pub use interop::SharedFrame;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::model::Alpha;
use crate::paint::{SceneProjection, ScreenVertex, fit_scene, prepare, render_resolution};
use crate::{Model, Outline, Pose, Projection, Sampling, Transition, View};
use glam::Vec2;
use glow::{HasContext, PixelPackData, PixelUnpackData};
use gltf::texture::WrappingMode;
use std::{collections::HashMap, mem::size_of, slice};
use wgl::WindowContext;

const SAMPLE_BUDGET: usize = 64 * 1024 * 1024;

#[repr(C)]
struct Vertex {
    clip: [f32; 4],
    uv: [f32; 2],
    color: [f32; 4],
}

struct Mesh {
    first_index: i32,
    index_count: i32,
    texture: glow::Texture,
    sampler: glow::Sampler,
    factor: [f32; 4],
    alpha: Alpha,
    double_sided: bool,
}

#[derive(Clone, Copy)]
struct Draw {
    mesh: usize,
    vertex_base: i32,
}

struct ModelProgram {
    id: glow::Program,
    factor: Option<glow::UniformLocation>,
    alpha_mode: Option<glow::UniformLocation>,
    cutoff: Option<glow::UniformLocation>,
    shade: Option<glow::UniformLocation>,
}

struct ResolveProgram {
    id: glow::Program,
    texel: Option<glow::UniformLocation>,
    radius: Option<glow::UniformLocation>,
    sample_step: Option<glow::UniformLocation>,
}

pub struct GpuRenderer {
    interop: Option<interop::Interop>,
    gl: glow::Context,
    window: WindowContext,
    mesh_program: ModelProgram,
    resolve_program: ResolveProgram,
    vao: glow::VertexArray,
    vertex_buffer: glow::Buffer,
    meshes: Vec<Mesh>,
    vertices: Vec<Vertex>,
    opaque: Vec<Draw>,
    translucent: Vec<Draw>,
    hull: Vec<Draw>,
    targets: Option<Targets>,
    fitted: Option<(u32, u32)>,
    transfer: PixelTransfer,
    renderer: String,
}

/// A tightly packed BGRA readback inside the original square projection.
pub struct FrameRegion {
    pub projection: Projection,
    pub samples: u32,
    pub side: u32,
    pub origin: glam::IVec2,
    pub width: u32,
}

impl GpuRenderer {
    pub fn new(model: &Model) -> Result<Self, String> {
        let (window, gl) = WindowContext::new()?;
        // All resources belong to this context. Destroying it also cleans up
        // any partially initialized program, texture or buffer.
        unsafe {
            let renderer = gl.get_parameter_string(glow::RENDERER);
            let shader = program(
                &gl,
                include_str!("gpu/model.vert"),
                include_str!("gpu/model.frag"),
            )?;
            let mesh_program = ModelProgram {
                id: shader,
                factor: gl.get_uniform_location(shader, "factor"),
                alpha_mode: gl.get_uniform_location(shader, "alpha_mode"),
                cutoff: gl.get_uniform_location(shader, "cutoff"),
                shade: gl.get_uniform_location(shader, "shade"),
            };
            gl.use_program(Some(shader));
            gl.uniform_1_i32(gl.get_uniform_location(shader, "color_map").as_ref(), 0);

            let shader = program(
                &gl,
                include_str!("gpu/resolve.vert"),
                include_str!("gpu/resolve.frag"),
            )?;
            let resolve_program = ResolveProgram {
                id: shader,
                texel: gl.get_uniform_location(shader, "texel"),
                radius: gl.get_uniform_location(shader, "radius"),
                sample_step: gl.get_uniform_location(shader, "sample_step"),
            };
            gl.use_program(Some(shader));
            gl.uniform_1_i32(gl.get_uniform_location(shader, "surface").as_ref(), 0);

            let vao = gl.create_vertex_array()?;
            let vertex_buffer = gl.create_buffer()?;
            let index_buffer = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertex_buffer));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(index_buffer));
            for (slot, width, offset) in [(0, 4, 0), (1, 2, 16), (2, 4, 24)] {
                gl.enable_vertex_attrib_array(slot);
                gl.vertex_attrib_pointer_f32(
                    slot,
                    width,
                    glow::FLOAT,
                    false,
                    size_of::<Vertex>() as i32,
                    offset,
                );
            }

            let mut textures = Vec::with_capacity(model.textures.len());
            for texture in &model.textures {
                textures.push(texture_2d(
                    &gl,
                    texture.width as i32,
                    texture.height as i32,
                    Some(texture.pixels()),
                )?);
                gl.generate_mipmap(glow::TEXTURE_2D);
            }
            let white = texture_2d(&gl, 1, 1, Some(&[255; 4]))?;
            gl.generate_mipmap(glow::TEXTURE_2D);
            let mut indices = Vec::new();
            let mut meshes = Vec::with_capacity(model.surfaces.len());
            let mut samplers = HashMap::new();
            for surface in &model.surfaces {
                let (texture, s, t) = surface.texture.map_or(
                    (white, WrappingMode::ClampToEdge, WrappingMode::ClampToEdge),
                    |(image, s, t)| (textures[image], s, t),
                );
                let wrap = (wrap_mode(s), wrap_mode(t));
                let sampler = if let Some(&sampler) = samplers.get(&wrap) {
                    sampler
                } else {
                    let sampler = gl.create_sampler()?;
                    gl.sampler_parameter_i32(
                        sampler,
                        glow::TEXTURE_MIN_FILTER,
                        glow::LINEAR_MIPMAP_LINEAR as i32,
                    );
                    gl.sampler_parameter_i32(
                        sampler,
                        glow::TEXTURE_MAG_FILTER,
                        glow::LINEAR as i32,
                    );
                    gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_S, wrap.0);
                    gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_T, wrap.1);
                    samplers.insert(wrap, sampler);
                    sampler
                };
                let first_index = i32::try_from(indices.len() * size_of::<u32>())
                    .map_err(|_| "OpenGL index buffer exceeds supported size")?;
                let index_count = i32::try_from(surface.triangles.len() * 3)
                    .map_err(|_| "OpenGL mesh exceeds supported size")?;
                indices.extend(surface.triangles.iter().flatten().copied());
                meshes.push(Mesh {
                    first_index,
                    index_count,
                    texture,
                    sampler,
                    factor: surface.color.to_array(),
                    alpha: surface.alpha,
                    double_sided: surface.double_sided,
                });
            }
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytes(&indices),
                glow::STATIC_DRAW,
            );
            gl.disable(glow::DITHER);
            gl.enable(glow::MULTISAMPLE);
            gl.front_face(glow::CCW);
            gl.depth_func(glow::LESS);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            check_error(&gl, "initialization")?;

            Ok(Self {
                interop: None,
                gl,
                window,
                mesh_program,
                resolve_program,
                vao,
                vertex_buffer,
                meshes,
                vertices: Vec::new(),
                opaque: Vec::new(),
                translucent: Vec::new(),
                hull: Vec::new(),
                targets: None,
                fitted: None,
                transfer: PixelTransfer::default(),
                renderer,
            })
        }
    }

    pub fn renderer_name(&self) -> &str {
        &self.renderer
    }

    pub fn is_hardware(&self) -> bool {
        let name = self.renderer.to_ascii_lowercase();
        ![
            "gdi generic",
            "llvmpipe",
            "softpipe",
            "swiftshader",
            "software",
        ]
        .iter()
        .any(|software| name.contains(software))
    }

    pub fn render(
        &mut self,
        model: &Model,
        clip: Option<(usize, f32)>,
        transition: Option<Transition>,
        view: View,
        side: u32,
        output: &mut [u8],
    ) -> Result<(Projection, u32), String> {
        if !(16..=2048).contains(&side)
            || output.len() != side as usize * side as usize * 4
            || !view.yaw.is_finite()
            || !view.pitch.is_finite()
            || self.meshes.len() != model.surfaces.len()
        {
            return Err("Invalid OpenGL frame size, view, or model".into());
        }
        let pose = model.blended_pose(clip, transition, matches!(view.outline, Outline::Mesh(_)));
        let scene = prepare(
            model,
            &pose,
            model.bounds(),
            view,
            side as usize,
            render_resolution(view.sampling, side),
        );
        self.draw_scene(view, side, scene, Readback::Square(output))
            .map(|frame| (frame.projection, frame.samples))
    }

    pub fn render_fit(
        &mut self,
        model: &Model,
        clip: Option<(usize, f32)>,
        transition: Option<Transition>,
        view: View,
        minimum: u32,
        output: &mut Vec<u8>,
    ) -> Result<(Projection, u32, u32), String> {
        let pose = model.blended_pose(clip, transition, matches!(view.outline, Outline::Mesh(_)));
        self.render_pose_fit(model, &pose, view, minimum, output)
    }

    pub fn render_pose_fit(
        &mut self,
        model: &Model,
        pose: &Pose,
        view: View,
        minimum: u32,
        output: &mut Vec<u8>,
    ) -> Result<(Projection, u32, u32), String> {
        let (side, scene) = self.fitted_scene(model, pose, view, minimum)?;
        output.resize(side as usize * side as usize * 4, 0);
        let frame = self.draw_scene(view, side, scene, Readback::Square(output))?;
        Ok((frame.projection, frame.samples, side))
    }

    pub fn render_region(
        &mut self,
        model: &Model,
        pose: &Pose,
        view: View,
        minimum: u32,
        output: &mut Vec<u8>,
    ) -> Result<FrameRegion, String> {
        let (side, scene) = self.fitted_scene(model, pose, view, minimum)?;
        self.draw_scene(view, side, scene, Readback::Packed(output))
    }

    /// Export resolved color to D3D11 and read only the hit and body bitplanes.
    /// Failure leaves the regular packed readback available on the same pose.
    pub fn render_shared_region(
        &mut self,
        model: &Model,
        pose: &Pose,
        view: View,
        minimum: u32,
        device: &ID3D11Device,
        mask: &mut Vec<u8>,
    ) -> Result<(FrameRegion, SharedFrame), String> {
        self.window.make_current()?;
        if self
            .interop
            .as_ref()
            .is_none_or(|bridge| !bridge.uses(device))
        {
            self.stop_sharing();
            self.interop = Some(interop::Interop::new(&self.gl, &self.window, device)?);
        }
        let (side, scene) = self.fitted_scene(model, pose, view, minimum)?;
        let mut shared = None;
        let region = self.draw_scene(view, side, scene, Readback::Shared(mask, &mut shared))?;
        Ok((region, shared.ok_or("empty shared frame")?))
    }

    pub fn stop_sharing(&mut self) {
        if self.interop.is_some()
            && self.window.make_current().is_ok()
            && let Some(interop) = self.interop.take()
        {
            interop.dispose(&self.gl);
        }
    }

    fn fitted_scene(
        &mut self,
        model: &Model,
        pose: &Pose,
        view: View,
        minimum: u32,
    ) -> Result<(u32, SceneProjection), String> {
        if !(16..=2048).contains(&minimum)
            || !view.yaw.is_finite()
            || !view.pitch.is_finite()
            || self.meshes.len() != model.surfaces.len()
        {
            return Err("Invalid OpenGL frame size, view, or model".into());
        }
        // Keep the framebuffer capacity across action switches at the same zoom.
        let preferred = self
            .fitted
            .filter(|&(base, _)| base == minimum)
            .map_or(minimum, |(_, size)| size);
        let (side, scene) = fit_scene(model, pose, view, preferred);
        self.fitted = Some((minimum, side));
        Ok((side, scene))
    }

    fn draw_scene(
        &mut self,
        view: View,
        side: u32,
        scene: SceneProjection,
        output: Readback<'_>,
    ) -> Result<FrameRegion, String> {
        self.window.make_current()?;
        let resolution = render_resolution(view.sampling, side) as i32;
        let side = side as i32;
        let radius = match view.outline {
            Outline::Silhouette(width) => 1.5 * width * resolution as f32 / side as f32,
            _ => 0.0,
        };
        let rect = ReadRect::around(&scene, side, resolution, radius);
        let packed = matches!(output, Readback::Packed(_));
        let mut sharing = None;
        let (output, stride, start) = match output {
            Readback::Shared(mask, shared) => {
                sharing = Some((mask, shared));
                (&mut [][..], 0, 0)
            }
            Readback::Square(pixels) => {
                pixels.fill(0);
                (pixels, side, ((rect.top * side + rect.left) * 4) as usize)
            }
            Readback::Packed(pixels) => {
                pixels.resize((rect.width * rect.height * 4) as usize, 0);
                (pixels.as_mut_slice(), rect.width, 0)
            }
        };
        let region = |projection, samples| FrameRegion {
            projection,
            samples,
            side: side as u32,
            origin: glam::IVec2::new(rect.left, rect.top),
            width: rect.width.max(1) as u32,
        };
        if rect.width == 0 || rect.height == 0 {
            return Ok(region(scene.projection, 1));
        }
        self.stage_geometry(&scene, resolution, view.desktop.is_some())?;
        let gl = &self.gl;
        // The resolve shader flips the texture vertically. Include every
        // bilinear/outline tap, even when the previous pose covered more area.
        let source = rect.source_rect(side, resolution, radius);
        let needed = [source.left + source.width, source.top + source.height];
        let current = self.targets.as_ref().filter(|target| {
            (target.resolution, target.side, target.requested) == (resolution, side, view.sampling)
        });
        unsafe {
            if current
                .is_none_or(|target| target.extent[0] < needed[0] || target.extent[1] < needed[1])
            {
                // Grow the MSAA attachments in tiles. Keep the viewport, origin,
                // sample count and full-size texture coordinates unchanged.
                let previous = current.map_or([0, 0], |target| target.extent);
                let extent = std::array::from_fn(|i| {
                    previous[i].max(((needed[i] + 63) / 64 * 64).min(resolution))
                });
                let replacement = Targets::new(gl, resolution, side, view.sampling, extent)?;
                if let Some(old) = self.targets.replace(replacement) {
                    old.delete(gl);
                }
            }
            let target = self.targets.as_mut().expect("OpenGL targets are allocated");
            if sharing.is_none() {
                // Keep both viewport origins fixed. Translating even just the
                // resolve viewport can round an antialiased edge differently.
                target.ensure_output(gl, [rect.left + rect.width, rect.top + rect.height])?;
            }
            let target = self.targets.as_ref().unwrap();
            let locked = if sharing.is_some() {
                Some(self.interop.as_mut().unwrap().begin(gl, &rect)?)
            } else {
                None
            };
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vertex_buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&self.vertices), glow::STREAM_DRAW);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.scene_frame()));
            gl.viewport(0, 0, resolution, resolution);
            gl.depth_mask(true);
            gl.enable(glow::DEPTH_TEST);
            gl.enable(glow::BLEND);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            gl.use_program(Some(self.mesh_program.id));
            for draw in &self.hull {
                self.draw(*draw, true);
            }
            for draw in &self.opaque {
                self.draw(*draw, false);
            }
            gl.depth_mask(false);
            for draw in &self.translucent {
                self.draw(*draw, false);
            }
            gl.depth_mask(true);
            target.resolve(gl, source);
            let (x, y) = if let Some(guard) = &locked {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(guard.color));
                gl.clear(glow::COLOR_BUFFER_BIT);
                gl.viewport(-rect.left, -rect.top, side, side);
                (0, 0)
            } else {
                gl.bind_framebuffer(
                    glow::FRAMEBUFFER,
                    Some(target.output.as_ref().unwrap().frame),
                );
                gl.viewport(0, 0, side, side);
                (rect.left, rect.top)
            };
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(x, y, rect.width, rect.height);
            gl.use_program(Some(self.resolve_program.id));
            gl.bind_sampler(0, None);
            gl.bind_texture(glow::TEXTURE_2D, Some(target.scene.texture));
            let step = (resolution as f32).recip();
            gl.uniform_2_f32(self.resolve_program.texel.as_ref(), step, step);
            gl.uniform_1_f32(self.resolve_program.radius.as_ref(), radius);
            gl.uniform_1_f32(
                self.resolve_program.sample_step.as_ref(),
                if view.sampling == Sampling::Economy {
                    0.0
                } else {
                    0.25 / side as f32
                },
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.disable(glow::SCISSOR_TEST);
            check_error(gl, "drawing")?;
            if let Some((mask, shared)) = sharing {
                *shared = Some(self.interop.as_mut().unwrap().export(
                    gl,
                    locked.unwrap(),
                    &rect,
                    &mut self.transfer,
                    mask,
                )?);
            } else if !packed
                || !self
                    .transfer
                    .read(gl, &rect, output, glow::BGRA, glow::UNSIGNED_BYTE)
            {
                gl.pixel_store_i32(glow::PACK_ROW_LENGTH, stride);
                gl.read_pixels(
                    x,
                    y,
                    rect.width,
                    rect.height,
                    glow::BGRA,
                    glow::UNSIGNED_BYTE,
                    PixelPackData::Slice(Some(&mut output[start..])),
                );
                gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
            }
            check_error(gl, "readback")?;
            Ok(region(scene.projection, target.samples()))
        }
    }

    fn stage_geometry(
        &mut self,
        scene: &SceneProjection,
        resolution: i32,
        perspective: bool,
    ) -> Result<(), String> {
        self.vertices.clear();
        self.hull.clear();
        self.opaque.clear();
        self.translucent.clear();
        let (min, max) = scene.depth_bounds;
        let near = (-max * 0.9).max(1.0);
        let far = (-min * 1.1).max(near + 1.0);
        let slope = (far + near) / (far - near);
        let intercept = -2.0 * near * far / (far - near);
        let scale = 2.0 / resolution as f32;
        let append = |vertices: &mut Vec<Vertex>, mesh: usize, points: &[ScreenVertex]| {
            let vertex_base = i32::try_from(vertices.len())
                .map_err(|_| "OpenGL vertex buffer exceeds supported size")?;
            vertices.extend(points.iter().map(|v| Vertex {
                clip: [
                    scale * v.point.x - 1.0,
                    1.0 - scale * v.point.y,
                    if perspective {
                        slope + intercept / v.clip_w
                    } else {
                        (max - v.depth) / (max - min).max(0.001) * 1.96 - 0.98
                    },
                    v.clip_w,
                ],
                uv: v.uv.to_array(),
                color: v.color.to_array(),
            }));
            Ok::<_, String>(Draw { mesh, vertex_base })
        };
        for (mesh, points) in scene.vertices.iter().enumerate() {
            if points.is_empty() {
                continue;
            }
            if let Some(hull) = scene.hull.get(mesh).filter(|part| !part.is_empty()) {
                self.hull.push(append(&mut self.vertices, mesh, hull)?);
            }
            let draw = append(&mut self.vertices, mesh, points)?;
            if matches!(self.meshes[mesh].alpha, Alpha::Blend) {
                self.translucent.push(draw);
            } else {
                self.opaque.push(draw);
            }
        }
        Ok(())
    }

    unsafe fn draw(&self, draw: Draw, hull: bool) {
        let gl = &self.gl;
        let mesh = &self.meshes[draw.mesh];
        let (mode, cutoff) = match mesh.alpha {
            Alpha::Opaque => (0, 0.0),
            Alpha::Mask(cutoff) => (1, cutoff),
            Alpha::Blend => (2, 0.0),
        };
        unsafe {
            if hull || !mesh.double_sided {
                gl.enable(glow::CULL_FACE);
                gl.cull_face(if hull { glow::FRONT } else { glow::BACK });
            } else {
                gl.disable(glow::CULL_FACE);
            }
            gl.bind_texture(glow::TEXTURE_2D, Some(mesh.texture));
            gl.bind_sampler(0, Some(mesh.sampler));
            gl.uniform_4_f32_slice(self.mesh_program.factor.as_ref(), &mesh.factor);
            gl.uniform_1_i32(self.mesh_program.alpha_mode.as_ref(), mode);
            gl.uniform_1_f32(self.mesh_program.cutoff.as_ref(), cutoff);
            gl.uniform_1_f32(
                self.mesh_program.shade.as_ref(),
                if hull { 0.76 } else { 1.0 },
            );
            gl.draw_elements_base_vertex(
                glow::TRIANGLES,
                mesh.index_count,
                glow::UNSIGNED_INT,
                mesh.first_index,
                draw.vertex_base,
            );
        }
    }
}

#[derive(Default)]
struct PixelTransfer {
    buffer: Option<(glow::Buffer, usize)>,
    disabled: bool,
}

impl PixelTransfer {
    // Only used with packed rows. On drivers that reject staging, retry
    // the same frame with a direct read and stay on that path.
    unsafe fn read(
        &mut self,
        gl: &glow::Context,
        rect: &ReadRect,
        output: &mut [u8],
        format: u32,
        kind: u32,
    ) -> bool {
        if self.disabled {
            return false;
        }
        unsafe {
            let (buffer, mut capacity) = match self.buffer {
                Some(pair) => pair,
                None => match gl.create_buffer() {
                    Ok(buffer) => (buffer, 0),
                    Err(_) => {
                        self.disabled = true;
                        return false;
                    }
                },
            };
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            if capacity < output.len() {
                capacity = output.len().next_multiple_of(65536);
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, capacity as i32, glow::STREAM_READ);
            }
            gl.read_pixels(
                rect.left,
                rect.top,
                rect.width,
                rect.height,
                format,
                kind,
                PixelPackData::BufferOffset(0),
            );
            // Only the render worker waits. Keep the same frame and avoid
            // spinning on the driver while the GPU finishes its transfer.
            if let Ok(fence) = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) {
                gl.flush();
                let start = std::time::Instant::now();
                for _ in 0..3 {
                    if gl.client_wait_sync(fence, 0, 0) != glow::TIMEOUT_EXPIRED {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_micros(400));
                    if start.elapsed().as_millis() >= 2 {
                        break;
                    }
                }
                gl.delete_sync(fence);
            }
            gl.get_buffer_sub_data(glow::PIXEL_PACK_BUFFER, 0, output);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            if gl.get_error() != glow::NO_ERROR {
                gl.delete_buffer(buffer);
                self.buffer = None;
                self.disabled = true;
                return false;
            }
            self.buffer = Some((buffer, capacity));
            true
        }
    }
}

enum Readback<'a> {
    Shared(&'a mut Vec<u8>, &'a mut Option<SharedFrame>),
    Square(&'a mut [u8]),
    Packed(&'a mut Vec<u8>),
}

struct ReadRect {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

impl ReadRect {
    fn source_rect(&self, side: i32, resolution: i32, radius: f32) -> Self {
        let scale = resolution as f32 / side as f32;
        let pad = radius.ceil() as i32 + 2;
        let low = |at: i32| ((at as f32 * scale).floor() as i32 - pad).max(0);
        let high = |at: i32| ((at as f32 * scale).ceil() as i32 + pad).min(resolution);
        let left = low(self.left);
        let top = low(side - self.top - self.height);
        Self {
            left,
            top,
            width: high(self.left + self.width) - left,
            height: high(side - self.top) - top,
        }
    }

    fn around(scene: &SceneProjection, side: i32, resolution: i32, radius: f32) -> Self {
        let (min, max) = scene.screen_bounds;
        let scale = side as f32 / resolution as f32;
        let pad = Vec2::splat(radius * scale + 3.0);
        let end = Vec2::splat(side as f32);
        let min = (min * scale - pad).floor().clamp(Vec2::ZERO, end);
        let max = (max * scale + pad).ceil().clamp(min, end);
        Self {
            left: min.x as i32,
            top: min.y as i32,
            width: (max.x - min.x) as i32,
            height: (max.y - min.y) as i32,
        }
    }
}

struct ColorTarget {
    frame: glow::Framebuffer,
    texture: glow::Texture,
}

impl ColorTarget {
    unsafe fn new(gl: &glow::Context, [width, height]: [i32; 2]) -> Result<Self, String> {
        unsafe {
            let texture = texture_2d(gl, width, height, None)?;
            let frame = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(frame));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            complete_framebuffer(gl)?;
            Ok(Self { frame, texture })
        }
    }

    unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.frame);
            gl.delete_texture(self.texture);
        }
    }
}

struct Multisample {
    frame: glow::Framebuffer,
    color: glow::Renderbuffer,
    depth: glow::Renderbuffer,
    samples: u32,
}

impl Multisample {
    unsafe fn new(
        gl: &glow::Context,
        extent: [i32; 2],
        wanted: i32,
    ) -> Result<Option<Self>, String> {
        unsafe {
            let frame = gl.create_framebuffer()?;
            let color = gl.create_renderbuffer()?;
            let depth = gl.create_renderbuffer()?;
            let mut buffer = Self {
                frame,
                color,
                depth,
                samples: 0,
            };
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(frame));
            for (render, format, attachment) in [
                (color, glow::RGBA8, glow::COLOR_ATTACHMENT0),
                (depth, glow::DEPTH_COMPONENT24, glow::DEPTH_ATTACHMENT),
            ] {
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(render));
                gl.renderbuffer_storage_multisample(
                    glow::RENDERBUFFER,
                    wanted,
                    format,
                    extent[0],
                    extent[1],
                );
                let actual = gl
                    .get_renderbuffer_parameter_i32(glow::RENDERBUFFER, glow::RENDERBUFFER_SAMPLES);
                if gl.get_error() != glow::NO_ERROR
                    || !(2..=wanted).contains(&actual)
                    || buffer.samples != 0 && buffer.samples != actual as u32
                {
                    buffer.delete(gl);
                    return Ok(None);
                }
                buffer.samples = actual as u32;
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    attachment,
                    glow::RENDERBUFFER,
                    Some(render),
                );
            }
            if complete_framebuffer(gl).is_err() {
                buffer.delete(gl);
                return Ok(None);
            }
            Ok(Some(buffer))
        }
    }

    unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.frame);
            gl.delete_renderbuffer(self.color);
            gl.delete_renderbuffer(self.depth);
        }
    }
}

struct Targets {
    extent: [i32; 2],
    scene: ColorTarget,
    depth: Option<glow::Renderbuffer>,
    output: Option<ColorTarget>,
    output_size: [i32; 2],
    msaa: Option<Multisample>,
    resolution: i32,
    side: i32,
    requested: Sampling,
}

impl Targets {
    unsafe fn new(
        gl: &glow::Context,
        resolution: i32,
        side: i32,
        requested: Sampling,
        extent: [i32; 2],
    ) -> Result<Self, String> {
        unsafe {
            let scene = ColorTarget::new(gl, [resolution; 2])?;
            let maximum = gl.get_parameter_i32(glow::MAX_SAMPLES);
            let budget = SAMPLE_BUDGET / (resolution as usize * resolution as usize * 8);
            let limit = maximum.min(requested.msaa() as i32).min(budget as i32);
            let mut msaa = None;
            for candidate in [4, 2].into_iter().filter(|&samples| samples <= limit) {
                msaa = Multisample::new(gl, extent, candidate)?;
                if msaa.is_some() {
                    break;
                }
            }
            let depth = if msaa.is_none() {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(scene.frame));
                let depth = gl.create_renderbuffer()?;
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(depth));
                gl.renderbuffer_storage(
                    glow::RENDERBUFFER,
                    glow::DEPTH_COMPONENT24,
                    resolution,
                    resolution,
                );
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_ATTACHMENT,
                    glow::RENDERBUFFER,
                    Some(depth),
                );
                complete_framebuffer(gl)?;
                Some(depth)
            } else {
                None
            };
            Ok(Self {
                extent: if msaa.is_some() {
                    extent
                } else {
                    [resolution; 2]
                },
                scene,
                depth,
                output: None,
                output_size: [0; 2],
                msaa,
                resolution,
                side,
                requested,
            })
        }
    }

    unsafe fn ensure_output(&mut self, gl: &glow::Context, size: [i32; 2]) -> Result<(), String> {
        if size[0] <= self.output_size[0] && size[1] <= self.output_size[1] {
            return Ok(());
        }
        let extent = std::array::from_fn(|i| {
            self.output_size[i].max(((size[i] + 63) / 64 * 64).min(self.side))
        });
        unsafe {
            let output = ColorTarget::new(gl, extent)?;
            if let Some(old) = self.output.replace(output) {
                old.delete(gl);
            }
        }
        self.output_size = extent;
        Ok(())
    }

    fn samples(&self) -> u32 {
        self.msaa.as_ref().map_or(1, |target| target.samples)
    }

    fn scene_frame(&self) -> glow::Framebuffer {
        self.msaa
            .as_ref()
            .map_or(self.scene.frame, |target| target.frame)
    }

    unsafe fn resolve(&self, gl: &glow::Context, area: ReadRect) {
        if let Some(target) = &self.msaa {
            let (x, y) = (area.left, area.top);
            let (right, bottom) = (x + area.width, y + area.height);
            unsafe {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.frame));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.scene.frame));
                gl.blit_framebuffer(
                    x,
                    y,
                    right,
                    bottom,
                    x,
                    y,
                    right,
                    bottom,
                    glow::COLOR_BUFFER_BIT,
                    glow::NEAREST,
                );
            }
        }
    }

    unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            self.scene.delete(gl);
            if let Some(output) = self.output {
                output.delete(gl);
            }
            if let Some(target) = self.msaa {
                target.delete(gl);
            }
            if let Some(depth) = self.depth {
                gl.delete_renderbuffer(depth);
            }
        }
    }
}

unsafe fn program(
    gl: &glow::Context,
    vertex: &str,
    fragment: &str,
) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, source) in [
            (glow::VERTEX_SHADER, vertex),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, source);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(gl.get_shader_info_log(shader));
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        for shader in shaders {
            gl.detach_shader(program, shader);
            gl.delete_shader(shader);
        }
        Ok(program)
    }
}

unsafe fn texture_2d(
    gl: &glow::Context,
    width: i32,
    height: i32,
    rgba: Option<&[u8]>,
) -> Result<glow::Texture, String> {
    unsafe {
        let texture = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for (parameter, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
        }
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            PixelUnpackData::Slice(rgba),
        );
        Ok(texture)
    }
}

fn wrap_mode(mode: WrappingMode) -> i32 {
    (match mode {
        WrappingMode::ClampToEdge => glow::CLAMP_TO_EDGE,
        WrappingMode::MirroredRepeat => glow::MIRRORED_REPEAT,
        WrappingMode::Repeat => glow::REPEAT,
    }) as i32
}

fn complete_framebuffer(gl: &glow::Context) -> Result<(), String> {
    let status = unsafe { gl.check_framebuffer_status(glow::FRAMEBUFFER) };
    if status == glow::FRAMEBUFFER_COMPLETE {
        Ok(())
    } else {
        Err(format!("Incomplete OpenGL framebuffer (0x{status:04x})"))
    }
}

fn check_error(gl: &glow::Context, stage: &str) -> Result<(), String> {
    let error = unsafe { gl.get_error() };
    if error == glow::NO_ERROR {
        Ok(())
    } else {
        Err(format!("OpenGL {stage} failed (0x{error:04x})"))
    }
}

fn bytes<T>(data: &[T]) -> &[u8] {
    // Only used for packed [u8; 4], indices, and the repr(C) f32 Vertex.
    unsafe { slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}
