use std::{ffi::c_void, ptr::null, slice};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_AUTO_DETECT_TYPE_DHCP,
        WINHTTP_AUTO_DETECT_TYPE_DNS_A, WINHTTP_AUTOPROXY_AUTO_DETECT,
        WINHTTP_AUTOPROXY_CONFIG_URL, WINHTTP_AUTOPROXY_OPTIONS,
        WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO, WinHttpCloseHandle,
        WinHttpGetIEProxyConfigForCurrentUser, WinHttpGetProxyForUrl, WinHttpOpen,
        WinHttpSetTimeouts,
    },
};

struct Setting(*mut u16);

impl Setting {
    fn text(&self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        // WinHTTP returns a NUL-terminated buffer owned by the caller.
        unsafe {
            let length = (0..).find(|&index| *self.0.add(index) == 0).unwrap();
            String::from_utf16_lossy(slice::from_raw_parts(self.0, length))
        }
    }
}

impl Drop for Setting {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GlobalFree(self.0.cast()) };
        }
    }
}

struct Session(*mut c_void);

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub fn system_proxy(url: &str) -> Result<Option<String>, String> {
    let mut settings = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut settings) } == 0 {
        return Ok(None);
    }
    let pac = Setting(settings.lpszAutoConfigUrl);
    let configured = Setting(settings.lpszProxy);
    let bypass = Setting(settings.lpszProxyBypass);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    if !pac.0.is_null() {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = pac.0;
    }
    if settings.fAutoDetect != 0 {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    if options.dwFlags != 0 {
        if let Some(result) = resolve_auto(url, &mut options) {
            return result;
        }
        if !pac.0.is_null() && configured.0.is_null() {
            return Err("Windows could not resolve its automatic proxy. Check the Windows or Git proxy settings.".into());
        }
    }
    select_proxy(url, &configured.text(), &bypass.text())
}

fn resolve_auto(
    url: &str,
    options: &mut WINHTTP_AUTOPROXY_OPTIONS,
) -> Option<Result<Option<String>, String>> {
    let agent: Vec<_> = "Desktop Native".encode_utf16().chain([0]).collect();
    let handle = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        )
    };
    if handle.is_null() {
        return None;
    }
    let session = Session(handle);
    let url_wide: Vec<_> = url.encode_utf16().chain([0]).collect();
    let mut info = WINHTTP_PROXY_INFO::default();
    unsafe { WinHttpSetTimeouts(session.0, 0, 3_000, 3_000, 3_000) };
    let resolved =
        unsafe { WinHttpGetProxyForUrl(session.0, url_wide.as_ptr(), options, &mut info) };
    let proxy = Setting(info.lpszProxy);
    let exclusions = Setting(info.lpszProxyBypass);
    if resolved == 0 {
        return None;
    }
    Some(if info.dwAccessType == WINHTTP_ACCESS_TYPE_NO_PROXY {
        Ok(None)
    } else {
        select_proxy(url, &proxy.text(), &exclusions.text())
    })
}

fn select_proxy(url: &str, proxy: &str, bypass: &str) -> Result<Option<String>, String> {
    let authority = url
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or_default();
    let host = if authority.starts_with('[') {
        authority
            .split_once(']')
            .map_or(authority, |(host, _)| &host[1..])
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if bypass
        .split([';', ' '])
        .filter(|entry| !entry.is_empty())
        .any(|entry| {
            let entry = entry.to_ascii_lowercase();
            entry == "*"
                || (entry == "<local>" && !host.contains(['.', ':']))
                || host.eq_ignore_ascii_case(&entry)
                || authority.eq_ignore_ascii_case(&entry)
                || entry
                    .strip_prefix('*')
                    .is_some_and(|suffix| host.to_ascii_lowercase().ends_with(suffix))
        })
    {
        return Ok(None);
    }
    let mut entries = proxy
        .split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty());
    let address = if proxy.contains('=') {
        entries.find_map(|entry| {
            let (scheme, address) = entry.split_once('=')?;
            scheme
                .eq_ignore_ascii_case("https")
                .then_some(address.trim())
        })
    } else {
        entries.next()
    };
    let Some(address) = address else {
        return Ok(None);
    };
    if address.eq_ignore_ascii_case("DIRECT") {
        return Ok(None);
    }
    if address.is_empty()
        || address.chars().any(|c| c.is_control() || c.is_whitespace())
        || address.contains(['@', '?', '#', '\\'])
    {
        return Err("Windows returned a proxy address that Git cannot use. Configure an explicit Git proxy.".into());
    }
    Ok(Some(if address.contains("://") {
        address.into()
    } else {
        format!("http://{address}")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn winhttp_resolves_loopback_pac_without_changing_windows_settings() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                if let Ok((mut request, _)) = listener.accept() {
                    request
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut headers = [0; 512];
                    assert!(request.read(&mut headers).unwrap() > 0);
                    let script = "function FindProxyForURL(url, host) { if (host === 'proxy.fixture.invalid') return 'PROXY 127.0.0.1:18888'; return 'DIRECT'; }";
                    write!(request, "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}", script.len()).unwrap();
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        let path: Vec<_> = format!("http://127.0.0.1:{port}/proxy.pac")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut options = WINHTTP_AUTOPROXY_OPTIONS {
            dwFlags: WINHTTP_AUTOPROXY_CONFIG_URL,
            lpszAutoConfigUrl: path.as_ptr(),
            ..WINHTTP_AUTOPROXY_OPTIONS::default()
        };
        let result = resolve_auto("https://proxy.fixture.invalid/project.git", &mut options);
        assert!(
            worker.join().unwrap(),
            "WinHTTP did not contact the fixture"
        );
        assert_eq!(
            result.unwrap().unwrap().as_deref(),
            Some("http://127.0.0.1:18888")
        );
    }
}
