use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=native/sherpa-onnx/sherpa-onnx-c-api.dll");
    println!("cargo:rerun-if-changed=native/sherpa-onnx/onnxruntime.dll");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon-dev.ico");
    println!("cargo:rerun-if-changed=assets/icon-preview.ico");
    println!("cargo:rerun-if-env-changed=CLIP_IT_VERSION");
    println!("cargo:rerun-if-env-changed=CLIP_IT_REPO");
    println!("cargo:rerun-if-env-changed=CLIP_IT_FEED_URL");
    println!("cargo:rerun-if-env-changed=CLIP_IT_SIGNER_THUMBPRINT");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let native_dir = manifest_dir.join("native").join("sherpa-onnx");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    // Copy sherpa-onnx DLLs next to the built binary (target/<profile>/)
    if let Some(target_profile_dir) = out_dir.ancestors().nth(3) {
        for dll in ["sherpa-onnx-c-api.dll", "onnxruntime.dll"] {
            let src = native_dir.join(dll);
            let dst = target_profile_dir.join(dll);
            if src.exists() {
                let _ = fs::copy(&src, &dst);
            }
        }
    }

    // Embed Windows application icon + version metadata so Task Manager, Explorer,
    // and the taskbar display the Clip it! icon and proper name.
    #[cfg(target_os = "windows")]
    {
        let icon_name = if cfg!(feature = "preview-build") {
            "icon-preview.ico"
        } else if cfg!(feature = "dev-build") {
            "icon-dev.ico"
        } else {
            "icon.ico"
        };
        let ico_path = manifest_dir.join("assets").join(icon_name);
        let mut res = winresource::WindowsResource::new();
        if ico_path.is_file() {
            res.set_icon(&ico_path.to_string_lossy());
        }
        let product = if cfg!(feature = "preview-build") {
            "Clip it! Preview"
        } else if cfg!(feature = "dev-build") {
            "Clip it! Dev"
        } else {
            "Clip it!"
        };
        res.set("ProductName", product);
        res.set("FileDescription", product);
        res.set("OriginalFilename", "clip-it.exe");
        res.set("InternalName", "ClipIt");
        if let Ok(ver) = env::var("CLIP_IT_VERSION") {
            let trimmed = ver.trim().trim_start_matches(['v', 'V']);
            if !trimmed.is_empty() {
                res.set("FileVersion", trimmed);
                res.set("ProductVersion", trimmed);
            }
        }
        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to embed Windows icon resource: {}", e);
        }
    }
}
