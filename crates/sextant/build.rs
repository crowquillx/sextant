//! Embeds the program icon when building for Windows with the MSVC toolchain: the icon is drawn
//! and packed by `src/winres.rs` into a compiled resource file, which `link.exe` accepts as an
//! input and embeds. No resource compiler and no art files are involved. Other targets: nothing.

#[path = "src/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/winres.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo")).join("sextant-icon.res");
    std::fs::write(&out, winres::res(&winres::images())).expect("write the icon resource");
    if env == "msvc" {
        // Only the executables link it; a resource in a library would be dropped anyway.
        println!("cargo:rustc-link-arg-bins={}", out.display());
    } else {
        println!("cargo:warning=the program icon is embedded only with the MSVC toolchain ({} given); the executable gets the default icon", if env.is_empty() { "none" } else { &env });
    }
}
