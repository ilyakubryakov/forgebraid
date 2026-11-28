fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../packaging/windows/forgebraid.ico")
            .set_manifest_file("../../packaging/windows/forgebraid.manifest");
        resource
            .compile()
            .expect("the Windows icon and manifest compile");
    }
}
