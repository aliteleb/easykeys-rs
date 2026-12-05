//! Updates from GitHub Releases: is there a newer version, and installing it
//! (download "InputForge Setup.exe" and run it with `--auto`, which installs,
//! then starts InputForge again).

use serde_json::Value;
use windows::Win32::Networking::WinHttp::*;
use windows::core::PCWSTR;

const LATEST: &str = "https://api.github.com/repos/aliteleb/easykeys-rs/releases/latest";
pub const RELEASES: &str = "https://github.com/aliteleb/easykeys-rs/releases";

/// A newer version than this one.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub setup_url: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// GET over HTTPS (redirects followed); the body when the answer is 200.
pub fn get(url: &str) -> Result<Vec<u8>, String> {
    get_with(url, &mut |_, _| {})
}

/// The same, telling `progress` (got, total) as it downloads; total is 0
/// when the server doesn't say.
pub fn get_with(url: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    let fail = |what: &str| crate::trf!("{} failed ({})", crate::i18n::tr(what), windows::core::Error::from_thread().message());
    let w = wide(url);
    let mut host = vec![0u16; 256];
    let mut path = vec![0u16; 2048];
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: windows::core::PWSTR(host.as_mut_ptr()),
        dwHostNameLength: host.len() as u32,
        lpszUrlPath: windows::core::PWSTR(path.as_mut_ptr()),
        dwUrlPathLength: path.len() as u32,
        ..Default::default()
    };
    unsafe { WinHttpCrackUrl(&w[..w.len() - 1], 0, &mut parts) }.map_err(|_| crate::trf!("bad address {}", url))?;
    let agent = wide(&format!("InputForge/{}", env!("CARGO_PKG_VERSION")));
    unsafe {
        let session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(fail(crate::i18n::mark("Connecting")));
        }
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        let conn = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), parts.nPort, 0));
        if conn.0.is_null() {
            return Err(fail(crate::i18n::mark("Connecting")));
        }
        let verb = wide("GET");
        let req = Handle(WinHttpOpenRequest(conn.0, PCWSTR(verb.as_ptr()), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err(fail(crate::i18n::mark("Connecting")));
        }
        let headers: Vec<u16> = "Accept: application/vnd.github+json, application/octet-stream\r\n".encode_utf16().collect();
        WinHttpSendRequest(req.0, Some(&headers), None, 0, 0, 0).map_err(|_| fail(crate::i18n::mark("Connecting")))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| fail(crate::i18n::mark("Waiting for the answer")))?;
        let mut status = 0u32;
        let mut len = 4u32;
        let mut index = 0u32;
        let _ = WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as _), &mut len, &mut index);
        let mut total = 0u32;
        let mut len = 4u32;
        let mut index = 0u32;
        let _ = WinHttpQueryHeaders(req.0, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut total as *mut u32 as _), &mut len, &mut index);
        let mut body = Vec::with_capacity(total as usize);
        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| fail(crate::i18n::mark("Downloading")))?;
            if avail == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + avail as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(req.0, body[start..].as_mut_ptr() as _, avail, &mut read).map_err(|_| fail(crate::i18n::mark("Downloading")))?;
            body.truncate(start + read as usize);
            progress(body.len() as u64, total as u64);
        }
        if status != 200 {
            return Err(crate::trf!("GitHub answered {}", status));
        }
        Ok(body)
    }
}

fn parts(v: &str) -> Vec<u32> {
    v.trim_start_matches(['v', 'V']).split(['.', '-']).map(|p| p.parse().unwrap_or(0)).collect()
}

/// Is `a` newer than `b` (1.2.10 > 1.2.9)?
pub fn newer(a: &str, b: &str) -> bool {
    parts(a) > parts(b)
}

/// The latest release, if it's newer than this version.
pub fn check() -> Result<Option<Release>, String> {
    check_from(env!("CARGO_PKG_VERSION"))
}

/// The latest release, if it's newer than `current`.
pub fn check_from(current: &str) -> Result<Option<Release>, String> {
    let body = get(LATEST)?;
    let v: Value = serde_json::from_slice(&body).map_err(|_| crate::i18n::tr("GitHub's answer couldn't be read"))?;
    let tag = v["tag_name"].as_str().unwrap_or("").to_string();
    if tag.is_empty() || !newer(&tag, current) {
        return Ok(None);
    }
    let setup = v["assets"].as_array().into_iter().flatten().find(|a| {
        let n = a["name"].as_str().unwrap_or("").to_lowercase();
        n.ends_with(".exe") && n.contains("setup")
    });
    let Some(setup) = setup else { return Ok(None) };
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        notes: v["body"].as_str().unwrap_or("").replace("**", "").replace('\r', "").chars().take(900).collect(),
        setup_url: setup["browser_download_url"].as_str().unwrap_or("").to_string(),
    }))
}

/// Downloads the setup (telling `progress` how far) and starts it; it
/// installs and starts the new version once this copy has closed.
pub fn install(r: &Release, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    let data = get_with(&r.setup_url, progress)?;
    if data.len() < 100_000 || &data[..2] != b"MZ" {
        return Err(crate::i18n::tr("The download isn't a program. Try again later."));
    }
    let dir = std::env::temp_dir().join("InputForgeUpdate");
    let _ = std::fs::create_dir_all(&dir);
    let exe = dir.join("InputForge Setup.exe");
    std::fs::write(&exe, &data).map_err(|e| crate::trf!("Saving the update failed: {}", e))?;
    crate::log::info(&format!("installing update {}", r.version));
    std::process::Command::new(&exe).arg("--auto").spawn().map_err(|e| crate::trf!("Starting the update failed: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// `cargo test finds_release -- --ignored --nocapture`: what a copy at
    /// version 0.2.0 sees on GitHub now.
    #[test]
    #[ignore]
    fn finds_release() {
        let r = super::check_from("0.2.0").expect("GitHub answers");
        match r {
            Some(r) => println!("found {} -> {}", r.version, r.setup_url),
            None => println!("nothing newer than 0.2.0"),
        }
        println!("this build ({}) sees: {:?}", env!("CARGO_PKG_VERSION"), super::check().map(|r| r.map(|r| r.version)));
    }

    #[test]
    fn versions() {
        assert!(super::newer("v0.2.0", "0.1.9"));
        assert!(super::newer("0.1.10", "0.1.9"));
        assert!(!super::newer("v0.1.0", "0.1.0"));
        assert!(!super::newer("0.0.9", "0.1.0"));
    }
}
