#[cfg(not(test))]
use std::ffi::{c_char, CStr, CString};
use std::ffi::{c_int, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, Ordering};

/// Matches OBS 30+ / 33.x libobs ABI check (`(ver & 0xFFFF0000) <= LIBOBS_API_VER`).
pub const LIBOBS_API_VER: u32 = (30 << 24) | (0 << 16);

pub const LOG_ERROR: c_int = 100;
pub const LOG_WARNING: c_int = 200;
pub const LOG_INFO: c_int = 300;

pub const OBS_FRONTEND_EVENT_STREAMING_STARTING: c_int = 0;
pub const OBS_FRONTEND_EVENT_STREAMING_STOPPED: c_int = 3;
pub const OBS_FRONTEND_EVENT_EXIT: c_int = 17;

#[cfg(not(test))]
const OBS_SERVICE_CONNECT_INFO_SERVER_URL: u32 = 0;
#[cfg(not(test))]
const OBS_SERVICE_CONNECT_INFO_STREAM_KEY: u32 = 2;
#[cfg(not(test))]
const OBS_SERVICE_CONNECT_INFO_USERNAME: u32 = 4;
#[cfg(not(test))]
const OBS_SERVICE_CONNECT_INFO_PASSWORD: u32 = 6;

#[repr(C)]
pub struct obs_module_t {
    _private: [u8; 0],
}

#[cfg_attr(test, allow(dead_code))]
#[repr(C)]
pub struct obs_data_t {
    _private: [u8; 0],
}

#[cfg_attr(test, allow(dead_code))]
#[repr(C)]
pub struct obs_service_t {
    _private: [u8; 0],
}

pub type ObsFrontendCb = extern "C" fn(private_data: *mut c_void);
pub type ObsFrontendEventCb = extern "C" fn(event: c_int, private_data: *mut c_void);

static MODULE_PTR: AtomicPtr<obs_module_t> = AtomicPtr::new(std::ptr::null_mut());
#[cfg_attr(test, allow(dead_code))]
static SAVED_ORIGINAL_SERVICE: AtomicPtr<obs_service_t> = AtomicPtr::new(std::ptr::null_mut());

pub fn set_module_pointer(module: *mut obs_module_t) {
    MODULE_PTR.store(module, Ordering::SeqCst);
}

pub fn get_module_pointer() -> *mut obs_module_t {
    MODULE_PTR.load(Ordering::SeqCst)
}

#[cfg_attr(test, allow(dead_code))]
#[derive(Debug, Clone)]
pub struct ObsStreamTarget {
    pub server_url: String,
    pub stream_key: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

#[cfg(not(test))]
#[link(name = "obs")]
extern "C" {
    fn blog(log_level: c_int, format: *const c_char, ...);
    fn bfree(ptr: *mut c_void);
    fn obs_module_get_config_path(module: *mut obs_module_t, file: *const c_char) -> *mut c_char;
    fn obs_data_create() -> *mut obs_data_t;
    fn obs_data_release(data: *mut obs_data_t);
    fn obs_data_get_bool(data: *mut obs_data_t, name: *const c_char) -> bool;
    fn obs_data_set_bool(data: *mut obs_data_t, name: *const c_char, val: bool);
    fn obs_data_set_string(data: *mut obs_data_t, name: *const c_char, val: *const c_char);
    fn obs_service_create(
        id: *const c_char,
        name: *const c_char,
        settings: *mut obs_data_t,
        hotkey_data: *mut obs_data_t,
    ) -> *mut obs_service_t;
    fn obs_service_release(service: *mut obs_service_t);
    fn obs_service_get_ref(service: *mut obs_service_t) -> *mut obs_service_t;
    fn obs_service_get_settings(service: *const obs_service_t) -> *mut obs_data_t;
    fn obs_service_get_connect_info(service: *const obs_service_t, info_type: u32)
        -> *const c_char;
}

#[cfg(not(test))]
#[link(name = "obs-frontend-api")]
extern "C" {
    fn obs_frontend_add_tools_menu_item(
        name: *const c_char,
        callback: ObsFrontendCb,
        private_data: *mut c_void,
    );
    fn obs_frontend_add_event_callback(callback: ObsFrontendEventCb, private_data: *mut c_void);
    fn obs_frontend_remove_event_callback(callback: ObsFrontendEventCb, private_data: *mut c_void);
    fn obs_frontend_get_main_window_handle() -> *mut c_void;
    fn obs_frontend_get_streaming_service() -> *mut obs_service_t;
    fn obs_frontend_set_streaming_service(service: *mut obs_service_t);
    fn obs_frontend_streaming_active() -> bool;
    fn obs_frontend_is_theme_dark() -> bool;
}

#[cfg(not(test))]
fn sanitize_cstr(s: &str) -> CString {
    let cleaned = s.replace('\0', " ");
    CString::new(cleaned).unwrap_or_else(|_| CString::new("").unwrap())
}

#[cfg(not(test))]
unsafe fn cstr_opt(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let s = CStr::from_ptr(ptr).to_string_lossy().trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn log_msg(level: c_int, msg: &str) {
    #[cfg(not(test))]
    unsafe {
        let fmt = b"[obs-mihomo-proxy] %s\0";
        let cmsg = sanitize_cstr(msg);
        blog(level, fmt.as_ptr() as *const c_char, cmsg.as_ptr());
    }
    #[cfg(test)]
    {
        let _ = level;
        eprintln!("[obs-mihomo-proxy] {msg}");
    }
}

pub fn log_info(msg: &str) {
    log_msg(LOG_INFO, msg);
}

pub fn log_warn(msg: &str) {
    log_msg(LOG_WARNING, msg);
}

pub fn log_error(msg: &str) {
    log_msg(LOG_ERROR, msg);
}

pub fn add_tools_menu_item(name: &str, cb: ObsFrontendCb) {
    #[cfg(not(test))]
    unsafe {
        let cname = sanitize_cstr(name);
        obs_frontend_add_tools_menu_item(cname.as_ptr(), cb, std::ptr::null_mut());
    }
    #[cfg(test)]
    {
        let _ = (name, cb);
    }
}

pub fn add_event_callback(cb: ObsFrontendEventCb) {
    #[cfg(not(test))]
    unsafe {
        obs_frontend_add_event_callback(cb, std::ptr::null_mut());
    }
    #[cfg(test)]
    {
        let _ = cb;
    }
}

pub fn remove_event_callback(cb: ObsFrontendEventCb) {
    #[cfg(not(test))]
    unsafe {
        obs_frontend_remove_event_callback(cb, std::ptr::null_mut());
    }
    #[cfg(test)]
    {
        let _ = cb;
    }
}

pub fn get_main_window_handle() -> *mut c_void {
    #[cfg(not(test))]
    unsafe {
        obs_frontend_get_main_window_handle()
    }
    #[cfg(test)]
    {
        std::ptr::null_mut()
    }
}

pub fn get_module_config_file(filename: &str) -> Option<PathBuf> {
    #[cfg(not(test))]
    unsafe {
        let module = get_module_pointer();
        if module.is_null() {
            return None;
        }
        let cfile = sanitize_cstr(filename);
        let raw = obs_module_get_config_path(module, cfile.as_ptr());
        if raw.is_null() {
            return None;
        }
        let path_str = CStr::from_ptr(raw).to_string_lossy().into_owned();
        bfree(raw as *mut c_void);
        Some(PathBuf::from(path_str))
    }
    #[cfg(test)]
    {
        let _ = filename;
        None
    }
}

pub fn is_streaming_active() -> bool {
    #[cfg(not(test))]
    unsafe {
        obs_frontend_streaming_active()
    }
    #[cfg(test)]
    {
        false
    }
}

pub fn is_theme_dark() -> bool {
    #[cfg(not(test))]
    unsafe {
        obs_frontend_is_theme_dark()
    }
    #[cfg(test)]
    {
        true
    }
}

/// Reads the real target RTMP/RTMPS URL and Stream Key from OBS's configured
/// `Settings -> Stream` service (never modifies OBS's saved settings).
pub fn read_obs_stream_target() -> Option<ObsStreamTarget> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    unsafe {
        // If a previous session left a saved original service while idle, inspect it.
        let saved = SAVED_ORIGINAL_SERVICE.load(Ordering::SeqCst);
        let svc = if !saved.is_null() {
            saved
        } else {
            obs_frontend_get_streaming_service()
        };
        if svc.is_null() {
            return None;
        }

        let server_url = cstr_opt(obs_service_get_connect_info(
            svc,
            OBS_SERVICE_CONNECT_INFO_SERVER_URL,
        ))?;
        let mut stream_key = cstr_opt(obs_service_get_connect_info(
            svc,
            OBS_SERVICE_CONNECT_INFO_STREAM_KEY,
        ))
        .unwrap_or_default();
        let username = cstr_opt(obs_service_get_connect_info(
            svc,
            OBS_SERVICE_CONNECT_INFO_USERNAME,
        ));
        let password = cstr_opt(obs_service_get_connect_info(
            svc,
            OBS_SERVICE_CONNECT_INFO_PASSWORD,
        ));

        // Preserve Twitch Bandwidth Test checkbox if enabled in OBS Settings -> Stream.
        let settings = obs_service_get_settings(svc);
        if !settings.is_null() {
            let bwtest = obs_data_get_bool(settings, b"bwtest\0".as_ptr() as *const c_char);
            if bwtest && !stream_key.is_empty() && !stream_key.contains("bandwidthtest=true") {
                if stream_key.contains('?') {
                    stream_key.push_str("&bandwidthtest=true");
                } else {
                    stream_key.push_str("?bandwidthtest=true");
                }
            }
            obs_data_release(settings);
        }

        Some(ObsStreamTarget {
            server_url,
            stream_key,
            username,
            password,
        })
    }
}

/// Called synchronously inside `OBS_FRONTEND_EVENT_STREAMING_STARTING` right before
/// OBS connects. Captures the real URL from OBS `Settings -> Stream` and swaps in a
/// temporary in-memory `rtmp_custom` service pointing to `127.0.0.1:<local_port>`
/// WITHOUT touching OBS's `service.json` on disk.
pub fn intercept_streaming_start(local_port: u16) -> Result<Option<String>, String> {
    #[cfg(test)]
    {
        let _ = local_port;
        Ok(None)
    }
    #[cfg(not(test))]
    unsafe {
        // Defensively restore any stale saved service first.
        restore_original_service();

        let orig = obs_frontend_get_streaming_service();
        if orig.is_null() {
            return Ok(None);
        }

        let Some(target) = read_obs_stream_target() else {
            return Ok(None);
        };

        // Only intercept RTMP / RTMPS; leave WHIP / SRT / already-loopback untouched.
        let lower = target.server_url.to_ascii_lowercase();
        if (!lower.starts_with("rtmp://") && !lower.starts_with("rtmps://"))
            || lower.starts_with("rtmp://127.0.0.1")
            || lower.starts_with("rtmp://localhost")
        {
            return Ok(None);
        }

        let orig_ref = obs_service_get_ref(orig);
        if orig_ref.is_null() {
            return Err("无法引用当前 OBS 直播服务对象".to_string());
        }

        let temp_settings = obs_data_create();
        if temp_settings.is_null() {
            obs_service_release(orig_ref);
            return Err("无法创建临时 obs_data_t".to_string());
        }

        let local_server = format!("rtmp://127.0.0.1:{local_port}/app");
        let c_srv = sanitize_cstr(&local_server);
        let c_key = sanitize_cstr(&target.stream_key);
        obs_data_set_string(
            temp_settings,
            b"server\0".as_ptr() as *const c_char,
            c_srv.as_ptr(),
        );
        obs_data_set_string(
            temp_settings,
            b"key\0".as_ptr() as *const c_char,
            c_key.as_ptr(),
        );
        if let (Some(u), Some(p)) = (target.username, target.password) {
            let cu = sanitize_cstr(&u);
            let cp = sanitize_cstr(&p);
            obs_data_set_bool(temp_settings, b"use_auth\0".as_ptr() as *const c_char, true);
            obs_data_set_string(
                temp_settings,
                b"username\0".as_ptr() as *const c_char,
                cu.as_ptr(),
            );
            obs_data_set_string(
                temp_settings,
                b"password\0".as_ptr() as *const c_char,
                cp.as_ptr(),
            );
        }

        let temp_service = obs_service_create(
            b"rtmp_custom\0".as_ptr() as *const c_char,
            b"obs_mihomo_proxy_temp\0".as_ptr() as *const c_char,
            temp_settings,
            std::ptr::null_mut(),
        );
        obs_data_release(temp_settings);

        if temp_service.is_null() {
            obs_service_release(orig_ref);
            return Err("无法创建临时本地代理推流服务".to_string());
        }

        SAVED_ORIGINAL_SERVICE.store(orig_ref, Ordering::SeqCst);
        obs_frontend_set_streaming_service(temp_service);
        obs_service_release(temp_service);

        log_info(&format!(
            "已自动接管本次推流：{} -> 本地独占代理桥 {}",
            target.server_url, local_server
        ));
        Ok(Some(target.server_url))
    }
}

/// Restores OBS's original untouched `obs_service_t` (called on stream stop / exit).
pub fn restore_original_service() {
    #[cfg(not(test))]
    unsafe {
        let saved = SAVED_ORIGINAL_SERVICE.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !saved.is_null() {
            obs_frontend_set_streaming_service(saved);
            obs_service_release(saved);
            log_info("已自动还原 OBS 原始直播服务设置");
        }
    }
}
