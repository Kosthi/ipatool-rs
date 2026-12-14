use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=UNICORN_TCI_LIB_DIR");

    if env::var_os("CARGO_FEATURE_UNICORN_TCI").is_none() {
        return;
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    let resolved_lib_dir = if let Some(explicit) = env::var_os("UNICORN_TCI_LIB_DIR") {
        let dir = PathBuf::from(explicit);
        let archive = dir.join("libunicorn.a");
        if !archive.is_file() {
            panic!(
                "unicorn-tci static archive not found at {}; run scripts/build-unicorn-tci-ios.sh or point UNICORN_TCI_LIB_DIR to the directory containing libunicorn.a",
                archive.display()
            );
        }
        Some(dir)
    } else {
        // Check workspace default output directory from `scripts/build-unicorn-tci-ios.sh`
        let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
        let workspace_default = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .map(|root| root.join(".cache").join("unicorn-tci-ios"));
        match workspace_default {
            Some(dir) if target_os == "ios" && dir.join("libunicorn.a").is_file() => Some(dir),
            _ => None,
        }
    };

    if let Some(lib_dir) = resolved_lib_dir {
        let archive = lib_dir.join("libunicorn.a");
        println!("cargo:rerun-if-changed={}", archive.display());
        println!("cargo:rustc-link-search=native={}", lib_dir.display());
        println!("cargo:rustc-link-lib=static=unicorn");

        if target_os != "windows" {
            println!("cargo:rustc-link-lib=m");
            if target_os != "android" {
                println!("cargo:rustc-link-lib=pthread");
            }
        }
        if target_os == "ios" || target_os == "macos" {
            println!("cargo:rustc-link-lib=framework=CoreFoundation");
        }
    } else {
        println!(
            "cargo:warning=UNICORN_TCI_LIB_DIR is not set; type-checking succeeds, but final linking requires libunicorn.a (build via scripts/build-unicorn-tci-ios.sh and set UNICORN_TCI_LIB_DIR)"
        );
    }
}
