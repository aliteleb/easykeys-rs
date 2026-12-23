//! Things the UI and tray want to hear about, from any thread.

use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub enum Event {
    Profile(String),
    Paused(bool),
    MicMuted(bool),
    /// data.db changed (from the page or elsewhere).
    DataChanged,
    /// Recording: an input the user made, for the editors.
    Captured { key: crate::data::Key, down: bool },
    /// Any key or button, while the Shortcut guide or a profile is in front.
    Pressed { key: crate::data::Key, down: bool },
    /// A mouse button went down or up (only while the UI asks to see them).
    MouseButton { name: String, down: bool },
    /// A learned hardware button went down or up.
    Hardware { name: String, down: bool },
    /// Progress of learning a new hardware button.
    Learn(serde_json::Value),
    /// The game library changed (a scan found something, or a game was edited).
    Library,
    /// The sound recorder started, stopped or saved something.
    Recorder,
    /// A volume, an app that plays or a sound device changed.
    Mixer,
    /// A controller button for Big Picture, while it is in front (repeats when held).
    Nav(&'static str),
}

type Sink = Box<dyn Fn(Event) + Send + Sync>;
static SINK: OnceLock<Sink> = OnceLock::new();

pub fn set_sink(f: impl Fn(Event) + Send + Sync + 'static) {
    let _ = SINK.set(Box::new(f));
}

pub fn emit(e: Event) {
    match &e {
        Event::MicMuted(m) => crate::overlay::toast(*m),
        Event::Paused(_) => crate::overlay::refresh(),
        _ => {}
    }
    if let Some(f) = SINK.get() {
        f(e);
    }
}
