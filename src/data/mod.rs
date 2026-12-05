mod builtin;
pub mod crypto;
pub mod model;
pub mod store;

pub use model::{Config, Key, Macro, MacroKind, Model, Profile, Step};
pub use store::{Store, ensure_schema};

/// Where data.db lives: `EASYKEYS_DATA` if set, else next to the program
/// (where the C# version kept it).
pub fn data_path() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("EASYKEYS_DATA") {
        return p.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("data.db")))
        .unwrap_or_else(|| "data.db".into())
}
