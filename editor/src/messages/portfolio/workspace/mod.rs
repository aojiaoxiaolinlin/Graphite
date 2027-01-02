mod presets;
mod workspace_message;
mod workspace_message_handler;

#[doc(inline)]
pub use workspace_message::{WorkspaceMessage, WorkspaceMessageDiscriminant};
#[doc(inline)]
pub use workspace_message_handler::{WorkspaceMessageContext, WorkspaceMessageHandler};

pub use presets::{CanvasSubMode, DesktopInteractionPolicy, DesktopWorkspace};
