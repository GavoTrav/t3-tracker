fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    winresource::WindowsResource::new()
        .set_icon("icon.ico")
        .set_manifest_file("app.manifest")
        .set("ProductName", "T3 Tracker")
        .set("FileDescription", "T3 Tracker")
        .compile()
        .expect("could not add the icon");
}
