use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::obs_ffi;

pub const INTERNAL_NODE_NAME: &str = "obs-stream-node";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredNode {
    pub name: String,
    pub proxy_type: String,
    pub server: String,
    pub raw_yaml: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginConfig {
    pub enabled: bool,
    pub local_port: u16,
    #[serde(default)]
    pub target_url: String,
    #[serde(default)]
    pub mihomo_path: String,
    #[serde(default)]
    pub interface_name: String,
    #[serde(default)]
    pub subscription_url: String,
    #[serde(default)]
    pub selected_node: String,
    #[serde(default)]
    pub nodes: Vec<StoredNode>,
    #[serde(default)]
    pub node_yaml: String,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            local_port: 19350,
            target_url: String::new(),
            mihomo_path: String::new(),
            interface_name: String::new(),
            subscription_url: String::new(),
            selected_node: String::new(),
            nodes: Vec::new(),
            node_yaml: String::new(),
        }
    }
}

impl PluginConfig {
    /// Returns the YAML snippet of the active node (selected node from subscription,
    /// falling back to legacy `node_yaml`).
    pub fn active_node_yaml(&self) -> Option<&str> {
        if !self.selected_node.is_empty() {
            if let Some(n) = self.nodes.iter().find(|n| n.name == self.selected_node) {
                return Some(&n.raw_yaml);
            }
        }
        if let Some(first) = self.nodes.first() {
            return Some(&first.raw_yaml);
        }
        if !self.node_yaml.trim().is_empty() {
            return Some(&self.node_yaml);
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRtmpUrl {
    pub is_tls: bool,
    pub host: String,
    pub port: u16,
    pub app: String,
    pub tc_url: String,
}

pub fn parse_rtmp_url(raw: &str) -> Result<ParsedRtmpUrl, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (is_tls, rest) = if let Some(r) = trimmed.strip_prefix("rtmps://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("rtmp://") {
        (false, r)
    } else {
        return Err("目标推流地址必须以 rtmp:// 或 rtmps:// 开头".to_string());
    };

    let (authority, app) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx + 1..].trim_matches('/')),
        None => (rest, "app"),
    };

    if authority.is_empty() {
        return Err("目标推流地址缺少主机名".to_string());
    }

    let default_port = if is_tls { 443 } else { 1935 };
    let (host, port) = if authority.starts_with('[') {
        let close = authority
            .find(']')
            .ok_or_else(|| "IPv6 主机地址缺少闭合括号 ']'".to_string())?;
        let h = &authority[1..close];
        let after = &authority[close + 1..];
        let p = if let Some(port_str) = after.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| format!("无效端口号: {port_str}"))?
        } else if after.is_empty() {
            default_port
        } else {
            return Err(format!("无效主机地址格式: {authority}"));
        };
        (h.to_string(), p)
    } else if let Some(colon) = authority.rfind(':') {
        let h = &authority[..colon];
        let port_str = &authority[colon + 1..];
        let p = port_str
            .parse::<u16>()
            .map_err(|_| format!("无效端口号: {port_str}"))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), default_port)
    };

    if host.is_empty() {
        return Err("目标推流地址主机名为空".to_string());
    }

    let app_str = if app.is_empty() {
        "app".to_string()
    } else {
        app.to_string()
    };

    let scheme = if is_tls { "rtmps" } else { "rtmp" };
    let tc_url = if port == default_port {
        format!("{scheme}://{host}/{app_str}")
    } else {
        format!("{scheme}://{host}:{port}/{app_str}")
    };

    Ok(ParsedRtmpUrl {
        is_tls,
        host,
        port,
        app: app_str,
        tc_url,
    })
}

fn dedent_yaml(input: &str) -> String {
    let lines: Vec<&str> = input.lines().collect();
    let min_indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);

    lines
        .into_iter()
        .map(|l| {
            if l.len() >= min_indent && !l.trim().is_empty() {
                &l[min_indent..]
            } else {
                l.trim_start()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Extracts just the top-level `proxies:` block from a full Clash YAML text,
/// allowing recovery even if an airport subscription has malformed entries under
/// `rules:` or other unrelated top-level keys.
fn extract_proxies_block(raw: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut in_proxies = false;
    for line in raw.lines() {
        let trimmed_start = line.trim_start_matches([' ', '\t']);
        if !in_proxies {
            if !line.starts_with([' ', '\t']) && trimmed_start.starts_with("proxies:") {
                in_proxies = true;
                out.push(line);
            }
        } else {
            // Stop at next top-level key (column 0, non-comment, non-list, contains ':')
            let is_top_level_key = !line.is_empty()
                && !line.starts_with([' ', '\t', '#', '-'])
                && line.contains(':');
            if is_top_level_key {
                break;
            }
            out.push(line);
        }
    }
    if in_proxies && out.len() > 1 {
        Some(out.join("\n"))
    } else {
        None
    }
}

fn mapping_to_stored_node(map: &Mapping) -> Option<StoredNode> {
    let raw_type = map
        .get(Value::String("type".to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let proxy_type = if raw_type.eq_ignore_ascii_case("snell") {
        match map
            .get(Value::String("version".to_string()))
            .and_then(|v| v.as_u64())
        {
            Some(ver) => format!("snell v{ver}"),
            None => raw_type,
        }
    } else {
        raw_type
    };
    let server = map
        .get(Value::String("server".to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let name = map
        .get(Value::String("name".to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{proxy_type}@{server}"));

    let raw_yaml = serde_yaml::to_string(&Value::Mapping(map.clone())).ok()?;
    Some(StoredNode {
        name,
        proxy_type,
        server,
        raw_yaml,
    })
}

/// Parses one or many nodes from a full Clash/mihomo YAML profile (`proxies: [...]`),
/// a YAML sequence of nodes (`- {name: ..., ...}`), or a single node mapping.
pub fn parse_nodes_from_yaml(raw_yaml: &str) -> Result<Vec<StoredNode>, String> {
    let cleaned = raw_yaml.trim_start_matches('\u{FEFF}').trim();
    if cleaned.is_empty() {
        return Err("订阅内容为空".to_string());
    }

    let parsed: Value = match serde_yaml::from_str::<Value>(&dedent_yaml(cleaned)) {
        Ok(v) => v,
        Err(full_err) => {
            if let Some(block) = extract_proxies_block(cleaned) {
                serde_yaml::from_str::<Value>(&block)
                    .map_err(|e| format!("解析 Clash YAML 的 proxies 段失败：{e}"))?
            } else {
                return Err(format!("无法解析订阅内容为 Clash/mihomo YAML：{full_err}"));
            }
        }
    };

    let mut nodes = Vec::new();
    match parsed {
        Value::Mapping(mut m) => {
            if let Some(Value::Sequence(seq)) = m.remove(Value::String("proxies".to_string())) {
                for item in seq {
                    if let Value::Mapping(pm) = item {
                        if let Some(node) = mapping_to_stored_node(&pm) {
                            nodes.push(node);
                        }
                    }
                }
            } else if let Some(node) = mapping_to_stored_node(&m) {
                nodes.push(node);
            }
        }
        Value::Sequence(seq) => {
            for item in seq {
                if let Value::Mapping(pm) = item {
                    if let Some(node) = mapping_to_stored_node(&pm) {
                        nodes.push(node);
                    }
                }
            }
        }
        _ => {}
    }

    if nodes.is_empty() {
        return Err(
            "未在订阅中找到有效节点（确认订阅返回的是 Clash / mihomo YAML 格式，包含 proxies 字段）"
                .to_string(),
        );
    }

    // Deduplicate identical node names so selection is always unambiguous.
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for node in &mut nodes {
        let count = seen.entry(node.name.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            node.name = format!("{} #{}", node.name, *count);
        }
    }

    Ok(nodes)
}

fn http_get_text(url: &str, accept_invalid_certs: bool) -> Result<String, String> {
    let mut tls_builder = native_tls::TlsConnector::builder();
    if accept_invalid_certs {
        tls_builder.danger_accept_invalid_certs(true);
        tls_builder.danger_accept_invalid_hostnames(true);
    }
    let tls = tls_builder
        .build()
        .map_err(|e| format!("初始化 TLS 失败: {e}"))?;

    let agent = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .redirects(5)
        .build();

    let resp = agent
        .get(url)
        .set("User-Agent", "clash-verge/v2.4.0 clash.meta mihomo/1.19.34")
        .set("Accept", "application/yaml, text/yaml, text/plain, */*")
        .call()
        .map_err(|e| format!("{e}"))?;

    resp.into_string()
        .map_err(|e| format!("读取订阅响应内容失败: {e}"))
}

/// Loads Clash/mihomo nodes from an HTTP(S) subscription URL, a local `.yaml`/`.yml` file,
/// or directly pasted YAML text.
pub fn fetch_or_parse_subscription(input: &str) -> Result<Vec<StoredNode>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请先输入 Clash / mihomo 订阅链接。".to_string());
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        obs_ffi::log_info("正在拉取 Clash / mihomo 订阅...");
        let body = match http_get_text(trimmed, false) {
            Ok(text) => text,
            Err(first_err) => {
                // Self-hosted IP subscription endpoints often use self-signed certificates.
                let is_tls_err = first_err.contains("Tls")
                    || first_err.contains("TLS")
                    || first_err.contains("cert")
                    || first_err.contains("Cert")
                    || first_err.contains("certificate")
                    || first_err.contains("0x800B");
                if lower.starts_with("https://") && is_tls_err {
                    obs_ffi::log_warn(
                        "订阅服务器证书未通过系统校验（可能为自签名 IP 证书），尝试兼容模式拉取",
                    );
                    http_get_text(trimmed, true)
                        .map_err(|e| format!("拉取订阅失败：{e}"))?
                } else {
                    return Err(format!("拉取订阅失败：{first_err}"));
                }
            }
        };
        return parse_nodes_from_yaml(&body);
    }

    // Local YAML file path support
    let path = Path::new(trimmed.trim_matches('"'));
    if path.is_file() {
        let content =
            fs::read_to_string(path).map_err(|e| format!("读取本地 YAML 文件失败: {e}"))?;
        return parse_nodes_from_yaml(&content);
    }

    // Fallback: inline YAML node snippet
    parse_nodes_from_yaml(trimmed)
}

#[derive(Debug, Clone)]
pub struct ParsedNodeSummary {
    pub display_name: String,
    pub proxy_type: String,
    pub server: String,
    pub mihomo_config_yaml: String,
}

/// Builds a minimal, strictly isolated mihomo config (loopback SOCKS5 only,
/// random auth, NO TUN, NO DNS listener, NO process inspection).
pub fn build_mihomo_config_yaml(
    node_yaml: &str,
    socks_port: u16,
    socks_user: &str,
    socks_pass: &str,
    interface_name: &str,
) -> Result<ParsedNodeSummary, String> {
    let cleaned = dedent_yaml(node_yaml);
    if cleaned.trim().is_empty() {
        return Err("尚未选择任何代理节点，请先拉取订阅并选择节点。".to_string());
    }

    let parsed: Value =
        serde_yaml::from_str(&cleaned).map_err(|e| format!("节点配置语法错误：{e}"))?;

    let mut proxy_map: Mapping = match parsed {
        Value::Mapping(mut m) => {
            if let Some(proxies_val) = m.remove(Value::String("proxies".to_string())) {
                match proxies_val {
                    Value::Sequence(mut seq) if !seq.is_empty() => match seq.remove(0) {
                        Value::Mapping(inner) => inner,
                        _ => return Err("proxies 列表第一项必须是节点对象".to_string()),
                    },
                    _ => return Err("proxies 字段必须包含至少一个节点".to_string()),
                }
            } else {
                m
            }
        }
        Value::Sequence(mut seq) if !seq.is_empty() => match seq.remove(0) {
            Value::Mapping(inner) => inner,
            _ => return Err("YAML 列表第一项必须是节点对象".to_string()),
        },
        _ => return Err("节点格式无效，请先重新更新订阅并选择节点".to_string()),
    };

    let proxy_type = proxy_map
        .get(Value::String("type".to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "节点缺少有效的 `type` 字段".to_string())?;

    let server = proxy_map
        .get(Value::String("server".to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "节点缺少有效的 `server` 字段".to_string())?;

    let display_name = proxy_map
        .get(Value::String("name".to_string()))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{proxy_type}@{server}"));

    proxy_map.insert(
        Value::String("name".to_string()),
        Value::String(INTERNAL_NODE_NAME.to_string()),
    );

    let iface = interface_name.trim();
    if !iface.is_empty() {
        proxy_map.insert(
            Value::String("interface-name".to_string()),
            Value::String(iface.to_string()),
        );
    }

    let mut root = Mapping::new();
    root.insert(Value::String("mode".into()), Value::String("rule".into()));
    root.insert(Value::String("allow-lan".into()), Value::Bool(false));
    root.insert(
        Value::String("bind-address".into()),
        Value::String("127.0.0.1".into()),
    );
    root.insert(
        Value::String("socks-port".into()),
        Value::Number(serde_yaml::Number::from(socks_port)),
    );
    root.insert(
        Value::String("authentication".into()),
        Value::Sequence(vec![Value::String(format!("{socks_user}:{socks_pass}"))]),
    );
    root.insert(
        Value::String("log-level".into()),
        Value::String("warning".into()),
    );
    root.insert(Value::String("ipv6".into()), Value::Bool(false));
    root.insert(Value::String("unified-delay".into()), Value::Bool(false));
    root.insert(
        Value::String("find-process-mode".into()),
        Value::String("off".into()),
    );
    root.insert(Value::String("geo-auto-update".into()), Value::Bool(false));

    if !iface.is_empty() {
        root.insert(
            Value::String("interface-name".into()),
            Value::String(iface.to_string()),
        );
    }

    let mut tun = Mapping::new();
    tun.insert(Value::String("enable".into()), Value::Bool(false));
    root.insert(Value::String("tun".into()), Value::Mapping(tun));

    let mut dns = Mapping::new();
    dns.insert(Value::String("enable".into()), Value::Bool(false));
    root.insert(Value::String("dns".into()), Value::Mapping(dns));

    root.insert(
        Value::String("proxies".into()),
        Value::Sequence(vec![Value::Mapping(proxy_map)]),
    );
    root.insert(
        Value::String("rules".into()),
        Value::Sequence(vec![Value::String(format!("MATCH,{INTERNAL_NODE_NAME}"))]),
    );

    let mihomo_config_yaml = serde_yaml::to_string(&Value::Mapping(root))
        .map_err(|e| format!("序列化 mihomo 配置失败：{e}"))?;

    Ok(ParsedNodeSummary {
        display_name,
        proxy_type,
        server,
        mihomo_config_yaml,
    })
}

pub fn config_file_path() -> PathBuf {
    if let Some(p) = obs_ffi::get_module_config_file("config.json") {
        return p;
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata)
            .join("obs-studio")
            .join("plugin_config")
            .join("obs-mihomo-proxy")
            .join("config.json");
    }
    PathBuf::from("obs-mihomo-proxy-config.json")
}

pub fn load_config() -> PluginConfig {
    let path = config_file_path();
    match fs::read_to_string(&path) {
        Ok(content) => match serde_json::from_str::<PluginConfig>(&content) {
            Ok(cfg) => cfg,
            Err(e) => {
                obs_ffi::log_warn(&format!("配置文件解析失败，已回退默认配置: {e}"));
                PluginConfig::default()
            }
        },
        Err(_) => PluginConfig::default(),
    }
}

pub fn save_config(cfg: &PluginConfig) -> Result<PathBuf, String> {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("写入配置文件失败: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_rtmp_urls() {
        let u1 = parse_rtmp_url("rtmps://ingest.global-contribute.live-video.net/app").unwrap();
        assert!(u1.is_tls);
        assert_eq!(u1.host, "ingest.global-contribute.live-video.net");
        assert_eq!(u1.port, 443);
        assert_eq!(u1.app, "app");
    }

    #[test]
    fn test_parse_multi_node_clash_subscription() {
        let sub = r#"
port: 7890
proxies:
  - {name: "HK Mieru 01", type: mieru, server: 1.2.3.4, port-range: 2000-2010, transport: TCP, username: u, password: p}
  - name: "JP VLESS 02"
    type: vless
    server: 5.6.7.8
    port: 443
    uuid: 00000000-0000-0000-0000-000000000000
proxy-groups:
  - name: PROXY
    type: select
    proxies: [HK Mieru 01, JP VLESS 02]
rules:
  - MATCH,PROXY
"#;
        let nodes = parse_nodes_from_yaml(sub).unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].name, "HK Mieru 01");
        assert_eq!(nodes[0].proxy_type, "mieru");
        assert_eq!(nodes[1].name, "JP VLESS 02");
        assert_eq!(nodes[1].proxy_type, "vless");

        let built = build_mihomo_config_yaml(&nodes[0].raw_yaml, 51234, "u1", "p1", "以太网").unwrap();
        assert_eq!(built.proxy_type, "mieru");
        assert!(built.mihomo_config_yaml.contains("MATCH,obs-stream-node"));
        assert!(built.mihomo_config_yaml.contains("find-process-mode: off"));
    }

    #[test]
    fn test_parse_snell_v6_subscription_and_userkey() {
        let sub = r#"
proxies:
  - name: "HK Snell v6"
    type: snell
    server: 1.2.3.4
    port: 8443
    psk: "1234567890abcdef1234567890"
    version: 6
    mode: default
    userkey: "client-001"
    reuse: true
    udp: true
"#;
        let nodes = parse_nodes_from_yaml(sub).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "HK Snell v6");
        assert_eq!(nodes[0].proxy_type, "snell v6");

        let built = build_mihomo_config_yaml(&nodes[0].raw_yaml, 51235, "u2", "p2", "").unwrap();
        assert_eq!(built.proxy_type, "snell");
        assert!(built.mihomo_config_yaml.contains("version: 6"));
        assert!(built.mihomo_config_yaml.contains("mode: default"));
        assert!(built.mihomo_config_yaml.contains("userkey: client-001"));
        assert!(built.mihomo_config_yaml.contains("reuse: true"));
    }
}
