//! Things the UI and tray want to hear about, from any thread.

use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub enum Event {
    Profile(String),
    Paused(bool),
    MicMuted(bool),
}

type Sink = Box<dyn Fn(Event) + Send + Sync>;
static SINK: OnceLock<Sink> = OnceLock::new();

pub fn set_sink(f: impl Fn(Event) + Send + Sync + 'static) {
    let _ = SINK.set(Box::new(f));
}

pub fn emit(e: Event) {
    if let Some(f) = SINK.get() {
        f(e);
    }
}
