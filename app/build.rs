fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("material".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/app.slint", config).expect("Compile Metrolist UI");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../assets/logo.ico");
        winresource::WindowsResource::new()
            .set_icon("../assets/logo.ico")
            .set("FileDescription", "Metrolist Rust")
            .set("ProductName", "Metrolist Rust")
            .compile()
            .expect("Embed the upstream Windows icon");
    }
}
