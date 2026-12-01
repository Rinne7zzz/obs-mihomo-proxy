use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const OBS_DEF: &str = r#"LIBRARY obs.dll
EXPORTS
    blog
    bfree
    obs_module_get_config_path
    obs_data_create
    obs_data_release
    obs_data_get_string
    obs_data_set_string
    obs_data_get_bool
    obs_data_set_bool
    obs_service_create
    obs_service_release
    obs_service_get_ref
    obs_service_get_settings
    obs_service_get_connect_info
    obs_service_get_type
    obs_service_update
"#;

const OBS_FRONTEND_DEF: &str = r#"LIBRARY obs-frontend-api.dll
EXPORTS
    obs_frontend_add_tools_menu_item
    obs_frontend_add_event_callback
    obs_frontend_remove_event_callback
    obs_frontend_get_main_window_handle
    obs_frontend_get_streaming_service
    obs_frontend_set_streaming_service
    obs_frontend_save_streaming_service
    obs_frontend_streaming_active
    obs_frontend_is_theme_dark
"#;

fn find_dlltool() -> String {
    let candidates = [
        "dlltool",
        "x86_64-w64-mingw32-dlltool",
        r"C:\msys64\ucrt64\bin\dlltool.exe",
        r"C:\msys64\mingw64\bin\dlltool.exe",
    ];
    for c in candidates {
        if Command::new(c).arg("--version").output().is_ok() {
            return c.to_string();
        }
    }
    panic!("Could not find dlltool.exe to generate OBS import libraries");
}

fn generate_gnu_import_lib(dlltool: &str, out_dir: &PathBuf, name: &str, def_content: &str) {
    let def_path = out_dir.join(format!("{name}.def"));
    let lib_path = out_dir.join(format!("lib{name}.a"));
    fs::write(&def_path, def_content).expect("failed to write .def file");

    let status = Command::new(dlltool)
        .args([
            "-d",
            def_path.to_str().unwrap(),
            "-l",
            lib_path.to_str().unwrap(),
            "-m",
            "i386:x86-64",
        ])
        .status()
        .expect("failed to execute dlltool");
    assert!(status.success(), "dlltool failed for {name}");
}

fn generate_msvc_import_lib(out_dir: &PathBuf, name: &str, def_content: &str) {
    let def_path = out_dir.join(format!("{name}.def"));
    let lib_path = out_dir.join(format!("{name}.lib"));
    fs::write(&def_path, def_content).expect("failed to write .def file");

    let status = Command::new("lib.exe")
        .args([
            "/NOLOGO",
            "/MACHINE:X64",
            &format!("/DEF:{}", def_path.display()),
            &format!("/OUT:{}", lib_path.display()),
        ])
        .status()
        .expect("failed to execute lib.exe (MSVC)");
    assert!(status.success(), "lib.exe failed for {name}");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // Unit tests run without OBS DLLs present in PATH; only link OBS import libs
    // when building the plugin cdylib or when explicitly requested.
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let dlltool = find_dlltool();
        generate_gnu_import_lib(&dlltool, &out_dir, "obs", OBS_DEF);
        generate_gnu_import_lib(&dlltool, &out_dir, "obs-frontend-api", OBS_FRONTEND_DEF);
    } else if target_env == "msvc" {
        generate_msvc_import_lib(&out_dir, "obs", OBS_DEF);
        generate_msvc_import_lib(&out_dir, "obs-frontend-api", OBS_FRONTEND_DEF);
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
}
