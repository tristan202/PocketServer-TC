//! The parts of Total Commander's file system plugin interface (fsplugin.h) this plugin uses,
//! and the calls back into Total Commander.

use crate::client::lock;
use std::ptr::null_mut;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{BOOL, MAX_PATH};

pub const FS_FILE_OK: i32 = 0;
pub const FS_FILE_EXISTS: i32 = 1;
pub const FS_FILE_NOTFOUND: i32 = 2;
pub const FS_FILE_READERROR: i32 = 3;
pub const FS_FILE_WRITEERROR: i32 = 4;
pub const FS_FILE_USERABORT: i32 = 5;
pub const FS_FILE_NOTSUPPORTED: i32 = 6;

pub const FS_EXEC_OK: i32 = 0;
pub const FS_EXEC_ERROR: i32 = 1;
pub const FS_EXEC_YOURSELF: i32 = -1;
pub const FS_EXEC_SYMLINK: i32 = -2;

pub const FS_COPYFLAGS_OVERWRITE: i32 = 1;
pub const FS_COPYFLAGS_RESUME: i32 = 2;
pub const FS_COPYFLAGS_MOVE: i32 = 4;

pub const FS_ICONFLAG_SMALL: i32 = 1;
pub const FS_ICON_USEDEFAULT: i32 = 0;
pub const FS_ICON_EXTRACTED_DESTROY: i32 = 2;

pub const FS_BITMAP_NONE: i32 = 0;
pub const FS_BITMAP_EXTRACT_YOURSELF_ANDDELETE: i32 = 3;
pub const FS_BITMAP_CACHE: i32 = 256;

pub const BG_DOWNLOAD: i32 = 1;
pub const BG_UPLOAD: i32 = 2;
pub const BG_ASK_USER: i32 = 4;

pub const MSGTYPE_DETAILS: i32 = 3;
pub const MSGTYPE_IMPORTANTERROR: i32 = 6;

const RT_OTHER: i32 = 0;
const RT_MSG_OK: i32 = 8;

pub type ProgressW = unsafe extern "system" fn(i32, *const u16, *const u16, i32) -> i32;
pub type LogW = unsafe extern "system" fn(i32, i32, *const u16);
pub type RequestW = unsafe extern "system" fn(i32, i32, *const u16, *const u16, *mut u16, i32) -> BOOL;

#[repr(C)]
pub struct DefaultParams {
    pub size: i32,
    pub version_low: u32,
    pub version_high: u32,
    pub ini_name: [u8; MAX_PATH as usize],
}

#[derive(Clone, Copy)]
pub struct Callbacks {
    pub nr: i32,
    pub progress: Option<ProgressW>,
    pub log: Option<LogW>,
    pub request: Option<RequestW>,
}

static CALLBACKS: Mutex<Callbacks> = Mutex::new(Callbacks { nr: 0, progress: None, log: None, request: None });

pub fn set_callbacks(c: Callbacks) {
    *lock(&CALLBACKS) = c;
}
/// A copy: the lock must not be held while Total Commander shows a dialog.
fn callbacks() -> Callbacks {
    *lock(&CALLBACKS)
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn log(msg_type: i32, s: &str) {
    let c = callbacks();
    if let Some(f) = c.log {
        unsafe { f(c.nr, msg_type, wide(s).as_ptr()) }
    }
}

pub fn tell(s: &str) {
    let c = callbacks();
    if let Some(f) = c.request {
        unsafe { f(c.nr, RT_MSG_OK, wide(crate::ROOT_NAME).as_ptr(), wide(s).as_ptr(), null_mut(), 0) };
    }
}

/// None when the user cancels.
pub fn ask(text: &str) -> Option<String> {
    let c = callbacks();
    let f = c.request?;
    let mut buf = [0u16; 260];
    let ok = unsafe { f(c.nr, RT_OTHER, wide(crate::ROOT_NAME).as_ptr(), wide(text).as_ptr(), buf.as_mut_ptr(), buf.len() as i32) };
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..end]).trim().to_string())
}

/// Shows the progress; true when the user cancels.
pub fn progress(src: *const u16, dst: *const u16, done: i64, total: i64) -> bool {
    let c = callbacks();
    let pct = if total > 0 { done.min(total) * 100 / total } else { 100 };
    c.progress.is_some_and(|f| unsafe { f(c.nr, src, dst, pct as i32) != 0 })
}
