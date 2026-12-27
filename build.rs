use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const BLUEPRINTS: &[&str] = &[
    "data/ui/window.blp",
    "data/ui/link-page.blp",
    "data/ui/sidebar.blp",
    "data/ui/transcript-view.blp",
    "data/ui/composer-view.blp",
];

const GRESOURCE_XML: &str = "data/zaptide.gresource.xml";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={GRESOURCE_XML}");
    println!("cargo:rerun-if-changed=data/ui");
    println!("cargo:rerun-if-env-changed=BLUEPRINT_COMPILER");
    println!("cargo:rerun-if-env-changed=GLIB_COMPILE_RESOURCES");
    for path in BLUEPRINTS {
        println!("cargo:rerun-if-changed={path}");
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR set by Cargo"));
    let ui_dir = out_dir.join("ui");
    fs::create_dir_all(&ui_dir).expect("create Blueprint output directory");

    let blueprint_compiler =
        env::var_os("BLUEPRINT_COMPILER").unwrap_or_else(|| "blueprint-compiler".into());
    let status = Command::new(&blueprint_compiler)
        .arg("batch-compile")
        .arg(&ui_dir)
        .arg("data/ui")
        .args(BLUEPRINTS)
        .status()
        .unwrap_or_else(|error| {
            panic!(
                "failed to run {:?} (install blueprint-compiler): {error}",
                blueprint_compiler
            )
        });
    assert!(
        status.success(),
        "blueprint-compiler failed with status {status}"
    );

    let gresource_target = out_dir.join("zaptide.gresource");
    let glib_compile_resources =
        env::var_os("GLIB_COMPILE_RESOURCES").unwrap_or_else(|| "glib-compile-resources".into());
    let status = Command::new(&glib_compile_resources)
        .arg(format!("--sourcedir={}", ui_dir.display()))
        .arg("--sourcedir=data")
        .arg(format!("--target={}", gresource_target.display()))
        .arg(Path::new(GRESOURCE_XML))
        .status()
        .unwrap_or_else(|error| {
            panic!(
                "failed to run {:?} (install glib2-devel): {error}",
                glib_compile_resources
            )
        });
    assert!(
        status.success(),
        "glib-compile-resources failed with status {status}"
    );
}
