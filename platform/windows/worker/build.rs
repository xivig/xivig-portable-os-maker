fn main() {
    #[cfg(windows)]
    {
        let icon = std::path::Path::new("../../../apps/desktop/src-tauri/icons/icon.ico");
        println!("cargo:rerun-if-changed={}", icon.display());
        if icon.is_file() {
            let mut res = tauri_winres::WindowsResource::new();
            res.set_icon(&icon.to_string_lossy());
            res.set("FileDescription", "Xivig PortableOS Privileged Worker");
            res.set("ProductName", "Xivig PortableOS");
            if let Err(err) = res.compile() {
                println!("cargo:warning=Could not embed icon into portableos-worker.exe: {err}");
            }
        }
    }
}
