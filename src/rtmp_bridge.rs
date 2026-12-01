use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use native_tls::{TlsConnector, TlsStream};
use socket2::SockRef;
use windows_sys::Win32::Networking::WinSock::{
    WSAPoll, POLLRDNORM, POLLWRNORM, SOCKET, WSAPOLLFD,
};

use crate::config::{self, ParsedRtmpUrl, PluginConfig};
use crate::mihomo::MihomoProcess;
use crate::obs_ffi;
use crate::socks5;

#[derive(Debug, Clone)]
pub struct BridgeStatus {
    pub listening: bool,
    pub listen_port: u16,
    pub streaming: bool,
    pub state_text: String,
    pub bytes_sent: u64,
    pub last_error: Option<String>,
}

impl Default for BridgeStatus {
    fn default() -> Self {
        Self {
            listening: false,
            listen_port: 19350,
            streaming: false,
            state_text: "未启动".to_string(),
            bytes_sent: 0,
            last_error: None,
        }
    }
}

pub struct BridgeController {
    config: Arc<Mutex<PluginConfig>>,
    status: Arc<Mutex<BridgeStatus>>,
    bytes_sent: Arc<AtomicU64>,
    stop_flag: Arc<AtomicBool>,
    session_stop: Arc<AtomicBool>,
    listener_thread: Option<JoinHandle<()>>,
}

impl BridgeController {
    pub fn new(initial: PluginConfig) -> Self {
        let listen_port = initial.local_port;
        Self {
            config: Arc::new(Mutex::new(initial)),
            status: Arc::new(Mutex::new(BridgeStatus {
                listen_port,
                ..Default::default()
            })),
            bytes_sent: Arc::new(AtomicU64::new(0)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            session_stop: Arc::new(AtomicBool::new(false)),
            listener_thread: None,
        }
    }

    pub fn get_config(&self) -> PluginConfig {
        self.config.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_runtime_target_url(&self, url: String) {
        if let Ok(mut g) = self.config.lock() {
            g.target_url = url;
        }
    }

    pub fn get_status(&self) -> BridgeStatus {
        let mut st = self.status.lock().map(|g| g.clone()).unwrap_or_default();
        st.bytes_sent = self.bytes_sent.load(Ordering::Relaxed);
        st
    }

    pub fn start_or_restart(&mut self, new_cfg: PluginConfig) -> Result<(), String> {
        let enabled = new_cfg.enabled;
        let port = new_cfg.local_port;
        if let Ok(mut g) = self.config.lock() {
            *g = new_cfg;
        }
        self.stop_listener();

        if !enabled {
            if let Ok(mut st) = self.status.lock() {
                st.listening = false;
                st.streaming = false;
                st.listen_port = port;
                st.state_text = "代理桥已关闭".to_string();
                st.last_error = None;
            }
            return Ok(());
        }

        let bind_addr = format!("127.0.0.1:{port}");
        let listener = TcpListener::bind(&bind_addr)
            .map_err(|e| format!("无法监听本地回环端口 {bind_addr}（可能被占用）: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("设置监听套接字非阻塞失败: {e}"))?;

        self.stop_flag.store(false, Ordering::SeqCst);
        self.session_stop.store(false, Ordering::SeqCst);

        if let Ok(mut st) = self.status.lock() {
            st.listening = true;
            st.streaming = false;
            st.listen_port = port;
            st.state_text = format!("待命中（127.0.0.1:{port}，OBS 开播时自动拉起独占 mihomo）");
            st.last_error = None;
        }

        let cfg_arc = Arc::clone(&self.config);
        let status_arc = Arc::clone(&self.status);
        let bytes_arc = Arc::clone(&self.bytes_sent);
        let stop_arc = Arc::clone(&self.stop_flag);
        let sess_stop_arc = Arc::clone(&self.session_stop);

        obs_ffi::log_info(&format!("本地独占 RTMP 桥已就绪，监听 127.0.0.1:{port}"));

        let handle = thread::spawn(move || {
            let mut active_session: Option<JoinHandle<()>> = None;

            while !stop_arc.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((obs_stream, peer)) => {
                        // Only accept loopback connections.
                        if !peer.ip().is_loopback() {
                            obs_ffi::log_warn(&format!("拒绝非回环连接: {peer}"));
                            continue;
                        }

                        // Ensure any previous session is finished before spawning a new mihomo.
                        if let Some(prev) = active_session.take() {
                            sess_stop_arc.store(true, Ordering::SeqCst);
                            let _ = prev.join();
                        }
                        sess_stop_arc.store(false, Ordering::SeqCst);

                        let cfg_snap = cfg_arc.lock().map(|g| g.clone()).unwrap_or_default();
                        let st_clone = Arc::clone(&status_arc);
                        let b_clone = Arc::clone(&bytes_arc);
                        let s_stop = Arc::clone(&sess_stop_arc);
                        let g_stop = Arc::clone(&stop_arc);

                        active_session = Some(thread::spawn(move || {
                            run_stream_session(
                                obs_stream, &cfg_snap, &st_clone, &b_clone, &s_stop, &g_stop,
                            );
                        }));
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(e) => {
                        obs_ffi::log_error(&format!("本地监听异常: {e}"));
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            }

            if let Some(prev) = active_session.take() {
                sess_stop_arc.store(true, Ordering::SeqCst);
                let _ = prev.join();
            }
        });

        self.listener_thread = Some(handle);
        Ok(())
    }

    pub fn signal_stop_active_session(&self) {
        self.session_stop.store(true, Ordering::SeqCst);
    }

    pub fn stop_listener(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.session_stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.listener_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for BridgeController {
    fn drop(&mut self) {
        self.stop_listener();
    }
}

enum UpstreamStream {
    Plain(TcpStream),
    Tls(TlsStream<TcpStream>),
}

impl UpstreamStream {
    fn raw_socket(&self) -> SOCKET {
        match self {
            UpstreamStream::Plain(s) => s.as_raw_socket() as SOCKET,
            UpstreamStream::Tls(t) => t.get_ref().as_raw_socket() as SOCKET,
        }
    }

    fn set_nonblocking(&self, nb: bool) -> io::Result<()> {
        match self {
            UpstreamStream::Plain(s) => s.set_nonblocking(nb),
            UpstreamStream::Tls(t) => t.get_ref().set_nonblocking(nb),
        }
    }

    fn set_timeouts(&self, t: Option<Duration>) {
        let tcp = match self {
            UpstreamStream::Plain(s) => s,
            UpstreamStream::Tls(tls) => tls.get_ref(),
        };
        let _ = tcp.set_read_timeout(t);
        let _ = tcp.set_write_timeout(t);
    }
}

impl Read for UpstreamStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            UpstreamStream::Plain(s) => s.read(buf),
            UpstreamStream::Tls(t) => t.read(buf),
        }
    }
}

impl Write for UpstreamStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            UpstreamStream::Plain(s) => s.write(buf),
            UpstreamStream::Tls(t) => t.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            UpstreamStream::Plain(s) => s.flush(),
            UpstreamStream::Tls(t) => t.flush(),
        }
    }
}

fn connect_upstream(
    socks_addr: SocketAddr,
    socks_auth: Option<(&str, &str)>,
    target: &ParsedRtmpUrl,
    timeout: Duration,
) -> Result<UpstreamStream, String> {
    let tcp = socks5::connect_socks5(socks_addr, socks_auth, &target.host, target.port, timeout)?;
    let _ = tcp.set_nodelay(true);

    if target.is_tls {
        let connector = TlsConnector::new().map_err(|e| format!("初始化 Windows TLS 失败: {e}"))?;
        let tls = connector
            .connect(&target.host, tcp)
            .map_err(|e| format!("RTMPS TLS 握手失败 ({}:{}): {e}", target.host, target.port))?;
        Ok(UpstreamStream::Tls(tls))
    } else {
        Ok(UpstreamStream::Plain(tcp))
    }
}

/// Tests node connectivity end-to-end: validates YAML, spawns isolated mihomo,
/// connects through SOCKS5 (+ TLS if RTMPS) to the target ingest server, measures
/// latency, and immediately shuts down mihomo.
pub fn test_node_connectivity(cfg: &PluginConfig) -> Result<String, String> {
    let target = config::parse_rtmp_url(&cfg.target_url)?;
    let t_start = Instant::now();
    let mihomo = MihomoProcess::start(cfg)?;
    let mihomo_ms = t_start.elapsed().as_millis();

    let t_total = Instant::now();
    let upstream = connect_upstream(
        mihomo.socks_addr,
        Some((&mihomo.socks_user, &mihomo.socks_pass)),
        &target,
        Duration::from_secs(10),
    );

    match upstream {
        Ok(mut stream) => {
            // Perform a real RTMP C0/C1 -> S0/S1/S2 handshake so mihomo actually dials
            // through the Mieru/VLESS tunnel (bypassing mihomo's 0-RTT local SOCKS5 reply).
            let _ = stream.set_timeouts(Some(Duration::from_secs(6)));
            let mut c0c1 = vec![0u8; 1537];
            c0c1[0] = 0x03;
            let rtmp_note = match stream.write_all(&c0c1).and_then(|_| stream.flush()) {
                Ok(_) => {
                    let mut s0s1s2 = vec![0u8; 3073];
                    match stream.read_exact(&mut s0s1s2) {
                        Ok(_) if s0s1s2[0] == 0x03 => {
                            let total_ms = t_total.elapsed().as_millis();
                            format!("连接正常 · 握手 {total_ms} ms")
                        }
                        Ok(_) => "TCP 已通，但对端非标准 RTMP 响应".to_string(),
                        Err(e) => return Err(format!("RTMP 握手读取失败: {e}")),
                    }
                }
                Err(e) => return Err(format!("RTMP 握手发送失败: {e}")),
            };

            let summary = mihomo.summary.clone();
            drop(stream);
            drop(mihomo);

            let _ = mihomo_ms;
            Ok(format!("{rtmp_note} · {}", summary.display_name))
        }
        Err(e) => {
            let logs = mihomo.recent_logs();
            drop(mihomo);
            if logs.is_empty() {
                Err(e)
            } else {
                Err(format!("{e}\n\nmihomo 日志：\n{logs}"))
            }
        }
    }
}

fn run_stream_session(
    mut obs_stream: TcpStream,
    cfg: &PluginConfig,
    status: &Arc<Mutex<BridgeStatus>>,
    bytes_sent: &Arc<AtomicU64>,
    session_stop: &Arc<AtomicBool>,
    global_stop: &Arc<AtomicBool>,
) {
    bytes_sent.store(0, Ordering::Relaxed);
    // On Windows, accepted sockets inherit non-blocking mode from the listener.
    // Explicitly switch to blocking mode for the initial RTMP handshake & connect rewrite!
    if let Err(e) = obs_stream.set_nonblocking(false) {
        obs_ffi::log_error(&format!("切换 OBS 连接为阻塞模式失败: {e}"));
        set_error_status(status, cfg.local_port, format!("socket 初始化失败: {e}"));
        return;
    }
    let _ = obs_stream.set_nodelay(true);
    // Keep loopback kernel recv buffer modest (64 KB) so OBS accurately feels
    // upstream TCP backpressure for Dynamic Bitrate & Dropped Frames.
    let _ = SockRef::from(&obs_stream).set_recv_buffer_size(64 * 1024);
    let _ = obs_stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = obs_stream.set_write_timeout(Some(Duration::from_secs(15)));

    let target = match config::parse_rtmp_url(&cfg.target_url) {
        Ok(t) => t,
        Err(e) => {
            obs_ffi::log_error(&format!("推流目标地址无效: {e}"));
            set_error_status(status, cfg.local_port, e);
            return;
        }
    };

    if let Ok(mut st) = status.lock() {
        st.streaming = true;
        st.state_text = format!("正在启动独占 mihomo 并连接 {}:{}...", target.host, target.port);
        st.last_error = None;
    }

    let mihomo = match MihomoProcess::start(cfg) {
        Ok(m) => m,
        Err(e) => {
            obs_ffi::log_error(&format!("启动独占 mihomo 失败: {e}"));
            set_error_status(status, cfg.local_port, e);
            return;
        }
    };

    let mut upstream = match connect_upstream(
        mihomo.socks_addr,
        Some((&mihomo.socks_user, &mihomo.socks_pass)),
        &target,
        Duration::from_secs(12),
    ) {
        Ok(u) => u,
        Err(e) => {
            obs_ffi::log_error(&format!("经由节点连接推流服务器失败: {e}"));
            set_error_status(status, cfg.local_port, e);
            drop(mihomo);
            return;
        }
    };

    upstream.set_timeouts(Some(Duration::from_secs(15)));

    let pending_sync = match perform_rtmp_handshake_and_connect_rewrite(
        &mut obs_stream,
        &mut upstream,
        &target,
    ) {
        Ok(sync) => sync,
        Err(e) => {
            obs_ffi::log_error(&format!("RTMP 握手或 connect 改写失败: {e}"));
            set_error_status(status, cfg.local_port, e);
            drop(upstream);
            drop(mihomo);
            return;
        }
    };

    obs_ffi::log_info(&format!(
        "推流通道已建立：[{}] -> {} ({})",
        mihomo.summary.display_name, target.tc_url, mihomo.summary.proxy_type
    ));
    if let Ok(mut st) = status.lock() {
        st.streaming = true;
        st.state_text = format!(
            "推流中：[{}] -> {}",
            mihomo.summary.display_name, target.tc_url
        );
        st.last_error = None;
    }

    // Switch both sides to non-blocking mode for clean single-thread full-duplex piping
    // (works identically for both plain RTMP and Schannel RTMPS without deadlocks).
    if let Err(e) = obs_stream
        .set_nonblocking(true)
        .and_then(|_| upstream.set_nonblocking(true))
    {
        obs_ffi::log_error(&format!("切换非阻塞转发失败: {e}"));
    } else if let Err(e) = relay_bidirectional(
        &mut obs_stream,
        &mut upstream,
        pending_sync,
        bytes_sent,
        session_stop,
        global_stop,
    ) {
        obs_ffi::log_warn(&format!("推流连接结束: {e}"));
    }

    drop(upstream);
    drop(obs_stream);
    drop(mihomo); // Immediately kills mihomo.exe and deletes temporary config!

    let total_mb = bytes_sent.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    obs_ffi::log_info(&format!(
        "本次推流会话结束，共发送 {total_mb:.2} MiB，独占 mihomo 已关闭"
    ));

    if let Ok(mut st) = status.lock() {
        st.streaming = false;
        st.state_text = format!(
            "待命中（127.0.0.1:{}，上次推流已发送 {:.1} MiB）",
            cfg.local_port, total_mb
        );
    }
}

fn set_error_status(status: &Arc<Mutex<BridgeStatus>>, port: u16, err: String) {
    if let Ok(mut st) = status.lock() {
        st.streaming = false;
        st.state_text = format!("待命中（127.0.0.1:{port}，上次连接失败）");
        st.last_error = Some(err);
    }
}

// ============================================================================
// RTMP Handshake, Chunk Framing, AMF0 `connect` Rewriter & Bidirectional Pipe
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct ChunkState {
    timestamp: u32,
    timestamp_delta: u32,
    msg_len: usize,
    msg_type: u8,
    msg_stream_id: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingCsidSync {
    csid: u32,
    orig_len: usize,
    msg_type: u8,
    chunk_size: usize,
    /// Tracks chunk lengths of other csids if any arrive before `csid`.
    other_states: HashMap<u32, ChunkState>,
}

struct RtmpMessage {
    csid: u32,
    timestamp: u32,
    msg_type: u8,
    msg_stream_id: u32,
    payload: Vec<u8>,
}

fn read_basic_header<R: Read>(r: &mut R) -> io::Result<(u8, u32)> {
    let mut b0 = [0u8; 1];
    r.read_exact(&mut b0)?;
    let fmt = b0[0] >> 6;
    let csid_low = b0[0] & 0x3F;
    let csid = match csid_low {
        0 => {
            let mut b1 = [0u8; 1];
            r.read_exact(&mut b1)?;
            64 + b1[0] as u32
        }
        1 => {
            let mut b12 = [0u8; 2];
            r.read_exact(&mut b12)?;
            64 + b12[0] as u32 + (b12[1] as u32) * 256
        }
        v => v as u32,
    };
    Ok((fmt, csid))
}

fn encode_basic_header(fmt: u8, csid: u32, out: &mut Vec<u8>) {
    let f = (fmt & 0x03) << 6;
    if csid < 64 {
        out.push(f | (csid as u8));
    } else if csid < 320 {
        out.push(f);
        out.push((csid - 64) as u8);
    } else {
        out.push(f | 1);
        let v = csid - 64;
        out.push((v & 0xFF) as u8);
        out.push(((v >> 8) & 0xFF) as u8);
    }
}

fn read_u24_be<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0u8; 3];
    r.read_exact(&mut b)?;
    Ok(((b[0] as u32) << 16) | ((b[1] as u32) << 8) | (b[2] as u32))
}

fn write_u24_be(val: u32, out: &mut Vec<u8>) {
    out.push(((val >> 16) & 0xFF) as u8);
    out.push(((val >> 8) & 0xFF) as u8);
    out.push((val & 0xFF) as u8);
}

fn read_rtmp_message<R: Read>(
    r: &mut R,
    chunk_size: usize,
    states: &mut HashMap<u32, ChunkState>,
) -> Result<RtmpMessage, String> {
    let mut partial: HashMap<u32, Vec<u8>> = HashMap::new();

    loop {
        let (fmt, csid) =
            read_basic_header(r).map_err(|e| format!("读取 RTMP chunk 基础头失败: {e}"))?;
        let mut st = states.get(&csid).copied().unwrap_or(ChunkState {
            timestamp: 0,
            timestamp_delta: 0,
            msg_len: 0,
            msg_type: 0,
            msg_stream_id: 0,
        });

        let mut raw_ts = 0u32;
        match fmt {
            0 => {
                raw_ts = read_u24_be(r).map_err(|e| format!("读取 RTMP ts 失败: {e}"))?;
                st.msg_len = read_u24_be(r).map_err(|e| format!("读取 RTMP len 失败: {e}"))? as usize;
                let mut mt = [0u8; 1];
                r.read_exact(&mut mt)
                    .map_err(|e| format!("读取 RTMP type 失败: {e}"))?;
                st.msg_type = mt[0];
                let mut msid = [0u8; 4];
                r.read_exact(&mut msid)
                    .map_err(|e| format!("读取 RTMP stream_id 失败: {e}"))?;
                st.msg_stream_id = u32::from_le_bytes(msid);
                if raw_ts == 0x00FF_FFFF {
                    let mut ext = [0u8; 4];
                    r.read_exact(&mut ext)
                        .map_err(|e| format!("读取 RTMP ext_ts 失败: {e}"))?;
                    st.timestamp = u32::from_be_bytes(ext);
                } else {
                    st.timestamp = raw_ts;
                }
                st.timestamp_delta = 0;
            }
            1 => {
                raw_ts = read_u24_be(r).map_err(|e| format!("读取 RTMP ts_delta 失败: {e}"))?;
                st.msg_len = read_u24_be(r).map_err(|e| format!("读取 RTMP len 失败: {e}"))? as usize;
                let mut mt = [0u8; 1];
                r.read_exact(&mut mt)
                    .map_err(|e| format!("读取 RTMP type 失败: {e}"))?;
                st.msg_type = mt[0];
                if raw_ts == 0x00FF_FFFF {
                    let mut ext = [0u8; 4];
                    r.read_exact(&mut ext)
                        .map_err(|e| format!("读取 RTMP ext_ts 失败: {e}"))?;
                    st.timestamp_delta = u32::from_be_bytes(ext);
                } else {
                    st.timestamp_delta = raw_ts;
                }
                st.timestamp = st.timestamp.wrapping_add(st.timestamp_delta);
            }
            2 => {
                raw_ts = read_u24_be(r).map_err(|e| format!("读取 RTMP ts_delta 失败: {e}"))?;
                if raw_ts == 0x00FF_FFFF {
                    let mut ext = [0u8; 4];
                    r.read_exact(&mut ext)
                        .map_err(|e| format!("读取 RTMP ext_ts 失败: {e}"))?;
                    st.timestamp_delta = u32::from_be_bytes(ext);
                } else {
                    st.timestamp_delta = raw_ts;
                }
                st.timestamp = st.timestamp.wrapping_add(st.timestamp_delta);
            }
            3 => {
                if st.timestamp_delta >= 0x00FF_FFFF || st.timestamp >= 0x00FF_FFFF {
                    // Only consume extended timestamp if the prior chunk had 0xFFFFFF.
                    if raw_ts == 0x00FF_FFFF {
                        let mut ext = [0u8; 4];
                        r.read_exact(&mut ext)
                            .map_err(|e| format!("读取 RTMP fmt3 ext_ts 失败: {e}"))?;
                    }
                }
            }
            _ => unreachable!(),
        }

        if st.msg_len > 2 * 1024 * 1024 {
            return Err(format!("RTMP 初始控制消息过大: {} 字节", st.msg_len));
        }

        states.insert(csid, st);
        let buf = partial.entry(csid).or_default();
        let remaining = st.msg_len.saturating_sub(buf.len());
        let to_read = remaining.min(chunk_size.max(1));
        let old_len = buf.len();
        buf.resize(old_len + to_read, 0);
        r.read_exact(&mut buf[old_len..])
            .map_err(|e| format!("读取 RTMP 消息体失败: {e}"))?;

        if buf.len() >= st.msg_len {
            let payload = partial.remove(&csid).unwrap_or_default();
            return Ok(RtmpMessage {
                csid,
                timestamp: st.timestamp,
                msg_type: st.msg_type,
                msg_stream_id: st.msg_stream_id,
                payload,
            });
        }
    }
}

fn write_rtmp_message<W: Write>(
    w: &mut W,
    msg: &RtmpMessage,
    chunk_size: usize,
) -> Result<(), String> {
    let cs = chunk_size.max(1);
    let mut out = Vec::with_capacity(msg.payload.len() + 64);

    // First chunk: fmt = 0
    encode_basic_header(0, msg.csid, &mut out);
    let has_ext_ts = msg.timestamp >= 0x00FF_FFFF;
    write_u24_be(if has_ext_ts { 0x00FF_FFFF } else { msg.timestamp }, &mut out);
    write_u24_be(msg.payload.len() as u32, &mut out);
    out.push(msg.msg_type);
    out.extend_from_slice(&msg.msg_stream_id.to_le_bytes());
    if has_ext_ts {
        out.extend_from_slice(&msg.timestamp.to_be_bytes());
    }

    let first_len = msg.payload.len().min(cs);
    out.extend_from_slice(&msg.payload[..first_len]);

    let mut offset = first_len;
    while offset < msg.payload.len() {
        encode_basic_header(3, msg.csid, &mut out);
        if has_ext_ts {
            out.extend_from_slice(&msg.timestamp.to_be_bytes());
        }
        let next = (msg.payload.len() - offset).min(cs);
        out.extend_from_slice(&msg.payload[offset..offset + next]);
        offset += next;
    }

    w.write_all(&out)
        .map_err(|e| format!("发送 RTMP 消息到远端失败: {e}"))?;
    Ok(())
}

/// Computes the exact byte end offset of a single AMF0 value starting at `pos`.
fn skip_amf0_value(data: &[u8], pos: usize) -> Result<usize, String> {
    if pos >= data.len() {
        return Err("AMF0 数据意外截断".to_string());
    }
    let marker = data[pos];
    let p = pos + 1;
    match marker {
        0x00 => {
            // Number (f64 BE)
            if p + 8 > data.len() {
                return Err("AMF0 Number 截断".to_string());
            }
            Ok(p + 8)
        }
        0x01 => {
            // Boolean
            if p + 1 > data.len() {
                return Err("AMF0 Boolean 截断".to_string());
            }
            Ok(p + 1)
        }
        0x02 => {
            // String (u16 len + utf8)
            if p + 2 > data.len() {
                return Err("AMF0 String 长度截断".to_string());
            }
            let len = u16::from_be_bytes([data[p], data[p + 1]]) as usize;
            if p + 2 + len > data.len() {
                return Err("AMF0 String 内容截断".to_string());
            }
            Ok(p + 2 + len)
        }
        0x03 => {
            // Object
            let mut cur = p;
            loop {
                if cur + 3 <= data.len()
                    && data[cur] == 0
                    && data[cur + 1] == 0
                    && data[cur + 2] == 0x09
                {
                    return Ok(cur + 3);
                }
                if cur + 2 > data.len() {
                    return Err("AMF0 Object 属性名截断".to_string());
                }
                let klen = u16::from_be_bytes([data[cur], data[cur + 1]]) as usize;
                cur += 2 + klen;
                cur = skip_amf0_value(data, cur)?;
            }
        }
        0x05 | 0x06 => Ok(p), // Null / Undefined
        0x07 => {
            // Reference
            if p + 2 > data.len() {
                return Err("AMF0 Reference 截断".to_string());
            }
            Ok(p + 2)
        }
        0x08 => {
            // ECMA Array (u32 count + object props + end marker)
            if p + 4 > data.len() {
                return Err("AMF0 ECMA Array 截断".to_string());
            }
            let mut cur = p + 4;
            loop {
                if cur + 3 <= data.len()
                    && data[cur] == 0
                    && data[cur + 1] == 0
                    && data[cur + 2] == 0x09
                {
                    return Ok(cur + 3);
                }
                if cur + 2 > data.len() {
                    return Err("AMF0 ECMA Array 属性截断".to_string());
                }
                let klen = u16::from_be_bytes([data[cur], data[cur + 1]]) as usize;
                cur += 2 + klen;
                cur = skip_amf0_value(data, cur)?;
            }
        }
        0x0A => {
            // Strict Array (u32 count + N values) - used by Enhanced RTMP fourCcList!
            if p + 4 > data.len() {
                return Err("AMF0 Strict Array 截断".to_string());
            }
            let count = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
            let mut cur = p + 4;
            for _ in 0..count {
                cur = skip_amf0_value(data, cur)?;
            }
            Ok(cur)
        }
        0x0B => {
            // Date (f64 + i16 tz)
            if p + 10 > data.len() {
                return Err("AMF0 Date 截断".to_string());
            }
            Ok(p + 10)
        }
        0x0C => {
            // Long String (u32 len + utf8)
            if p + 4 > data.len() {
                return Err("AMF0 Long String 截断".to_string());
            }
            let len = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
            if p + 4 + len > data.len() {
                return Err("AMF0 Long String 内容截断".to_string());
            }
            Ok(p + 4 + len)
        }
        other => Err(format!("不支持的 AMF0 类型标记: 0x{other:02x}")),
    }
}

fn encode_amf0_string(s: &str, out: &mut Vec<u8>) -> Result<(), String> {
    let b = s.as_bytes();
    if b.len() > u16::MAX as usize {
        return Err("AMF0 字符串超长".to_string());
    }
    out.push(0x02);
    out.extend_from_slice(&(b.len() as u16).to_be_bytes());
    out.extend_from_slice(b);
    Ok(())
}

/// Checks if an AMF0 Command payload is `"connect"`, and if so rewrites `"app"`,
/// `"tcUrl"` (and localhost `"swfUrl"` if present) while preserving every other
/// property (including Enhanced RTMP `fourCcList`, `flashVer`, etc.) byte-for-byte.
pub(crate) fn try_rewrite_connect_amf0(
    payload: &[u8],
    new_app: &str,
    new_tc_url: &str,
) -> Result<Option<Vec<u8>>, String> {
    if payload.len() < 12 || payload[0] != 0x02 {
        return Ok(None);
    }
    let cmd_len = u16::from_be_bytes([payload[1], payload[2]]) as usize;
    if 3 + cmd_len > payload.len() {
        return Ok(None);
    }
    if &payload[3..3 + cmd_len] != b"connect" {
        return Ok(None);
    }

    let mut pos = 3 + cmd_len;
    // Transaction ID (AMF0 Number)
    let after_tx = skip_amf0_value(payload, pos)?;
    pos = after_tx;

    if pos >= payload.len() || payload[pos] != 0x03 {
        return Err("RTMP connect 命令缺少 AMF0 Object 参数".to_string());
    }

    let mut out = Vec::with_capacity(payload.len() + 64);
    out.extend_from_slice(&payload[..=pos]); // "connect" + txid + 0x03
    pos += 1;

    let mut saw_tc_url = false;
    loop {
        if pos + 3 <= payload.len()
            && payload[pos] == 0
            && payload[pos + 1] == 0
            && payload[pos + 2] == 0x09
        {
            if !saw_tc_url {
                // Inject tcUrl if OBS omitted it.
                let k = b"tcUrl";
                out.extend_from_slice(&(k.len() as u16).to_be_bytes());
                out.extend_from_slice(k);
                encode_amf0_string(new_tc_url, &mut out)?;
            }
            // Append object end marker + any trailing bytes (e.g. optional auth).
            out.extend_from_slice(&payload[pos..]);
            return Ok(Some(out));
        }

        if pos + 2 > payload.len() {
            return Err("AMF0 connect 对象属性键截断".to_string());
        }
        let klen = u16::from_be_bytes([payload[pos], payload[pos + 1]]) as usize;
        if pos + 2 + klen > payload.len() {
            return Err("AMF0 connect 对象属性名越界".to_string());
        }
        let key_bytes = &payload[pos + 2..pos + 2 + klen];
        let val_start = pos + 2 + klen;
        let val_end = skip_amf0_value(payload, val_start)?;

        // Copy property key length + name
        out.extend_from_slice(&payload[pos..val_start]);

        if key_bytes == b"app" && payload[val_start] == 0x02 {
            encode_amf0_string(new_app, &mut out)?;
        } else if key_bytes == b"tcUrl" && payload[val_start] == 0x02 {
            saw_tc_url = true;
            encode_amf0_string(new_tc_url, &mut out)?;
        } else if key_bytes == b"swfUrl" && payload[val_start] == 0x02 {
            let slen = u16::from_be_bytes([payload[val_start + 1], payload[val_start + 2]]) as usize;
            let sval = std::str::from_utf8(&payload[val_start + 3..val_start + 3 + slen])
                .unwrap_or("");
            if sval.starts_with("rtmp://127.0.0.1") || sval.starts_with("rtmp://localhost") {
                encode_amf0_string(new_tc_url, &mut out)?;
            } else {
                out.extend_from_slice(&payload[val_start..val_end]);
            }
        } else {
            out.extend_from_slice(&payload[val_start..val_end]);
        }

        pos = val_end;
    }
}

fn perform_rtmp_handshake_and_connect_rewrite<C: Read + Write, U: Read + Write>(
    client: &mut C,
    upstream: &mut U,
    target: &ParsedRtmpUrl,
) -> Result<Option<PendingCsidSync>, String> {
    // 1. Standard RTMP 1.0 Handshake (C0+C1 -> S0+S1+S2 -> C2)
    let mut c0c1 = vec![0u8; 1537];
    client
        .read_exact(&mut c0c1)
        .map_err(|e| format!("读取 OBS RTMP C0/C1 失败: {e}"))?;
    upstream
        .write_all(&c0c1)
        .and_then(|_| upstream.flush())
        .map_err(|e| format!("转发 RTMP C0/C1 到远端失败: {e}"))?;

    let mut s0s1s2 = vec![0u8; 3073];
    upstream
        .read_exact(&mut s0s1s2)
        .map_err(|e| format!("读取远端 RTMP S0/S1/S2 失败: {e}"))?;
    client
        .write_all(&s0s1s2)
        .and_then(|_| client.flush())
        .map_err(|e| format!("回传 RTMP S0/S1/S2 到 OBS 失败: {e}"))?;

    let mut c2 = vec![0u8; 1536];
    client
        .read_exact(&mut c2)
        .map_err(|e| format!("读取 OBS RTMP C2 失败: {e}"))?;
    upstream
        .write_all(&c2)
        .and_then(|_| upstream.flush())
        .map_err(|e| format!("转发 RTMP C2 到远端失败: {e}"))?;

    // 2. Forward pre-connect control messages (e.g. SetChunkSize) and rewrite `connect`.
    let mut client_chunk_size: usize = 128;
    let mut states: HashMap<u32, ChunkState> = HashMap::new();

    for _ in 0..8 {
        let mut msg = read_rtmp_message(client, client_chunk_size, &mut states)?;
        if msg.msg_type == 1 && msg.payload.len() == 4 {
            // SetChunkSize: forward at old chunk_size, then update chunk_size!
            write_rtmp_message(upstream, &msg, client_chunk_size)?;
            let new_cs = (u32::from_be_bytes([
                msg.payload[0],
                msg.payload[1],
                msg.payload[2],
                msg.payload[3],
            ]) & 0x7FFF_FFFF) as usize;
            if new_cs > 0 {
                client_chunk_size = new_cs;
            }
            continue;
        }

        if msg.msg_type == 20 {
            if let Some(rewritten) =
                try_rewrite_connect_amf0(&msg.payload, &target.app, &target.tc_url)?
            {
                let orig_len = msg.payload.len();
                let new_len = rewritten.len();
                let connect_csid = msg.csid;
                msg.payload = rewritten;
                write_rtmp_message(upstream, &msg, client_chunk_size)?;
                upstream
                    .flush()
                    .map_err(|e| format!("刷新 RTMP connect 失败: {e}"))?;

                if new_len != orig_len {
                    return Ok(Some(PendingCsidSync {
                        csid: connect_csid,
                        orig_len,
                        msg_type: 20,
                        chunk_size: client_chunk_size,
                        other_states: states,
                    }));
                }
                return Ok(None);
            }
        }

        // Any other control message prior to connect: forward untouched.
        write_rtmp_message(upstream, &msg, client_chunk_size)?;
    }

    Err("未在初始 RTMP 消息中收到 connect 命令".to_string())
}

/// Processes bytes in `staging` until the first chunk header on `sync.csid` is synced,
/// pushing ready output bytes into `out_queue`. Returns `true` once synced (switch to raw pipe!).
pub(crate) fn process_pending_csid_sync(
    sync: &mut PendingCsidSync,
    staging: &mut Vec<u8>,
    out_queue: &mut Vec<u8>,
) -> bool {
    loop {
        if staging.is_empty() {
            return false;
        }
        let b0 = staging[0];
        let fmt = b0 >> 6;
        let csid_low = b0 & 0x3F;
        let (basic_len, csid) = match csid_low {
            0 => {
                if staging.len() < 2 {
                    return false;
                }
                (2usize, 64 + staging[1] as u32)
            }
            1 => {
                if staging.len() < 3 {
                    return false;
                }
                (3usize, 64 + staging[1] as u32 + (staging[2] as u32) * 256)
            }
            v => (1usize, v as u32),
        };

        let msg_hdr_len = match fmt {
            0 => 11usize,
            1 => 7usize,
            2 => 3usize,
            _ => 0usize,
        };
        if staging.len() < basic_len + msg_hdr_len {
            return false;
        }

        let has_ext_ts = if msg_hdr_len >= 3 {
            staging[basic_len] == 0xFF
                && staging[basic_len + 1] == 0xFF
                && staging[basic_len + 2] == 0xFF
        } else {
            false
        };
        let total_hdr_len = basic_len + msg_hdr_len + if has_ext_ts { 4 } else { 0 };
        if staging.len() < total_hdr_len {
            return false;
        }

        if csid == sync.csid {
            if fmt == 0 || fmt == 1 {
                // OBS already sent a full length header -> server state now matches OBS!
                out_queue.extend_from_slice(staging);
                staging.clear();
                return true;
            }
            // Upgrade fmt=2 or fmt=3 to fmt=1 with `sync.orig_len` and `sync.msg_type`!
            let ts_delta = if fmt == 2 {
                [staging[basic_len], staging[basic_len + 1], staging[basic_len + 2]]
            } else {
                [0, 0, 0]
            };
            encode_basic_header(1, csid, out_queue);
            out_queue.extend_from_slice(&ts_delta);
            write_u24_be(sync.orig_len as u32, out_queue);
            out_queue.push(sync.msg_type);
            if has_ext_ts {
                out_queue.extend_from_slice(&staging[basic_len + msg_hdr_len..total_hdr_len]);
            }
            // Remainder of staging passes through verbatim!
            out_queue.extend_from_slice(&staging[total_hdr_len..]);
            staging.clear();
            return true;
        }

        // Different csid arrived before `sync.csid` (e.g. WindowAckSize on csid=2).
        // Parse its chunk payload length and forward that single chunk verbatim.
        let mut st = sync.other_states.get(&csid).copied().unwrap_or(ChunkState {
            timestamp: 0,
            timestamp_delta: 0,
            msg_len: 0,
            msg_type: 0,
            msg_stream_id: 0,
        });
        if fmt == 0 || fmt == 1 {
            let l0 = staging[basic_len + 3] as usize;
            let l1 = staging[basic_len + 4] as usize;
            let l2 = staging[basic_len + 5] as usize;
            st.msg_len = (l0 << 16) | (l1 << 8) | l2;
            st.msg_type = staging[basic_len + 6];
        }
        sync.other_states.insert(csid, st);

        let chunk_payload_len = st.msg_len.min(sync.chunk_size.max(1));
        if staging.len() < total_hdr_len + chunk_payload_len {
            return false;
        }
        if st.msg_type == 1 && chunk_payload_len == 4 {
            let p = &staging[total_hdr_len..total_hdr_len + 4];
            let new_cs = (u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7FFF_FFFF) as usize;
            if new_cs > 0 {
                sync.chunk_size = new_cs;
            }
        }
        out_queue.extend_from_slice(&staging[..total_hdr_len + chunk_payload_len]);
        staging.drain(..total_hdr_len + chunk_payload_len);
    }
}

fn relay_bidirectional(
    obs: &mut TcpStream,
    upstream: &mut UpstreamStream,
    mut pending_sync: Option<PendingCsidSync>,
    bytes_sent: &Arc<AtomicU64>,
    session_stop: &Arc<AtomicBool>,
    global_stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let obs_fd = obs.as_raw_socket() as SOCKET;
    let up_fd = upstream.raw_socket();

    let mut c2s_buf = vec![0u8; 32 * 1024];
    let mut c2s_off = 0usize;
    let mut c2s_len = 0usize;

    let mut s2c_buf = vec![0u8; 16 * 1024];
    let mut s2c_off = 0usize;
    let mut s2c_len = 0usize;

    let mut sync_staging: Vec<u8> = Vec::with_capacity(512);
    let mut sync_out: Vec<u8> = Vec::with_capacity(512);
    let mut sync_out_off = 0usize;

    while !session_stop.load(Ordering::Relaxed) && !global_stop.load(Ordering::Relaxed) {
        let mut made_progress = false;

        for _ in 0..64 {
            let mut iter_progress = false;

            // --- Client -> Upstream ---
            if pending_sync.is_some() || sync_out_off < sync_out.len() {
                // Flush pending sync_out bytes first
                while sync_out_off < sync_out.len() {
                    match upstream.write(&sync_out[sync_out_off..]) {
                        Ok(0) => return Ok(()),
                        Ok(n) => {
                            sync_out_off += n;
                            bytes_sent.fetch_add(n as u64, Ordering::Relaxed);
                            iter_progress = true;
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => return Err(format!("写入远端失败: {e}")),
                    }
                }
                if sync_out_off == sync_out.len() {
                    sync_out.clear();
                    sync_out_off = 0;
                }

                if let Some(ref mut sync) = pending_sync {
                    if sync_out.is_empty() {
                        let mut tmp = [0u8; 4096];
                        match obs.read(&mut tmp) {
                            Ok(0) => return Ok(()),
                            Ok(n) => {
                                sync_staging.extend_from_slice(&tmp[..n]);
                                iter_progress = true;
                                if process_pending_csid_sync(sync, &mut sync_staging, &mut sync_out)
                                {
                                    pending_sync = None;
                                }
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {}
                            Err(e) => return Err(format!("读取 OBS 数据失败: {e}")),
                        }
                    }
                }
            } else {
                // Pure raw byte forwarding (c2s)
                if c2s_off == c2s_len {
                    match obs.read(&mut c2s_buf) {
                        Ok(0) => return Ok(()),
                        Ok(n) => {
                            c2s_off = 0;
                            c2s_len = n;
                            iter_progress = true;
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => return Err(format!("读取 OBS 数据失败: {e}")),
                    }
                }
                while c2s_off < c2s_len {
                    match upstream.write(&c2s_buf[c2s_off..c2s_len]) {
                        Ok(0) => return Ok(()),
                        Ok(n) => {
                            c2s_off += n;
                            bytes_sent.fetch_add(n as u64, Ordering::Relaxed);
                            iter_progress = true;
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => return Err(format!("写入远端失败: {e}")),
                    }
                }
            }

            // --- Upstream -> Client ---
            if s2c_off == s2c_len {
                match upstream.read(&mut s2c_buf) {
                    Ok(0) => return Ok(()),
                    Ok(n) => {
                        s2c_off = 0;
                        s2c_len = n;
                        iter_progress = true;
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("读取远端响应失败: {e}")),
                }
            }
            while s2c_off < s2c_len {
                match obs.write(&s2c_buf[s2c_off..s2c_len]) {
                    Ok(0) => return Ok(()),
                    Ok(n) => {
                        s2c_off += n;
                        iter_progress = true;
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(format!("回传 OBS 响应失败: {e}")),
                }
            }

            if !iter_progress {
                break;
            }
            made_progress = true;
        }

        if made_progress {
            continue;
        }

        let need_obs_read = if pending_sync.is_some() {
            sync_out.is_empty()
        } else {
            sync_out_off == sync_out.len() && c2s_off == c2s_len
        };
        let need_up_write = sync_out_off < sync_out.len() || c2s_off < c2s_len;
        let need_up_read = s2c_off == s2c_len;
        let need_obs_write = s2c_off < s2c_len;

        let mut fds = [
            WSAPOLLFD {
                fd: obs_fd,
                events: (if need_obs_read { POLLRDNORM as i16 } else { 0 })
                    | (if need_obs_write { POLLWRNORM as i16 } else { 0 }),
                revents: 0,
            },
            WSAPOLLFD {
                fd: up_fd,
                events: (if need_up_read { POLLRDNORM as i16 } else { 0 })
                    | (if need_up_write { POLLWRNORM as i16 } else { 0 }),
                revents: 0,
            },
        ];

        let rc = unsafe { WSAPoll(fds.as_mut_ptr(), 2, 50) };
        if rc < 0 {
            return Err("WSAPoll 轮询返回错误".to_string());
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_obs_like_connect_amf0(app: &str, tc_url: &str) -> Vec<u8> {
        let mut p = Vec::new();
        encode_amf0_string("connect", &mut p).unwrap();
        p.push(0x00);
        p.extend_from_slice(&1.0f64.to_be_bytes());
        p.push(0x03); // AMF0 Object

        // app
        p.extend_from_slice(&3u16.to_be_bytes());
        p.extend_from_slice(b"app");
        encode_amf0_string(app, &mut p).unwrap();

        // type
        p.extend_from_slice(&4u16.to_be_bytes());
        p.extend_from_slice(b"type");
        encode_amf0_string("nonprivate", &mut p).unwrap();

        // fourCcList (Enhanced RTMP strict array)
        p.extend_from_slice(&10u16.to_be_bytes());
        p.extend_from_slice(b"fourCcList");
        p.push(0x0A); // Strict array
        p.extend_from_slice(&1u32.to_be_bytes());
        encode_amf0_string("hvc1", &mut p).unwrap();

        // flashVer
        p.extend_from_slice(&8u16.to_be_bytes());
        p.extend_from_slice(b"flashVer");
        encode_amf0_string("FMLE/3.0", &mut p).unwrap();

        // tcUrl
        p.extend_from_slice(&5u16.to_be_bytes());
        p.extend_from_slice(b"tcUrl");
        encode_amf0_string(tc_url, &mut p).unwrap();

        // object end
        p.extend_from_slice(&[0x00, 0x00, 0x09]);
        p
    }

    #[test]
    fn test_amf0_connect_rewrite_preserves_enhanced_rtmp() {
        let orig = build_obs_like_connect_amf0("app", "rtmp://127.0.0.1:19350/app");
        let rewritten = try_rewrite_connect_amf0(
            &orig,
            "live2",
            "rtmps://ingest.global-contribute.live-video.net/live2",
        )
        .unwrap()
        .expect("should rewrite connect");

        let expected = build_obs_like_connect_amf0(
            "live2",
            "rtmps://ingest.global-contribute.live-video.net/live2",
        );
        assert_eq!(rewritten, expected);
    }

    #[test]
    fn test_pending_csid_sync_upgrades_fmt2_and_passes_fmt1() {
        // Case 1: OBS sends fmt=1 on csid=3 -> passed verbatim and sync clears.
        let mut sync = PendingCsidSync {
            csid: 3,
            orig_len: 180,
            msg_type: 20,
            chunk_size: 4096,
            other_states: HashMap::new(),
        };
        let mut staging = vec![0x43, 0, 0, 0, 0, 0, 10, 20, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let mut out = Vec::new();
        assert!(process_pending_csid_sync(&mut sync, &mut staging, &mut out));
        assert_eq!(
            out,
            vec![0x43, 0, 0, 0, 0, 0, 10, 20, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
        );
        assert!(staging.is_empty());

        // Case 2: OBS sends WindowAckSize on csid=2, then fmt=2 on csid=3 -> upgraded to fmt=1!
        let mut sync2 = PendingCsidSync {
            csid: 3,
            orig_len: 180,
            msg_type: 20,
            chunk_size: 4096,
            other_states: HashMap::new(),
        };
        let mut staging2 = vec![
            // csid=2, fmt=0, ts=0, len=4, type=5 (WindowAckSize), msid=0, body=4 bytes
            0x02, 0, 0, 0, 0, 0, 4, 5, 0, 0, 0, 0, 0x00, 0x26, 0x25, 0xA0,
            // csid=3, fmt=2, ts_delta=5, body starts with 0xAA, 0xBB
            0x83, 0, 0, 5, 0xAA, 0xBB,
        ];
        let mut out2 = Vec::new();
        assert!(process_pending_csid_sync(
            &mut sync2,
            &mut staging2,
            &mut out2
        ));
        assert_eq!(&out2[..16], &[0x02, 0, 0, 0, 0, 0, 4, 5, 0, 0, 0, 0, 0x00, 0x26, 0x25, 0xA0]);
        // Upgraded fmt=1 header on csid=3: 0x43, ts_delta=[0,0,5], len=[0,0,180], type=20, body=[0xAA,0xBB]
        assert_eq!(&out2[16..], &[0x43, 0, 0, 5, 0, 0, 180, 20, 0xAA, 0xBB]);
    }

    #[test]
    fn test_end_to_end_rtmp_handshake_and_connect_rewrite() {
        let target = config::parse_rtmp_url("rtmps://ingest.global-contribute.live-video.net/app")
            .unwrap();

        let obs_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        obs_listener.set_nonblocking(true).unwrap();
        let obs_addr = obs_listener.local_addr().unwrap();
        let up_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = up_listener.local_addr().unwrap();

        // Mock Twitch ingest server
        let up_thread = thread::spawn(move || {
            let (mut s, _) = up_listener.accept().unwrap();
            let mut c0c1 = vec![0u8; 1537];
            s.read_exact(&mut c0c1).unwrap();
            assert_eq!(c0c1[0], 0x03);
            let mut s0s1s2 = vec![0u8; 3073];
            s0s1s2[0] = 0x03;
            s.write_all(&s0s1s2).unwrap();
            let mut c2 = vec![0u8; 1536];
            s.read_exact(&mut c2).unwrap();

            // Expect SetChunkSize(4096) then rewritten connect!
            let mut states = HashMap::new();
            let m1 = read_rtmp_message(&mut s, 128, &mut states).unwrap();
            assert_eq!(m1.msg_type, 1);
            assert_eq!(u32::from_be_bytes(m1.payload.try_into().unwrap()), 4096);

            let m2 = read_rtmp_message(&mut s, 4096, &mut states).unwrap();
            assert_eq!(m2.msg_type, 20);
            let payload_str = String::from_utf8_lossy(&m2.payload);
            assert!(
                payload_str.contains("rtmps://ingest.global-contribute.live-video.net/app"),
                "rewritten tcUrl missing: {payload_str}"
            );
            assert!(
                !payload_str.contains("127.0.0.1"),
                "localhost tcUrl should be gone"
            );

            // Send mock _result back and read post-connect bytes through bidirectional pipe!
            s.write_all(b"SERVER_RESULT_OK").unwrap();
            let mut post = [0u8; 14];
            s.read_exact(&mut post).unwrap();
            assert_eq!(&post[8..], b"STREAM");
        });

        // Mock OBS client
        let obs_thread = thread::spawn(move || {
            let mut c = TcpStream::connect(obs_addr).unwrap();
            let mut c0c1 = vec![0u8; 1537];
            c0c1[0] = 0x03;
            c.write_all(&c0c1).unwrap();
            let mut s0s1s2 = vec![0u8; 3073];
            c.read_exact(&mut s0s1s2).unwrap();
            let c2 = vec![0u8; 1536];
            c.write_all(&c2).unwrap();

            // Send SetChunkSize(4096)
            let cs_msg = RtmpMessage {
                csid: 2,
                timestamp: 0,
                msg_type: 1,
                msg_stream_id: 0,
                payload: 4096u32.to_be_bytes().to_vec(),
            };
            write_rtmp_message(&mut c, &cs_msg, 128).unwrap();

            // Send connect with localhost tcUrl
            let conn_msg = RtmpMessage {
                csid: 3,
                timestamp: 0,
                msg_type: 20,
                msg_stream_id: 0,
                payload: build_obs_like_connect_amf0("app", "rtmp://127.0.0.1:19350/app"),
            };
            write_rtmp_message(&mut c, &conn_msg, 4096).unwrap();

            // Wait for server _result
            let mut resp = [0u8; 16];
            c.read_exact(&mut resp).unwrap();
            assert_eq!(&resp, b"SERVER_RESULT_OK");

            // Send next fmt=1 packet on csid=3
            let mut next = vec![0x43, 0, 0, 0, 0, 0, 6, 20];
            next.extend_from_slice(b"STREAM");
            c.write_all(&next).unwrap();
        });

        let (mut obs_side, _) = loop {
            match obs_listener.accept() {
                Ok(v) => break v,
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("accept failed: {e}"),
            }
        };
        obs_side.set_nonblocking(false).unwrap();
        let mut up_side = UpstreamStream::Plain(TcpStream::connect(up_addr).unwrap());

        let pending =
            perform_rtmp_handshake_and_connect_rewrite(&mut obs_side, &mut up_side, &target)
                .unwrap();
        assert!(pending.is_some());

        obs_side.set_nonblocking(true).unwrap();
        up_side.set_nonblocking(true).unwrap();
        let bytes = Arc::new(AtomicU64::new(0));
        let s_stop = Arc::new(AtomicBool::new(false));
        let g_stop = Arc::new(AtomicBool::new(false));
        relay_bidirectional(&mut obs_side, &mut up_side, pending, &bytes, &s_stop, &g_stop)
            .unwrap();

        obs_thread.join().unwrap();
        up_thread.join().unwrap();
        assert!(bytes.load(Ordering::Relaxed) >= 14);
    }
}
