use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::Duration;

fn socks5_reply_error(code: u8) -> &'static str {
    match code {
        0x01 => "通用 SOCKS 服务器错误（节点连接远端失败）",
        0x02 => "规则集禁止连接",
        0x03 => "目标网络不可达",
        0x04 => "目标主机不可达",
        0x05 => "目标拒绝连接",
        0x06 => "TTL 超时",
        0x07 => "不支持的 SOCKS 命令",
        0x08 => "不支持的地址类型",
        _ => "未知 SOCKS5 错误",
    }
}

/// Connects to `target_host:target_port` via a local SOCKS5 proxy using RFC 1929
/// username/password auth and ATYP=0x03 (domain name) so DNS is resolved remotely
/// by the proxy exit node (zero local DNS pollution).
pub fn connect_socks5(
    proxy_addr: SocketAddr,
    auth: Option<(&str, &str)>,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect_timeout(&proxy_addr, timeout)
        .map_err(|e| format!("无法连接本地 mihomo SOCKS5 ({proxy_addr}): {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    // 1. Method negotiation
    if let Some((user, pass)) = auth {
        stream
            .write_all(&[0x05, 0x01, 0x02])
            .map_err(|e| format!("SOCKS5 握手发送失败: {e}"))?;
        let mut resp = [0u8; 2];
        stream
            .read_exact(&mut resp)
            .map_err(|e| format!("SOCKS5 握手响应读取失败: {e}"))?;
        if resp[0] != 0x05 || resp[1] != 0x02 {
            return Err(format!(
                "SOCKS5 认证协商失败 (ver={}, method={})",
                resp[0], resp[1]
            ));
        }

        // RFC 1929 username/password sub-negotiation
        let ub = user.as_bytes();
        let pb = pass.as_bytes();
        if ub.len() > 255 || pb.len() > 255 {
            return Err("SOCKS5 账密长度超限".to_string());
        }
        let mut auth_req = Vec::with_capacity(3 + ub.len() + pb.len());
        auth_req.push(0x01);
        auth_req.push(ub.len() as u8);
        auth_req.extend_from_slice(ub);
        auth_req.push(pb.len() as u8);
        auth_req.extend_from_slice(pb);
        stream
            .write_all(&auth_req)
            .map_err(|e| format!("SOCKS5 认证发送失败: {e}"))?;

        let mut auth_resp = [0u8; 2];
        stream
            .read_exact(&mut auth_resp)
            .map_err(|e| format!("SOCKS5 认证响应读取失败: {e}"))?;
        if auth_resp[0] != 0x01 || auth_resp[1] != 0x00 {
            return Err(format!("SOCKS5 认证被拒绝 (status={})", auth_resp[1]));
        }
    } else {
        stream
            .write_all(&[0x05, 0x01, 0x00])
            .map_err(|e| format!("SOCKS5 无认证握手发送失败: {e}"))?;
        let mut resp = [0u8; 2];
        stream
            .read_exact(&mut resp)
            .map_err(|e| format!("SOCKS5 无认证握手读取失败: {e}"))?;
        if resp[0] != 0x05 || resp[1] != 0x00 {
            return Err(format!(
                "SOCKS5 协商失败 (ver={}, method={})",
                resp[0], resp[1]
            ));
        }
    }

    // 2. CONNECT request
    let mut req = Vec::with_capacity(7 + target_host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]); // VER=5, CMD=CONNECT, RSV=0
    match target_host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            req.push(0x01);
            req.extend_from_slice(&v4.octets());
        }
        Ok(IpAddr::V6(v6)) => {
            req.push(0x04);
            req.extend_from_slice(&v6.octets());
        }
        Err(_) => {
            let hb = target_host.as_bytes();
            if hb.is_empty() || hb.len() > 255 {
                return Err(format!("目标域名长度无效: {target_host}"));
            }
            req.push(0x03); // ATYP = Domain name (remote DNS resolution!)
            req.push(hb.len() as u8);
            req.extend_from_slice(hb);
        }
    }
    req.extend_from_slice(&target_port.to_be_bytes());

    stream
        .write_all(&req)
        .map_err(|e| format!("SOCKS5 CONNECT 发送失败: {e}"))?;

    // 3. CONNECT reply
    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| format!("SOCKS5 CONNECT 响应读取失败（节点可能超时或不可用）: {e}"))?;
    if hdr[0] != 0x05 {
        return Err(format!("无效 SOCKS5 响应版本: {}", hdr[0]));
    }
    if hdr[1] != 0x00 {
        return Err(format!(
            "代理节点连接目标 {target_host}:{target_port} 失败：{} (0x{:02x})",
            socks5_reply_error(hdr[1]),
            hdr[1]
        ));
    }

    // Drain BND.ADDR + BND.PORT
    match hdr[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream
                .read_exact(&mut skip)
                .map_err(|e| format!("读取 SOCKS5 IPv4 绑定地址失败: {e}"))?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .map_err(|e| format!("读取 SOCKS5 域名长度失败: {e}"))?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream
                .read_exact(&mut skip)
                .map_err(|e| format!("读取 SOCKS5 域名绑定地址失败: {e}"))?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream
                .read_exact(&mut skip)
                .map_err(|e| format!("读取 SOCKS5 IPv6 绑定地址失败: {e}"))?;
        }
        other => {
            return Err(format!("SOCKS5 响应包含未知地址类型: 0x{other:02x}"));
        }
    }

    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn test_socks5_auth_and_domain_connect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut m = [0u8; 3];
            s.read_exact(&mut m).unwrap();
            assert_eq!(m, [0x05, 0x01, 0x02]);
            s.write_all(&[0x05, 0x02]).unwrap();

            // RFC 1929 auth
            let mut hdr = [0u8; 2];
            s.read_exact(&mut hdr).unwrap();
            assert_eq!(hdr[0], 0x01);
            let mut u = vec![0u8; hdr[1] as usize];
            s.read_exact(&mut u).unwrap();
            let mut plen = [0u8; 1];
            s.read_exact(&mut plen).unwrap();
            let mut p = vec![0u8; plen[0] as usize];
            s.read_exact(&mut p).unwrap();
            assert_eq!(String::from_utf8(u).unwrap(), "testuser");
            assert_eq!(String::from_utf8(p).unwrap(), "testpass");
            s.write_all(&[0x01, 0x00]).unwrap();

            // CONNECT
            let mut req_hdr = [0u8; 5];
            s.read_exact(&mut req_hdr).unwrap();
            assert_eq!(&req_hdr[0..4], &[0x05, 0x01, 0x00, 0x03]);
            let mut domain = vec![0u8; req_hdr[4] as usize];
            s.read_exact(&mut domain).unwrap();
            let mut port_b = [0u8; 2];
            s.read_exact(&mut port_b).unwrap();
            assert_eq!(
                String::from_utf8(domain).unwrap(),
                "ingest.global-contribute.live-video.net"
            );
            assert_eq!(u16::from_be_bytes(port_b), 443);

            // Success reply
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .unwrap();

            // Echo payload
            let mut ping = [0u8; 4];
            s.read_exact(&mut ping).unwrap();
            s.write_all(&ping).unwrap();
        });

        let mut client = connect_socks5(
            addr,
            Some(("testuser", "testpass")),
            "ingest.global-contribute.live-video.net",
            443,
            Duration::from_secs(3),
        )
        .unwrap();
        client.write_all(b"PING").unwrap();
        let mut pong = [0u8; 4];
        client.read_exact(&mut pong).unwrap();
        assert_eq!(&pong, b"PING");
        server.join().unwrap();
    }
}
