//! Loads the plugin DLL and calls its Fs* exports like Total Commander does, against the
//! Pocket Server desktop jar serving a scratch folder like a phone.
//! POCKETSERVER_TEST_JAR = companion-desktop.jar, POCKETSERVER_TEST_JAVA = java.exe (default: from PATH).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

const PORT: u16 = 47230;
const DISCOVERY: u16 = 47231;
const JAN2020: u64 = 1_577_836_800;
const ODD: &str = "Æble & pære #1+2 Ω.txt"; // Ω is outside the ANSI code page

type Name = *const u16;

macro_rules! api {
    ($($f:ident: fn($($a:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        #[allow(dead_code)] // FsInit: only that it is exported
        struct Api { $($f: unsafe extern "system" fn($($a),*) $(-> $r)?,)* }
        impl Api {
            fn load(dll: &Path) -> Api {
                unsafe {
                    let lib = LoadLibraryW(w(dll.to_str().unwrap()).as_ptr());
                    assert!(!lib.is_null(), "cannot load {}", dll.display());
                    Api { $($f: {
                        let p = GetProcAddress(lib, concat!(stringify!($f), "\0").as_ptr());
                        #[allow(clippy::missing_transmute_annotations)]
                        std::mem::transmute(p.expect(concat!("missing export ", stringify!($f))))
                    },)* }
                }
            }
        }
    };
}

api! {
    FsInit: fn(i32, *const u8, *const u8, *const u8) -> i32;
    FsInitW: fn(i32, *const u8, *const u8, *const u8) -> i32;
    FsSetDefaultParams: fn(*const Params);
    FsGetDefRootName: fn(*mut u8, i32);
    FsFindFirst: fn(*const u8, *mut WIN32_FIND_DATAA) -> HANDLE;
    FsFindNext: fn(HANDLE, *mut WIN32_FIND_DATAA) -> BOOL;
    FsFindFirstW: fn(Name, *mut WIN32_FIND_DATAW) -> HANDLE;
    FsFindNextW: fn(HANDLE, *mut WIN32_FIND_DATAW) -> BOOL;
    FsFindClose: fn(HANDLE) -> i32;
    FsExecuteFileW: fn(HWND, *mut u16, Name) -> i32;
    FsDeleteFileW: fn(Name) -> BOOL;
    FsGetFileW: fn(Name, Name, i32, *const u8) -> i32;
    FsPutFileW: fn(Name, Name, i32) -> i32;
    FsMkDirW: fn(Name) -> BOOL;
    FsRemoveDirW: fn(Name) -> BOOL;
    FsRenMovFileW: fn(Name, Name, BOOL, BOOL, *const u8) -> i32;
    FsSetTimeW: fn(Name, *const FILETIME, *const FILETIME, *const FILETIME) -> BOOL;
    FsExtractCustomIconW: fn(Name, i32, *mut HICON) -> i32;
    FsGetPreviewBitmapW: fn(*mut u16, i32, i32, *mut u8) -> i32;
    FsGetBackgroundFlags: fn() -> i32;
}

#[repr(C)]
struct Params {
    size: i32,
    version: [u32; 2],
    ini: [u8; 260],
}

static API: OnceLock<Api> = OnceLock::new();
static LOG: Mutex<String> = Mutex::new(String::new());
static MESSAGES: AtomicI32 = AtomicI32::new(0);
static LISTED_IN_DIALOG: AtomicBool = AtomicBool::new(false);
/// The progress callback cancels on this call (0 = never).
static ABORT_AFTER: AtomicI32 = AtomicI32::new(0);
static PROGRESS_CALLS: AtomicI32 = AtomicI32::new(0);
/// Progress calls from this thread take 300 ms: a slow transfer.
static SLOW_THREAD: AtomicU32 = AtomicU32::new(0);

fn api() -> &'static Api {
    API.get().unwrap()
}
fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
/// One of Total Commander's MAX_PATH buffers.
fn buffer(s: &str) -> [u16; 260] {
    let mut b = [0; 260];
    for (to, c) in b.iter_mut().zip(s.encode_utf16()) {
        *to = c;
    }
    b
}
fn text(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

unsafe extern "system" fn on_progress(_nr: i32, _src: Name, _dst: Name, _pct: i32) -> i32 {
    if GetCurrentThreadId() == SLOW_THREAD.load(SeqCst) {
        std::thread::sleep(Duration::from_millis(300));
        return 0;
    }
    let n = PROGRESS_CALLS.fetch_add(1, SeqCst) + 1;
    let after = ABORT_AFTER.load(SeqCst);
    (after > 0 && n >= after) as i32
}
unsafe extern "system" fn on_log(_nr: i32, _kind: i32, s: Name) {
    let s = text(std::slice::from_raw_parts(s, (0..).position(|i| *s.add(i) == 0).unwrap()));
    println!("   log  {s}");
    *LOG.lock().unwrap() += &(s + "\n");
}
unsafe extern "system" fn on_request(_nr: i32, kind: i32, _title: Name, _text: Name, answer: *mut u16, _max: i32) -> BOOL {
    if kind == 0 {
        // TC keeps running while its dialog is open and may call the plugin on this thread
        LISTED_IN_DIALOG.store(has("\\", "Add phone..."), SeqCst);
        let code = w("123456");
        std::ptr::copy_nonoverlapping(code.as_ptr(), answer, code.len());
    } else {
        MESSAGES.fetch_add(1, SeqCst);
    }
    1
}

struct Entry {
    name: String,
    dir: bool,
    size: u64,
    /// seconds since 1970
    time: i64,
}

fn listing(path: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    unsafe {
        let mut d: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = (api().FsFindFirstW)(w(path).as_ptr(), &mut d);
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        loop {
            let t = (d.ftLastWriteTime.dwHighDateTime as i64) << 32 | d.ftLastWriteTime.dwLowDateTime as i64;
            out.push(Entry {
                name: text(&d.cFileName),
                dir: d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                size: (d.nFileSizeHigh as u64) << 32 | d.nFileSizeLow as u64,
                time: t / 10_000_000 - 11_644_473_600,
            });
            if (api().FsFindNextW)(h, &mut d) == 0 {
                break;
            }
        }
        (api().FsFindClose)(h);
    }
    out
}
fn has(path: &str, name: &str) -> bool {
    listing(path).iter().any(|e| e.name == name)
}

fn put(local: &Path, remote: &str, flags: i32) -> i32 {
    PROGRESS_CALLS.store(0, SeqCst);
    unsafe { (api().FsPutFileW)(w(local.to_str().unwrap()).as_ptr(), w(remote).as_ptr(), flags) }
}
fn get(remote: &str, local: &Path, flags: i32) -> i32 {
    PROGRESS_CALLS.store(0, SeqCst);
    unsafe { (api().FsGetFileW)(w(remote).as_ptr(), w(local.to_str().unwrap()).as_ptr(), flags, null()) }
}
fn delete(path: &str) -> bool {
    unsafe { (api().FsDeleteFileW)(w(path).as_ptr()) != 0 }
}
fn mkdir(path: &str) -> bool {
    unsafe { (api().FsMkDirW)(w(path).as_ptr()) != 0 }
}
fn rmdir(path: &str) -> bool {
    unsafe { (api().FsRemoveDirW)(w(path).as_ptr()) != 0 }
}
fn ren_mov(old: &str, new: &str, is_move: bool) -> i32 {
    unsafe { (api().FsRenMovFileW)(w(old).as_ptr(), w(new).as_ptr(), is_move as BOOL, 0, null()) }
}
fn open(path: &str) -> (i32, String) {
    let mut b = buffer(path);
    let r = unsafe { (api().FsExecuteFileW)(null_mut(), b.as_mut_ptr(), w("open").as_ptr()) };
    (r, text(&b))
}
fn icon(path: &str, flags: i32) -> (i32, bool) {
    let mut h: HICON = null_mut();
    let r = unsafe { (api().FsExtractCustomIconW)(w(path).as_ptr(), flags, &mut h) };
    let got = !h.is_null();
    if got {
        unsafe { DestroyIcon(h) };
    }
    (r, got)
}
fn preview(path: &str) -> (i32, PathBuf) {
    let mut b = buffer(path);
    let r = unsafe { (api().FsGetPreviewBitmapW)(b.as_mut_ptr(), 96, 96, null_mut()) };
    (r, text(&b).into())
}
/// TC's call right after FsInit: the settings belong next to wincmd.ini.
fn use_tc_folder(dir: &Path) {
    let mut p = Params { size: size_of::<Params>() as i32, version: [0; 2], ini: [0; 260] };
    let name = dir.join("wincmd.ini");
    let name = name.to_str().unwrap();
    assert!(name.is_ascii(), "the scratch folder's name must be plain ASCII");
    p.ini[..name.len()].copy_from_slice(name.as_bytes());
    unsafe { (api().FsSetDefaultParams)(&p) }
}

fn write(path: &Path, size: usize, seed: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, (0..size).map(|i| ((i + seed) % 251) as u8).collect::<Vec<u8>>()).unwrap();
}
fn same(a: &Path, b: &Path) -> bool {
    matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
}
fn is_2020(path: &Path) -> bool {
    let t = std::fs::metadata(path).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
    t.abs_diff(JAN2020) <= 2
}
fn temp_count() -> usize {
    std::fs::read_dir(std::env::temp_dir().join("PocketServer")).map_or(0, |d| d.count())
}
fn version_info(dll: &Path) -> String {
    let name = w(dll.to_str().unwrap());
    unsafe {
        let mut buf = vec![0u8; GetFileVersionInfoSizeW(name.as_ptr(), null_mut()) as usize];
        assert!(!buf.is_empty(), "no version info");
        assert!(GetFileVersionInfoW(name.as_ptr(), 0, buf.len() as u32, buf.as_mut_ptr() as *mut _) != 0);
        let (mut p, mut len) = (null_mut(), 0);
        assert!(VerQueryValueW(buf.as_ptr() as *const _, w("\\").as_ptr(), &mut p, &mut len) != 0);
        let i = &*(p as *const VS_FIXEDFILEINFO);
        format!("{}.{}.{}", i.dwFileVersionMS >> 16, i.dwFileVersionMS & 0xFFFF, i.dwFileVersionLS >> 16)
    }
}

struct Server(Child);
impl Server {
    fn start(root: &Path) -> Server {
        let jar = std::env::var("POCKETSERVER_TEST_JAR").expect("set POCKETSERVER_TEST_JAR to companion-desktop.jar");
        let java = std::env::var("POCKETSERVER_TEST_JAVA").unwrap_or("java".into());
        let child = Command::new(java)
            .args(["-jar", &jar, "--port", &PORT.to_string(), "--discovery", &DISCOVERY.to_string(), "--token", "x"])
            .args(["--code", "123456", "--name", "Testphone", "--id", "tc-test", "--version", "9.9.9", "--root"])
            .arg(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the desktop jar");
        let s = Server(child);
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", PORT)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(20), "the desktop jar did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        s
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// One test: the steps build on each other (the phone's code only works for one pairing).
#[test]
#[ignore = "needs POCKETSERVER_TEST_JAR"]
fn like_total_commander() {
    let work = std::env::temp_dir().join(format!("pocketserver-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let root = work.join("root");
    write(&root.join("top.bin"), 1234, 0);
    write(&root.join("Music/a.mp3"), 5000, 0);
    std::fs::write(work.join("tidytagphone.ini"), "[Phones]\r\nold-id=Old|192.0.2.1|1|t\r\n").unwrap();
    std::env::set_var("POCKETSERVER_INI", work.join("pocketserver.ini")); // never TC's real ini
    std::env::set_var("POCKETSERVER_DISCOVERY_PORT", DISCOVERY.to_string());
    // cargo test does not build the DLL; this tests the one that ships, never an old one
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(Command::new(env!("CARGO")).args(["build", "--release"]).current_dir(repo).status().unwrap().success());
    let dll = repo.join("target/release/pocketserver.dll");
    assert!(API.set(Api::load(&dll)).is_ok());
    unsafe { (api().FsInitW)(1, on_progress as *const u8, on_log as *const u8, on_request as *const u8) };
    let server = Server::start(&root);

    basics(&dll);
    old_pairings(&work);
    root_and_pairing();
    transfer(&work);
    folders(&root);
    background(&work);
    trash(&work);
    icons_and_previews(&root);
    rename_phone();
    unreachable(server);
    println!("== forget");
    assert!(delete("\\Testphone"), "delete in the root forgets the phone");
    assert!(!has("\\", "Testphone") && root.join("top.bin").exists(), "phone gone from the root, files untouched");
    std::fs::remove_dir_all(&work).unwrap();
}

fn basics(dll: &Path) {
    println!("== version and names");
    assert_eq!(version_info(dll), env!("CARGO_PKG_VERSION"));
    let mut b = [1u8; 8];
    unsafe { (api().FsGetDefRootName)(b.as_mut_ptr(), 7) };
    assert_eq!(&b, b"Pocket\0\x01", "the root name stays inside TC's buffer");
    unsafe {
        let mut d: WIN32_FIND_DATAA = std::mem::zeroed();
        let h = (api().FsFindFirst)(c"\\".as_ptr() as *const u8, &mut d);
        assert!(h != INVALID_HANDLE_VALUE);
        assert_eq!(&d.cFileName[..13].iter().map(|&c| c as u8).collect::<Vec<_>>(), b"Add phone...\0", "ANSI listing");
        assert!((api().FsFindNext)(h, &mut d) != 0);
        (api().FsFindClose)(h);
    }
}

fn old_pairings(work: &Path) {
    println!("== pairings from TidyTag Phone 1.0");
    assert!(has("\\", "Old"), "the old ini is copied to pocketserver.ini");
    assert!(delete("\\Old") && !has("\\", "Old"), "the old phone can be forgotten");
    assert!(work.join("tidytagphone.ini").exists(), "the old ini is left where it was");
    let tc = work.join("tc");
    std::fs::create_dir_all(&tc).unwrap();
    std::fs::write(tc.join("tidytagphone.ini"), "[Phones]\r\nold2-id=Old2|192.0.2.2|1|t\r\n").unwrap();
    use_tc_folder(&tc);
    assert!(has("\\", "Old2"), "an old ini next to wincmd.ini is copied too");
    use_tc_folder(work); // the same file as POCKETSERVER_INI
    assert!(!has("\\", "Old2"), "the test's own ini is used again");
}

fn root_and_pairing() {
    println!("== root and pairing");
    assert!(has("\\", "Add phone...") && !has("\\", "Testphone"), "an empty root shows only Add phone...");
    assert_eq!(open("\\Add phone..."), (-2, "\\Testphone\\".into()), "pairing opens the new phone");
    assert!(LISTED_IN_DIALOG.load(SeqCst), "TC can list the root while the plugin's dialog is open");
    assert!(has("\\", "Testphone"), "paired phone in the root");
    assert_eq!(open("\\Testphone"), (-2, "\\Testphone\\".into()), "opening a phone enters it");
    assert_eq!(open("\\Testphone\\top.bin").0, -1, "TC opens files on the phone itself");
    let l = listing("\\Testphone\\");
    assert!(l.iter().any(|e| e.name == "Music" && e.dir), "folders are listed");
    assert!(l.iter().any(|e| e.name == "top.bin" && !e.dir && e.size == 1234), "files with their size");
    assert!(has("\\Testphone\\Music", "a.mp3"), "subfolder without a trailing backslash");
}

fn transfer(work: &Path) {
    println!("== transfer");
    let (loc, down, up) = (work.join("local"), work.join("down"), work.join("root/Up"));
    for d in [&loc, &down, &up] {
        std::fs::create_dir_all(d).unwrap();
    }
    // empty, and one byte past a 4 MB block
    for size in [0, 4194305] {
        let (name, a, b) = (format!("s{size}.bin"), loc.join("s.bin"), down.join("s.bin"));
        write(&a, size, 3);
        assert_eq!(put(&a, &format!("\\Testphone\\Up\\{name}"), 0), 0, "upload {size} bytes");
        assert!(same(&a, &up.join(&name)), "uploaded {size} bytes identical");
        assert_eq!(get(&format!("\\Testphone\\Up\\{name}"), &b, 1), 0, "download {size} bytes");
        assert!(same(&b, &up.join(&name)), "downloaded {size} bytes identical");
    }

    let odd = format!("\\Testphone\\Up\\{ODD}");
    write(&loc.join(ODD), 3000, 1);
    std::fs::File::options().write(true).open(loc.join(ODD)).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(JAN2020)).unwrap();
    assert_eq!(put(&loc.join(ODD), &odd, 0), 0, "upload a name with æøå & # +");
    assert!(same(&loc.join(ODD), &up.join(ODD)) && is_2020(&up.join(ODD)), "identical, with its date");
    let listed = listing("\\Testphone\\Up").into_iter().find(|e| e.name == ODD).expect("odd name listed");
    assert!(listed.time.abs_diff(JAN2020 as i64) <= 2, "the listing shows the file's date");
    assert_eq!(get(&odd, &down.join(ODD), 0), 0, "download the odd name");
    assert!(same(&down.join(ODD), &up.join(ODD)) && is_2020(&down.join(ODD)), "identical, with its date");
    assert_eq!(get(&odd, &down.join(ODD), 0), 1, "download over a local file asks first");
    assert_eq!(get("\\Testphone\\Up\\missing.txt", &down.join("missing.txt"), 0), 2, "download of a missing file");
    assert_eq!(put(&loc.join("missing.txt"), "\\Testphone\\Up\\missing.txt", 0), 3, "upload of a missing file");

    write(&loc.join("new.txt"), 500, 7);
    assert_eq!(put(&loc.join("new.txt"), &odd, 0), 1, "upload over a file asks first");
    assert!(same(&loc.join(ODD), &up.join(ODD)), "and leaves it untouched");

    write(&loc.join("big.bin"), 12 << 20, 9);
    ABORT_AFTER.store(2, SeqCst);
    assert_eq!(put(&loc.join("big.bin"), &odd, 1), 5, "cancelled upload");
    ABORT_AFTER.store(0, SeqCst);
    assert!(same(&loc.join(ODD), &up.join(ODD)), "a cancelled upload leaves the target untouched");
    assert_eq!(put(&loc.join("new.txt"), &odd, 1), 0, "upload with overwrite");
    assert!(same(&loc.join("new.txt"), &up.join(ODD)), "overwrite replaces the target");

    write(&up.join("big.bin"), 12 << 20, 5);
    ABORT_AFTER.store(2, SeqCst);
    assert_eq!(get("\\Testphone\\Up\\big.bin", &down.join("big.bin"), 0), 5, "cancelled download");
    ABORT_AFTER.store(0, SeqCst);
    assert!(!down.join("big.bin").exists(), "a cancelled download leaves no local file");

    assert_eq!(put(&loc.join("new.txt"), "\\Testphone\\Up\\moved.txt", 4), 0, "upload as move");
    assert!(!loc.join("new.txt").exists() && up.join("moved.txt").exists(), "a move upload deletes the local file");
    assert_eq!(get("\\Testphone\\Up\\moved.txt", &down.join("moved.txt"), 4), 0, "download as move");
    assert!(down.join("moved.txt").exists() && !up.join("moved.txt").exists(), "a move download deletes the phone's file");
}

fn folders(root: &Path) {
    println!("== folders, rename, delete, time");
    let new = root.join("new");
    assert!(mkdir("\\Testphone\\new\\sub") && new.join("sub").is_dir(), "mkdir with parents");
    write(&new.join("a.txt"), 10, 0);
    write(&new.join("b.txt"), 20, 0);
    assert_eq!(ren_mov("\\Testphone\\new\\a.txt", "\\Testphone\\new\\b.txt", true), 1, "rename onto a file asks first");
    assert_eq!(ren_mov("\\Testphone\\new\\a.txt", "\\Testphone\\new\\sub\\c.txt", true), 0, "move within the phone");
    assert!(!new.join("a.txt").exists() && new.join("sub/c.txt").exists(), "moved");
    assert_eq!(ren_mov("\\Testphone\\new\\b.txt", "\\Testphone\\new\\sub\\d.txt", false), 0, "copy within the phone");
    assert!(same(&new.join("b.txt"), &new.join("sub/d.txt")), "copied identical");
    let v = (JAN2020 + 11_644_473_600) * 10_000_000;
    let t = FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 };
    assert!(unsafe { (api().FsSetTimeW)(w("\\Testphone\\new\\b.txt").as_ptr(), null(), null(), &t) } != 0);
    assert!(is_2020(&new.join("b.txt")), "set time");
    assert!(delete("\\Testphone\\new\\b.txt") && !new.join("b.txt").exists(), "delete a file");
    assert!(!rmdir("\\Testphone\\new\\sub") && new.join("sub").is_dir(), "rmdir refuses a full folder");
    assert!(delete("\\Testphone\\new\\sub\\c.txt") && delete("\\Testphone\\new\\sub\\d.txt"), "delete the rest");
    assert!(rmdir("\\Testphone\\new\\sub") && !new.join("sub").exists(), "rmdir an empty folder");
}

fn background(work: &Path) {
    println!("== background copies");
    assert_eq!(unsafe { (api().FsGetBackgroundFlags)() }, 7, "TC may copy in the background and asks the user");
    let (up, down) = (work.join("root/Up/bg.bin"), work.join("down/bg.bin"));
    write(&up, 12 << 20, 4);
    let to = down.clone();
    let t = std::thread::spawn(move || {
        SLOW_THREAD.store(unsafe { GetCurrentThreadId() }, SeqCst);
        get("\\Testphone\\Up\\bg.bin", &to, 1)
    });
    std::thread::sleep(Duration::from_millis(100));
    let during = (0..5).filter(|_| has("\\Testphone\\", "top.bin") && !t.is_finished()).count();
    assert!(during >= 3, "browsing during a transfer: {during} of 5 listings while it ran");
    assert_eq!(t.join().unwrap(), 0);
    assert!(same(&up, &down), "the background download is complete");
    SLOW_THREAD.store(0, SeqCst);
}

fn trash(work: &Path) {
    println!("== delete: trash first");
    // the desktop storage refuses every trash request
    let (ini, up) = (work.join("pocketserver.ini"), work.join("root/Up"));
    write(&up.join("t1.txt"), 10, 0);
    LOG.lock().unwrap().clear();
    assert!(delete("\\Testphone\\Up\\t1.txt") && !up.join("t1.txt").exists(), "deletes a file the trash refuses");
    assert!(LOG.lock().unwrap().contains("Up/t1.txt: not accepted by the trash, deleted permanently"), "and says so");
    let before = std::fs::read_to_string(&ini).unwrap();
    std::fs::write(&ini, format!("{before}\r\n[Options]\r\nDelete=permanent\r\n")).unwrap();
    write(&up.join("t2.txt"), 10, 0);
    LOG.lock().unwrap().clear();
    assert!(delete("\\Testphone\\Up\\t2.txt") && !up.join("t2.txt").exists(), "permanent mode deletes");
    assert!(!LOG.lock().unwrap().contains("trash"), "permanent mode does not try the trash");
    std::fs::write(&ini, before).unwrap();
    // Android keeps trashed files as .trashed-<time>-<name> in the same folder
    write(&up.join(".trashed-1799792570-t3.txt"), 10, 0);
    assert!(!has("\\Testphone\\Up\\", ".trashed-1799792570-t3.txt"), "files in Android's trash are not listed");
}

fn icons_and_previews(root: &Path) {
    println!("== icons and thumbnails");
    assert_eq!(icon("\\Testphone", 1), (2, true), "a paired phone has its own small icon");
    assert_eq!(icon("\\Testphone", 0), (2, true), "and a large one");
    assert_eq!(icon("\\Add phone...", 1), (2, true), "Add phone... has its own icon");
    assert_eq!(icon("\\Testphone\\top.bin", 1).0, 0, "files on the phone use TC's own icons");
    write(&root.join("Up/pic.jpg"), 70000, 2);
    let (r, local) = preview("\\Testphone\\Up\\pic.jpg");
    assert_eq!(r, 3 | 256, "a picture is fetched for TC to make the thumbnail");
    assert!(same(&local, &root.join("Up/pic.jpg")), "the local copy is the picture");
    std::fs::remove_file(local).unwrap();
    assert_eq!(preview("\\Testphone\\top.bin").0, 0, "no thumbnail for a non-picture");
    write(&root.join("Up/huge.jpg"), 31 << 20, 2);
    let n = temp_count();
    assert_eq!(preview("\\Testphone\\Up\\huge.jpg").0, 0, "a picture over 30 MB is not fetched");
    assert_eq!(temp_count(), n);
}

fn rename_phone() {
    println!("== rename a phone");
    assert_eq!(ren_mov("\\Testphone", "\\Min Pixel æ", true), 0, "rename in the root");
    assert!(has("\\", "Min Pixel æ") && !has("\\", "Testphone"), "the root shows the new name only");
    assert!(has("\\Min Pixel æ\\", "top.bin"), "the renamed phone opens");
    assert_eq!(ren_mov("\\Min Pixel æ", "\\Add phone...", true), 1, "cannot take the name of Add phone...");
    assert_eq!(ren_mov("\\Min Pixel æ", "\\Testphone", true), 0, "rename back");
    assert!(has("\\", "Testphone") && !has("\\", "Min Pixel æ"), "the root shows the phone's own name again");
}

fn unreachable(server: Server) {
    println!("== unreachable");
    drop(server);
    let t = SystemTime::now();
    let told = MESSAGES.load(SeqCst);
    assert!(listing("\\Testphone\\").is_empty(), "listing a stopped phone fails");
    assert!(t.elapsed().unwrap() < Duration::from_secs(10), "and fails within 10 s");
    assert_eq!(MESSAGES.load(SeqCst), told + 1, "the user is told to start the app");
}
