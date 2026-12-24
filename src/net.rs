//! Общая настройка запросов в интернет.

use std::time::Duration;
use anyhow::Result;
use std::io::Read;
use ureq::config::{ConfigBuilder, IpFamily};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

/// Сертификаты берём у системы, а не вшитые: так работает и за антивирусом,
/// который проверяет трафик своим сертификатом.
pub fn builder() -> ConfigBuilder<AgentScope> {
    let mut b = ureq::Agent::config_builder();
    if let Some(p) = system_proxy() {
        b = b.proxy(Some(p));
    }
    b
        // Сломанный IPv6 у провайдера встречается часто, а перебирать адреса долго.
        .ip_family(IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
}

/// Для коротких запросов.
pub fn http() -> ureq::Agent {
    builder().timeout_global(Some(Duration::from_secs(20))).build().into()
}

/// Прокси из настроек Windows, например от VPN-программы.
fn system_proxy() -> Option<ureq::Proxy> {
    let (kind, host, port) = parse_proxy(&sys::proxy()?)?;
    ureq::Proxy::builder(kind).host(&host).port(port).no_proxy("localhost").no_proxy("127.0.0.1").build().ok()
}

/// Windows хранит либо «адрес:порт», либо «http=…;https=…;socks=…».
fn parse_proxy(s: &str) -> Option<(ureq::ProxyProtocol, String, u16)> {
    use ureq::ProxyProtocol::{Http, Socks5};
    let items: Vec<&str> = s.split([';', ' ']).map(str::trim).filter(|x| !x.is_empty()).collect();
    let named = |k: &str| items.iter().find_map(|i| i.strip_prefix(k));
    let (kind, addr) = if let Some(a) = named("https=").or_else(|| named("http=")) {
        (Http, a)
    } else if let Some(a) = named("socks=") {
        (Socks5, a)
    } else {
        (Http, *items.iter().find(|i| !i.contains('='))?)
    };
    let addr = addr.rsplit("//").next()?.trim_end_matches('/');
    let (host, port) = addr.rsplit_once(':').unwrap_or((addr, "80"));
    Some((kind, host.to_string(), port.parse().ok()?))
}

/// Ответ сервера с файлом.
pub struct Download {
    pub status: u16,
    /// Сколько байт придёт в этом ответе.
    pub length: Option<u64>,
    /// Полный размер файла, если отдали кусок.
    pub total: Option<u64>,
    pub body: Box<dyn Read>,
}

/// «bytes 0-9/100» → 100
fn total(range: &str) -> Option<u64> {
    range.rsplit('/').next()?.trim().parse().ok()
}

/// Открывает файл для скачивания, начиная с байта `from`.
/// `native` — через сеть самой Windows: она знает про прокси, VPN и сертификаты то же, что и браузер.
pub fn download(url: &str, from: u64, native: bool) -> Result<Download> {
    if native {
        if let Some(d) = sys::download(url, from) {
            return d;
        }
    }
    let agent: ureq::Agent = builder()
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // Сеть могла замолчать посреди файла: переподключаемся и продолжаем с того же места.
        .timeout_recv_body(Some(Duration::from_secs(300)))
        .build()
        .into();
    let mut req = agent.get(url);
    if from > 0 {
        req = req.header("Range", format!("bytes={from}-"));
    }
    let resp = req.call()?;
    let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok());
    Ok(Download {
        status: resp.status().as_u16(),
        length: h("content-length").and_then(|v| v.parse().ok()),
        total: h("content-range").and_then(total),
        body: Box::new(resp.into_body().into_with_config().limit(u64::MAX).reader()),
    })
}

#[cfg(windows)]
mod sys {
    use super::Download;
    use anyhow::{bail, Result};
    use std::ffi::c_void;
    use std::io::Read;
    use windows::core::{w, HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{GetLastError, GlobalFree, HGLOBAL};
    use windows::Win32::Networking::WinHttp::{WinHttpGetIEProxyConfigForCurrentUser, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG};
    use windows::Win32::Networking::WinInet::*;

    pub fn proxy() -> Option<String> {
        unsafe {
            let mut c = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
            WinHttpGetIEProxyConfigForCurrentUser(&mut c).ok()?;
            let take = |p: PWSTR| {
                if p.is_null() {
                    return None;
                }
                let s = p.to_string().ok();
                let _ = GlobalFree(Some(HGLOBAL(p.0 as _)));
                s.filter(|s| !s.trim().is_empty())
            };
            take(c.lpszAutoConfigUrl);
            take(c.lpszProxyBypass);
            take(c.lpszProxy)
        }
    }

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            let _ = unsafe { InternetCloseHandle(self.0) };
        }
    }

    /// Соединение закрывается раньше сеанса: поля освобождаются по порядку.
    struct Body {
        file: Handle,
        _session: Handle,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut n = 0;
            unsafe { InternetReadFile(self.file.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut n) }
                .map_err(|_| std::io::Error::other(explain()))?;
            Ok(n as usize)
        }
    }

    fn explain() -> String {
        let code = unsafe { GetLastError() }.0;
        let what = match code {
            ERROR_INTERNET_TIMEOUT => "сервер не отвечает",
            ERROR_INTERNET_NAME_NOT_RESOLVED => "не найден адрес сервера, похоже, нет интернета",
            ERROR_INTERNET_CANNOT_CONNECT => "не получается подключиться к серверу",
            ERROR_INTERNET_SEC_CERT_DATE_INVALID => "сертификат не подходит по дате, проверь часы на компьютере",
            ERROR_INTERNET_INVALID_CA | ERROR_INTERNET_SEC_CERT_CN_INVALID | ERROR_INTERNET_SEC_CERT_ERRORS
            | ERROR_INTERNET_SEC_CERT_NO_REV | ERROR_INTERNET_SEC_CERT_REV_FAILED | ERROR_INTERNET_SEC_CERT_REVOKED => "Windows не доверяет сертификату сервера",
            _ => "связь оборвалась",
        };
        format!("{what} (код {code})")
    }

    fn header(h: &Handle, what: u32) -> Option<String> {
        let mut buf = [0u16; 128];
        let mut len = size_of_val(&buf) as u32;
        unsafe { HttpQueryInfoW(h.0, what, Some(buf.as_mut_ptr() as _), &mut len, None) }.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize / 2]))
    }

    pub fn download(url: &str, from: u64) -> Option<Result<Download>> {
        Some(open(url, from))
    }

    fn open(url: &str, from: u64) -> Result<Download> {
        unsafe {
            let session = Handle(InternetOpenW(w!("Vibe"), INTERNET_OPEN_TYPE_PRECONFIG.0 as u32, PCWSTR::null(), PCWSTR::null(), 0));
            if session.0.is_null() {
                bail!("{}", explain());
            }
            for opt in [INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_SEND_TIMEOUT, INTERNET_OPTION_RECEIVE_TIMEOUT] {
                let ms: u32 = 20_000;
                let _ = InternetSetOptionW(Some(session.0), opt, Some(&ms as *const u32 as _), 4);
            }
            let range: Vec<u16> = if from > 0 { format!("Range: bytes={from}-\r\n").encode_utf16().collect() } else { vec![] };
            let flags = INTERNET_FLAG_SECURE | INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_UI | INTERNET_FLAG_NO_COOKIES;
            let file = Handle(InternetOpenUrlW(session.0, &HSTRING::from(url), (!range.is_empty()).then_some(&range[..]), flags, None));
            if file.0.is_null() {
                bail!("{}", explain());
            }
            Ok(Download {
                status: header(&file, HTTP_QUERY_STATUS_CODE).and_then(|s| s.trim().parse().ok()).unwrap_or(0),
                length: header(&file, HTTP_QUERY_CONTENT_LENGTH).and_then(|s| s.trim().parse().ok()),
                total: header(&file, HTTP_QUERY_CONTENT_RANGE).and_then(|s| super::total(&s)),
                body: Box::new(Body { file, _session: session }),
            })
        }
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn proxy() -> Option<String> {
        None
    }
    pub fn download(_: &str, _: u64) -> Option<anyhow::Result<super::Download>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::ProxyProtocol::{Http, Socks5};

    #[test]
    fn proxies() {
        assert_eq!(parse_proxy("127.0.0.1:2080"), Some((Http, "127.0.0.1".into(), 2080)));
        assert_eq!(parse_proxy("http=a:1;https=b:2"), Some((Http, "b".into(), 2)));
        assert_eq!(parse_proxy("socks=127.0.0.1:1080"), Some((Socks5, "127.0.0.1".into(), 1080)));
        assert_eq!(parse_proxy("http://p.local:3128/"), Some((Http, "p.local".into(), 3128)));
        assert_eq!(parse_proxy(""), None);
    }
}
