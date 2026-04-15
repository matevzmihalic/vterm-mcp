fn main() {
    // libghostty-vt-sys exposes its install lib dir via cargo's links
    // mechanism as DEP_GHOSTTY_VT_LIB_DIR. Bake that path as an rpath into
    // our binary so it finds libghostty-vt.so.0 at runtime without
    // LD_LIBRARY_PATH.
    for (k, v) in std::env::vars() {
        if k.starts_with("DEP_") && k.contains("GHOSTTY") {
            eprintln!("vterm-mcp build.rs: {k} = {v}");
        }
    }
    if let Ok(lib_dir) = std::env::var("DEP_GHOSTTY_VT_LIB_DIR") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{lib_dir}");
    }
}
