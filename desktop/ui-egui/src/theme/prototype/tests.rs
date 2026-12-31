use super::*;
use crate::{i18n, theme};
use egui_kittest::{Harness, kittest::Queryable};

const SCALES: [f32; 4] = [1., 1.25, 1.5, 2.];

fn harness(locale: Locale) -> Harness<'static, Review> {
	Harness::builder()
		.with_size(vec2(916., 640.))
		.with_context_setup(move |ctx| {
			ctx.set_fonts(theme::font_definitions());
			theme::register(ctx);
			i18n::set_context_locale(ctx, locale);
		})
		.build_ui_state(|ui, review: &mut Review| review.show(ui), Review::swing())
}

#[test]
fn one_nested_sword_reaches_two_actors_and_only_the_selected_glow_changes() {
	let mut h = harness(Locale::EnUs);
	let review = h.state();
	let definition = review.panel.definitions.iter().find(|d| d.definition_id == review.sword().definition_id).unwrap();
	assert_eq!(definition.instance_count, 1);
	assert_eq!(review.roots, [(InstanceId(10), 1), (InstanceId(11), 1)]);
	h.get_by_label("Scene   /   Actor A   /   hand   /   sword");
	h.get_by_label("Shared definition  × 2");
	h.get_by_label("Affects Actor A + Actor B");
	h.get_by_label("5000 tick");
	h.get_by_label("Set offset to 0").click();
	h.run();
	h.get_by_label("Scene   /   Actor A   /   hand   /   sword   /   glow");
	h.get_by_label("Only Actor A");
	h.get_by_label("4000 tick");
	h.get_by_label("Actor B  /  glow").click();
	h.run();
	assert!(instance(&h.state().panel, InstanceId(11)).has_overrides());
	h.get_by_label("5000 tick");
	h.get_by_label("Affects Actor A + Actor B");
	h.get_by_label("Actor A  /  glow").click();
	h.run();
	h.get_by_label("Reset offset").click();
	h.run();
	h.get_by_label("5000 tick");
	assert!(instance(&h.state().panel, InstanceId(10)).offset_overrides.is_empty());
}

#[test]
fn exposure_boundaries_playback_and_onion_toggle_use_the_same_frame() {
	let mut h = harness(Locale::EnUs);
	for (frame, attachment, tick) in [(11, "sleeve", 4000), (12, "smear", 5000), (13, "smear", 0), (14, "sleeve", 1000)] {
		h.get_by_label(if frame == 11 { "Previous Frame" } else { "Next Frame" }).click();
		h.run();
		h.get_by_label(&format!("F{frame}"));
		h.get_by_label(attachment);
		h.get_by_label(&format!("{tick} tick"));
	}
	h.get_by_label("Onion skin").click();
	h.run();
	assert!(h.state().onion);
	h.get_by_label("Play").click();
	h.run_steps(5);
	h.get_by_label("Pause").click();
	h.run();
	assert_ne!(h.state().frame, 14);
	assert!(h.state().started.is_none());
}

fn assert_text_fits(h: &Harness<'_, Review>, width: f32) {
	let mut bounds = Vec::new();
	for clipped in &h.output().shapes {
		if let egui::Shape::Text(text) = &clipped.shape {
			let rect = text.visual_bounding_rect();
			let label = text.galley.text();
			assert!(!text.galley.elided, "elided {label}");
			assert!(
				rect.right() <= width && clipped.clip_rect.expand(1.).contains_rect(rect),
				"{label} {rect:?} outside {:?}",
				clipped.clip_rect
			);
			for (other, previous) in &bounds {
				assert!(!rect.shrink(0.5).intersects(*previous), "{label} overlaps {other}");
			}
			bounds.push((label, rect));
		}
	}
	assert!(bounds.len() > 15);
}

#[test]
fn mixed_script_names_and_both_scopes_fit_narrow_and_wide_at_each_scale() {
	let has_cjk = theme::probe_system_cjk_font().is_some();
	for &locale in Locale::ALL {
		if locale == Locale::ZhCn && !has_cjk {
			continue;
		}
		let mut h = harness(locale);
		let long_name = if has_cjk {
			"长剑 Sword · 右手高光层 / Blade highlight"
		} else {
			"Sword / Right hand / Blade highlight"
		};
		h.state_mut().panel.instances.iter_mut().find(|i| i.instance_id == InstanceId(30)).unwrap().definition_name = long_name.into();
		h.state_mut().panel.active_clip.as_mut().unwrap().children[0].children[0].definition_name = long_name.into();
		for scale in SCALES {
			h.set_pixels_per_point(scale);
			h.step();
			for width in [320., 480., 736., 916.] {
				h.set_size(vec2(width, 640.));
				h.run();
				assert!((h.output().pixels_per_point - scale).abs() < 0.001);
				h.get_by_label("F12");
				h.get_by_role_and_label(egui::Role::Button, long_name);
				assert_text_fits(&h, width);
				h.get_by_label(translate(locale, "workbench.set_offset")).click();
				h.run();
				h.get_by_label("4000 tick");
				assert_text_fits(&h, width);
				h.get_by_label(translate(locale, "workbench.restore")).click();
				h.run();
			}
		}
	}
}

#[test]
fn digit_advances_and_following_controls_stay_fixed_across_rollovers() {
	let mut h = Harness::builder()
		.with_size(vec2(620., 80.))
		.with_context_setup(|ctx| ctx.set_fonts(theme::font_definitions()))
		.build_ui_state(
			|ui, value: &mut u32| {
				let font = tokens::numerals(tokens::FONT_BASE);
				ui.fonts_mut(|fonts| {
					let width = fonts.glyph_width(&font, '0');
					for digit in '1'..='9' {
						assert_eq!(fonts.glyph_width(&font, digit), width);
					}
				});
				ui.horizontal(|ui| {
					for (text, capacity) in [
						(format!("F{value}"), "F000"),
						(format!("{value}000 tick"), "000000 tick"),
						(format!("{value}%"), "000%"),
						(format!("-{value}.25"), "-000.00"),
					] {
						controls::readout(ui, &text, capacity, tokens::FONT_BASE, tokens::TEXT_PRIMARY);
					}
					ui.label("end");
				});
			},
			9,
		);
	for scale in SCALES {
		h.set_pixels_per_point(scale);
		h.step();
		h.run();
		let end = h.get_by_label("end").rect();
		for value in [9, 10, 99, 100, 111, 888] {
			*h.state_mut() = value;
			h.step();
			assert_eq!(h.get_by_label("end").rect(), end);
		}
	}
}

#[test]
fn focus_selection_and_disabled_buttons_have_distinct_feedback() {
	let mut h = Harness::builder().with_context_setup(|ctx| ctx.set_fonts(theme::font_definitions())).build_ui_state(
		|ui, clicks: &mut usize| {
			controls::style_controls(ui);
			if controls::icon_button(ui, Icon::Play, "Start", true).clicked() {
				*clicks += 1;
			}
			ui.add_enabled_ui(false, |ui| {
				if controls::icon_button(ui, Icon::Pause, "Stop", false).clicked() {
					*clicks += 1;
				}
			});
			for (message, color) in [("OK", tokens::SUCCESS), ("Invalid", tokens::ERROR), ("Shared", tokens::SHARED), ("Override", tokens::INSTANCE_OVERRIDE)] {
				controls::status(ui, message, color);
			}
		},
		0,
	);
	assert!(
		h.output()
			.shapes
			.iter()
			.any(|s| matches!(&s.shape, egui::Shape::Rect(rect) if rect.fill == tokens::SURFACE_ROW_SELECTED))
	);
	h.get_by_role_and_label(egui::Role::Button, "Start").hover();
	h.run();
	assert!(h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(rect) if rect.fill == tokens::SURFACE_ROW_HOVER)));
	let button = h.get_by_role_and_label(egui::Role::Button, "Start").rect().center();
	h.drag_at(button);
	h.step();
	assert!(
		h.output()
			.shapes
			.iter()
			.any(|s| matches!(&s.shape, egui::Shape::Rect(rect) if rect.fill == tokens::SURFACE_ROW_PRESSED))
	);
	h.drop_at(button);
	h.run();
	assert_eq!(*h.state(), 1);
	*h.state_mut() = 0;
	h.get_by_role_and_label(egui::Role::Button, "Start").focus();
	h.run();
	assert!(h.get_by_role_and_label(egui::Role::Button, "Start").is_focused());
	assert!(
		h.output()
			.shapes
			.iter()
			.any(|s| matches!(&s.shape, egui::Shape::Rect(rect) if rect.stroke == Stroke::new(2., tokens::FOCUS)))
	);
	h.key_press(egui::Key::Space);
	h.run();
	h.get_by_label("Stop").click();
	h.run();
	assert_eq!(*h.state(), 1);
	for color in [tokens::ERROR, tokens::SUCCESS, tokens::SHARED, tokens::INSTANCE_OVERRIDE] {
		assert!(
			h.output()
				.shapes
				.iter()
				.any(|s| matches!(&s.shape, egui::Shape::Rect(rect) if rect.fill == theme::with_alpha(color, 0.12)))
		);
	}
}

#[test]
fn desktop_review_accepts_pointer_interaction() {
	let mut h = Harness::builder()
		.with_size(vec2(1180., 600.))
		.with_context_setup(|ctx| {
			ctx.set_fonts(theme::font_definitions());
			theme::register(ctx);
			install(ctx);
		})
		.build_ui(|ui| {
			let rect = Rect::from_min_size(ui.min_rect().min, vec2(ui.available_width(), tokens::TOOLBAR_HEIGHT));
			controls::panel_toolbar(ui, egui::Id::unique("toolbar"), rect, false, |_| {});
		});
	h.run();
	h.get_by_label("Next Frame").click();
	h.run();
	h.get_by_label("F13");
}
