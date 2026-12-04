#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Easy Keys: keyboard and mouse remapping, macros and per-app profiles.

mod app;
mod data;
mod engine;
mod events;
mod log;
mod mic;
mod single_instance;
mod ui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);

    // `--check-data <file>`: read a data.db and print what it holds (diagnostics).
    if let Some(i) = args.iter().position(|a| a == "--check-data") {
        let path = args.get(i + 1).map(std::path::PathBuf::from).unwrap_or_else(data::data_path);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        match data::crypto::decrypt(&text) {
            Ok(plain) => {
                let doc: serde_json::Value = serde_json::from_str(&plain).unwrap_or_default();
                let model = data::Model::from_doc(&doc);
                println!("profiles: {}", model.profiles.len());
                for p in &model.profiles {
                    println!("  {} ({:?}) bindings={}", p.name, p.detection, p.configs.len());
                    if has("--verbose") {
                        for c in &p.configs {
                            println!("      {c:?}");
                        }
                    }
                }
                println!("macros: {}", model.macros.len());
                for m in &model.macros {
                    println!("  {} {:?} press={} hold={} release={}", m.name, m.kind, m.on_press.len(), m.while_holding.len(), m.on_release.len());
                    if has("--verbose") {
                        println!("      press: {:?}\n      hold: {:?}\n      release: {:?}", m.on_press, m.while_holding, m.on_release);
                    }
                }
                // Re-encrypting must give back the same text the C# version wrote.
                let again = data::crypto::encrypt(&plain);
                println!("round trip identical: {}", again == text.trim());
            }
            Err(e) => println!("cannot read {}: {e}", path.display()),
        }
        return;
    }

    let _guard = match single_instance::acquire() {
        single_instance::Role::Primary(g) => g,
        single_instance::Role::HandedOff => return,
    };

    std::panic::set_hook(Box::new(|info| crate::log::warn(&format!("panic: {info}"))));

    let path = data::data_path();
    log::info(&format!("starting, data at {}", path.display()));
    app::init(data::Store::load(&path));

    engine::hook::start();
    engine::foreground::start(|w| app::app().on_window(w));

    ui::run(has("--startup"));
}
