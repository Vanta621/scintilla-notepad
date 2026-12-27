fn main() {
    println!("cargo:rerun-if-changed=assets/scintilla.ico");
    // Embed only the application icon (resource ID 1, which GPUI's Windows
    // platform loads for its window class). No custom manifest: GPUI
    // manages its own Windows manifest/DPI behaviour.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/scintilla.ico");
        res.compile()
            .expect("failed to embed assets/scintilla.ico as icon resource 1");
    }
}
