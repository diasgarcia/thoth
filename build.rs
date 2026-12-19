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
}
