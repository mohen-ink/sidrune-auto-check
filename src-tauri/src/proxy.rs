use crate::models::{AppSettings, ProxyTestResult, ResolvedProxyInfo};
use reqwest::Client;
use std::time::{Duration, Instant};
use url::Url;

const GITHUB_PROBE_URL: &str = "https://api.github.com/zen";

#[derive(Debug, Clone)]
enum OsProxyDetection {
    Proxy(String),
    Pac(String),
    None,
}

/// Dynamically detects the active OS system proxy (never cached across calls).
fn detect_os_system_proxy() -> OsProxyDetection {
    #[cfg(target_os = "macos")]
    {
        if let Some(found) = detect_macos_proxy() {
            return found;
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(found) = detect_windows_proxy() {
            return found;
        }
    }

    // Fallback to environment variables when OS config is absent (e.g. Linux / terminal launch)
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                if let Some(norm) = normalize_proxy_url(trimmed) {
                    return OsProxyDetection::Proxy(norm);
                }
            }
        }
    }

    OsProxyDetection::None
}

#[cfg(target_os = "macos")]
fn detect_macos_proxy() -> Option<OsProxyDetection> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut map = std::collections::HashMap::<String, String>::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    let enabled = |k: &str| map.get(k).map(|v| v == "1").unwrap_or(false);

    if enabled("HTTPSEnable") {
        if let (Some(host), Some(port)) = (map.get("HTTPSProxy"), map.get("HTTPSPort")) {
            if !host.is_empty() && !port.is_empty() {
                return Some(OsProxyDetection::Proxy(format!("http://{host}:{port}")));
            }
        }
    }
    if enabled("HTTPEnable") {
        if let (Some(host), Some(port)) = (map.get("HTTPProxy"), map.get("HTTPPort")) {
            if !host.is_empty() && !port.is_empty() {
                return Some(OsProxyDetection::Proxy(format!("http://{host}:{port}")));
            }
        }
    }
    if enabled("SOCKSEnable") {
        if let (Some(host), Some(port)) = (map.get("SOCKSProxy"), map.get("SOCKSPort")) {
            if !host.is_empty() && !port.is_empty() {
                return Some(OsProxyDetection::Proxy(format!("socks5://{host}:{port}")));
            }
        }
    }
    if enabled("ProxyAutoConfigEnable") {
        if let Some(pac) = map.get("ProxyAutoConfigURLString") {
            if !pac.is_empty() {
                return Some(OsProxyDetection::Pac(pac.clone()));
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn detect_windows_proxy() -> Option<OsProxyDetection> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut proxy_enable = false;
    let mut proxy_server: Option<String> = None;
    let mut auto_config_url: Option<String> = None;

    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 {
            match parts[0] {
                "ProxyEnable" => {
                    proxy_enable = parts[2] == "0x1" || parts[2] == "1";
                }
                "ProxyServer" => {
                    proxy_server = Some(parts[2..].join(" "));
                }
                "AutoConfigURL" => {
                    auto_config_url = Some(parts[2..].join(" "));
                }
                _ => {}
            }
        }
    }

    if proxy_enable {
        if let Some(raw) = proxy_server {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if trimmed.contains('=') {
                    let mut https_p = None;
                    let mut http_p = None;
                    let mut socks_p = None;
                    for seg in trimmed.split(';') {
                        if let Some((proto, addr)) = seg.split_once('=') {
                            match proto.trim().to_lowercase().as_str() {
                                "https" => https_p = Some(addr.trim().to_string()),
                                "http" => http_p = Some(addr.trim().to_string()),
                                "socks" | "socks5" => socks_p = Some(addr.trim().to_string()),
                                _ => {}
                            }
                        }
                    }
                    if let Some(addr) = https_p.or(http_p) {
                        if let Some(norm) = normalize_proxy_url(&addr) {
                            return Some(OsProxyDetection::Proxy(norm));
                        }
                    }
                    if let Some(addr) = socks_p {
                        let with_scheme = if addr.contains("://") {
                            addr
                        } else {
                            format!("socks5://{addr}")
                        };
                        if let Some(norm) = normalize_proxy_url(&with_scheme) {
                            return Some(OsProxyDetection::Proxy(norm));
                        }
                    }
                } else if let Some(norm) = normalize_proxy_url(trimmed) {
                    return Some(OsProxyDetection::Proxy(norm));
                }
            }
        }
    }

    if let Some(pac) = auto_config_url {
        if !pac.trim().is_empty() {
            return Some(OsProxyDetection::Pac(pac.trim().to_string()));
        }
    }
    None
}

pub fn normalize_proxy_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&candidate).ok()?;
    match parsed.scheme() {
        "http" | "https" | "socks5" | "socks5h" => {
            if parsed.host_str().is_some() {
                Some(candidate.trim_end_matches('/').to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Resolves the effective proxy strictly for GitHub auto-update & connectivity tests.
pub fn resolve_github_proxy(settings: &AppSettings) -> ResolvedProxyInfo {
    let mode = match settings.github_proxy_mode.as_str() {
        "off" => "off",
        "custom" => "custom",
        _ => "auto",
    };

    let os_detected = detect_os_system_proxy();
    let system_proxy_url = match &os_detected {
        OsProxyDetection::Proxy(u) => Some(u.clone()),
        _ => None,
    };

    match mode {
        "off" => ResolvedProxyInfo {
            mode: "off".into(),
            effective_url: None,
            system_proxy_url,
            subtitle: "已关闭（直连 GitHub，忽略系统代理）".into(),
            is_direct: true,
            valid: true,
        },
        "custom" => {
            if settings.github_custom_proxy.trim().is_empty() {
                ResolvedProxyInfo {
                    mode: "custom".into(),
                    effective_url: None,
                    system_proxy_url,
                    subtitle: "请输入自定义代理地址（如 http://127.0.0.1:7897）".into(),
                    is_direct: false,
                    valid: false,
                }
            } else if let Some(norm) = normalize_proxy_url(&settings.github_custom_proxy) {
                ResolvedProxyInfo {
                    mode: "custom".into(),
                    effective_url: Some(norm.clone()),
                    system_proxy_url,
                    subtitle: format!("自定义代理：{norm}"),
                    is_direct: false,
                    valid: true,
                }
            } else {
                ResolvedProxyInfo {
                    mode: "custom".into(),
                    effective_url: None,
                    system_proxy_url,
                    subtitle: "代理格式无效（支持 http://、https://、socks5://）".into(),
                    is_direct: false,
                    valid: false,
                }
            }
        }
        _ => match os_detected {
            OsProxyDetection::Proxy(u) => ResolvedProxyInfo {
                mode: "auto".into(),
                effective_url: Some(u.clone()),
                system_proxy_url: Some(u.clone()),
                subtitle: format!("跟随系统代理：{u}"),
                is_direct: false,
                valid: true,
            },
            OsProxyDetection::Pac(pac) => ResolvedProxyInfo {
                mode: "auto".into(),
                effective_url: None,
                system_proxy_url: None,
                subtitle: format!("跟随系统代理：PAC ({pac})"),
                is_direct: true,
                valid: true,
            },
            OsProxyDetection::None => ResolvedProxyInfo {
                mode: "auto".into(),
                effective_url: None,
                system_proxy_url: None,
                subtitle: "跟随系统代理：未检测到（直连）".into(),
                is_direct: true,
                valid: true,
            },
        },
    }
}

/// Tests GitHub connectivity through the exact same proxy resolver used by the updater.
pub async fn test_github_connectivity(settings: &AppSettings) -> ProxyTestResult {
    let resolved = resolve_github_proxy(settings);
    if !resolved.valid {
        return ProxyTestResult {
            ok: false,
            latency_ms: None,
            proxy_used: None,
            message: resolved.subtitle,
        };
    }

    let mut builder = Client::builder()
        .timeout(Duration::from_secs(9))
        .connect_timeout(Duration::from_secs(7))
        .user_agent("SidruneAutoSign-Updater")
        .no_proxy();

    if let Some(ref proxy_url) = resolved.effective_url {
        match reqwest::Proxy::all(proxy_url) {
            Ok(p) => {
                builder = builder.proxy(p);
            }
            Err(e) => {
                return ProxyTestResult {
                    ok: false,
                    latency_ms: None,
                    proxy_used: Some(proxy_url.clone()),
                    message: format!("代理地址无效：{e}"),
                };
            }
        }
    }

    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            return ProxyTestResult {
                ok: false,
                latency_ms: None,
                proxy_used: resolved.effective_url,
                message: format!("初始化客户端失败：{e}"),
            };
        }
    };

    let start = Instant::now();
    match client.get(GITHUB_PROBE_URL).send().await {
        Ok(resp) => {
            let elapsed = start.elapsed().as_millis() as u64;
            let status = resp.status();
            if status.is_success() {
                ProxyTestResult {
                    ok: true,
                    latency_ms: Some(elapsed),
                    proxy_used: resolved.effective_url,
                    message: format!("连接成功 ({elapsed} ms)"),
                }
            } else if status.as_u16() == 403 || status.as_u16() == 429 {
                ProxyTestResult {
                    ok: false,
                    latency_ms: Some(elapsed),
                    proxy_used: resolved.effective_url,
                    message: format!("GitHub 限流 (HTTP {})", status.as_u16()),
                }
            } else {
                ProxyTestResult {
                    ok: false,
                    latency_ms: Some(elapsed),
                    proxy_used: resolved.effective_url,
                    message: format!("连接异常 (HTTP {})", status.as_u16()),
                }
            }
        }
        Err(err) => {
            let msg = classify_reqwest_error(&err, resolved.effective_url.is_some());
            ProxyTestResult {
                ok: false,
                latency_ms: None,
                proxy_used: resolved.effective_url,
                message: msg,
            }
        }
    }
}

pub fn classify_reqwest_error(err: &reqwest::Error, has_proxy: bool) -> String {
    let raw = err.to_string().to_lowercase();
    if err.is_timeout() || raw.contains("timed out") {
        if has_proxy {
            "连接超时，请检查代理是否可用".into()
        } else {
            "直连 GitHub 超时，建议开启代理".into()
        }
    } else if raw.contains("connection refused") || raw.contains("proxy") {
        "代理连接失败（目标端口未监听或被拒绝）".into()
    } else if raw.contains("certificate") || raw.contains("tls") || raw.contains("ssl") {
        "TLS / 证书校验失败".into()
    } else if err.is_connect() {
        if has_proxy {
            "无法连接到代理或 GitHub".into()
        } else {
            "无法直连 GitHub，建议检查网络或开启代理".into()
        }
    } else {
        format!("网络错误：{err}")
    }
}
