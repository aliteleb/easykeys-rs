fn main() {
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent-dark".into())
            // lang/<code>/LC_MESSAGES/inputforge.po; one file for @tr and Rust's tr().
            .with_bundled_translations("lang")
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
