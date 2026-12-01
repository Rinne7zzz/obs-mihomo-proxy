mod config;
mod mihomo;
mod obs_ffi;
mod rtmp_bridge;
mod socks5;
mod ui;

use std::ffi::{c_char, c_int, c_void};
use std::sync::{Arc, Mutex, OnceLock};

use rtmp_bridge::BridgeController;

static CONTROLLER: OnceLock<Arc<Mutex<BridgeController>>> = OnceLock::new();

fn controller() -> Option<Arc<Mutex<BridgeController>>> {
    CONTROLLER.get().cloned()
}

extern "C" fn on_tools_menu_clicked(_private_data: *mut c_void) {
    if let Some(ctrl) = controller() {
        ui::open_settings_dialog(ctrl);
    }
}

extern "C" fn on_frontend_event(event: c_int, _private_data: *mut c_void) {
    match event {
        obs_ffi::OBS_FRONTEND_EVENT_STREAMING_STARTING => {
            if let Some(ctrl) = controller() {
                if let Ok(guard) = ctrl.lock() {
                    let cfg = guard.get_config();
                    if cfg.enabled && cfg.active_node_yaml().is_some() {
                        match obs_ffi::intercept_streaming_start(cfg.local_port) {
                            Ok(Some(live_url)) => {
                                guard.set_runtime_target_url(live_url);
                            }
                            Ok(None) => {}
                            Err(e) => {
                                obs_ffi::log_error(&format!("自动接管推流失败: {e}"));
                            }
                        }
                    }
                }
            }
        }
        obs_ffi::OBS_FRONTEND_EVENT_STREAMING_STOPPED => {
            if let Some(ctrl) = controller() {
                if let Ok(guard) = ctrl.lock() {
                    guard.signal_stop_active_session();
                }
            }
            obs_ffi::restore_original_service();
        }
        obs_ffi::OBS_FRONTEND_EVENT_EXIT => {
            if let Some(ctrl) = controller() {
                if let Ok(mut guard) = ctrl.lock() {
                    guard.stop_listener();
                }
            }
            obs_ffi::restore_original_service();
        }
        _ => {}
    }
}

// ============================================================================
// Standard OBS Studio C Plugin Entry Points
// ============================================================================

#[no_mangle]
pub extern "C" fn obs_module_set_pointer(module: *mut obs_ffi::obs_module_t) {
    obs_ffi::set_module_pointer(module);
}

#[no_mangle]
pub extern "C" fn obs_current_module() -> *mut obs_ffi::obs_module_t {
    obs_ffi::get_module_pointer()
}

#[no_mangle]
pub extern "C" fn obs_module_ver() -> u32 {
    obs_ffi::LIBOBS_API_VER
}

#[no_mangle]
pub extern "C" fn obs_module_name() -> *const c_char {
    c"OBS Mihomo Exclusive Stream Proxy".as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_description() -> *const c_char {
    c"Exclusive RTMP/RTMPS proxy bridge for OBS streaming via isolated mihomo (Mieru/VLESS)".as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_author() -> *const c_char {
    c"obs-mihomo-proxy".as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_load() -> bool {
    let cfg = config::load_config();
    let mut ctrl = BridgeController::new(cfg.clone());
    if cfg.enabled {
        if let Err(e) = ctrl.start_or_restart(cfg) {
            obs_ffi::log_error(&format!("初始化本地代理桥失败: {e}"));
        }
    }

    let _ = CONTROLLER.set(Arc::new(Mutex::new(ctrl)));

    obs_ffi::add_tools_menu_item("代理推流设置", on_tools_menu_clicked);
    obs_ffi::add_event_callback(on_frontend_event);
    obs_ffi::log_info("插件加载完成（纯官方 API 模式，零 Hook、零驱动、仅推流独占）");
    true
}

#[no_mangle]
pub extern "C" fn obs_module_unload() {
    obs_ffi::remove_event_callback(on_frontend_event);
    obs_ffi::restore_original_service();
    if let Some(ctrl) = controller() {
        if let Ok(mut guard) = ctrl.lock() {
            guard.stop_listener();
        }
    }
    obs_ffi::log_info("插件已卸载，所有资源已释放");
}
