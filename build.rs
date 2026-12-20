fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/thoth.ico");
        if std::path::Path::new("assets/thoth.ico").exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/thoth.ico");
            res.set("ProductName", "Thoth");
            res.set("FileDescription", "Thoth");
            if let Err(err) = res.compile() {
                println!("cargo:warning=failed to embed Windows icon: {err}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/audio/macos_tap.m");
        cc::Build::new()
            .file("src/audio/macos_tap.m")
            .flag("-fobjc-arc")
            .flag("-Wno-deprecated-declarations")
            .compile("thoth_macos_tap");
        println!("cargo:rustc-link-lib=framework=CoreAudio");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
