/// The small DLL for Windows 11's right-click menu (menu/), on its own: it's
/// put into InputForge (src/locks/win11.rs), which takes it out where needed.
fn menu_dll() {
    for f in ["menu/src", "menu/Cargo.toml", "menu/Cargo.lock"] {
        println!("cargo:rerun-if-changed={f}");
    }
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let target = root.join("target").join("menu");
    let out = std::process::Command::new(std::env::var_os("CARGO").unwrap())
        .args(["build", "--release", "--locked", "--lib", "--target-dir"])
        .arg(&target)
        .current_dir(root.join("menu"))
        .output()
        .expect("cargo for menu/");
    assert!(out.status.success(), "menu/: {}", String::from_utf8_lossy(&out.stderr));
    let to = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("inputforge_menu.dll");
    std::fs::copy(target.join("release").join("inputforge_menu.dll"), to).unwrap();
}

fn main() {
    menu_dll();
    // A development build reads the pages when it starts, from a copy of
    // ui, lang and assets that scripts/dev.ps1 makes for it.
    println!("cargo:rerun-if-env-changed=INPUTFORGE_PAGES");
    let live = std::env::var_os("CARGO_FEATURE_LIVE_UI").is_some();
    let root = std::env::var("INPUTFORGE_PAGES").ok().filter(|_| live).map(std::path::PathBuf::from).unwrap_or_default();
    slint_build::compile_with_config(
        root.join("ui/app.slint"),
        slint_build::CompilerConfiguration::new()
            .with_style("fluent-dark".into())
            // lang/<code>/LC_MESSAGES/inputforge.po; one file for @tr and Rust's tr().
            .with_bundled_translations(root.join("lang"))
            .with_default_translation_context(slint_build::DefaultTranslationContext::None),
    )
    .unwrap();
    println!("cargo:rerun-if-changed=lang");
    println!("cargo:rerun-if-changed=assets/app/app.rc");
    println!("cargo:rerun-if-changed=assets/app/icon.ico");
    println!("cargo:rerun-if-changed=assets/app/app.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/app/app.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
