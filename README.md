# OBS Mihomo Proxy (`obs_mihomo_proxy`)

纯 Rust 编写的 **OBS Studio (64-bit Windows)** 原生插件，让 **OBS RTMP / RTMPS 推流严格独占单条 Clash / mihomo 代理节点（支持 Snell v6 / Mieru / VLESS / Trojan / Shadowsocks / Hysteria2 等协议）**，电脑上的游戏、加速器、浏览器及其他程序保持 **100% 直连**。

---

## 核心特性

- **严格独占推流流量**
  - 不改系统代理、不创建 TUN 虚拟网卡、不动系统路由表。
  - 仅在 OBS 点击「开始推流」时按需拉起独立 `mihomo.exe`（监听随机 `127.0.0.1` 端口 + 一次性随机 SOCKS5 账密 + 禁用 TUN/DNS + `find-process-mode: off`）；停播或退出 OBS 立即终止进程并清理临时目录。
- **无感复用 OBS「设置 -> 直播」**
  - 无需在插件中重复填写平台服务器或推流码，插件永远不修改 OBS 磁盘上的 `service.json`。
  - 在 `OBS_FRONTEND_EVENT_STREAMING_STARTING` 瞬间自动读取 OBS 当前配置的推流服务器和推流码（兼容 Twitch 带宽测试模式、自定义 RTMP/RTMPS 等），停播自动还原。
  - 100% 复用 OBS 原生 `rtmp_output`：完整保留 NVENC H.264 / HEVC / AV1、动态码率、网络丢帧统计与自动重连。
- **支持 Clash / mihomo 订阅与节点选择**
  - 直接粘贴 Clash / mihomo 订阅链接（`http(s)://.../clash.yaml`）或本地 YAML 路径，一键拉取并下拉选择节点。
  - 支持可选绑定出口物理网卡（`interface-name`），兼容同时运行带虚拟网卡的游戏加速器。
  - 本地 SOCKS5 强制使用域名模式（`ATYP=0x03`），由代理落地节点远端解析推流域名，避免本地 DNS 污染。
- **原生主题融合 & 零弹窗体验**
  - 通过 `obs_frontend_is_theme_dark()` 自动跟随 OBS 深色（Yami）与浅色主题。
  - 面板内自带加载、成功对勾与错误提示动画，不弹白底系统消息框。

---

## 反作弊友好设计（ACE / Vanguard / EAC / BattlEye）

本插件从架构层规避所有游戏反作弊敏感行为：

- 仅加载在 `obs64.exe` 进程内，**绝不注入游戏进程、绝不碰游戏窗口或画面捕获**。
- **零高危 API**：不调用 `OpenProcess`、`Read/WriteProcessMemory`、`VirtualAllocEx`、`CreateRemoteThread`、`SetWindowsHookEx`、`GetAsyncKeyState`、`SendInput`、`BitBlt`、任何 API Hook（Detours/MinHook）或任何内核驱动（Wintun/WinDivert/Npcap）。
- **零进程扫描**：生成的 `mihomo` 临时配置强制写入 `find-process-mode: off` 与 `tun.enable: false`，不读取系统进程表，无需管理员权限。
- **CI 自动导入表审计**：每次 GitHub Actions 构建都会自动执行 `dumpbin /IMPORTS` 检查，确保产物不含禁用高危 API。

---

## 安装与使用

### 1. 准备插件与官方 `mihomo.exe`
1. 从本仓库 **Releases** 下载 `obs-mihomo-proxy-windows-x64.zip`（或自行按下方步骤编译）。
2. 从 [MetaCubeX/mihomo Releases](https://github.com/MetaCubeX/mihomo/releases) 下载 Windows 64 位原版 `mihomo.exe`（支持 `mieru` 需 **v1.19+**，支持 **Snell v6** 含 `userkey` 请使用 **v1.19.34+ / Prerelease-Alpha**）。

### 2. 安装到 OBS Studio（支持 OBS 30–33+）
先完全关闭 OBS，在解压/项目目录下运行：

```powershell
.\install_plugin.ps1 -MihomoExe "D:\path\to\mihomo.exe"
```

手动安装路径为：

```text
C:\ProgramData\obs-studio\plugins\obs_mihomo_proxy\
├── obs_mihomo_proxy.dll
├── mihomo.exe
└── data\
```

卸载插件：

```powershell
.\install_plugin.ps1 -Uninstall
```

### 3. 配置与推流
1. 在 OBS 原生 **「设置 -> 直播」** 正常配置你的平台（如 Twitch 选 `自动(推荐)`）与推流码。
2. 点击 OBS 顶部菜单 **「工具 -> 代理推流设置」**：
   - 勾选 **「开启独占代理推流」**；
   - 如同时使用带虚拟网卡的游戏加速器，可在 **「出口网卡」** 选择你的有线/Wi-Fi 物理网卡；
   - 填入你的 Clash / mihomo 订阅链接并点击 **「更新」**，在 **「选择节点」** 中选定推流节点；
   - 点击 **「测试连接」** 验证端到端 RTMP 握手延迟，确认亮绿灯后点击 **「确定」**。
3. 正常点击 OBS **「开始推流」** 即可。

---

## 本地从源码编译

需要 Rust stable 工具链（`x86_64-pc-windows-msvc` 或 `x86_64-pc-windows-gnu`）：

```powershell
git clone https://github.com/Rinne7zzz/obs-mihomo-proxy.git
cd obs-mihomo-proxy

# 运行单元测试（YAML 订阅解析、SOCKS5、RTMP 握手与 connect 改写）
cargo test

# 编译 Release 插件 DLL -> target\release\obs_mihomo_proxy.dll
cargo build --release
```

---

## 开源协议

本项目基于 [GPL-2.0-or-later](LICENSE) 开源。
