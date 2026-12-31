use egui::{Context, FullOutput, Rect};
use egui_wgpu::{Renderer as EguiRenderer, RendererOptions, ScreenDescriptor};
use epaint::{ClippedPrimitive, Primitive};

const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub(crate) struct Renderer {
	device: wgpu::Device,
	queue: wgpu_sync::Queue,
	renderer: EguiRenderer,
	target: Option<wgpu::Texture>,
	patch: Option<wgpu::Texture>,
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
			patch: None,
			previous: Vec::new(),
			previous_scale: 0.,
		}
	}

	pub(crate) fn render(&mut self, ctx: &Context, mut output: FullOutput, size: (u32, u32)) -> wgpu::Texture {
		let pixels_per_point = output.pixels_per_point;
		let mut primitives = ctx.tessellate(std::mem::take(&mut output.shapes), pixels_per_point);
		let window = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size.0 as f32, size.1 as f32));
		let mut repaint = window;
		if let Some(target) = &self.target
			&& (target.width(), target.height()) == size
			&& self.previous_scale == pixels_per_point
			&& output.textures_delta.is_empty()
		{
			let bounds = damage(&self.previous, &primitives);
			if bounds == Rect::NOTHING {
				#[cfg(feature = "interaction-bench")]
				crate::benchmark::record("ui_reuse", 1);
				return target.clone();
			}
			// Round outwards and keep a physical pixel for rasterization at the boundary.
			let pixels = Rect::from_min_max((bounds.min * pixels_per_point).floor(), (bounds.max * pixels_per_point).ceil())
				.expand(1.)
				.intersect(window);
			if pixels.is_positive() && pixels.area() < window.area() * 0.5 {
				repaint = pixels;
			}
		}
		let target = target_texture(&self.device, &mut self.target, size, "ui_egui_target");
		// Replay every intersecting layer over transparency. Copy the patch only after
		// rendering, so moved and translucent shapes never blend over their old pixels.
		let mut clips = Vec::new();
		let draw = if repaint != window {
			let clip = Rect::from_min_max(repaint.min / pixels_per_point, repaint.max / pixels_per_point);
			for primitive in &mut primitives {
				clips.push(primitive.clip_rect);
				primitive.clip_rect = primitive.clip_rect.intersect(clip);
			}
			target_texture(&self.device, &mut self.patch, size, "ui_egui_patch")
		} else {
			target.clone()
		};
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

		let view = draw.create_view(&wgpu::TextureViewDescriptor::default());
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
		if repaint != window {
			let origin = wgpu::Origin3d {
				x: repaint.min.x as u32,
				y: repaint.min.y as u32,
				z: 0,
			};
			let extent = wgpu::Extent3d {
				width: repaint.width() as u32,
				height: repaint.height() as u32,
				depth_or_array_layers: 1,
			};
			encoder.copy_texture_to_texture(
				wgpu::TexelCopyTextureInfo { origin, ..draw.as_image_copy() },
				wgpu::TexelCopyTextureInfo { origin, ..target.as_image_copy() },
				extent,
			);
			for (primitive, clip) in primitives.iter_mut().zip(clips) {
				primitive.clip_rect = clip;
			}
			#[cfg(feature = "interaction-bench")]
			crate::benchmark::record("ui_patch", u64::from(extent.width) * u64::from(extent.height));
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

/// Both the old and new footprint matter, including changes in clipping and draw order.
fn damage(previous: &[ClippedPrimitive], next: &[ClippedPrimitive]) -> Rect {
	if previous.len() != next.len() {
		return Rect::EVERYTHING;
	}
	let mut bounds = Rect::NOTHING;
	for (old, new) in previous.iter().zip(next) {
		// External textures and paint callbacks can change outside egui's texture deltas.
		let (Primitive::Mesh(a), Primitive::Mesh(b)) = (&old.primitive, &new.primitive) else {
			return Rect::EVERYTHING;
		};
		if !matches!((a.texture_id, b.texture_id), (epaint::TextureId::Managed(_), epaint::TextureId::Managed(_))) {
			return Rect::EVERYTHING;
		}
		if old.clip_rect != new.clip_rect || a != b {
			bounds = bounds.union(a.calc_bounds().intersect(old.clip_rect)).union(b.calc_bounds().intersect(new.clip_rect));
		}
	}
	bounds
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
		usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
		view_formats: &[],
	});
	*cached = Some(target.clone());
	target
}

#[cfg(test)]
mod tests;
