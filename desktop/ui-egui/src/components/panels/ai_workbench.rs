use crate::components::editor::Cx;
use crate::i18n::{Locale, context_locale, translate};
use crate::theme::{controls, tokens, with_alpha};
use egui::{Align2, Color32, CornerRadius, FontId, Frame, Id, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use graphite_desktop_ui_types::{AiActivityEntry, AiCandidate, AiCandidateStatus, AiConnectionState, AiGuardOutcome, AiScopeSummary};
use graphite_editor::messages::portfolio::utility_types::PanelType;
use graphite_editor::messages::prelude::DocumentMessage;
use graphite_wasm_wrapper::EditorCommand;

#[cfg(test)]
mod tests;

pub(crate) const DRAWER_DEFAULT_WIDTH: f32 = 320.;
pub(crate) const DRAWER_MIN_WIDTH: f32 = 240.;

pub(crate) fn drawer_width(available_width: f32) -> f32 {
	if available_width <= DRAWER_MIN_WIDTH {
		available_width.max(0.)
	} else {
		DRAWER_DEFAULT_WIDTH.min((available_width * 0.42).max(DRAWER_MIN_WIDTH)).min(available_width)
	}
}

pub(crate) fn connection_color(state: AiConnectionState, editor_busy: bool) -> Color32 {
	if editor_busy {
		return tokens::WARNING;
	}
	match state {
		AiConnectionState::Connected => tokens::SUCCESS,
		AiConnectionState::Listening => tokens::ACCENT_PRIMARY,
		AiConnectionState::Offline => tokens::TEXT_MUTED,
	}
}

fn guard_badge(outcome: AiGuardOutcome, locale: Locale) -> Option<(&'static str, Color32)> {
	match outcome {
		AiGuardOutcome::None => None,
		AiGuardOutcome::Applied => Some((translate(locale, "ai.guard.applied"), tokens::SUCCESS)),
		AiGuardOutcome::Replayed => Some((translate(locale, "ai.guard.replayed"), tokens::ACCENT_PRIMARY)),
		AiGuardOutcome::Busy => Some((translate(locale, "ai.guard.busy"), tokens::WARNING)),
		AiGuardOutcome::StaleDocument => Some((translate(locale, "ai.guard.stale"), tokens::ERROR)),
		AiGuardOutcome::Rejected => Some((translate(locale, "ai.guard.rejected"), tokens::TEXT_MUTED)),
		AiGuardOutcome::Error => Some((translate(locale, "ai.guard.error"), tokens::ERROR)),
	}
}

fn candidate_badge(status: AiCandidateStatus, stale: bool, locale: Locale) -> (&'static str, Color32) {
	if stale && status == AiCandidateStatus::Pending {
		return (translate(locale, "ai.candidates.stale"), tokens::ERROR);
	}
	match status {
		AiCandidateStatus::Pending => (translate(locale, "ai.candidates.pending"), tokens::ACCENT_PRIMARY),
		AiCandidateStatus::Accepted => (translate(locale, "ai.candidates.accepted"), tokens::SUCCESS),
		AiCandidateStatus::Rejected => (translate(locale, "ai.candidates.rejected"), tokens::TEXT_MUTED),
		AiCandidateStatus::Stale => (translate(locale, "ai.candidates.stale"), tokens::ERROR),
	}
}

fn short_revision(rev: &str) -> &str {
	if rev.len() > 10 { &rev[..10] } else { rev }
}

fn format_tick_interval(start_tick: u32, tick: u32, end_tick: u32, ticks_per_frame: Option<u32>) -> String {
	if let Some(tpf) = ticks_per_frame.filter(|&v| v > 0) {
		format!("F{} -> F{} -> F{}", start_tick / tpf, tick / tpf, end_tick / tpf)
	} else {
		format!("{start_tick}..{end_tick} @{tick}")
	}
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Cx) {
	let rect = ui.max_rect();
	if !rect.is_positive() {
		return;
	}
	let locale = context_locale(ui.ctx());
	let id = Id::unique("ai-workbench-drawer");

	// Panel backdrop and left divider
	ui.painter().rect_filled(rect, CornerRadius::ZERO, tokens::SURFACE_PANEL);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.min.y), pos2(rect.min.x, rect.max.y)], Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG));

	let content_rect = rect.with_min_x((rect.min.x + tokens::BORDER_WIDTH).min(rect.max.x));
	let toolbar_rect = Rect::from_min_size(content_rect.min, vec2(content_rect.width(), tokens::TOOLBAR_HEIGHT));
	let body_rect = content_rect.with_min_y((toolbar_rect.max.y + tokens::BORDER_WIDTH).min(content_rect.max.y));

	let dot_color = connection_color(cx.stores.ai_workbench.snapshot.connection, cx.stores.ai_workbench.snapshot.editor_busy);
	let pending_count = cx.stores.ai_workbench.pending_count();
	let mut close_clicked = false;
	controls::panel_toolbar(ui, id.with("toolbar"), toolbar_rect, false, |ui| {
		let (dot_rect, _) = ui.allocate_exact_size(vec2(8., 8.), Sense::hover());
		ui.painter().circle_filled(dot_rect.center(), 4., dot_color);
		ui.label(RichText::new(translate(locale, "ai.panel_title")).size(tokens::FONT_BASE).strong().color(tokens::TEXT_PRIMARY));
		if pending_count > 0 {
			controls::status(ui, &pending_count.to_string(), tokens::ACCENT_PRIMARY);
		}
		ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
			if controls::compact_button(ui, translate(locale, "ai.collapse"), false).clicked() {
				close_clicked = true;
			}
		});
	});
	if close_clicked {
		cx.stores.ai_workbench.open = false;
		return;
	}

	if !body_rect.is_positive() {
		return;
	}

	let ticks_per_frame = cx
		.stores
		.portfolio
		.documents
		.get(cx.stores.portfolio.active_document_index)
		.and_then(|doc| cx.stores.portfolio.animation_views.get(&doc.id))
		.map(|view| view.timebase.ticks_per_frame());

	let mut body_ui = ui.new_child(UiBuilder::new().id_salt(id.with("body")).max_rect(body_rect));
	body_ui.shrink_clip_rect(body_rect);
	controls::style_controls(&mut body_ui);

	ScrollArea::vertical().id_salt(id.with("scroll")).auto_shrink([false, false]).show(&mut body_ui, |ui| {
		ui.spacing_mut().item_spacing = vec2(tokens::SPACE_SM, tokens::SPACE_MD);
		Frame::new().inner_margin(Margin::same(tokens::SPACE_MD as i8)).show(ui, |ui| {
			ui.set_min_width(ui.available_width());
			show_status_section(ui, cx, locale);
			show_candidates_section(ui, cx, locale, ticks_per_frame);
			show_scope_section(ui, cx, locale, ticks_per_frame);
			show_history_section(ui, cx, locale, ticks_per_frame);
		});
	});
}

fn show_section_title(ui: &mut Ui, title: &str) {
	let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), tokens::SECTION_HEADER_HEIGHT), Sense::hover());
	controls::section_header(ui, rect, title);
}

fn show_status_section(ui: &mut Ui, cx: &Cx, locale: Locale) {
	let snapshot = &cx.stores.ai_workbench.snapshot;
	show_section_title(ui, translate(locale, "ai.status.section"));
	controls::group(ui, tokens::SURFACE_ROW_ALT, |ui| {
		ui.horizontal_wrapped(|ui| {
			let (conn_label, conn_color) = match snapshot.connection {
				AiConnectionState::Connected => (translate(locale, "ai.status.connected"), tokens::SUCCESS),
				AiConnectionState::Listening => (translate(locale, "ai.status.listening"), tokens::ACCENT_PRIMARY),
				AiConnectionState::Offline => (translate(locale, "ai.status.offline"), tokens::TEXT_MUTED),
			};
			controls::status(ui, conn_label, conn_color);

			if snapshot.editor_busy {
				controls::status(ui, translate(locale, "ai.status.busy"), tokens::WARNING);
			} else {
				controls::status(ui, translate(locale, "ai.status.ready"), tokens::TEXT_SECONDARY);
			}

			if let Some((label, color)) = guard_badge(snapshot.last_guard, locale) {
				controls::status(ui, label, color);
			}
		});

		ui.horizontal_wrapped(|ui| {
			ui.label(RichText::new(translate(locale, "ai.status.revision")).size(tokens::FONT_SM).color(tokens::TEXT_MUTED));
			if let Some(rev) = snapshot.active_revision.as_deref().filter(|r| !r.is_empty()) {
				ui.label(RichText::new(short_revision(rev)).font(tokens::numerals(tokens::FONT_MD)).color(tokens::TEXT_PRIMARY));
			} else {
				ui.label(RichText::new(translate(locale, "ai.status.no_document")).size(tokens::FONT_SM).color(tokens::TEXT_DISABLED));
			}
		});

		if let Some(message) = snapshot.last_guard_message.as_deref().filter(|m| !m.is_empty()) {
			let color = match snapshot.last_guard {
				AiGuardOutcome::Busy => tokens::WARNING,
				AiGuardOutcome::StaleDocument | AiGuardOutcome::Error => tokens::ERROR,
				AiGuardOutcome::Applied | AiGuardOutcome::Replayed => tokens::TEXT_SECONDARY,
				_ => tokens::TEXT_MUTED,
			};
			ui.label(RichText::new(message).size(tokens::FONT_SM).color(color));
		}
	});
}

fn show_candidates_section(ui: &mut Ui, cx: &mut Cx, locale: Locale, ticks_per_frame: Option<u32>) {
	show_section_title(ui, translate(locale, "ai.candidates.section"));
	let candidates: Vec<AiCandidate> = cx.stores.ai_workbench.snapshot.candidates.clone();
	let editor_busy = cx.stores.ai_workbench.snapshot.editor_busy;

	if candidates.is_empty() {
		controls::group(ui, tokens::SURFACE_ROW_ALT, |ui| {
			ui.label(RichText::new(translate(locale, "ai.candidates.empty")).size(tokens::FONT_SM).color(tokens::TEXT_MUTED));
		});
		return;
	}

	let mut accept_id: Option<String> = None;
	let mut reject_id: Option<String> = None;

	for candidate in &candidates {
		let stale = cx.stores.ai_workbench.candidate_is_stale(&candidate.id);
		let (badge_label, badge_color) = candidate_badge(candidate.status, stale, locale);
		let preview_texture = cx.stores.ai_workbench.preview_texture(ui.ctx(), &candidate.id);

		Frame::new()
			.fill(tokens::SURFACE_ROW_ALT)
			.stroke(Stroke::new(tokens::BORDER_WIDTH, with_alpha(badge_color, 0.35)))
			.corner_radius(tokens::RADIUS_MD)
			.inner_margin(Margin::same(tokens::SPACE_MD as i8))
			.show(ui, |ui| {
				ui.set_min_width(ui.available_width());
				ui.horizontal_wrapped(|ui| {
					ui.label(
						RichText::new(format!("#{} · {}", candidate.clip_id, candidate.slot))
							.size(tokens::FONT_BASE)
							.strong()
							.color(tokens::TEXT_PRIMARY),
					);
					controls::status(ui, badge_label, badge_color);
				});

				let interval = format_tick_interval(candidate.start_tick, candidate.tick, candidate.end_tick, ticks_per_frame);
				let weight_pct = (candidate.weight * 100.).round() as i32;
				ui.horizontal_wrapped(|ui| {
					ui.label(RichText::new(translate(locale, "ai.candidates.interval")).size(tokens::FONT_SM).color(tokens::TEXT_MUTED));
					ui.label(RichText::new(format!("{interval} ({weight_pct}%)")).font(tokens::numerals(tokens::FONT_SM)).color(tokens::TEXT_PRIMARY));
				});

				ui.label(
					RichText::new(format!(
						"{}: {} / {} / {} / {}",
						translate(locale, "ai.candidates.attachments"),
						candidate.start_attachment.as_deref().unwrap_or("—"),
						candidate.original_attachment.as_deref().unwrap_or("—"),
						candidate.candidate_attachment.as_deref().unwrap_or("—"),
						candidate.end_attachment.as_deref().unwrap_or("—"),
					))
					.size(tokens::FONT_SM)
					.color(tokens::TEXT_SECONDARY),
				);

				if let Some(texture) = preview_texture {
					let size = texture.size_vec2();
					let width = ui.available_width().max(1.);
					let height = if size.x > 0. { (width * (size.y / size.x)).min(110.) } else { 72. };
					let _image = ui.image((texture.id(), vec2(width, height)));
					#[cfg(feature = "interaction-bench")]
					if ui.clip_rect().contains_rect(_image.rect) {
						crate::benchmark::record("ai_preview", 1);
					}
					ui.label(RichText::new(translate(locale, "ai.candidates.preview_strip")).size(tokens::FONT_XS).color(tokens::TEXT_MUTED));
				}

				if let Some(error) = candidate.last_error.as_deref().filter(|e| !e.is_empty()) {
					ui.label(RichText::new(error).size(tokens::FONT_SM).color(tokens::ERROR));
				}

				let can_accept = candidate.status == AiCandidateStatus::Pending && !stale && !editor_busy;
				let can_reject = candidate.status == AiCandidateStatus::Pending || stale;
				if candidate.status == AiCandidateStatus::Pending || stale {
					ui.horizontal(|ui| {
						let accept_resp = ui.add_enabled_ui(can_accept, |ui| controls::compact_button(ui, translate(locale, "ai.candidates.accept"), true)).inner;
						if accept_resp.clicked() {
							accept_id = Some(candidate.id.clone());
						}
						let reject_resp = ui.add_enabled_ui(can_reject, |ui| controls::compact_button(ui, translate(locale, "ai.candidates.reject"), false)).inner;
						if reject_resp.clicked() {
							reject_id = Some(candidate.id.clone());
						}
					});
				}
			});
	}

	if let Some(id) = accept_id {
		cx.stores.ai_workbench.queue_accept(id);
	}
	if let Some(id) = reject_id {
		cx.stores.ai_workbench.queue_reject(id);
	}
}

fn show_scope_badges(ui: &mut Ui, scope: &AiScopeSummary, locale: Locale, ticks_per_frame: Option<u32>) {
	ui.horizontal_wrapped(|ui| {
		if !scope.layers.is_empty() {
			let label = format!("{}: {}", translate(locale, "ai.scope.layers"), scope.layers.join(", "));
			controls::status(ui, &label, tokens::ACCENT_PRIMARY);
		}
		if !scope.definitions.is_empty() {
			let ids = scope.definitions.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
			let label = format!("{}: {ids}", translate(locale, "ai.scope.definitions"));
			controls::status(ui, &label, tokens::SHARED);
		}
		if !scope.instances.is_empty() {
			let ids = scope.instances.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
			let label = format!("{}: {ids}", translate(locale, "ai.scope.instances"));
			controls::status(ui, &label, tokens::INSTANCE_OVERRIDE);
		}
		if let (Some(start), Some(tick), Some(end)) = (scope.start_tick, scope.tick, scope.end_tick) {
			let label = format!("{}: {}", translate(locale, "ai.scope.frames"), format_tick_interval(start, tick, end, ticks_per_frame));
			controls::status(ui, &label, tokens::KEYFRAME);
		} else if let Some(tick) = scope.tick {
			let frame = ticks_per_frame.filter(|&v| v > 0).map_or_else(|| format!("@{tick}"), |tpf| format!("F{}", tick / tpf));
			let label = format!("{}: {frame}", translate(locale, "ai.scope.frames"));
			controls::status(ui, &label, tokens::KEYFRAME);
		}
	});
}

fn show_scope_section(ui: &mut Ui, cx: &Cx, locale: Locale, ticks_per_frame: Option<u32>) {
	show_section_title(ui, translate(locale, "ai.scope.section"));
	let latest_scope = cx.stores.ai_workbench.snapshot.activities.iter().rev().find(|entry| !entry.scope.is_empty());

	controls::group(ui, tokens::SURFACE_ROW_ALT, |ui| {
		if let Some(entry) = latest_scope {
			ui.label(RichText::new(format!("{} · {}", entry.method, entry.detail)).size(tokens::FONT_SM).color(tokens::TEXT_SECONDARY));
			show_scope_badges(ui, &entry.scope, locale, ticks_per_frame);
		} else {
			ui.label(RichText::new(translate(locale, "ai.scope.empty")).size(tokens::FONT_SM).color(tokens::TEXT_MUTED));
		}
	});
}

fn show_history_section(ui: &mut Ui, cx: &mut Cx, locale: Locale, ticks_per_frame: Option<u32>) {
	show_section_title(ui, translate(locale, "ai.history.section"));

	let activities: Vec<AiActivityEntry> = cx.stores.ai_workbench.snapshot.activities.clone();
	let latest_history_id = cx.stores.history.state.rows.first().map(|row| row.id.clone());

	let mut clear_clicked = false;
	ui.horizontal_wrapped(|ui| {
		if controls::compact_button(ui, translate(locale, "ai.history.undo"), false).clicked() {
			cx.commands.push(DocumentMessage::Undo.into());
		}
		if controls::compact_button(ui, translate(locale, "ai.history.redo"), false).clicked() {
			cx.commands.push(DocumentMessage::Redo.into());
		}
		if controls::compact_button(ui, translate(locale, "ai.history.open"), false).clicked() {
			cx.send(EditorCommand::FocusPanel { panel_type: PanelType::History });
		}
		if !activities.is_empty() && controls::compact_button(ui, translate(locale, "ai.history.clear"), false).clicked() {
			clear_clicked = true;
		}
	});
	if clear_clicked {
		cx.stores.ai_workbench.queue_clear_activities();
	}

	if activities.is_empty() {
		return;
	}

	for entry in activities.iter().rev().take(8) {
		Frame::new()
			.fill(tokens::SURFACE_ROW)
			.stroke(Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_SUBTLE))
			.corner_radius(tokens::RADIUS_SM)
			.inner_margin(Margin::same(tokens::SPACE_SM as i8))
			.show(ui, |ui| {
				ui.set_min_width(ui.available_width());
				ui.horizontal_wrapped(|ui| {
					ui.label(RichText::new(&entry.method).font(tokens::numerals(tokens::FONT_SM)).color(tokens::TEXT_PRIMARY));
					if let Some((label, color)) = guard_badge(entry.outcome, locale) {
						controls::status(ui, label, color);
					}
					let delta_text = if entry.history_delta > 0 {
						translate(locale, "ai.history.one_step")
					} else {
						translate(locale, "ai.history.zero_steps")
					};
					let delta_color = if entry.history_delta > 0 { tokens::SUCCESS } else { tokens::TEXT_MUTED };
					ui.label(RichText::new(delta_text).font(tokens::numerals(tokens::FONT_XS)).color(delta_color));
				});

				if !entry.detail.is_empty() {
					ui.label(RichText::new(&entry.detail).size(tokens::FONT_SM).color(tokens::TEXT_SECONDARY));
				}
				if !entry.scope.is_empty() {
					show_scope_badges(ui, &entry.scope, locale, ticks_per_frame);
				}

				if entry.history_delta > 0 {
					ui.horizontal(|ui| {
						if let Some(rev) = entry.revision_after.as_deref() {
							ui.label(RichText::new(short_revision(rev)).font(tokens::numerals(tokens::FONT_XS)).color(tokens::TEXT_MUTED));
						}
						if controls::compact_button(ui, translate(locale, "ai.history.locate"), false).clicked() {
							cx.send(EditorCommand::FocusPanel { panel_type: PanelType::History });
							if let Some(row_id) = latest_history_id.clone() {
								cx.send(EditorCommand::PreviewHistoryInteraction { id: Some(row_id) });
							}
						}
					});
				}
			});
	}
}

/// Draw the compact AI collaboration toggle button inside the status bar.
pub(crate) fn show_status_bar_toggle(ui: &mut Ui, cx: &mut Cx, slot_rect: Rect) {
	let locale = context_locale(ui.ctx());
	let button_rect = slot_rect.shrink2(vec2(3., 3.));
	let tooltip = translate(locale, "ai.toggle_tooltip");
	let open = cx.stores.ai_workbench.open;
	let pending = cx.stores.ai_workbench.pending_count();
	let dot_color = connection_color(cx.stores.ai_workbench.snapshot.connection, cx.stores.ai_workbench.snapshot.editor_busy);

	let response = ui.interact(button_rect, ui.scope_id().with("ai-workbench-toggle"), Sense::click()).on_hover_text(tooltip);
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), open, tooltip));

	let fill = if open {
		tokens::SURFACE_ROW_SELECTED
	} else if response.hovered() {
		tokens::SURFACE_ROW_HOVER
	} else {
		tokens::SURFACE_TOOLBAR
	};
	ui.painter().rect_filled(button_rect, CornerRadius::same(2), fill);
	if open || pending > 0 {
		let border = if open { tokens::FOCUS } else { tokens::ACCENT_PRIMARY };
		ui.painter()
			.rect_stroke(button_rect, CornerRadius::same(2), Stroke::new(tokens::BORDER_WIDTH, border), StrokeKind::Inside);
	}

	let dot_center = pos2(button_rect.min.x + 8., button_rect.center().y);
	ui.painter().circle_filled(dot_center, 3., dot_color);

	let label = if pending > 0 {
		format!("{} ({pending})", translate(locale, "ai.toggle_label"))
	} else {
		translate(locale, "ai.toggle_label").to_string()
	};
	ui.painter().text(
		pos2(button_rect.min.x + 15., button_rect.center().y),
		Align2::LEFT_CENTER,
		label,
		FontId::proportional(tokens::FONT_SM),
		if open || response.hovered() { tokens::TEXT_PRIMARY } else { tokens::TEXT_SECONDARY },
	);

	if response.clicked() {
		cx.stores.ai_workbench.toggle();
		ui.ctx().request_repaint();
	}
}
