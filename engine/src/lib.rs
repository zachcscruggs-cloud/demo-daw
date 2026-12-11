//! Demo DAW audio engine.
pub mod drums;
pub mod dsp;
pub mod engine;
pub mod files;
pub mod fx;
pub mod project;
pub mod synth;

pub use engine::{peaks, render_offline, AudioBuf, Engine, RecNote, StopResult};
pub use project::Project;
