//! Compiles LPeg against the embedded LuaJIT (the MoonScript compiler
//! needs it). The headers come from the same LuaJIT that `mlua-sys` links
//! (same version and same options: `lua52compat`), but without printing
//! link metadata again: the LuaJIT library is provided by `mlua-sys`.

fn main() {
    println!("cargo:rerun-if-changed=assets/lpeg/lpeg.c");
    println!("cargo:rerun-if-changed=assets/lpeg/lpeg.h");
    println!("cargo:rerun-if-env-changed=HOST_CC");
    println!("cargo:rerun-if-env-changed=STATIC_CC");

    let artifacts = luajit_src::Build::new().lua52compat(true).build();
    let mut build = cc::Build::new();
    build
        .file("assets/lpeg/lpeg.c")
        .include(artifacts.include_dir())
        .include("assets/lpeg")
        .warnings(false);
    build.compile("lpeg");
}
