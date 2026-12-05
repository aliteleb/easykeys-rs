//! Lookups the page asks for: open windows (to pick an app for a profile),
//! file pickers and program icons.

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowThreadProcessId, GW_OWNER, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};

/// Visible top-level windows with a title, one per program path + title.
pub fn open_windows() -> Value {
    let mut found: Vec<(String, String)> = Vec::new();
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let found = unsafe { &mut *(lparam.0 as *mut Vec<(String, String)>) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.0.is_null()) {
                return true.into();
            }
            if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
                return true.into();
            }
        }
        let title = crate::engine::foreground::window_title(hwnd);
        if title.is_empty() {
            return true.into();
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() {
            return true.into();
        }
        let path = crate::engine::foreground::process_path(pid).unwrap_or_default();
        if path.is_empty() || path.to_ascii_lowercase().ends_with("\\textinputhost.exe") {
            return true.into();
        }
        if !found.iter().any(|(p, t)| *p == path && *t == title) {
            found.push((path, title));
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
    }
    Value::Array(
        found
            .into_iter()
            .map(|(path, title)| {
                let name = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                json!({ "path": path, "title": title, "name": name })
            })
            .collect(),
    )
}

/// A standard Open dialog. Runs on the calling (worker) thread.
pub fn browse_file(label: &str, pattern: &str) -> Option<String> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let filter: Vec<u16> = format!("{label}\0{pattern}\0\0").encode_utf16().collect();
    let mut buf = vec![0u16; 1024];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: crate::ui::main_hwnd(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe {
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return None;
        }
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub fn open_path(path: &std::path::Path) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(path.as_os_str()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// A program's icon as a `data:image/png;base64,…` URL, 48 px.
pub fn icon_data_url(path: &str) -> Option<String> {
    use base64::Engine as _;
    let (w, h, px) = icon_rgba(path)?;
    let png = encode_png(w, h, &px);
    Some(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
}

/// The logo of a Microsoft Store app (its exe has no icon inside): the PNG its
/// package manifest names, in the size closest to 48 px.
pub fn package_logo(exe: &str) -> Option<std::path::PathBuf> {
    let exe_path = std::path::Path::new(exe);
    // The package root is the nearest folder above the exe with a manifest.
    let mut root = exe_path.parent()?;
    let manifest = loop {
        let m = root.join("AppxManifest.xml");
        if m.is_file() {
            break std::fs::read_to_string(m).ok()?;
        }
        root = root.parent()?;
    };
    let rel = exe_path.strip_prefix(root).ok()?.to_string_lossy().to_ascii_lowercase();
    let attr = |tag: &str, name: &str| -> Option<String> {
        let at = tag.find(&format!("{name}=\""))? + name.len() + 2;
        Some(tag[at..].split('"').next()?.to_string())
    };
    // The <Application> whose Executable is this exe (else the first one).
    let apps: Vec<&str> = manifest.split("<Application ").skip(1).collect();
    let app = apps
        .iter()
        .find(|a| attr(a, "Executable").is_some_and(|e| e.replace('/', "\\").to_ascii_lowercase() == rel))
        .or(apps.first())?;
    let logo = ["Square44x44Logo", "Square150x150Logo", "Logo"].iter().find_map(|n| attr(app, n))?;
    let logo = root.join(logo.replace('/', "\\"));
    let dir = logo.parent()?;
    let stem = logo.file_stem()?.to_string_lossy().to_ascii_lowercase();
    // Variants look like AppList.targetsize-48_altform-unplated.png or AppList.scale-200.png.
    let score = |name: &str| -> Option<i32> {
        let n = name.to_ascii_lowercase();
        if !n.starts_with(&format!("{stem}.")) || !n.ends_with(".png") || n.contains("contrast") || n.contains("lightunplated") {
            return None;
        }
        let num = |key: &str| n.split(key).nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()?.parse::<i32>().ok());
        let size = num("targetsize-").or_else(|| num("scale-").map(|s| 44 * s / 100)).unwrap_or(44);
        let fit = if size >= 48 { size - 48 } else { (48 - size) * 3 };
        Some(fit + if n.contains("unplated") { 0 } else { 20 })
    };
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| score(&e.file_name().to_string_lossy()).map(|s| (s, e.path())))
        .min_by_key(|(s, _)| *s)
        .map(|(_, p)| p)
        .or_else(|| logo.is_file().then_some(logo))
}

/// An app's 48 px icon as RGBA pixels.
pub fn icon_rgba(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
        GetObjectW, BITMAP,
    };
    use windows::Win32::UI::Shell::SHDefExtractIconW;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    const SIZE: u32 = 48;
    unsafe {
        let mut icon = HICON::default();
        SHDefExtractIconW(&HSTRING::from(path), 0, 0, Some(&mut icon), None, SIZE).ok().ok()?;
        if icon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let got = GetIconInfo(icon, &mut info);
        let _ = DestroyIcon(icon);
        got.ok()?;
        let read = |bmp: windows::Win32::Graphics::Gdi::HBITMAP| -> Option<(u32, u32, Vec<u8>)> {
            let mut b = BITMAP::default();
            if GetObjectW(bmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as _)) == 0 {
                return None;
            }
            let (w, h) = (b.bmWidth as u32, b.bmHeight.unsigned_abs());
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * h * 4) as usize];
            let dc = CreateCompatibleDC(None);
            let lines = GetDIBits(dc, bmp, 0, h, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            (lines > 0).then_some((w, h, px))
        };
        let color = if info.hbmColor.is_invalid() { None } else { read(info.hbmColor) };
        let mask = read(info.hbmMask);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let (w, h, mut px) = color?;
        // Old icons have no alpha: take it from the mask.
        if px.chunks(4).all(|p| p[3] == 0) {
            if let Some((_, _, m)) = &mask {
                for (i, p) in px.chunks_mut(4).enumerate() {
                    p[3] = if m.get(i * 4).copied().unwrap_or(0) == 0 { 255 } else { 0 };
                }
            }
        }
        // BGRA -> RGBA
        for p in px.chunks_mut(4) {
            p.swap(0, 2);
        }
        Some((w, h, px))
    }
}

/// A minimal PNG writer (stored, uncompressed deflate): icons are tiny.
pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    let mut raw = Vec::with_capacity(((w * 4 + 1) * h) as usize);
    for row in rgba.chunks((w * 4) as usize) {
        raw.push(0);
        raw.extend(row);
    }
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}
