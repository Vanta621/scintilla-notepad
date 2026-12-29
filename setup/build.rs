fn main() {
    println!("cargo:rerun-if-changed=../assets/scintilla.ico");
    println!("cargo:rerun-if-changed=setup.manifest");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../assets/scintilla.ico");
        res.set("ProductName", "Scintilla");
        res.set_manifest_file("setup.manifest");
        res.compile().expect("failed to embed the setup resources");
    }
}
