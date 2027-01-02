use super::utility_types::{OverlayProvider, OverlaysVisibilitySettings};
use crate::messages::portfolio::workspace::DesktopInteractionPolicy;
use crate::messages::prelude::*;

#[derive(ExtractField)]
pub struct OverlaysMessageContext<'a> {
	pub visibility_settings: OverlaysVisibilitySettings,
	pub viewport: &'a ViewportMessageHandler,
	pub graph_open: bool,
	pub desktop_policy: Option<DesktopInteractionPolicy>,
}

#[derive(Debug, Clone, Default, ExtractField)]
pub struct OverlaysMessageHandler {
	/// In the order they were added, which is the order they draw in.
	pub overlay_providers: Vec<OverlayProvider>,
	pub(super) onion_cache: std::sync::Arc<std::sync::Mutex<super::animation_overlays::OnionCache>>,
}

#[message_handler_data]
impl MessageHandler<OverlaysMessage, OverlaysMessageContext<'_>> for OverlaysMessageHandler {
	fn process_message(&mut self, message: OverlaysMessage, responses: &mut VecDeque<Message>, context: OverlaysMessageContext) {
		let OverlaysMessageContext {
			visibility_settings,
			viewport,
			desktop_policy,
			..
		} = context;

		match message {
			#[cfg(not(test))]
			OverlaysMessage::Draw => {
				use super::utility_types::OverlayContext;

				if context.graph_open {
					return;
				}
				let overlay_context = OverlayContext::new(*viewport, visibility_settings);
				let allow_editor_overlays = desktop_policy.is_none_or(DesktopInteractionPolicy::allows_editor_overlays);
				let suppress_tool_overlays = desktop_policy.is_some_and(DesktopInteractionPolicy::suppresses_selection_and_tool_overlays);

				if visibility_settings.all() && allow_editor_overlays {
					responses.add(DocumentMessage::GridOverlays { context: overlay_context.clone() });
					responses.add(GuideMessage::Overlays { context: overlay_context.clone() });
					responses.add(DocumentMessage::AnimationOverlays { context: overlay_context.clone() });
					if !suppress_tool_overlays {
						responses.add(DocumentMessage::LayersPanelHoverOverlays { context: overlay_context.clone() });

						for provider in &self.overlay_providers {
							responses.add(provider(overlay_context.clone()));
						}
					}
				}

				// Queued after the providers so the scene is complete once it's rendered
				responses.add(PortfolioMessage::RenderOverlays { context: overlay_context });
			}
			#[cfg(test)]
			OverlaysMessage::Draw => {
				let _ = (responses, visibility_settings, viewport, desktop_policy);
			}
			OverlaysMessage::AddProvider { provider: message } => {
				// A provider added again moves to the end, so it draws on top from then on
				self.overlay_providers.retain(|provider| !std::ptr::fn_addr_eq(*provider, message));
				self.overlay_providers.push(message);
			}
			OverlaysMessage::RemoveProvider { provider: message } => {
				self.overlay_providers.retain(|provider| !std::ptr::fn_addr_eq(*provider, message));
			}
		}
	}

	advertise_actions!(OverlaysMessage;);
}
