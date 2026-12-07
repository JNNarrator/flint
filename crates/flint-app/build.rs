//! Windows resources: the taskbar and Explorer icon.
//!
//! A bare `.exe` gets the generic application icon, which is what makes a
//! downloaded program look unfinished. Everything here is Windows-only; the
//! macOS icon lives in the bundle (see `scripts/package-macos.sh`).

fn main() {
    #[cfg(windows)]
    {
        const ICON: &str = "../../packaging/icons/icon-dark.ico";
        if !std::path::Path::new(ICON).exists() {
            println!("cargo:warning={ICON} is missing; run scripts/build-icons.sh");
            return;
        }

        // A resource failure should not sink the build: the program works
        // without an icon, it just looks anonymous in Explorer.
        let mut resource = winres::WindowsResource::new();
        // winres takes a path as a string, not a Path.
        resource.set_icon(ICON);
        resource.set("ProductName", "Flint");
        resource.set("FileDescription", "Flint · 燧");
        resource.set("LegalCopyright", "MIT License");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=could not embed the Windows icon: {error}");
        }
    }
}
