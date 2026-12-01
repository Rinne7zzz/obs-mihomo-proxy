use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse,
    EndPaint, FillRect, GetStockObject, InvalidateRect, LineTo, MoveToEx, RoundRect, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_GUI_FONT, DEFAULT_PITCH, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, EM_SETMARGINS, ODS_DISABLED, ODS_SELECTED,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW, KillTimer, LoadCursorW, PostMessageW,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow,
    TrackPopupMenu, TranslateMessage, BS_OWNERDRAW, CW_USEDEFAULT, ES_AUTOHSCROLL, GWLP_USERDATA,
    HMENU, ICON_BIG, ICON_SMALL, IDC_ARROW, MF_CHECKED, MF_STRING, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_GETICON,
    WM_MOUSEMOVE, WM_PAINT, WM_SETFONT, WM_SETICON, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::config::{self, PluginConfig, StoredNode};
use crate::obs_ffi;
use crate::rtmp_bridge::{self, BridgeController};

const ID_CHK_ENABLED: i32 = 101;
const ID_BTN_IFACE: i32 = 102;
const ID_EDIT_SUB: i32 = 103;
const ID_BTN_FETCH: i32 = 104;
const ID_BTN_NODE: i32 = 105;
const ID_BTN_TEST: i32 = 110;
const ID_BTN_OK: i32 = 112;
const ID_BTN_CANCEL: i32 = 113;

const WM_APP_TEST_DONE: u32 = WM_APP + 1;
const WM_APP_FETCH_DONE: u32 = WM_APP + 2;
const TIMER_ANIM: usize = 1;

const SS_RIGHT: u32 = 2;
const EC_LEFTMARGIN: usize = 1;
const EC_RIGHTMARGIN: usize = 2;
const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_IEEE80211: u32 = 71;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ar = (a & 0xFF) as f32;
    let ag = ((a >> 8) & 0xFF) as f32;
    let ab = ((a >> 16) & 0xFF) as f32;
    let br = (b & 0xFF) as f32;
    let bg = ((b >> 8) & 0xFF) as f32;
    let bb = ((b >> 16) & 0xFF) as f32;
    let r = (ar + (br - ar) * t).round() as u8;
    let g = (ag + (bg - ag) * t).round() as u8;
    let bl = (ab + (bb - ab) * t).round() as u8;
    rgb(r, g, bl)
}

#[derive(Clone, Copy)]
struct ThemePalette {
    is_dark: bool,
    bg: u32,
    card_bg: u32,
    card_border: u32,
    input_bg: u32,
    input_hover: u32,
    text: u32,
    text_muted: u32,
    btn_bg: u32,
    btn_hover: u32,
    btn_pressed: u32,
    btn_border: u32,
    accent: u32,
    accent_hover: u32,
    accent_pressed: u32,
    accent_border: u32,
    disabled_bg: u32,
    checkbox_border: u32,
    caption_bg: u32,
    ok_bg: u32,
    ok_border: u32,
    ok_fg: u32,
    err_bg: u32,
    err_border: u32,
    err_fg: u32,
    busy_bg: u32,
    busy_border: u32,
    busy_fg: u32,
}

const DARK_PALETTE: ThemePalette = ThemePalette {
    is_dark: true,
    bg: rgb(39, 42, 51),
    card_bg: rgb(44, 47, 58),
    card_border: rgb(62, 67, 82),
    input_bg: rgb(27, 30, 36),
    input_hover: rgb(34, 38, 46),
    text: rgb(236, 238, 244),
    text_muted: rgb(156, 163, 180),
    btn_bg: rgb(60, 64, 78),
    btn_hover: rgb(74, 79, 96),
    btn_pressed: rgb(50, 54, 66),
    btn_border: rgb(78, 84, 102),
    accent: rgb(48, 98, 214),
    accent_hover: rgb(64, 114, 230),
    accent_pressed: rgb(38, 80, 178),
    accent_border: rgb(78, 126, 234),
    disabled_bg: rgb(48, 51, 61),
    checkbox_border: rgb(100, 108, 128),
    caption_bg: rgb(31, 33, 39),
    ok_bg: rgb(30, 58, 46),
    ok_border: rgb(52, 140, 96),
    ok_fg: rgb(134, 232, 178),
    err_bg: rgb(64, 34, 38),
    err_border: rgb(168, 66, 74),
    err_fg: rgb(247, 158, 162),
    busy_bg: rgb(34, 46, 70),
    busy_border: rgb(66, 116, 216),
    busy_fg: rgb(146, 188, 252),
};

const LIGHT_PALETTE: ThemePalette = ThemePalette {
    is_dark: false,
    bg: rgb(243, 244, 248),
    card_bg: rgb(255, 255, 255),
    card_border: rgb(214, 218, 228),
    input_bg: rgb(250, 251, 253),
    input_hover: rgb(240, 242, 247),
    text: rgb(31, 35, 46),
    text_muted: rgb(100, 108, 126),
    btn_bg: rgb(232, 235, 242),
    btn_hover: rgb(221, 225, 236),
    btn_pressed: rgb(208, 213, 226),
    btn_border: rgb(196, 202, 216),
    accent: rgb(46, 94, 206),
    accent_hover: rgb(62, 110, 224),
    accent_pressed: rgb(36, 76, 170),
    accent_border: rgb(40, 84, 186),
    disabled_bg: rgb(236, 238, 243),
    checkbox_border: rgb(152, 160, 178),
    caption_bg: rgb(243, 244, 248),
    ok_bg: rgb(232, 247, 239),
    ok_border: rgb(118, 204, 158),
    ok_fg: rgb(24, 118, 68),
    err_bg: rgb(253, 236, 238),
    err_border: rgb(226, 146, 152),
    err_fg: rgb(178, 42, 52),
    busy_bg: rgb(234, 242, 255),
    busy_border: rgb(138, 176, 242),
    busy_fg: rgb(38, 92, 198),
};

const COL_DOT_GREEN: u32 = rgb(62, 201, 122);
const COL_DOT_BLUE: u32 = rgb(74, 144, 245);
const COL_DOT_GRAY: u32 = rgb(138, 145, 162);

#[derive(Clone)]
enum BannerState {
    Idle {
        dot: u32,
        text: String,
    },
    Loading {
        text: String,
        started: Instant,
    },
    Success {
        text: String,
        started: Instant,
    },
    Error {
        text: String,
        started: Instant,
    },
}

fn current_palette() -> ThemePalette {
    if obs_ffi::is_theme_dark() {
        DARK_PALETTE
    } else {
        LIGHT_PALETTE
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn get_window_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) as usize;
    String::from_utf16_lossy(&buf[..copied])
}

fn first_line(s: &str) -> String {
    s.lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

fn list_physical_interfaces() -> Vec<String> {
    let mut result = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u8> = vec![0u8; size as usize];

    unsafe {
        let mut rc = GetAdaptersAddresses(
            AF_UNSPEC as u32,
            flags,
            ptr::null_mut(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut size,
        );
        if rc == 111 {
            buf.resize(size as usize, 0);
            rc = GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                ptr::null_mut(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            );
        }
        if rc != 0 {
            return result;
        }

        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            if a.OperStatus == IfOperStatusUp
                && (a.IfType == IF_TYPE_ETHERNET_CSMACD || a.IfType == IF_TYPE_IEEE80211)
                && !a.FriendlyName.is_null()
            {
                let mut len = 0usize;
                while *a.FriendlyName.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(a.FriendlyName, len);
                let name = OsString::from_wide(slice).to_string_lossy().into_owned();
                if !name.is_empty() && !result.contains(&name) {
                    result.push(name);
                }
            }
            cur = a.Next;
        }
    }
    result
}

const BANNER_RECT: RECT = RECT {
    left: 26,
    top: 306,
    right: 538,
    bottom: 344,
};

struct DialogState {
    controller: Arc<Mutex<BridgeController>>,
    owner: HWND,
    palette: ThemePalette,
    local_port: u16,
    closed: bool,
    busy_testing: bool,
    busy_fetching: bool,
    timer_running: bool,
    enabled_checked: bool,
    selected_iface: String,
    iface_options: Vec<String>,
    nodes: Vec<StoredNode>,
    selected_node: String,
    obs_target_url: String,
    hovered_hwnd: HWND,
    banner: BannerState,
    ui_font: HFONT,
    title_font: HFONT,
    br_bg: HBRUSH,
    br_card: HBRUSH,
    br_input: HBRUSH,
    chk_enabled: HWND,
    btn_iface: HWND,
    edit_sub: HWND,
    btn_fetch: HWND,
    btn_node: HWND,
    btn_test: HWND,
    btn_ok: HWND,
    btn_cancel: HWND,
}

impl DialogState {
    fn selected_node_obj(&self) -> Option<&StoredNode> {
        if !self.selected_node.is_empty() {
            if let Some(n) = self.nodes.iter().find(|n| n.name == self.selected_node) {
                return Some(n);
            }
        }
        self.nodes.first()
    }

    fn compute_idle_banner(&self) -> BannerState {
        if let Ok(ctrl) = self.controller.lock() {
            let st = ctrl.get_status();
            if st.streaming {
                return BannerState::Idle {
                    dot: COL_DOT_BLUE,
                    text: st.state_text,
                };
            }
        }
        if self.enabled_checked {
            if self.nodes.is_empty() {
                BannerState::Idle {
                    dot: COL_DOT_GRAY,
                    text: "请填入 Clash 订阅链接并点击「更新」".to_string(),
                }
            } else {
                BannerState::Idle {
                    dot: COL_DOT_GREEN,
                    text: format!(
                        "已就绪（{} 个节点）· 仅 OBS 推流独占，其他全直连",
                        self.nodes.len()
                    ),
                }
            }
        } else {
            BannerState::Idle {
                dot: COL_DOT_GRAY,
                text: "未开启 · OBS 推流走默认直连".to_string(),
            }
        }
    }

    unsafe fn start_anim_timer(&mut self, hwnd: HWND) {
        if !self.timer_running {
            SetTimer(hwnd, TIMER_ANIM, 30, None);
            self.timer_running = true;
        }
        InvalidateRect(hwnd, &BANNER_RECT, 0);
    }

    unsafe fn stop_anim_timer(&mut self, hwnd: HWND) {
        if self.timer_running {
            KillTimer(hwnd, TIMER_ANIM);
            self.timer_running = false;
        }
    }

    unsafe fn set_banner_idle(&mut self, hwnd: HWND) {
        self.banner = self.compute_idle_banner();
        self.stop_anim_timer(hwnd);
        InvalidateRect(hwnd, &BANNER_RECT, 0);
    }

    unsafe fn set_banner_loading(&mut self, hwnd: HWND, text: &str) {
        self.banner = BannerState::Loading {
            text: text.to_string(),
            started: Instant::now(),
        };
        self.start_anim_timer(hwnd);
    }

    unsafe fn set_banner_success(&mut self, hwnd: HWND, text: &str) {
        self.banner = BannerState::Success {
            text: first_line(text),
            started: Instant::now(),
        };
        self.start_anim_timer(hwnd);
    }

    unsafe fn set_banner_error(&mut self, hwnd: HWND, text: &str) {
        obs_ffi::log_warn(&format!("UI 提示: {}", first_line(text)));
        self.banner = BannerState::Error {
            text: first_line(text),
            started: Instant::now(),
        };
        self.start_anim_timer(hwnd);
    }

    unsafe fn build_current_config(&self) -> Result<PluginConfig, String> {
        let sub_url = get_window_text(self.edit_sub).trim().to_string();
        let active = self.selected_node_obj();
        if self.enabled_checked && active.is_none() {
            return Err("尚未加载节点，请先粘贴订阅链接并点击「更新」".to_string());
        }
        let (sel_name, node_yaml) = match active {
            Some(n) => (n.name.clone(), n.raw_yaml.clone()),
            None => (String::new(), String::new()),
        };

        Ok(PluginConfig {
            enabled: self.enabled_checked,
            local_port: self.local_port,
            target_url: self.obs_target_url.clone(),
            mihomo_path: String::new(),
            interface_name: self.selected_iface.clone(),
            subscription_url: sub_url,
            selected_node: sel_name,
            nodes: self.nodes.clone(),
            node_yaml,
        })
    }

    fn is_interactive_ctrl(&self, h: HWND) -> bool {
        !h.is_null()
            && (h == self.chk_enabled
                || h == self.btn_iface
                || h == self.btn_fetch
                || h == self.btn_node
                || h == self.btn_test
                || h == self.btn_ok
                || h == self.btn_cancel)
    }
}

unsafe fn draw_rounded_card(
    hdc: HDC,
    r: RECT,
    title: &str,
    title_font: HFONT,
    pal: &ThemePalette,
) {
    let pen = CreatePen(PS_SOLID as i32, 1, pal.card_border);
    let br = CreateSolidBrush(pal.card_bg);
    let old_pen = SelectObject(hdc, pen as _);
    let old_br = SelectObject(hdc, br as _);
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, 10, 10);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    DeleteObject(br as _);
    DeleteObject(pen as _);

    let old_font = SelectObject(hdc, title_font as _);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, pal.text);
    let mut tr = RECT {
        left: r.left + 16,
        top: r.top + 11,
        right: r.right - 16,
        bottom: r.top + 33,
    };
    let wt = to_wide(title);
    DrawTextW(
        hdc,
        wt.as_ptr(),
        (wt.len() - 1) as i32,
        &mut tr,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    SelectObject(hdc, old_font);
}

unsafe fn draw_input_frame(hdc: HDC, x: i32, y: i32, w: i32, h: i32, pal: &ThemePalette) {
    let pen = CreatePen(PS_SOLID as i32, 1, pal.card_border);
    let br = CreateSolidBrush(pal.input_bg);
    let old_pen = SelectObject(hdc, pen as _);
    let old_br = SelectObject(hdc, br as _);
    RoundRect(hdc, x - 3, y - 3, x + w + 3, y + h + 3, 6, 6);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    DeleteObject(br as _);
    DeleteObject(pen as _);
}

/// Draws the animated inline status/toast banner right inside Card 2 (no MessageBox!).
unsafe fn draw_animated_banner(hdc: HDC, state: &DialogState) {
    let pal = &state.palette;
    // Repaint clean card background behind the banner area first (zero flicker)
    FillRect(hdc, &BANNER_RECT, state.br_card);

    match &state.banner {
        BannerState::Idle { dot, text } => {
            let cx = BANNER_RECT.left + 12;
            let cy = (BANNER_RECT.top + BANNER_RECT.bottom) / 2;
            let pen = CreatePen(PS_SOLID as i32, 1, *dot);
            let br = CreateSolidBrush(*dot);
            let op = SelectObject(hdc, pen as _);
            let ob = SelectObject(hdc, br as _);
            Ellipse(hdc, cx - 4, cy - 4, cx + 4, cy + 4);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(br as _);
            DeleteObject(pen as _);

            let old_font = SelectObject(hdc, state.ui_font as _);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, pal.text_muted);
            let mut tr = RECT {
                left: BANNER_RECT.left + 26,
                top: BANNER_RECT.top,
                right: BANNER_RECT.right - 8,
                bottom: BANNER_RECT.bottom,
            };
            let wt = to_wide(text);
            DrawTextW(
                hdc,
                wt.as_ptr(),
                (wt.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old_font);
        }
        BannerState::Loading { text, started } => {
            let elapsed = started.elapsed().as_secs_f32();
            let pill = RECT {
                left: BANNER_RECT.left + 4,
                top: BANNER_RECT.top + 3,
                right: BANNER_RECT.right - 4,
                bottom: BANNER_RECT.bottom - 3,
            };
            let pen = CreatePen(PS_SOLID as i32, 1, pal.busy_border);
            let br = CreateSolidBrush(pal.busy_bg);
            let op = SelectObject(hdc, pen as _);
            let ob = SelectObject(hdc, br as _);
            RoundRect(hdc, pill.left, pill.top, pill.right, pill.bottom, 8, 8);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(br as _);
            DeleteObject(pen as _);

            // Smooth 8-dot rotating spinner
            let cx = (pill.left + 19) as f32;
            let cy = ((pill.top + pill.bottom) / 2) as f32;
            let phase = (elapsed * 9.0) as i32;
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::TAU / 8.0;
                let dx = cx + angle.cos() * 6.5;
                let dy = cy + angle.sin() * 6.5;
                let dist = ((i - phase).rem_euclid(8)) as f32;
                let alpha = 1.0 - (dist / 8.0);
                let col = lerp_color(pal.busy_bg, pal.busy_fg, 0.25 + 0.75 * alpha);
                let dp = CreatePen(PS_SOLID as i32, 1, col);
                let db = CreateSolidBrush(col);
                let p0 = SelectObject(hdc, dp as _);
                let b0 = SelectObject(hdc, db as _);
                let rad = if dist == 0.0 { 2 } else { 1 };
                Ellipse(
                    hdc,
                    dx.round() as i32 - rad,
                    dy.round() as i32 - rad,
                    dx.round() as i32 + rad + 1,
                    dy.round() as i32 + rad + 1,
                );
                SelectObject(hdc, b0);
                SelectObject(hdc, p0);
                DeleteObject(db as _);
                DeleteObject(dp as _);
            }

            // Subtle sweeping progress highlight bar along the bottom inside the pill
            let pill_w = (pill.right - pill.left - 16) as f32;
            let bar_w = 72.0f32;
            let pos = (elapsed * 0.95).fract();
            let bx1 = pill.left + 8 + ((pill_w - bar_w) * pos) as i32;
            let bar_r = RECT {
                left: bx1,
                top: pill.bottom - 3,
                right: (bx1 + bar_w as i32).min(pill.right - 8),
                bottom: pill.bottom - 1,
            };
            let bar_br = CreateSolidBrush(pal.busy_fg);
            FillRect(hdc, &bar_r, bar_br);
            DeleteObject(bar_br as _);

            let old_font = SelectObject(hdc, state.ui_font as _);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, pal.busy_fg);
            let mut tr = RECT {
                left: pill.left + 36,
                top: pill.top,
                right: pill.right - 10,
                bottom: pill.bottom - 1,
            };
            let wt = to_wide(text);
            DrawTextW(
                hdc,
                wt.as_ptr(),
                (wt.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old_font);
        }
        BannerState::Success { text, started } => {
            let elapsed = started.elapsed().as_secs_f32();
            // Fade smoothly back into card background between 4.0s and 4.6s
            let fade = if elapsed > 4.0 {
                ((elapsed - 4.0) / 0.6).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bg_col = lerp_color(pal.ok_bg, pal.card_bg, fade);
            let bd_col = lerp_color(pal.ok_border, pal.card_bg, fade);
            let fg_col = lerp_color(pal.ok_fg, pal.text_muted, fade);

            let pill = RECT {
                left: BANNER_RECT.left + 4,
                top: BANNER_RECT.top + 3,
                right: BANNER_RECT.right - 4,
                bottom: BANNER_RECT.bottom - 3,
            };
            let pen = CreatePen(PS_SOLID as i32, 1, bd_col);
            let br = CreateSolidBrush(bg_col);
            let op = SelectObject(hdc, pen as _);
            let ob = SelectObject(hdc, br as _);
            RoundRect(hdc, pill.left, pill.top, pill.right, pill.bottom, 8, 8);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(br as _);
            DeleteObject(pen as _);

            // Animated circle pop-in (0..0.18s) + progressive checkmark stroke draw (0.12..0.38s)
            let cx = pill.left + 19;
            let cy = (pill.top + pill.bottom) / 2;
            let pop = (elapsed / 0.18).clamp(0.0, 1.0);
            let rad = (8.0 * pop).round() as i32;
            let badge_col = lerp_color(COL_DOT_GREEN, pal.card_bg, fade * 0.6);
            if rad > 0 {
                let bp = CreatePen(PS_SOLID as i32, 1, badge_col);
                let bb = CreateSolidBrush(badge_col);
                let p0 = SelectObject(hdc, bp as _);
                let b0 = SelectObject(hdc, bb as _);
                Ellipse(hdc, cx - rad, cy - rad, cx + rad, cy + rad);
                SelectObject(hdc, b0);
                SelectObject(hdc, p0);
                DeleteObject(bb as _);
                DeleteObject(bp as _);
            }

            let ck_t = ((elapsed - 0.12) / 0.26).clamp(0.0, 1.0);
            if ck_t > 0.0 {
                let ck_col = lerp_color(rgb(255, 255, 255), pal.card_bg, fade * 0.7);
                let cp = CreatePen(PS_SOLID as i32, 2, ck_col);
                let p0 = SelectObject(hdc, cp as _);
                let s1 = (ck_t / 0.4).clamp(0.0, 1.0);
                let x0 = cx - 4;
                let y0 = cy;
                let x1 = x0 + (3.0 * s1).round() as i32;
                let y1 = y0 + (3.0 * s1).round() as i32;
                MoveToEx(hdc, x0, y0, ptr::null_mut());
                LineTo(hdc, x1, y1);
                if ck_t > 0.4 {
                    let s2 = ((ck_t - 0.4) / 0.6).clamp(0.0, 1.0);
                    let x2 = (cx - 1) + (5.5 * s2).round() as i32;
                    let y2 = (cy + 3) - (6.0 * s2).round() as i32;
                    LineTo(hdc, x2, y2);
                }
                SelectObject(hdc, p0);
                DeleteObject(cp as _);
            }

            let old_font = SelectObject(hdc, state.ui_font as _);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, fg_col);
            let mut tr = RECT {
                left: pill.left + 36,
                top: pill.top,
                right: pill.right - 10,
                bottom: pill.bottom,
            };
            let wt = to_wide(text);
            DrawTextW(
                hdc,
                wt.as_ptr(),
                (wt.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old_font);
        }
        BannerState::Error { text, started } => {
            let elapsed = started.elapsed().as_secs_f32();
            // Gentle damped horizontal shake over the first 0.28s
            let shake = if elapsed < 0.28 {
                let decay = 1.0 - (elapsed / 0.28);
                ((elapsed * 42.0).sin() * 4.5 * decay).round() as i32
            } else {
                0
            };

            let pill = RECT {
                left: BANNER_RECT.left + 4 + shake,
                top: BANNER_RECT.top + 3,
                right: BANNER_RECT.right - 4 + shake,
                bottom: BANNER_RECT.bottom - 3,
            };
            let pen = CreatePen(PS_SOLID as i32, 1, pal.err_border);
            let br = CreateSolidBrush(pal.err_bg);
            let op = SelectObject(hdc, pen as _);
            let ob = SelectObject(hdc, br as _);
            RoundRect(hdc, pill.left, pill.top, pill.right, pill.bottom, 8, 8);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(br as _);
            DeleteObject(pen as _);

            // Crisp red X badge
            let cx = pill.left + 19;
            let cy = (pill.top + pill.bottom) / 2;
            let bp = CreatePen(PS_SOLID as i32, 1, rgb(224, 78, 86));
            let bb = CreateSolidBrush(rgb(224, 78, 86));
            let p0 = SelectObject(hdc, bp as _);
            let b0 = SelectObject(hdc, bb as _);
            Ellipse(hdc, cx - 8, cy - 8, cx + 8, cy + 8);
            SelectObject(hdc, b0);
            SelectObject(hdc, p0);
            DeleteObject(bb as _);
            DeleteObject(bp as _);

            let xp = CreatePen(PS_SOLID as i32, 2, rgb(255, 255, 255));
            let p1 = SelectObject(hdc, xp as _);
            MoveToEx(hdc, cx - 3, cy - 3, ptr::null_mut());
            LineTo(hdc, cx + 4, cy + 4);
            MoveToEx(hdc, cx + 3, cy - 3, ptr::null_mut());
            LineTo(hdc, cx - 4, cy + 4);
            SelectObject(hdc, p1);
            DeleteObject(xp as _);

            let old_font = SelectObject(hdc, state.ui_font as _);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, pal.err_fg);
            let mut tr = RECT {
                left: pill.left + 36,
                top: pill.top,
                right: pill.right - 10,
                bottom: pill.bottom,
            };
            let wt = to_wide(text);
            DrawTextW(
                hdc,
                wt.as_ptr(),
                (wt.len() - 1) as i32,
                &mut tr,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old_font);
        }
    }
}

unsafe fn draw_selector_button(
    hdc: HDC,
    r: RECT,
    display_text: &str,
    is_placeholder: bool,
    is_hovered: bool,
    is_pressed: bool,
    state: &DialogState,
) {
    let pal = &state.palette;
    FillRect(hdc, &r, state.br_card);
    let fill_col = if is_pressed || is_hovered {
        pal.input_hover
    } else {
        pal.input_bg
    };
    let border_col = if is_hovered {
        pal.accent_border
    } else {
        pal.card_border
    };

    let pen = CreatePen(PS_SOLID as i32, 1, border_col);
    let br = CreateSolidBrush(fill_col);
    let old_pen = SelectObject(hdc, pen as _);
    let old_br = SelectObject(hdc, br as _);
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, 6, 6);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    DeleteObject(br as _);
    DeleteObject(pen as _);

    let wt = to_wide(display_text);
    let old_font = SelectObject(hdc, state.ui_font as _);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(
        hdc,
        if is_placeholder { pal.text_muted } else { pal.text },
    );
    let mut tr = RECT {
        left: r.left + 10,
        top: r.top,
        right: r.right - 28,
        bottom: r.bottom,
    };
    DrawTextW(
        hdc,
        wt.as_ptr(),
        (wt.len() - 1) as i32,
        &mut tr,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
    SelectObject(hdc, old_font);

    let cx = r.right - 15;
    let cy = r.top + (r.bottom - r.top) / 2 - 2;
    let chev_pen = CreatePen(PS_SOLID as i32, 2, pal.text_muted);
    let op = SelectObject(hdc, chev_pen as _);
    MoveToEx(hdc, cx - 4, cy, ptr::null_mut());
    LineTo(hdc, cx, cy + 4);
    LineTo(hdc, cx + 4, cy);
    SelectObject(hdc, op);
    DeleteObject(chev_pen as _);
}

unsafe fn draw_owner_button(dis: &DRAWITEMSTRUCT, state: &DialogState) {
    let hdc = dis.hDC;
    let r = dis.rcItem;
    let id = dis.CtlID as i32;
    let pal = &state.palette;
    let is_hovered = dis.hwndItem == state.hovered_hwnd;
    let is_pressed = (dis.itemState & ODS_SELECTED) != 0;
    let is_disabled = (dis.itemState & ODS_DISABLED) != 0;

    if id == ID_CHK_ENABLED {
        FillRect(hdc, &r, state.br_card);
        let box_size = 16;
        let bx = r.left + 1;
        let by = r.top + ((r.bottom - r.top) - box_size) / 2;

        let (fill_col, border_col) = if state.enabled_checked {
            (
                if is_hovered { pal.accent_hover } else { pal.accent },
                pal.accent_border,
            )
        } else {
            (
                pal.input_bg,
                if is_hovered { pal.accent_border } else { pal.checkbox_border },
            )
        };
        let pen = CreatePen(PS_SOLID as i32, 1, border_col);
        let br = CreateSolidBrush(fill_col);
        let old_pen = SelectObject(hdc, pen as _);
        let old_br = SelectObject(hdc, br as _);
        RoundRect(hdc, bx, by, bx + box_size, by + box_size, 4, 4);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
        DeleteObject(br as _);
        DeleteObject(pen as _);

        if state.enabled_checked {
            let ck_pen = CreatePen(PS_SOLID as i32, 2, rgb(255, 255, 255));
            let op = SelectObject(hdc, ck_pen as _);
            MoveToEx(hdc, bx + 3, by + 8, ptr::null_mut());
            LineTo(hdc, bx + 6, by + 12);
            LineTo(hdc, bx + 13, by + 4);
            SelectObject(hdc, op);
            DeleteObject(ck_pen as _);
        }

        let label = get_window_text(dis.hwndItem);
        let wl = to_wide(&label);
        let old_font = SelectObject(hdc, state.ui_font as _);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, pal.text);
        let mut tr = RECT {
            left: bx + box_size + 9,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        DrawTextW(
            hdc,
            wl.as_ptr(),
            (wl.len() - 1) as i32,
            &mut tr,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        SelectObject(hdc, old_font);
        return;
    }

    if id == ID_BTN_IFACE {
        let display = if state.selected_iface.is_empty() {
            "自动（默认系统网卡）"
        } else {
            &state.selected_iface
        };
        draw_selector_button(hdc, r, display, false, is_hovered, is_pressed, state);
        return;
    }

    if id == ID_BTN_NODE {
        let (display, placeholder) = match state.selected_node_obj() {
            Some(n) => (format!("{}  [{}]", n.name, n.proxy_type), false),
            None => ("请先在上方填入订阅链接并点「更新」".to_string(), true),
        };
        draw_selector_button(hdc, r, &display, placeholder, is_hovered, is_pressed, state);
        return;
    }

    let is_primary = id == ID_BTN_OK;
    let parent_bg = if id == ID_BTN_FETCH {
        state.br_card
    } else {
        state.br_bg
    };
    FillRect(hdc, &r, parent_bg);

    let (fill_col, border_col, text_col) = if is_disabled {
        (pal.disabled_bg, pal.card_border, pal.text_muted)
    } else if is_primary {
        (
            if is_pressed {
                pal.accent_pressed
            } else if is_hovered {
                pal.accent_hover
            } else {
                pal.accent
            },
            pal.accent_border,
            rgb(255, 255, 255),
        )
    } else {
        (
            if is_pressed {
                pal.btn_pressed
            } else if is_hovered {
                pal.btn_hover
            } else {
                pal.btn_bg
            },
            pal.btn_border,
            pal.text,
        )
    };

    let pen = CreatePen(PS_SOLID as i32, 1, border_col);
    let br = CreateSolidBrush(fill_col);
    let old_pen = SelectObject(hdc, pen as _);
    let old_br = SelectObject(hdc, br as _);
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, 6, 6);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    DeleteObject(br as _);
    DeleteObject(pen as _);

    let text = get_window_text(dis.hwndItem);
    let wt = to_wide(&text);
    let old_font = SelectObject(hdc, state.ui_font as _);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, text_col);
    let mut tr = r;
    DrawTextW(
        hdc,
        wt.as_ptr(),
        (wt.len() - 1) as i32,
        &mut tr,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
    );
    SelectObject(hdc, old_font);
}

unsafe fn open_interface_menu(hwnd: HWND, state: &mut DialogState) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    let auto_flags = MF_STRING | if state.selected_iface.is_empty() { MF_CHECKED } else { 0 };
    let w_auto = to_wide("自动（默认系统网卡）");
    AppendMenuW(menu, auto_flags, 1, w_auto.as_ptr());

    for (idx, nic) in state.iface_options.iter().enumerate() {
        let flags = MF_STRING | if state.selected_iface == *nic { MF_CHECKED } else { 0 };
        let wn = to_wide(nic);
        AppendMenuW(menu, flags, idx + 2, wn.as_ptr());
    }

    let mut btn_rect: RECT = std::mem::zeroed();
    GetWindowRect(state.btn_iface, &mut btn_rect);
    let picked = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
        btn_rect.left,
        btn_rect.bottom + 2,
        0,
        hwnd,
        ptr::null(),
    );
    DestroyMenu(menu);

    if picked == 1 {
        state.selected_iface.clear();
        InvalidateRect(state.btn_iface, ptr::null(), 0);
    } else if picked >= 2 {
        let idx = (picked - 2) as usize;
        if let Some(nic) = state.iface_options.get(idx) {
            state.selected_iface = nic.clone();
            InvalidateRect(state.btn_iface, ptr::null(), 0);
        }
    }
}

unsafe fn open_node_menu(hwnd: HWND, state: &mut DialogState) {
    if state.nodes.is_empty() {
        state.set_banner_error(hwnd, "暂无节点，请先在上方填入订阅链接并点「更新」");
        return;
    }

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    let current_name = state
        .selected_node_obj()
        .map(|n| n.name.as_str())
        .unwrap_or("");

    for (idx, node) in state.nodes.iter().enumerate() {
        let flags = MF_STRING | if node.name == current_name { MF_CHECKED } else { 0 };
        let safe_name = node.name.replace('&', "&&");
        let label = format!("{safe_name}   [{}]", node.proxy_type);
        let wl = to_wide(&label);
        AppendMenuW(menu, flags, idx + 1, wl.as_ptr());
    }

    let mut btn_rect: RECT = std::mem::zeroed();
    GetWindowRect(state.btn_node, &mut btn_rect);
    let picked = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
        btn_rect.left,
        btn_rect.bottom + 2,
        0,
        hwnd,
        ptr::null(),
    );
    DestroyMenu(menu);

    if picked >= 1 {
        let idx = (picked - 1) as usize;
        if let Some(node) = state.nodes.get(idx) {
            state.selected_node = node.name.clone();
            InvalidateRect(state.btn_node, ptr::null(), 0);
        }
    }
}

unsafe extern "system" fn dialog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;

    match msg {
        WM_TIMER if !state_ptr.is_null() && wparam == TIMER_ANIM => {
            let state = &mut *state_ptr;
            let done = match &state.banner {
                BannerState::Idle { .. } => true,
                BannerState::Loading { .. } => false,
                BannerState::Success { started, .. } => started.elapsed().as_secs_f32() >= 4.6,
                BannerState::Error { started, .. } => {
                    // Stop ticking once shake finishes; keep error pill visible until next action!
                    if started.elapsed().as_secs_f32() >= 0.32 {
                        state.stop_anim_timer(hwnd);
                        InvalidateRect(hwnd, &BANNER_RECT, 0);
                    }
                    false
                }
            };
            if done {
                state.set_banner_idle(hwnd);
            } else {
                InvalidateRect(hwnd, &BANNER_RECT, 0);
            }
            return 0;
        }
        WM_PAINT if !state_ptr.is_null() => {
            let state = &*state_ptr;
            let pal = &state.palette;
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);

            // Fast path: if only the animated banner invalidated, redraw just the banner!
            let only_banner = ps.rcPaint.left >= BANNER_RECT.left
                && ps.rcPaint.top >= BANNER_RECT.top
                && ps.rcPaint.right <= BANNER_RECT.right
                && ps.rcPaint.bottom <= BANNER_RECT.bottom;
            if only_banner {
                draw_animated_banner(hdc, state);
                EndPaint(hwnd, &ps);
                return 0;
            }

            FillRect(hdc, &ps.rcPaint, state.br_bg);

            // Card 1: Basic settings
            draw_rounded_card(
                hdc,
                RECT {
                    left: 16,
                    top: 14,
                    right: 548,
                    bottom: 172,
                },
                "基本设置",
                state.title_font,
                pal,
            );

            let old_font = SelectObject(hdc, state.ui_font as _);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, pal.text_muted);
            let target_display = if state.obs_target_url.is_empty() {
                "未检测到 RTMP 地址（请先在 OBS「设置 -> 直播」配置）".to_string()
            } else {
                format!("{}（来自 OBS 设置）", state.obs_target_url)
            };
            let wt = to_wide(&target_display);
            let mut ur = RECT {
                left: 118,
                top: 84,
                right: 534,
                bottom: 110,
            };
            DrawTextW(
                hdc,
                wt.as_ptr(),
                (wt.len() - 1) as i32,
                &mut ur,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old_font);

            // Card 2: Subscription & node selection + animated inline status banner
            draw_rounded_card(
                hdc,
                RECT {
                    left: 16,
                    top: 186,
                    right: 548,
                    bottom: 356,
                },
                "订阅与节点",
                state.title_font,
                pal,
            );

            draw_input_frame(hdc, 121, 229, 326, 24, pal);
            draw_animated_banner(hdc, state);

            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_CTLCOLORSTATIC if !state_ptr.is_null() => {
            let state = &*state_ptr;
            let pal = &state.palette;
            let hdc = wparam as HDC;
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, pal.text);
            SetBkColor(hdc, pal.card_bg);
            return state.br_card as LRESULT;
        }
        WM_CTLCOLORBTN if !state_ptr.is_null() => {
            let state = &*state_ptr;
            return state.br_bg as LRESULT;
        }
        WM_CTLCOLOREDIT if !state_ptr.is_null() => {
            let state = &*state_ptr;
            let pal = &state.palette;
            let hdc = wparam as HDC;
            SetTextColor(hdc, pal.text);
            SetBkColor(hdc, pal.input_bg);
            return state.br_input as LRESULT;
        }
        WM_DRAWITEM if !state_ptr.is_null() => {
            let state = &*state_ptr;
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            draw_owner_button(dis, state);
            return 1;
        }
        WM_COMMAND if !state_ptr.is_null() => {
            let state = &mut *state_ptr;
            let ctrl_id = (wparam & 0xFFFF) as i32;

            match ctrl_id {
                ID_CHK_ENABLED => {
                    state.enabled_checked = !state.enabled_checked;
                    InvalidateRect(state.chk_enabled, ptr::null(), 1);
                    if !state.busy_fetching && !state.busy_testing {
                        state.set_banner_idle(hwnd);
                    }
                    return 0;
                }
                ID_BTN_IFACE => {
                    open_interface_menu(hwnd, state);
                    return 0;
                }
                ID_BTN_FETCH => {
                    if state.busy_fetching || state.busy_testing {
                        return 0;
                    }
                    let input = get_window_text(state.edit_sub).trim().to_string();
                    if input.is_empty() {
                        state.set_banner_error(hwnd, "请先粘贴 Clash / mihomo 订阅链接");
                        return 0;
                    }
                    state.busy_fetching = true;
                    EnableWindow(state.btn_fetch, 0);
                    EnableWindow(state.btn_test, 0);
                    state.set_banner_loading(hwnd, "正在拉取订阅并解析节点...");

                    let hwnd_raw = hwnd as usize;
                    thread::spawn(move || {
                        let res = config::fetch_or_parse_subscription(&input);
                        let boxed = Box::into_raw(Box::new(res));
                        PostMessageW(hwnd_raw as HWND, WM_APP_FETCH_DONE, 0, boxed as LPARAM);
                    });
                    return 0;
                }
                ID_BTN_NODE => {
                    open_node_menu(hwnd, state);
                    return 0;
                }
                ID_BTN_TEST => {
                    if state.busy_testing || state.busy_fetching {
                        return 0;
                    }
                    let Some(active) = state.selected_node_obj().cloned() else {
                        state.set_banner_error(hwnd, "尚未选择节点，请先点击「更新」拉取订阅");
                        return 0;
                    };
                    let target_url = if !state.obs_target_url.is_empty() {
                        state.obs_target_url.clone()
                    } else {
                        "rtmps://ingest.global-contribute.live-video.net/app".to_string()
                    };
                    if let Err(e) = config::parse_rtmp_url(&target_url) {
                        state.set_banner_error(hwnd, &format!("OBS 推流地址非 RTMP：{e}"));
                        return 0;
                    }

                    let test_cfg = PluginConfig {
                        enabled: true,
                        local_port: state.local_port,
                        target_url,
                        mihomo_path: String::new(),
                        interface_name: state.selected_iface.clone(),
                        subscription_url: String::new(),
                        selected_node: active.name.clone(),
                        nodes: vec![active.clone()],
                        node_yaml: active.raw_yaml,
                    };

                    state.busy_testing = true;
                    EnableWindow(state.btn_test, 0);
                    EnableWindow(state.btn_fetch, 0);
                    state.set_banner_loading(hwnd, "正在测试节点连通性与 RTMP 握手...");

                    let hwnd_raw = hwnd as usize;
                    thread::spawn(move || {
                        let res = rtmp_bridge::test_node_connectivity(&test_cfg);
                        let boxed = Box::into_raw(Box::new(res));
                        PostMessageW(hwnd_raw as HWND, WM_APP_TEST_DONE, 0, boxed as LPARAM);
                    });
                    return 0;
                }
                ID_BTN_OK => {
                    if state.busy_fetching || state.busy_testing {
                        return 0;
                    }
                    if obs_ffi::is_streaming_active() {
                        state.set_banner_error(hwnd, "当前正在推流中，请先停止推流再保存");
                        return 0;
                    }
                    match state.build_current_config() {
                        Ok(cfg) => {
                            if let Err(e) = config::save_config(&cfg) {
                                state.set_banner_error(hwnd, &e);
                                return 0;
                            }
                            let restart_err = state
                                .controller
                                .lock()
                                .ok()
                                .and_then(|mut ctrl| ctrl.start_or_restart(cfg).err());
                            if let Some(e) = restart_err {
                                state.set_banner_error(hwnd, &e);
                                return 0;
                            }
                            PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        }
                        Err(e) => state.set_banner_error(hwnd, &e),
                    }
                    return 0;
                }
                ID_BTN_CANCEL => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    return 0;
                }
                _ => {}
            }
        }
        WM_APP_FETCH_DONE if !state_ptr.is_null() => {
            let state = &mut *state_ptr;
            state.busy_fetching = false;
            EnableWindow(state.btn_fetch, 1);
            EnableWindow(state.btn_test, 1);
            let res = Box::from_raw(lparam as *mut Result<Vec<StoredNode>, String>);
            match *res {
                Ok(new_nodes) => {
                    let count = new_nodes.len();
                    let keep = new_nodes.iter().any(|n| n.name == state.selected_node);
                    if !keep {
                        state.selected_node = new_nodes
                            .first()
                            .map(|n| n.name.clone())
                            .unwrap_or_default();
                    }
                    state.nodes = new_nodes;
                    InvalidateRect(state.btn_node, ptr::null(), 0);
                    state.set_banner_success(hwnd, &format!("订阅更新成功，已加载 {count} 个节点"));
                }
                Err(err_msg) => {
                    state.set_banner_error(hwnd, &err_msg);
                }
            }
            return 0;
        }
        WM_APP_TEST_DONE if !state_ptr.is_null() => {
            let state = &mut *state_ptr;
            state.busy_testing = false;
            EnableWindow(state.btn_test, 1);
            EnableWindow(state.btn_fetch, 1);
            let res = Box::from_raw(lparam as *mut Result<String, String>);
            match *res {
                Ok(ok_msg) => state.set_banner_success(hwnd, &ok_msg),
                Err(err_msg) => state.set_banner_error(hwnd, &err_msg),
            }
            return 0;
        }
        WM_CLOSE => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                if state.busy_fetching || state.busy_testing {
                    return 0;
                }
                state.stop_anim_timer(hwnd);
                if !state.owner.is_null() {
                    EnableWindow(state.owner, 1);
                    SetForegroundWindow(state.owner);
                }
            }
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            if !state_ptr.is_null() {
                let state = &mut *state_ptr;
                state.stop_anim_timer(hwnd);
                state.closed = true;
                let objs: [*mut std::ffi::c_void; 5] = [
                    state.ui_font,
                    state.title_font,
                    state.br_bg,
                    state.br_card,
                    state.br_input,
                ];
                for obj in objs {
                    if !obj.is_null() {
                        DeleteObject(obj);
                    }
                }
            }
            return 0;
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn make_font(name: &str, height: i32, weight: u32) -> HFONT {
    let wname = to_wide(name);
    let f = CreateFontW(
        height,
        0,
        0,
        0,
        weight as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        wname.as_ptr(),
    );
    if f.is_null() {
        GetStockObject(DEFAULT_GUI_FONT) as HFONT
    } else {
        f
    }
}

unsafe fn set_font(hwnd: HWND, font: HFONT) {
    SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
}

unsafe fn create_ctrl(
    class: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: HWND,
    id: i32,
    font: HFONT,
) -> HWND {
    let wc = to_wide(class);
    let wt = to_wide(text);
    let ctrl = CreateWindowExW(
        ex_style,
        wc.as_ptr(),
        wt.as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x,
        y,
        w,
        h,
        parent,
        id as isize as HMENU,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    set_font(ctrl, font);
    ctrl
}

/// Opens the sleek, zero-popup, auto-themed subscription + node picker dialog.
pub fn open_settings_dialog(controller: Arc<Mutex<BridgeController>>) {
    unsafe {
        if !obs_ffi::is_streaming_active() {
            obs_ffi::restore_original_service();
        }

        let pal = current_palette();
        let hinst = GetModuleHandleW(ptr::null());
        let class_name = to_wide("ObsMihomoProxyAnimatedWnd");
        let br_bg = CreateSolidBrush(pal.bg);
        let br_card = CreateSolidBrush(pal.card_bg);
        let br_input = CreateSolidBrush(pal.input_bg);

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(dialog_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let owner = obs_ffi::get_main_window_handle() as HWND;
        let win_w = 580;
        let win_h = 450;
        let (x, y) = if !owner.is_null() {
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(owner, &mut r) != 0 {
                let ox = r.left + ((r.right - r.left) - win_w) / 2;
                let oy = r.top + ((r.bottom - r.top) - win_h) / 2;
                (ox.max(20), oy.max(20))
            } else {
                (CW_USEDEFAULT, CW_USEDEFAULT)
            }
        } else {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            (((sw - win_w) / 2).max(20), ((sh - win_h) / 2).max(20))
        };

        let title = to_wide("代理推流设置");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            win_w,
            win_h,
            owner,
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );
        if hwnd.is_null() {
            DeleteObject(br_bg as _);
            DeleteObject(br_card as _);
            DeleteObject(br_input as _);
            obs_ffi::log_error("创建设置窗口失败");
            return;
        }

        let dark_val: i32 = if pal.is_dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let caption_col: u32 = pal.caption_bg;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &caption_col as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let text_col: u32 = pal.text;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            &text_col as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        if !owner.is_null() {
            let small_ico = SendMessageW(owner, WM_GETICON, ICON_SMALL as WPARAM, 0);
            if small_ico != 0 {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, small_ico);
            }
            let big_ico = SendMessageW(owner, WM_GETICON, ICON_BIG as WPARAM, 0);
            if big_ico != 0 {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big_ico);
            }
        }

        let ui_font = make_font("Microsoft YaHei UI", -14, FW_NORMAL);
        let title_font = make_font("Microsoft YaHei UI", -15, FW_SEMIBOLD);

        let mut cfg = controller
            .lock()
            .map(|c| c.get_config())
            .unwrap_or_default();

        if cfg.nodes.is_empty() && !cfg.node_yaml.trim().is_empty() {
            if let Ok(parsed) = config::parse_nodes_from_yaml(&cfg.node_yaml) {
                cfg.selected_node = parsed.first().map(|n| n.name.clone()).unwrap_or_default();
                cfg.nodes = parsed;
            }
        }

        let obs_target_url = obs_ffi::read_obs_stream_target()
            .map(|t| t.server_url)
            .unwrap_or_default();
        let iface_options = list_physical_interfaces();

        // === Card 1: Basic Settings ===
        let chk_enabled = create_ctrl(
            "BUTTON",
            "开启独占代理推流",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            118,
            48,
            260,
            24,
            hwnd,
            ID_CHK_ENABLED,
            ui_font,
        );

        create_ctrl("STATIC", "当前推流", SS_RIGHT, 0, 28, 87, 80, 20, hwnd, 0, ui_font);
        create_ctrl("STATIC", "出口网卡", SS_RIGHT, 0, 28, 129, 80, 20, hwnd, 0, ui_font);

        let btn_iface = create_ctrl(
            "BUTTON",
            "",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            118,
            123,
            412,
            30,
            hwnd,
            ID_BTN_IFACE,
            ui_font,
        );

        // === Card 2: Subscription & Node Selector ===
        create_ctrl("STATIC", "订阅地址", SS_RIGHT, 0, 28, 231, 80, 20, hwnd, 0, ui_font);
        let edit_sub = create_ctrl(
            "EDIT",
            &cfg.subscription_url,
            ES_AUTOHSCROLL as u32 | WS_TABSTOP,
            0,
            121,
            229,
            326,
            24,
            hwnd,
            ID_EDIT_SUB,
            ui_font,
        );
        SendMessageW(
            edit_sub,
            EM_SETMARGINS,
            (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM,
            ((6usize << 16) | 6usize) as LPARAM,
        );

        let btn_fetch = create_ctrl(
            "BUTTON",
            "更新",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            460,
            226,
            70,
            30,
            hwnd,
            ID_BTN_FETCH,
            ui_font,
        );

        create_ctrl("STATIC", "选择节点", SS_RIGHT, 0, 28, 273, 80, 20, hwnd, 0, ui_font);
        let btn_node = create_ctrl(
            "BUTTON",
            "",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            118,
            267,
            412,
            30,
            hwnd,
            ID_BTN_NODE,
            ui_font,
        );

        // === Footer: 3 clean buttons ===
        let btn_test = create_ctrl(
            "BUTTON",
            "测试连接",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            16,
            370,
            96,
            32,
            hwnd,
            ID_BTN_TEST,
            ui_font,
        );
        let btn_ok = create_ctrl(
            "BUTTON",
            "确定",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            378,
            370,
            80,
            32,
            hwnd,
            ID_BTN_OK,
            ui_font,
        );
        let btn_cancel = create_ctrl(
            "BUTTON",
            "取消",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            0,
            468,
            370,
            80,
            32,
            hwnd,
            ID_BTN_CANCEL,
            ui_font,
        );

        let mut state = Box::new(DialogState {
            controller,
            owner,
            palette: pal,
            local_port: cfg.local_port,
            closed: false,
            busy_testing: false,
            busy_fetching: false,
            timer_running: false,
            enabled_checked: cfg.enabled,
            selected_iface: cfg.interface_name,
            iface_options,
            nodes: cfg.nodes,
            selected_node: cfg.selected_node,
            obs_target_url,
            hovered_hwnd: ptr::null_mut(),
            banner: BannerState::Idle {
                dot: COL_DOT_GRAY,
                text: String::new(),
            },
            ui_font,
            title_font,
            br_bg,
            br_card,
            br_input,
            chk_enabled,
            btn_iface,
            edit_sub,
            btn_fetch,
            btn_node,
            btn_test,
            btn_ok,
            btn_cancel,
        });
        state.banner = state.compute_idle_banner();

        let state_ptr: *mut DialogState = &mut *state;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        if !owner.is_null() {
            EnableWindow(owner, 0);
        }
        ShowWindow(hwnd, SW_SHOW);

        let mut msg: MSG = std::mem::zeroed();
        while !state.closed {
            let ret = GetMessageW(&mut msg, ptr::null_mut(), 0, 0);
            if ret <= 0 {
                break;
            }
            if msg.message == WM_MOUSEMOVE {
                let next_hover = if state.is_interactive_ctrl(msg.hwnd) {
                    msg.hwnd
                } else {
                    ptr::null_mut()
                };
                if next_hover != state.hovered_hwnd {
                    let prev = state.hovered_hwnd;
                    state.hovered_hwnd = next_hover;
                    if !prev.is_null() {
                        InvalidateRect(prev, ptr::null(), 0);
                    }
                    if !next_hover.is_null() {
                        InvalidateRect(next_hover, ptr::null(), 0);
                    }
                }
            }
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if !owner.is_null() {
            EnableWindow(owner, 1);
        }
    }
}
