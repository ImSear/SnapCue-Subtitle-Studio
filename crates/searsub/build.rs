//! Embeds the SnapCue icon and version data in the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/snapcue.rc");
    println!("cargo:rerun-if-changed=assets/snapcue.ico");
    println!("cargo:rerun-if-changed=assets/snapcue.manifest");
    #[cfg(windows)]
    {
        // If there is no resource compiler (rc.exe), the executable is built without its own icon
        // but the window keeps its own (it is loaded at run time).
        if let Err(error) = embed_resource::compile("assets/snapcue.rc", embed_resource::NONE).manifest_optional() {
            println!("cargo:warning=no se pudo incrustar el icono: {error}");
        }
    }
}
