use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

use crate::config::{self, ParsedNodeSummary, PluginConfig};
use crate::obs_ffi;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static WORK_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn random_hex(byte_len: usize) -> String {
    let mut buf = vec![0u8; byte_len];
    let _ = getrandom::getrandom(&mut buf);
    let mut out = String::with_capacity(byte_len * 2);
    for b in buf {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn pick_ephemeral_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法分配随机本地 SOCKS5 端口: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("读取本地端口失败: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// Returns the directory containing this plugin DLL (via standard GetModuleHandleExW).
pub fn current_dll_dir() -> Option<PathBuf> {
    unsafe {
        let mut hmod = std::ptr::null_mut();
        let ok = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            current_dll_dir as *const u16,
            &mut hmod,
        );
        if ok == 0 || hmod.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let len = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..len]);
        Path::new(&s).parent().map(|p| p.to_path_buf())
    }
}

pub fn resolve_mihomo_exe(configured_path: &str) -> Result<PathBuf, String> {
    let trimmed = configured_path.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("指定的 mihomo.exe 不存在：{}", p.display()));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dll_dir) = current_dll_dir() {
        candidates.push(dll_dir.join("mihomo.exe"));
        candidates.push(dll_dir.join("mihomo-windows-amd64.exe"));
    }
    if let Some(cfg_dir) = config::config_file_path().parent() {
        candidates.push(cfg_dir.join("mihomo.exe"));
    }

    for c in &candidates {
        if c.is_file() {
            return Ok(c.clone());
        }
    }

    // Fallback: search PATH
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let p = dir.join("mihomo.exe");
            if p.is_file() {
                return Ok(p);
            }
        }
    }

    let searched = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n  - ");
    Err(format!(
        "未找到 mihomo.exe，请在插件设置中指定官方原版 mihomo.exe 路径，或将其放到：\n  - {searched}"
    ))
}

struct JobGuard(HANDLE);

impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

unsafe impl Send for JobGuard {}
unsafe impl Sync for JobGuard {}

fn attach_kill_on_close_job(child: &Child) -> Option<JobGuard> {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return None;
        }
        let assigned = AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
        if assigned == 0 {
            CloseHandle(job);
            return None;
        }
        Some(JobGuard(job))
    }
}

pub struct MihomoProcess {
    child: Child,
    _job: Option<JobGuard>,
    work_dir: PathBuf,
    pub socks_addr: SocketAddr,
    pub socks_user: String,
    pub socks_pass: String,
    pub summary: ParsedNodeSummary,
    logs: Arc<Mutex<Vec<String>>>,
}

impl MihomoProcess {
    pub fn start(cfg: &PluginConfig) -> Result<Self, String> {
        let exe_path = resolve_mihomo_exe(&cfg.mihomo_path)?;
        let socks_port = pick_ephemeral_loopback_port()?;
        let socks_user = random_hex(12);
        let socks_pass = random_hex(16);

        let active_yaml = cfg
            .active_node_yaml()
            .ok_or_else(|| "尚未选择代理节点，请在「工具 -> 代理推流设置」中拉取订阅并选择节点。".to_string())?;
        let summary = config::build_mihomo_config_yaml(
            active_yaml,
            socks_port,
            &socks_user,
            &socks_pass,
            &cfg.interface_name,
        )?;

        let pid = unsafe { GetCurrentProcessId() };
        let seq = WORK_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let work_dir = std::env::temp_dir().join(format!("obs-mihomo-proxy-{pid}-{seq}"));
        fs::create_dir_all(&work_dir).map_err(|e| format!("创建临时运行目录失败: {e}"))?;
        let config_path = work_dir.join("config.yaml");
        fs::write(&config_path, &summary.mihomo_config_yaml)
            .map_err(|e| format!("写入临时 mihomo 配置失败: {e}"))?;

        obs_ffi::log_info(&format!(
            "启动独占 mihomo ({}) -> 节点 [{}] ({} @ {}), 本地端口 127.0.0.1:{}",
            exe_path.display(),
            summary.display_name,
            summary.proxy_type,
            summary.server,
            socks_port
        ));

        let mut child = Command::new(&exe_path)
            .arg("-d")
            .arg(&work_dir)
            .arg("-f")
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| {
                let _ = fs::remove_dir_all(&work_dir);
                format!("启动 mihomo.exe 失败 ({}): {e}", exe_path.display())
            })?;

        let job = attach_kill_on_close_job(&child);
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        if let Some(stdout) = child.stdout.take() {
            let logs_clone = Arc::clone(&logs);
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    obs_ffi::log_info(&format!("[mihomo] {line}"));
                    if let Ok(mut guard) = logs_clone.lock() {
                        if guard.len() >= 40 {
                            guard.remove(0);
                        }
                        guard.push(line);
                    }
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let logs_clone = Arc::clone(&logs);
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    obs_ffi::log_warn(&format!("[mihomo-err] {line}"));
                    if let Ok(mut guard) = logs_clone.lock() {
                        if guard.len() >= 40 {
                            guard.remove(0);
                        }
                        guard.push(line);
                    }
                }
            });
        }

        let socks_addr: SocketAddr = format!("127.0.0.1:{socks_port}").parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);

        loop {
            if let Ok(Some(status)) = child.try_wait() {
                thread::sleep(Duration::from_millis(60));
                let tail = logs
                    .lock()
                    .map(|g| g.join("\n"))
                    .unwrap_or_default();
                let _ = fs::remove_dir_all(&work_dir);
                return Err(format!(
                    "mihomo.exe 启动后立即退出（退出码: {status}）。\n请检查 YAML 节点段或 mihomo 版本是否支持该协议：\n{tail}"
                ));
            }

            if TcpStream::connect_timeout(&socks_addr, Duration::from_millis(120)).is_ok() {
                break;
            }

            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let tail = logs
                    .lock()
                    .map(|g| g.join("\n"))
                    .unwrap_or_default();
                let _ = fs::remove_dir_all(&work_dir);
                return Err(format!(
                    "等待 mihomo 本地 SOCKS5 端口就绪超时（6 秒）。\n最近日志：\n{tail}"
                ));
            }
            thread::sleep(Duration::from_millis(40));
        }

        Ok(Self {
            child,
            _job: job,
            work_dir,
            socks_addr,
            socks_user,
            socks_pass,
            summary,
            logs,
        })
    }

    pub fn recent_logs(&self) -> String {
        self.logs
            .lock()
            .map(|g| g.join("\n"))
            .unwrap_or_default()
    }
}

impl Drop for MihomoProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.work_dir);
        obs_ffi::log_info("已停止独占 mihomo 进程并清理临时配置");
    }
}
