fn main() {
    // Manifest (DPI: PerMonitorV2, ortak denetimler v6) doğrudan bağlayıcıyla gömülür; rc gerekmez.
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    println!("cargo:rerun-if-changed=fisilti.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}/fisilti.manifest");
}
