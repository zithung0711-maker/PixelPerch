// Embeds res/app.rc (Windows manifest: per-monitor DPI v2, long paths; the
// app icon).
fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/pixelperch.ico");
    // Its DLLs come from System32 only: the setup runs in the downloads
    // folder, where anyone's DLL may lie, and asks for an administrator.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    let rc = if std::env::var_os("CARGO_FEATURE_STORE").is_some() { store_resources() } else { "res/app.rc".into() };
    embed_resource::compile(rc, embed_resource::NONE)
        .manifest_required()
        .expect("failed to compile res/app.rc");
}

/// The Store's package gives the app its identity, so its manifest names no
/// other package.
fn store_resources() -> std::path::PathBuf {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let here = std::env::current_dir().expect("the project's folder");
    let manifest = std::fs::read_to_string("res/app.manifest").expect("app.manifest");
    let kept: Vec<&str> = manifest.lines().filter(|l| !l.trim_start().starts_with("<msix ")).collect();
    assert_eq!(kept.len() + 1, manifest.lines().count(), "one <msix> line");
    std::fs::write(out.join("store.manifest"), kept.join("\n")).expect("store.manifest");
    let path = |p: std::path::PathBuf| p.display().to_string().replace('\\', "/");
    let rc = format!("1 24 \"{}\"\n1 ICON \"{}\"\n", path(out.join("store.manifest")), path(here.join("res/pixelperch.ico")));
    std::fs::write(out.join("store.rc"), rc).expect("store.rc");
    out.join("store.rc")
}
