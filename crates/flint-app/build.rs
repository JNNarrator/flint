//! Windows resources: the taskbar and Explorer icon.
//!
//! A bare `.exe` gets the generic application icon, which is what makes a
//! downloaded program look unfinished. Everything here is Windows-only; the
//! macOS icon lives in the bundle (see `scripts/package-macos.sh`).

fn main() {
    #[cfg(windows)]
    {
        let icon = std::path::Path::new("../../packaging/icons/icon-dark.ico");
        if !icon.exists() {
            println!(
                "cargo:warning=packaging/icons/icon-dark.ico is missing; run scripts/build-icons.sh"
            );
            return;
        }

        // A resource failure should not sink the build: the program works
        // without an icon, it just looks anonymous in Explorer.
        let mut resource = winres::WindowsResource::new();
        resource.set_icon(icon);
        resource.set("ProductName", "Flint");
        resource.set("FileDescription", "Flint · 燧");
        resource.set("LegalCopyright", "MIT License");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=could not embed the Windows icon: {error}");
        }
    }
}
