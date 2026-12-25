use std::env;
use std::path::PathBuf;

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon_src = manifest_dir.join("../../src-tauri/icons/icon.ico");
    let icon_dst = out_dir.join("icon.ico");
    std::fs::copy(&icon_src, &icon_dst).expect("copy icon.ico");

    let test_build = env::var("BUNNYZIP_TEST_BUILD").unwrap_or_default() == "1";
    let manifest_src = if test_build {
        manifest_dir.join("app_test.manifest")
    } else {
        manifest_dir.join("app.manifest")
    };
    let manifest_dst = out_dir.join("app.manifest");
    std::fs::copy(&manifest_src, &manifest_dst).unwrap();

    let rc = format!(
        "1 ICON \"{}\"\n1 24 \"{}\"\n",
        icon_dst.to_string_lossy().replace('\\', "/"),
        manifest_dst.to_string_lossy().replace('\\', "/")
    );
    let rc_path = out_dir.join("app.rc");
    std::fs::write(&rc_path, rc).unwrap();
    let _ = embed_resource::compile(&rc_path, embed_resource::NONE);

    println!("cargo:rerun-if-env-changed=BUNNYZIP_TEST_BUILD");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app_test.manifest");
    println!("cargo:rerun-if-changed=payload.tar.gz");
    println!("cargo:rerun-if-changed=payload_meta.json");
    println!("cargo:rerun-if-changed=ui/index.html");
    println!("cargo:rerun-if-changed=vendor/HarmonyOS_SansSC_Regular.ttf");
    println!("cargo:rerun-if-changed=vendor/HarmonyOS_SansSC_Bold.ttf");
    println!("cargo:rerun-if-changed=vendor/MicrosoftEdgeWebview2Setup.exe");
}
