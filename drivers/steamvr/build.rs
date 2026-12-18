//! Compiles the C++ shim for a Linux target, freestanding: no exceptions, no RTTI and no C++
//! runtime, so the library needs no libstdc++ where it loads.

fn main() {
    println!("cargo:rerun-if-changed=shim.cpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .cpp_link_stdlib(None)
        .file("shim.cpp")
        // A system include: the copied header stays as Valve wrote it, warnings and all.
        .flag("-isystem")
        .flag("openvr")
        .flag("-std=c++17")
        .flag("-fno-exceptions")
        .flag("-fno-rtti")
        .flag("-fno-threadsafe-statics")
        .flag("-fvisibility=hidden")
        .warnings(true)
        .compile("pfshim");
}
