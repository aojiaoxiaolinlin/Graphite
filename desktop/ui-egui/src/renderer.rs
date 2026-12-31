use egui::{Context, FullOutput};
use egui_wgpu::{Renderer as EguiRenderer, RendererOptions, ScreenDescriptor};
use epaint::{ClippedPrimitive, Primitive};

const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub(crate) struct Renderer {
	device: wgpu::Device,
	queue: wgpu_sync::Queue,
	renderer: EguiRenderer,
	target: Option<wgpu::Texture>,
	previous: Vec<ClippedPrimitive>,
	previous_scale: f32,
}

impl Renderer {
	pub(crate) fn new(device: &wgpu::Device, queue: wgpu_sync::Queue) -> Self {
		let options = RendererOptions {
			dithering: false,
			..Default::default()
		};
		Self {
			device: device.clone(),
			queue,
			renderer: EguiRenderer::new(device, TARGET_FORMAT, options),
			target: None,
			previous: Vec::new(),
			previous_scale: 0.,
		}
	}

	pub(crate) fn render(&mut self, ctx: &Context, mut output: FullOutput, size: (u32, u32)) -> wgpu::Texture {
		let pixels_per_point = output.pixels_per_point;
		let primitives = ctx.tessellate(std::mem::take(&mut output.shapes), pixels_per_point);
		// A viewport edit can wake egui without changing a single UI pixel. Keep running
		// layout and delivering events, but don't compete with the canvas for the queue.
		if let Some(target) = &self.target
			&& (target.width(), target.height()) == size
			&& self.previous_scale == pixels_per_point
			&& output.textures_delta.is_empty()
			&& same_meshes(&self.previous, &primitives)
		{
			#[cfg(feature = "interaction-bench")]
			crate::benchmark::record("ui_reuse", 1);
			return target.clone();
		}
		let target = target_texture(&self.device, &mut self.target, size, "ui_egui_target");
		let screen = ScreenDescriptor {
			size_in_pixels: [size.0, size.1],
			pixels_per_point,
		};

		let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("ui_egui") });
		{
			let queue = self.queue.lock();
			for (id, deltas) in &output.textures_delta.set {
				for delta in deltas {
					self.renderer.update_texture(&self.device, &queue, *id, delta);
				}
			}
			let buffers = self.renderer.update_buffers(&self.device, &queue, &mut encoder, &primitives, &screen);
			debug_assert!(buffers.is_empty(), "nothing draws through paint callbacks");
		}

		let view = target.create_view(&wgpu::TextureViewDescriptor::default());
		{
			let mut pass = encoder
				.begin_render_pass(&wgpu::RenderPassDescriptor {
					label: Some("ui_egui"),
					color_attachments: &[Some(wgpu::RenderPassColorAttachment {
						view: &view,
						resolve_target: None,
						ops: wgpu::Operations {
							load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
							store: wgpu::StoreOp::Store,
						},
						depth_slice: None,
					})],
					depth_stencil_attachment: None,
					occlusion_query_set: None,
					timestamp_writes: None,
					multiview_mask: None,
				})
				.forget_lifetime();
			self.renderer.render(&mut pass, &primitives, &screen);
		}
		#[cfg(feature = "interaction-bench")]
		let submit_start = std::time::Instant::now();
		self.queue.submit([encoder.finish()]);
		#[cfg(feature = "interaction-bench")]
		crate::benchmark::elapsed("ui_submit", submit_start);

		for id in &output.textures_delta.free {
			self.renderer.free_texture(id);
		}
		output.textures_delta.clear();
		self.previous = primitives;
		self.previous_scale = pixels_per_point;

		target
	}
}

fn same_meshes(previous: &[ClippedPrimitive], next: &[ClippedPrimitive]) -> bool {
	previous.len() == next.len()
		&& previous.iter().zip(next).all(|(a, b)| {
			// External textures and paint callbacks can change outside egui's texture deltas.
			a.clip_rect == b.clip_rect && matches!((&a.primitive, &b.primitive), (Primitive::Mesh(a), Primitive::Mesh(b)) if matches!(a.texture_id, epaint::TextureId::Managed(_)) && a == b)
		})
}

fn target_texture(device: &wgpu::Device, cached: &mut Option<wgpu::Texture>, size: (u32, u32), label: &str) -> wgpu::Texture {
	if let Some(target) = cached
		&& (target.width(), target.height()) == size
	{
		return target.clone();
	}
	let target = device.create_texture(&wgpu::TextureDescriptor {
		label: Some(label),
		size: wgpu::Extent3d {
			width: size.0,
			height: size.1,
			depth_or_array_layers: 1,
		},
		mip_level_count: 1,
		sample_count: 1,
		dimension: wgpu::TextureDimension::D2,
		format: TARGET_FORMAT,
		usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
		view_formats: &[],
	});
	*cached = Some(target.clone());
	target
}

#[cfg(test)]
mod tests {
	use super::*;
	use epaint::{Mesh, TextureId};

	#[test]
	fn reuse_requires_identical_clipping_geometry_and_managed_textures() {
		let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40., 20.));
		let mut mesh = Mesh::default();
		mesh.add_colored_rect(rect, egui::Color32::RED);
		let frame = [ClippedPrimitive {
			clip_rect: rect,
			primitive: Primitive::Mesh(mesh),
		}];
		assert!(same_meshes(&frame, &frame.clone()));
		assert!(!same_meshes(&frame, &[]));
		let mut next = frame.clone();
		next[0].clip_rect = rect.shrink(1.);
		assert!(!same_meshes(&frame, &next));
		let mut next = frame.clone();
		let Primitive::Mesh(mesh) = &mut next[0].primitive else { unreachable!() };
		mesh.vertices[0].pos.x += 1.;
		assert!(!same_meshes(&frame, &next));
		let mut next = frame.clone();
		let Primitive::Mesh(mesh) = &mut next[0].primitive else { unreachable!() };
		mesh.texture_id = TextureId::User(1);
		assert!(!same_meshes(&next, &next));
	}
}
