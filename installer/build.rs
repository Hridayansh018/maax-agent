//! Packs the two programs into the installer. Set MAAX_PROGRAMS to the folder
//! with maax.exe and maax-desktop.exe. Without them it builds, but only for tests.

use std::io::Write;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-env-changed=MAAX_PROGRAMS");
    println!("cargo:rerun-if-changed=assets");
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let from = std::env::var("MAAX_PROGRAMS").unwrap_or_default();
    for name in ["maax.exe", "maax-desktop.exe"] {
        let source = Path::new(&from).join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        let program = if from.is_empty() {
            Vec::new()
        } else {
            std::fs::read(&source).unwrap_or_else(|e| panic!("{}: {e}", source.display()))
        };
        let file = std::fs::File::create(Path::new(&out).join(name)).expect("cannot write");
        let mut packed = flate2::write::GzEncoder::new(file, flate2::Compression::best());
        packed.write_all(&program).expect("cannot pack");
        packed.finish().expect("cannot pack");
    }
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set("ProductName", "MaaX")
        .set("FileDescription", "MaaX Setup")
        .compile()
        .expect("cannot add the icon");
}
