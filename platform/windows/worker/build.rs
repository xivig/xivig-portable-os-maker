fn main() {
    #[cfg(windows)]
    {
        let icon = std::path::Path::new("../../../apps/desktop/src-tauri/icons/icon.ico");
        println!("cargo:rerun-if-changed={}", icon.display());
        if icon.is_file() {
            let mut res = tauri_winres::WindowsResource::new();
            res.set_icon(&icon.to_string_lossy());
            res.set("CompanyName", "Xivig");
            res.set("FileDescription", "Xivig OS Studio Privileged Worker");
            res.set("ProductName", "Xivig OS Studio");
            res.set("LegalCopyright", "Copyright (C) 2026 Xivig");
            res.set("OriginalFilename", "xivig-os-worker.exe");
            res.set("InternalName", "xivig-os-worker");
            if let Err(err) = res.compile() {
                println!("cargo:warning=Could not embed icon into xivig-os-worker.exe: {err}");
            }
        }
    }
}
