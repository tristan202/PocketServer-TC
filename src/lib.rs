//! Total Commander file system plugin: an Android phone over Wi-Fi through the Pocket Server app
//! (protocol: https://github.com/tristan202/TidyTag/blob/main/docs/phone-protocol.md). The root
//! lists the paired phones plus "Add phone..."; below a phone is its shared storage.
//!
//! No lock is held while Total Commander's dialogs are open or the network is waited for: Total
//! Commander may call the plugin again on the same thread, and Rust's mutexes are not recursive.

#![allow(clippy::missing_safety_doc)] // the exports' contract is fsplugin.h's

mod client;
mod ini;
mod tc;

use client::{lock, Phone, PhoneEntry};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tc::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::{MultiByteToWideChar, WideCharToMultiByte, CP_ACP};
use windows_sys::Win32::Graphics::Gdi::HBITMAP;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{LoadImageW, HICON, IMAGE_ICON};

const ROOT_NAME: &str = "Pocket Server";
const ADD_PHONE: &str = "Add phone...";
const ALIASES: &str = "Aliases";
const UNIX_EPOCH_MS: i64 = 11_644_473_600_000; // 1601-01-01 to 1970-01-01
const BLOCK: usize = 4 << 20; // few round trips; the phone syncs each block to flash
const MAX_PREVIEW: i64 = 30 << 20;

/// Phone's own name -> its connection, kept for the session.
static PHONES: Mutex<Vec<(String, Arc<Phone>)>> = Mutex::new(Vec::new());
static TOLD_UNREACHABLE: AtomicBool = AtomicBool::new(false);

struct Find {
    entries: Vec<FindEntry>,
    next: usize,
}
struct FindEntry {
    name: String,
    dir: bool,
    size: i64,
    /// ms since 1970; None: no date
    mtime: Option<i64>,
}

// ---- helpers ----

/// Runs an export's body: a panic becomes `failed` instead of taking Total Commander down.
fn guard<T>(failed: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        let _ = catch_unwind(|| log(MSGTYPE_IMPORTANTERROR, "Internal error in the Pocket Server plugin"));
        failed
    })
}

/// Logs an error; true on success.
fn done(r: Result<(), String>) -> bool {
    r.map_err(|e| log(MSGTYPE_IMPORTANTERROR, &e)).is_ok()
}

unsafe fn units<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    std::slice::from_raw_parts(p, n)
}
unsafe fn text(p: *const u16) -> String {
    String::from_utf16_lossy(units(p))
}
unsafe fn local_path(p: *const u16) -> PathBuf {
    OsString::from_wide(units(p)).into()
}

/// Writes into one of Total Commander's MAX_PATH buffers; false when it does not fit.
unsafe fn put_path(buf: *mut u16, s: impl Iterator<Item = u16>) -> bool {
    let s: Vec<u16> = s.chain([0]).collect();
    if s.len() > MAX_PATH as usize {
        return false;
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
    true
}

fn is_paired(name: &str) -> bool {
    client::paired_names().iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// Names the user gave phones in TC: [Aliases] <phone's own name>=<shown name>.
// shortcut: keyed by the phone's own name, so renaming the phone in Android drops the alias; key by id if that bites
fn shown_name(real: &str) -> String {
    client::read_ini(|i| i.get(ALIASES, real).map(str::to_string)).unwrap_or(real.to_string())
}

fn real_name(shown: &str) -> String {
    client::paired_names().into_iter().find(|n| shown_name(n).eq_ignore_ascii_case(shown)).unwrap_or(shown.to_string())
}

/// Renames a phone in the root; only the plugin's own ini changes.
fn rename_phone(real: &str, new: &str) -> i32 {
    if !is_paired(real) {
        return FS_FILE_NOTFOUND;
    }
    let taken = |n: &String| !n.eq_ignore_ascii_case(real) && shown_name(n).eq_ignore_ascii_case(new);
    if new.is_empty() || new.eq_ignore_ascii_case(ADD_PHONE) || client::paired_names().iter().any(taken) {
        return FS_FILE_EXISTS;
    }
    let saved = client::edit_ini(|i| if new == real { i.remove(ALIASES, real) } else { i.set(ALIASES, real, new) });
    if done(saved) { FS_FILE_OK } else { FS_FILE_WRITEERROR }
}

/// '\Pixel\Music\a.mp3' -> ("Pixel", "Music/a.mp3"); None for the root. The phone name is the
/// phone's own, also when TC shows it under an alias.
fn split_path(path: &str) -> Option<(String, String)> {
    let p = path.trim_matches('\\');
    let (name, rel) = p.split_once('\\').unwrap_or((p, ""));
    if name.is_empty() {
        return None;
    }
    let name = if name == ADD_PHONE { name.to_string() } else { real_name(name) };
    Some((name, rel.replace('\\', "/")))
}

fn drop_phone(name: &str) {
    lock(&PHONES).retain(|(n, _)| !n.eq_ignore_ascii_case(name));
}

fn unreachable_phone(name: &str, why: &str) {
    drop_phone(name); // searched for again next time
    log(MSGTYPE_IMPORTANTERROR, &format!("{name}: {why}"));
    if !TOLD_UNREACHABLE.swap(true, Ordering::SeqCst) {
        tell(&format!("Cannot reach \"{name}\". Start Pocket Server on the phone and check that it is on the same Wi-Fi as this PC."));
    }
}

/// The phone's connection; None (already told) when it is not paired or not reachable.
fn phone_for(name: &str) -> Option<Arc<Phone>> {
    let cached = |l: &Vec<(String, Arc<Phone>)>| l.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, p)| p.clone());
    if let Some(p) = cached(&lock(&PHONES)) {
        return Some(p);
    }
    let Some(p) = client::phone_by_name(name) else {
        unreachable_phone(name, "not reachable");
        return None;
    };
    let mut l = lock(&PHONES);
    // another thread may have connected meanwhile: one connection object per phone
    Some(cached(&l).unwrap_or_else(|| {
        let p = Arc::new(p);
        l.push((name.to_string(), p.clone()));
        p
    }))
}

/// A file on a phone; None for the root and for phones that cannot be reached.
fn phone_file(path: &str) -> Option<(Arc<Phone>, String)> {
    let (name, rel) = split_path(path)?;
    if rel.is_empty() {
        return None;
    }
    Some((phone_for(&name)?, rel))
}

/// Like phone_file, but with a connection of its own: a transfer runs on TC's background
/// threads, and browsing the phone must not wait for it.
fn transfer_file(path: &str) -> Option<(Phone, String)> {
    let (name, rel) = split_path(path)?;
    if rel.is_empty() {
        return None;
    }
    let p = client::phone_by_name(&name);
    if p.is_none() {
        unreachable_phone(&name, "not reachable");
    }
    Some((p?, rel))
}

fn ms_to_filetime(ms: i64) -> FILETIME {
    let v = (ms + UNIX_EPOCH_MS) * 10_000;
    FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 }
}
fn filetime_to_ms(t: &FILETIME) -> i64 {
    ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) / 10_000 - UNIX_EPOCH_MS
}
fn ms_to_time(ms: i64) -> SystemTime {
    if ms >= 0 { UNIX_EPOCH + Duration::from_millis(ms as u64) } else { UNIX_EPOCH }
}

fn fill(e: &FindEntry) -> WIN32_FIND_DATAW {
    let mut d: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    d.dwFileAttributes = if e.dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    d.nFileSizeLow = e.size as u32;
    d.nFileSizeHigh = (e.size >> 32) as u32;
    d.ftLastWriteTime = match e.mtime {
        Some(ms) => ms_to_filetime(ms),
        None => FILETIME { dwLowDateTime: 0xFFFF_FFFE, dwHighDateTime: 0xFFFF_FFFF }, // TC: no date
    };
    let last = d.cFileName.len() - 1;
    for (to, c) in d.cFileName[..last].iter_mut().zip(e.name.encode_utf16()) {
        *to = c;
    }
    d
}

/// Phones are listed as files (not folders) that open as links, so a Delete in the root only
/// forgets the phone; as a folder TC would delete everything on it first.
fn list_root() -> Vec<FindEntry> {
    let entry = |name| FindEntry { name, dir: false, size: 0, mtime: None };
    std::iter::once(ADD_PHONE.to_string()).chain(client::paired_names().iter().map(|n| shown_name(n))).map(entry).collect()
}

fn list_phone(name: &str, rel: &str) -> Option<Vec<FindEntry>> {
    match phone_for(name)?.list(rel) {
        Ok(l) => Some(
            l.into_iter()
                .filter(|e| !e.name.starts_with(".trashed-")) // Android's trash keeps them here; F8 put them there
                .map(|e| FindEntry { name: e.name, dir: e.is_dir, size: e.size, mtime: (e.mtime >= 0).then_some(e.mtime) })
                .collect(),
        ),
        Err(e) => {
            unreachable_phone(name, &e);
            None
        }
    }
}

/// Searches, asks for the code and pairs. The new phone's name; Err = what FsExecuteFile returns.
fn add_phone() -> Result<String, i32> {
    let found = client::discover(1500);
    let pick = match found.as_slice() {
        [] => {
            tell("No phone found. Start Pocket Server on the phone and check that it is on the same Wi-Fi as this PC.");
            return Err(FS_EXEC_ERROR);
        }
        [one] => one,
        many => {
            let lines: String = many.iter().enumerate().map(|(i, p)| format!("\r\n{}: {} ({})", i + 1, p.name, p.host)).collect();
            let answer = ask(&format!("Several phones answered. Type the number of the one to add:{lines}")).ok_or(FS_EXEC_OK)?;
            answer.parse::<usize>().ok().and_then(|n| many.get(n.wrapping_sub(1))).ok_or(FS_EXEC_ERROR)?
        }
    };
    let code = ask(&format!("Type the pairing code shown in Pocket Server on \"{}\":", pick.name)).ok_or(FS_EXEC_OK)?;
    let token = client::pair(pick, &code)
        .and_then(|t| t.ok_or("Wrong code, or pairing is closed. Open Pocket Server on the phone and try again.".into()))
        .and_then(|t| client::save_paired(pick, &t));
    if let Err(e) = token {
        tell(&e);
        return Err(FS_EXEC_ERROR);
    }
    drop_phone(&pick.name);
    Ok(pick.name.clone())
}

fn delete(path: &str) -> bool {
    let Some((name, rel)) = split_path(path) else { return false };
    if rel.is_empty() {
        // a phone in the root: forget the pairing, the phone itself is not touched
        if name == ADD_PHONE || !is_paired(&name) {
            return false;
        }
        drop_phone(&name);
        return done(client::edit_ini(|i| i.remove(ALIASES, &name)).and_then(|_| client::forget(&name)));
    }
    let Some(p) = phone_for(&name) else { return false };
    // [Options] Delete=trash|permanent; the trash can be restored for about 30 days
    let permanent = client::read_ini(|i| i.get("Options", "Delete").is_some_and(|v| v.eq_ignore_ascii_case("permanent")));
    let r = (|| {
        if !permanent {
            if p.trash(&rel)? {
                return Ok(());
            }
            log(MSGTYPE_DETAILS, &format!("{rel}: not accepted by the trash, deleted permanently"));
        }
        p.delete(&rel)
    })();
    match r {
        // an app from before the endpoint answers 404 on its path
        Err(e) if e.contains("/v1/delete") => {
            tell(&client::too_old_message(&p.app_version()));
            false
        }
        r => done(r),
    }
}

/// Why a transfer stopped: what TC gets, and the line for the log.
struct Stop(i32, Option<String>);
impl Stop {
    fn code(code: i32) -> Stop {
        Stop(code, None)
    }
    fn on<E: ToString>(code: i32) -> impl Fn(E) -> Stop {
        move |e| Stop(code, Some(e.to_string()))
    }
}
fn finish(r: Result<(), Stop>) -> i32 {
    match r {
        Ok(()) => FS_FILE_OK,
        Err(Stop(code, why)) => {
            if let Some(why) = why {
                log(MSGTYPE_IMPORTANTERROR, &why);
            }
            code
        }
    }
}

/// Downloads `rel` into `local`; never leaves a half file. `cancelled(done)` shows the progress.
fn fetch(p: &Phone, rel: &str, e: &PhoneEntry, local: &Path, cancelled: impl Fn(i64) -> bool) -> Result<(), Stop> {
    let mut f = File::create(local).map_err(Stop::on(FS_FILE_WRITEERROR))?;
    let mut run = || {
        let mut at = 0;
        loop {
            if cancelled(at) {
                return Err(Stop::code(FS_FILE_USERABORT));
            }
            if at >= e.size {
                break;
            }
            let b = p.read(rel, at, BLOCK).map_err(Stop::on(FS_FILE_READERROR))?;
            if b.is_empty() {
                return Err(Stop(FS_FILE_READERROR, Some(format!("{rel}: the file got shorter on the phone"))));
            }
            f.write_all(&b).map_err(Stop::on(FS_FILE_WRITEERROR))?;
            at += b.len() as i64;
        }
        let _ = f.set_modified(ms_to_time(e.mtime));
        Ok(())
    };
    let r = run();
    drop(f);
    if r.is_err() {
        let _ = std::fs::remove_file(local);
    }
    r
}

fn get_file(remote: *const u16, local: *const u16, flags: i32) -> Result<(), Stop> {
    let path = unsafe { local_path(local) };
    if flags & FS_COPYFLAGS_RESUME != 0 {
        return Err(Stop::code(FS_FILE_NOTSUPPORTED));
    }
    if flags & FS_COPYFLAGS_OVERWRITE == 0 && path.exists() {
        return Err(Stop::code(FS_FILE_EXISTS));
    }
    let (p, rel) = transfer_file(&unsafe { text(remote) }).ok_or(Stop::code(FS_FILE_READERROR))?;
    let e = p.stat(&rel).map_err(Stop::on(FS_FILE_READERROR))?.ok_or(Stop::code(FS_FILE_NOTFOUND))?;
    if e.is_dir {
        return Err(Stop::code(FS_FILE_NOTSUPPORTED));
    }
    fetch(&p, &rel, &e, &path, |at| progress(remote, local, at, e.size))?;
    if flags & FS_COPYFLAGS_MOVE != 0 {
        p.delete(&rel).map_err(Stop::on(FS_FILE_READERROR))?;
    }
    Ok(())
}

/// Uploads into <name>.tidytag-tmp, then replaces the target: a cancelled or dropped upload
/// leaves the target as it was, and the app removes the temporary file at the next listing.
fn put_file(local: *const u16, remote: *const u16, flags: i32) -> Result<(), Stop> {
    let path = unsafe { local_path(local) };
    if flags & FS_COPYFLAGS_RESUME != 0 {
        return Err(Stop::code(FS_FILE_NOTSUPPORTED));
    }
    let (p, rel) = transfer_file(&unsafe { text(remote) }).ok_or(Stop::code(FS_FILE_WRITEERROR))?;
    let write = Stop::on::<String>(FS_FILE_WRITEERROR);
    let read = Stop::on::<std::io::Error>(FS_FILE_READERROR);
    if let Some(e) = p.stat(&rel).map_err(&write)? {
        if e.is_dir {
            return Err(Stop::code(FS_FILE_WRITEERROR));
        }
        if flags & FS_COPYFLAGS_OVERWRITE == 0 {
            return Err(Stop::code(FS_FILE_EXISTS));
        }
    }
    // others may read the file meanwhile, but not change it
    let mut f = File::options().read(true).share_mode(FILE_SHARE_READ).open(&path).map_err(&read)?;
    let meta = f.metadata().map_err(&read)?;
    let size = meta.len() as i64;
    let tmp = format!("{rel}.tidytag-tmp");
    p.create_file(&tmp).map_err(&write)?;
    let mut buf = vec![0u8; BLOCK.min(size as usize)];
    let mut at = 0;
    loop {
        if progress(local, remote, at, size) {
            return Err(Stop::code(FS_FILE_USERABORT));
        }
        if at >= size {
            break;
        }
        let n = buf.len().min((size - at) as usize);
        f.read_exact(&mut buf[..n]).map_err(&read)?;
        p.write(&tmp, at, &buf[..n]).map_err(&write)?;
        at += n as i64;
    }
    if let Ok(ms) = meta.modified().map(|t| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)) {
        p.set_mtime(&tmp, ms).map_err(&write)?;
    }
    drop(f);
    p.rename(&tmp, &rel, true).map_err(&write)?;
    if flags & FS_COPYFLAGS_MOVE != 0 {
        let _ = std::fs::remove_file(&path);
    }
    Ok(())
}

/// Rename/move within one phone, or copy on the phone itself (the bytes never cross Wi-Fi).
fn rename_or_copy(old: &str, new: &str, is_move: bool, overwrite: bool, show: impl Fn(i64)) -> Result<(), Stop> {
    let unsupported = || Stop::code(FS_FILE_NOTSUPPORTED);
    if let (Some((name, a)), Some((_, b))) = (split_path(old), split_path(new)) {
        if a.is_empty() && b.is_empty() {
            // a phone in the root: Shift+F6 gives it another name in TC
            if !is_move {
                return Err(unsupported());
            }
            return match rename_phone(&name, new.trim_matches('\\').trim()) {
                FS_FILE_OK => Ok(()),
                code => Err(Stop::code(code)),
            };
        }
    }
    let (p, a) = phone_file(old).ok_or_else(unsupported)?;
    let (q, b) = phone_file(new).ok_or_else(unsupported)?;
    if !Arc::ptr_eq(&p, &q) {
        return Err(unsupported()); // between two phones: TC copies through the PC
    }
    let err = Stop::on::<String>(FS_FILE_WRITEERROR);
    let e = p.stat(&a).map_err(&err)?.ok_or(Stop::code(FS_FILE_NOTFOUND))?;
    // a case-only rename is the same file, not an existing target
    if !overwrite && !a.eq_ignore_ascii_case(&b) && p.stat(&b).map_err(&err)?.is_some() {
        return Err(Stop::code(FS_FILE_EXISTS));
    }
    show(0);
    if is_move {
        p.rename(&a, &b, overwrite).map_err(&err)?;
    } else {
        let tmp = format!("{b}.tidytag-tmp");
        p.create_file(&tmp)
            .and_then(|_| p.copy_file(&a, e.size, &tmp))
            .and_then(|_| p.set_mtime(&tmp, e.mtime))
            .and_then(|_| p.rename(&tmp, &b, true))
            .map_err(&err)?;
    }
    show(1);
    Ok(())
}

/// A picture's local copy, for TC to make the thumbnail from.
fn preview(path: &str) -> Option<PathBuf> {
    let ext = path.rsplit('\\').next()?.rsplit_once('.')?.1.to_ascii_lowercase();
    if !["jpg", "jpeg", "png", "gif", "bmp"].contains(&ext.as_str()) {
        return None;
    }
    let (p, rel) = transfer_file(path)?;
    let e = p.stat(&rel).ok()??;
    if e.is_dir || e.size > MAX_PREVIEW {
        return None;
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join("PocketServer");
    std::fs::create_dir_all(&dir).ok()?;
    let unique = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let local = dir.join(format!("{}-{unique}-{}.{ext}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    fetch(&p, &rel, &e, &local, |_| false).ok()?;
    Some(local)
}

fn this_dll() -> HMODULE {
    let mut h = null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    unsafe { GetModuleHandleExW(flags, this_dll as *const () as *const u16, &mut h) };
    h
}

/// Uses `dir`\pocketserver.ini. 1.0 was called TidyTag Phone: its pairings are kept (the old
/// file stays where it was).
fn use_ini(path: PathBuf) {
    let old = path.with_file_name("tidytagphone.ini");
    if !path.exists() && old.exists() {
        if let Err(e) = std::fs::copy(&old, &path) {
            log(MSGTYPE_IMPORTANTERROR, &format!("{}: {e}", path.display()));
        }
    }
    client::set_ini_path(path);
}

// ---- exports ----

#[no_mangle]
pub extern "system" fn FsInitW(nr: i32, progress: Option<ProgressW>, log: Option<LogW>, request: Option<RequestW>) -> i32 {
    guard(1, || {
        set_callbacks(Callbacks { nr, progress, log, request });
        // the tests' own ini and port
        if let Some(p) = std::env::var_os("POCKETSERVER_INI") {
            use_ini(p.into());
        } else {
            let mut buf = [0u16; 1024];
            let n = unsafe { GetModuleFileNameW(this_dll(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
            use_ini(PathBuf::from(OsString::from_wide(&buf[..n])).with_file_name("pocketserver.ini"));
        }
        if let Some(port) = std::env::var("POCKETSERVER_DISCOVERY_PORT").ok().and_then(|s| s.parse().ok()) {
            client::DISCOVERY_PORT.store(port, Ordering::SeqCst);
        }
        0
    })
}

/// TC 64-bit always uses the W functions; this only satisfies the required export.
#[no_mangle]
pub extern "system" fn FsInit(nr: i32, _progress: *const u8, _log: *const u8, _request: *const u8) -> i32 {
    FsInitW(nr, None, None, None)
}

/// TC says here, right after FsInit, that the settings belong next to wincmd.ini.
#[no_mangle]
pub unsafe extern "system" fn FsSetDefaultParams(dps: *const DefaultParams) {
    guard((), || {
        if dps.is_null() {
            return;
        }
        // shortcut: the name is ANSI; a wincmd.ini path with letters outside it would break, upgrade if seen
        let name = &(*dps).ini_name;
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        use_ini(PathBuf::from(OsString::from_wide(&from_ansi(&name[..len]))).with_file_name("pocketserver.ini"));
    })
}

fn from_ansi(s: &[u8]) -> Vec<u16> {
    let mut out = vec![0u16; s.len()];
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, s.as_ptr(), s.len() as i32, out.as_mut_ptr(), out.len() as i32) };
    out.truncate(n.max(0) as usize);
    out
}

#[no_mangle]
pub unsafe extern "system" fn FsGetDefRootName(buf: *mut u8, max_len: i32) {
    if buf.is_null() || max_len <= 0 {
        return;
    }
    let n = ROOT_NAME.len().min(max_len as usize - 1);
    std::ptr::copy_nonoverlapping(ROOT_NAME.as_ptr(), buf, n);
    *buf.add(n) = 0;
}

fn find_first(path: &str) -> Result<(HANDLE, WIN32_FIND_DATAW), u32> {
    let entries = match split_path(path) {
        Some((name, rel)) => list_phone(&name, &rel).ok_or(ERROR_NOT_READY)?,
        None => list_root(),
    };
    let first = fill(entries.first().ok_or(ERROR_NO_MORE_FILES)?);
    Ok((Box::into_raw(Box::new(Find { entries, next: 1 })) as HANDLE, first))
}

#[no_mangle]
pub unsafe extern "system" fn FsFindFirstW(path: *const u16, data: *mut WIN32_FIND_DATAW) -> HANDLE {
    match guard(Err(ERROR_NOT_READY), || find_first(&text(path))) {
        Ok((h, d)) => {
            *data = d;
            h
        }
        Err(code) => {
            SetLastError(code);
            INVALID_HANDLE_VALUE
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn FsFindNextW(h: HANDLE, data: *mut WIN32_FIND_DATAW) -> BOOL {
    guard(0, || {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return 0;
        }
        let f = &mut *(h as *mut Find);
        let Some(e) = f.entries.get(f.next) else { return 0 };
        *data = fill(e);
        f.next += 1;
        1
    })
}

#[no_mangle]
pub unsafe extern "system" fn FsFindClose(h: HANDLE) -> i32 {
    guard(0, || {
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            drop(Box::from_raw(h as *mut Find));
        }
        0
    })
}

fn to_ansi(w: &WIN32_FIND_DATAW) -> WIN32_FIND_DATAA {
    let mut a: WIN32_FIND_DATAA = unsafe { std::mem::zeroed() };
    a.dwFileAttributes = w.dwFileAttributes;
    a.ftLastWriteTime = w.ftLastWriteTime;
    a.nFileSizeHigh = w.nFileSizeHigh;
    a.nFileSizeLow = w.nFileSizeLow;
    let last = a.cFileName.len() as i32 - 1; // the last byte stays 0
    unsafe { WideCharToMultiByte(CP_ACP, 0, w.cFileName.as_ptr(), -1, a.cFileName.as_mut_ptr() as *mut u8, last, null(), null_mut()) };
    a
}

#[no_mangle]
pub unsafe extern "system" fn FsFindFirst(path: *const u8, data: *mut WIN32_FIND_DATAA) -> HANDLE {
    let mut w = std::mem::zeroed();
    let path = if path.is_null() { &[][..] } else { std::ffi::CStr::from_ptr(path as *const _).to_bytes() };
    let mut wide = from_ansi(path);
    wide.push(0);
    let h = FsFindFirstW(wide.as_ptr(), &mut w);
    if h != INVALID_HANDLE_VALUE {
        *data = to_ansi(&w);
    }
    h
}

#[no_mangle]
pub unsafe extern "system" fn FsFindNext(h: HANDLE, data: *mut WIN32_FIND_DATAA) -> BOOL {
    let mut w = std::mem::zeroed();
    let more = FsFindNextW(h, &mut w);
    if more != 0 {
        *data = to_ansi(&w);
    }
    more
}

/// `remote` is TC's MAX_PATH buffer: the place to go to is written into it.
#[no_mangle]
pub unsafe extern "system" fn FsExecuteFileW(_main_win: HWND, remote: *mut u16, verb: *const u16) -> i32 {
    guard(FS_EXEC_ERROR, || {
        let name = match split_path(&text(remote)) {
            Some((name, rel)) if rel.is_empty() => name,
            _ => return FS_EXEC_YOURSELF, // files on the phone: TC downloads and opens them itself
        };
        if !text(verb).eq_ignore_ascii_case("open") {
            return FS_EXEC_OK;
        }
        let name = if name == ADD_PHONE {
            match add_phone() {
                Ok(n) => n,
                Err(code) => return code,
            }
        } else {
            name
        };
        if put_path(remote, format!("\\{}\\", shown_name(&name)).encode_utf16()) { FS_EXEC_SYMLINK } else { FS_EXEC_ERROR }
    })
}

#[no_mangle]
pub unsafe extern "system" fn FsDeleteFileW(remote: *const u16) -> BOOL {
    guard(0, || delete(&text(remote)) as BOOL)
}

#[no_mangle]
pub unsafe extern "system" fn FsGetFileW(remote: *const u16, local: *const u16, flags: i32, _info: *const u8) -> i32 {
    guard(FS_FILE_READERROR, || finish(get_file(remote, local, flags)))
}

#[no_mangle]
pub unsafe extern "system" fn FsPutFileW(local: *const u16, remote: *const u16, flags: i32) -> i32 {
    guard(FS_FILE_WRITEERROR, || finish(put_file(local, remote, flags)))
}

#[no_mangle]
pub unsafe extern "system" fn FsMkDirW(path: *const u16) -> BOOL {
    guard(0, || phone_file(&text(path)).is_some_and(|(p, rel)| done(p.mkdir(&rel))) as BOOL)
}

/// The phone refuses a folder that is not empty.
#[no_mangle]
pub unsafe extern "system" fn FsRemoveDirW(remote: *const u16) -> BOOL {
    guard(0, || phone_file(&text(remote)).is_some_and(|(p, rel)| done(p.rmdir(&rel))) as BOOL)
}

#[no_mangle]
pub unsafe extern "system" fn FsRenMovFileW(old: *const u16, new: *const u16, is_move: BOOL, overwrite: BOOL, _info: *const u8) -> i32 {
    guard(FS_FILE_WRITEERROR, || {
        let show = |at| {
            progress(old, new, at, 1);
        };
        finish(rename_or_copy(&text(old), &text(new), is_move != 0, overwrite != 0, show))
    })
}

#[no_mangle]
pub unsafe extern "system" fn FsSetTimeW(remote: *const u16, _created: *const FILETIME, _accessed: *const FILETIME, written: *const FILETIME) -> BOOL {
    guard(0, || {
        let Some((p, rel)) = phone_file(&text(remote)) else { return 0 };
        written.as_ref().is_none_or(|t| done(p.set_mtime(&rel, filetime_to_ms(t)))) as BOOL
    })
}

/// Own icons for the phones in the root and for "Add phone..."; TC's own for everything else.
#[no_mangle]
pub unsafe extern "system" fn FsExtractCustomIconW(remote: *const u16, flags: i32, icon: *mut HICON) -> i32 {
    guard(FS_ICON_USEDEFAULT, || {
        let path = text(remote);
        let name = path.trim_matches('\\');
        if name.is_empty() || name.contains('\\') {
            return FS_ICON_USEDEFAULT;
        }
        let id = if name == ADD_PHONE { 2 } else { 1 };
        let size = if flags & FS_ICONFLAG_SMALL != 0 { 16 } else { 32 };
        let h = LoadImageW(this_dll(), id as usize as *const u16, IMAGE_ICON, size, size, 0);
        if h.is_null() {
            return FS_ICON_USEDEFAULT;
        }
        *icon = h;
        FS_ICON_EXTRACTED_DESTROY
    })
}

/// TC makes the thumbnail from a local copy of the picture, which it deletes afterwards.
#[no_mangle]
pub unsafe extern "system" fn FsGetPreviewBitmapW(remote: *mut u16, _width: i32, _height: i32, _bitmap: *mut HBITMAP) -> i32 {
    guard(FS_BITMAP_NONE, || {
        let Some(local) = preview(&text(remote)) else { return FS_BITMAP_NONE };
        if !put_path(remote, local.as_os_str().encode_wide()) {
            let _ = std::fs::remove_file(&local);
            return FS_BITMAP_NONE;
        }
        FS_BITMAP_EXTRACT_YOURSELF_ANDDELETE | FS_BITMAP_CACHE
    })
}

/// TC may run uploads and downloads on its background threads, and asks the user first.
#[no_mangle]
pub extern "system" fn FsGetBackgroundFlags() -> i32 {
    BG_DOWNLOAD | BG_UPLOAD | BG_ASK_USER
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    static TOLD: Mutex<String> = Mutex::new(String::new());
    unsafe extern "system" fn request(_: i32, _: i32, _: *const u16, s: *const u16, _: *mut u16, _: i32) -> BOOL {
        *lock(&TOLD) = text(s);
        1
    }

    /// An app from before /v1/delete: answers 404 with the path.
    #[test]
    fn an_old_app_is_named_with_its_version() {
        let _g = lock(&client::GLOBALS);
        let phone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = phone.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in phone.incoming() {
                let mut c = BufReader::new(c.unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    c.read_line(&mut head).unwrap();
                }
                let (status, body) = if head.contains("/v1/delete") { (404, r#"{"error":"/v1/delete"}"#) } else { (200, "{}") };
                let answer = format!("HTTP/1.1 {status} x\r\nX-TidyTag-Version: 2.0.1\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                c.get_mut().write_all(answer.as_bytes()).unwrap();
            }
        });
        let ini = std::env::temp_dir().join(format!("pocketserver-oldapp-{}.ini", std::process::id()));
        std::fs::write(&ini, format!("[Phones]\r\nid=Oldie|127.0.0.1|{port}|t\r\n[Options]\r\nDelete=permanent\r\n")).unwrap();
        client::set_ini_path(ini.clone());
        set_callbacks(Callbacks { nr: 1, progress: None, log: None, request: Some(request) });
        assert!(!delete("\\Oldie\\a.txt"));
        assert_eq!(*lock(&TOLD), client::too_old_message("2.0.1"));
        std::fs::remove_file(ini).unwrap();
    }

    #[test]
    fn a_panic_does_not_reach_total_commander() {
        assert_eq!(guard(7, || panic!("on purpose")), 7);
    }
}
