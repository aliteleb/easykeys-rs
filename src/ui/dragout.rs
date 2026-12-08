//! Dragging clips out of the clipboard history into other apps, with
//! Windows' own drag and drop: pictures and copied files go as files
//! (Explorer copies them into the folder they're dropped on, a browser's drop
//! zone uploads them), text goes as text (an editor or a text box).

use std::cell::RefCell;
use std::path::PathBuf;
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_UNICODETEXT, DROPEFFECT_COPY, IDropSource};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{BHID_DataObject, ILCreateFromPathW, ILFree, IShellItemArray, SHCreateDataObject, SHCreateShellItemArrayFromIDLists, SHDoDragDrop};
use windows::core::HSTRING;

/// What is dragged: files, else text.
pub enum Payload {
    Files(Vec<PathBuf>),
    Text(String),
}

/// Asks the window to start the drag.
const WM_DRAG_OUT: u32 = WM_APP + 0x4D1;

type Done = Box<dyn FnOnce(bool)>;

/// The picture under the pointer while dragging: width, height, RGBA
/// (premultiplied), and where the pointer sits on it.
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub at: (i32, i32),
}

thread_local! {
    static PENDING: RefCell<Option<(Payload, Option<Picture>, Done)>> = const { RefCell::new(None) };
}

/// Drags `what` out of the window `hwnd`; `done` hears whether it was
/// dropped somewhere.
///
/// Not right away: Windows' drag loop runs until the button is let go, and
/// the window must keep drawing meanwhile. From inside a Slint callback (inside
/// winit's event handler) the window's redraw would call that handler again,
/// which winit can't do, and the app froze. So the drag starts from a message
/// of our own, once the callback has returned.
pub fn start(hwnd: HWND, what: Payload, picture: Option<Picture>, done: impl FnOnce(bool) + 'static) {
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(proc_), 0xD7A6, 0);
        PENDING.with(|p| *p.borrow_mut() = Some((what, picture, Box::new(done))));
        if PostMessageW(Some(hwnd), WM_DRAG_OUT, WPARAM(0), LPARAM(0)).is_err() {
            PENDING.with(|p| p.borrow_mut().take());
        }
    }
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_DRAG_OUT {
        if let Some((what, picture, done)) = PENDING.with(|p| p.borrow_mut().take()) {
            // Let go already (a quick flick): nothing to drag.
            let held = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0;
            done(held && run(h, what, picture));
        }
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

/// Runs the drag until the button is let go. Returns whether it was dropped somewhere.
fn run(hwnd: HWND, what: Payload, picture: Option<Picture>) -> bool {
    let data = match what {
        Payload::Files(files) => files_object(&files),
        Payload::Text(text) => text_object(&text),
    };
    match data {
        Some(d) => unsafe {
            if let Some(p) = picture {
                set_picture(&d, p);
            } SHDoDragDrop(Some(hwnd), &d, None::<&IDropSource>, DROPEFFECT_COPY).is_ok_and(|e| e.0 != 0) },
        None => false,
    }
}

/// The shell's own data object for files, as Explorer makes it when you
/// drag them there: every app that takes dropped files understands it.
fn files_object(files: &[PathBuf]) -> Option<IDataObject> {
    unsafe {
        let ids: Vec<*mut ITEMIDLIST> = files
            .iter()
            .filter(|p| p.exists())
            .map(|p| ILCreateFromPathW(&HSTRING::from(p.as_os_str())))
            .filter(|p| !p.is_null())
            .collect();
        if ids.is_empty() {
            return None;
        }
        let list: Vec<*const ITEMIDLIST> = ids.iter().map(|p| *p as *const _).collect();
        let items: Option<IShellItemArray> = SHCreateShellItemArrayFromIDLists(&list).ok();
        for p in ids {
            ILFree(Some(p));
        }
        items?.BindToHandler(None, &BHID_DataObject).ok()
    }
}

fn text_object(text: &str) -> Option<IDataObject> {
    if text.is_empty() {
        return None;
    }
    unsafe {
        let d: IDataObject = SHCreateDataObject(None, None, None::<&IDataObject>).ok()?;
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(mem);
        let fmt = FORMATETC { cfFormat: CF_UNICODETEXT.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: mem }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
        // The data object owns the memory from here.
        d.SetData(&fmt, &medium, true).ok()?;
        Some(d)
    }
}

/// Gives the drag its own picture. Without one, Windows makes one up as the
/// pointer moves, and over apps that don't draw it (all but Explorer) the
/// pointer flickered between several copy pointers.
fn set_picture(data: &IDataObject, p: Picture) {
    use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
    use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{CLSID_DragDropHelper, IDragSourceHelper, SHDRAGIMAGE};
    if p.w == 0 || p.h == 0 || p.rgba.len() != (p.w * p.h * 4) as usize {
        return;
    }
    unsafe {
        let Ok(helper) = CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) else { return };
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: p.w as i32, biHeight: -(p.h as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else { return };
        // Blue first, as Windows keeps it.
        let out = std::slice::from_raw_parts_mut(bits as *mut u8, p.rgba.len());
        for (o, i) in out.chunks_exact_mut(4).zip(p.rgba.chunks_exact(4)) {
            o.copy_from_slice(&[i[2], i[1], i[0], i[3]]);
        }
        let img = SHDRAGIMAGE { sizeDragImage: SIZE { cx: p.w as i32, cy: p.h as i32 }, ptOffset: POINT { x: p.at.0, y: p.at.1 }, hbmpDragImage: bmp, crColorKey: COLORREF(0xFFFF_FFFF) };
        // On success the helper owns the bitmap.
        if helper.InitializeFromBitmap(&img, data).is_err() {
            let _ = DeleteObject(bmp.into());
        }
    }
}
