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
	assert_eq!(damage(&frame, &frame.clone()), Rect::NOTHING);
	assert_eq!(damage(&frame, &[]), Rect::EVERYTHING);
	let mut next = frame.clone();
	next[0].clip_rect = rect.shrink(1.);
	assert_eq!(damage(&frame, &next), rect);
	let mut next = frame.clone();
	let Primitive::Mesh(mesh) = &mut next[0].primitive else { unreachable!() };
	mesh.vertices[0].pos.x += 1.;
	assert_eq!(damage(&frame, &next), rect);
	let mut next = frame.clone();
	let Primitive::Mesh(mesh) = &mut next[0].primitive else { unreachable!() };
	mesh.texture_id = TextureId::User(1);
	assert_eq!(damage(&next, &next), Rect::EVERYTHING);
}

fn pixels(renderer: &Renderer, texture: &wgpu::Texture) -> Vec<u8> {
	let device = &renderer.device;
	let row = texture.width() * 4;
	assert_eq!(row % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
	let buffer = device.create_buffer(&wgpu::BufferDescriptor {
		label: None,
		size: u64::from(row) * u64::from(texture.height()),
		usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
		mapped_at_creation: false,
	});
	let mut encoder = device.create_command_encoder(&Default::default());
	encoder.copy_texture_to_buffer(
		texture.as_image_copy(),
		wgpu::TexelCopyBufferInfo {
			buffer: &buffer,
			layout: wgpu::TexelCopyBufferLayout {
				bytes_per_row: Some(row),
				..Default::default()
			},
		},
		texture.size(),
	);
	renderer.queue.submit([encoder.finish()]);
	buffer.slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
	device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
	buffer.slice(..).get_mapped_range().unwrap().to_vec()
}

#[test]
fn moving_translucent_playhead_matches_full_redraw_at_fractional_scale() {
	use egui::{Color32, pos2, vec2};
	use futures::executor::block_on;
	let instance = wgpu_sync::Instance::new(wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env()));
	let Ok(adapter) = block_on(instance.request_adapter(&Default::default())) else {
		eprintln!("No graphics adapter available for pixel readback");
		return;
	};
	let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
	let mut cached = Renderer::new(&device, queue.clone());
	let mut reference = Renderer::new(&device, queue);
	let ctx = Context::default();
	for scale in [1., 1.25, 2.] {
		ctx.set_pixels_per_point(scale);
		cached.patch = None;
		for x in [12.1, 18.3, 33.2, 7.4, 7.4] {
			let output = ctx.run_ui(Default::default(), |ui| {
				let painter = ui.painter();
				painter.rect_filled(Rect::from_min_size(pos2(4., 9.), vec2(94., 38.)), 0., Color32::from_rgb(40, 80, 100));
				let clip = Rect::from_min_max(pos2(8.5, 6.1), pos2(45.4, 23.7));
				let color = Color32::from_rgba_unmultiplied(255, 10, 5, 180);
				painter.with_clip_rect(clip).rect_filled(Rect::from_min_size(pos2(x, 5.), vec2(2.6, 25.)), 1., color);
			});
			assert_eq!(output.pixels_per_point, scale);
			reference.target = None;
			let full = reference.render(&ctx, output.clone(), (128, 64));
			let result = cached.render(&ctx, output, (128, 64));
			let expected = pixels(&reference, &full);
			assert!(expected.iter().any(|&v| v != 0));
			assert!(pixels(&cached, &result) == expected, "mismatched BGRA at {x} and {scale}x");
		}
		assert!(cached.patch.is_some(), "the partial redraw path must have run");
	}
}
