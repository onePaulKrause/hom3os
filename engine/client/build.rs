// The JavaScript engine (QuickJS, MIT) for the app's own page scripts: linked when
// tools/quickjs.sh has built it for this target (HOM3_QJS_LIB names the folder holding
// libhom3qjs.a). Without it the engine builds as before (docs/REFERENCE.md, JavaScript).
fn main() {
    println!("cargo:rerun-if-env-changed=HOM3_QJS_LIB");
    println!("cargo:rustc-check-cfg=cfg(quickjs)");
    if let Ok(dir) = std::env::var("HOM3_QJS_LIB") {
        let lib = std::path::Path::new(&dir).join("libhom3qjs.a");
        if lib.is_file() {
            println!("cargo:rerun-if-changed={}", lib.display());
            println!("cargo:rustc-link-search=native={}", dir);
            println!("cargo:rustc-link-lib=static=hom3qjs");
            if std::env::var("CARGO_CFG_TARGET_ENV").map(|v| v == "gnu").unwrap_or(false) {
                println!("cargo:rustc-link-lib=m");
            }
            println!("cargo:rustc-cfg=quickjs");
        }
    }
}
