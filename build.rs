use std::{env, fmt::Write as _, fs, path::PathBuf, process::Command};

const UI_DIR: &str = "data/ui";

fn discover_blueprints() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(UI_DIR)
        .expect("read data/ui directory")
        .filter_map(|entry| {
            let path = entry.expect("read data/ui entry").path();
            (path.extension().and_then(|ext| ext.to_str()) == Some("blp")).then_some(path)
        })
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no .blp templates found under {UI_DIR}");
    paths
}

fn generate_gresource_xml(blueprints: &[PathBuf]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <gresources>\n  \
         <gresource prefix=\"/org/luminusos/ZapTide/ui\">\n",
    );
    for path in blueprints {
        let stem = path
            .file_stem()
            .and_then(|name| name.to_str())
            .expect("UTF-8 Blueprint filename");
        writeln!(
            xml,
            "    <file preprocess=\"xml-stripblanks\">{stem}.ui</file>"
        )
        .expect("format gresource entry");
    }
    xml.push_str("  </gresource>\n</gresources>\n");
    xml
}

fn main() {
    let blueprints = discover_blueprints();
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={UI_DIR}");
    println!("cargo:rerun-if-env-changed=BLUEPRINT_COMPILER");
    println!("cargo:rerun-if-env-changed=GLIB_COMPILE_RESOURCES");
    for path in &blueprints {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR set by Cargo"));
    let ui_dir = out_dir.join("ui");
    fs::create_dir_all(&ui_dir).expect("create Blueprint output directory");

    let blueprint_compiler =
        env::var_os("BLUEPRINT_COMPILER").unwrap_or_else(|| "blueprint-compiler".into());
    let status = Command::new(&blueprint_compiler)
        .arg("batch-compile")
        .arg(&ui_dir)
        .arg(UI_DIR)
        .args(&blueprints)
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

    let gresource_xml = out_dir.join("zaptide.gresource.xml");
    fs::write(&gresource_xml, generate_gresource_xml(&blueprints))
        .expect("write generated gresource manifest");

    let gresource_target = out_dir.join("zaptide.gresource");
    let glib_compile_resources =
        env::var_os("GLIB_COMPILE_RESOURCES").unwrap_or_else(|| "glib-compile-resources".into());
    let status = Command::new(&glib_compile_resources)
        .arg(format!("--sourcedir={}", ui_dir.display()))
        .arg(format!("--target={}", gresource_target.display()))
        .arg(&gresource_xml)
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
