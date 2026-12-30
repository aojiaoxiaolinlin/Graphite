use super::animation_message_handler::AnimationTimeMode;
use crate::messages::prelude::*;
use document_format::animation::FrameRate;

#[impl_message(Message, Animation)]
#[derive(PartialEq, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum AnimationMessage {
	ToggleLivePreview,
	EnableLivePreview,
	DisableLivePreview,
	RestartAnimation,
	SetTimebase { ticks_per_second: u32, fps: FrameRate },
	SetFrameRate { fps: FrameRate },
	SetTick { tick: u64 },
	SetFrame { frame: u64 },
	SetFrameIndex { frame: f64 },
	SetTime { time: f64 },
	UpdateTime,
	IncrementFrameCounter,
	SetAnimationTimeMode { animation_time_mode: AnimationTimeMode },
}
