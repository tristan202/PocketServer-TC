# Pocket Server for Total Commander 1.1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rename the plugin to Pocket Server, add background copies, icons, trash on delete,
faster transfers, thumbnails, version info and app-version-aware messages. Make the
Pocket Server app report its version.

**Architecture:**
- The WFX DLL (`src/PocketServer.lpr`) keeps mapping TC's Fs* calls onto `TPhone`
  (`src/phoneclient.pas`).
- Transfers get their own `TPhone`, so they can run on TC's background threads.
- The app change is one response header and one discovery field, in the TidyTag repo's
  `companion/`.

**Tech Stack:**
- FPC 3.2.2 x86_64-win64 with `windres` for resources
- Kotlin (Pocket Server core)
- `tests/tcplugintest.lpr` running against `companion-desktop.jar`

**Spec:** The design the user approved in the session on 2026-12-13. It is summarised here, since
it was not written to a file:

1. Background copies: `FsGetBackgroundFlags` = download + upload + ask the user. Each transfer has
   its own connection.
2. Icons: a phone icon for paired phones in the root and a plus icon for "Add phone...". They are
   drawn ourselves and embedded.
3. Delete with F8: Android's trash first. Files the trash refuses are deleted permanently. The
   ini option `[Options] Delete=trash|permanent`, default `trash`.
4. Block size 4 MB in both directions.
5. Thumbnails for jpg, jpeg, png, gif and bmp up to 30 MB. The plugin downloads the file to a
   temporary file and returns `FS_BITMAP_EXTRACT_YOURSELF_ANDDELETE | FS_BITMAP_CACHE`.
6. A VERSIONINFO resource with version 1.1.0.
7. The app sends its version in the header `X-TidyTag-Version` on every response and as
   `"version"` in the discovery answer. The plugin's old-app message names the version and says
   "2.0.2 or newer".
8. Rename: the root is "Pocket Server", the DLL `PocketServer.wfx64`, the ini `pocketserver.ini`
   (copied once from `tidytagphone.ini`), the GitHub repo `PocketServer-TC`. All texts say
   Pocket Server.

## Global Constraints

- The protocol stays compatible. The token header stays `X-TidyTag-Token`, and discovery stays
  `TIDYTAG?` on 47101.
- The real phone is used only in a test folder, and only with the user's OK.
- Never write TC's real ini from tests. The env vars `POCKETSERVER_INI` and
  `POCKETSERVER_DISCOVERY_PORT` replace `TIDYTAGPHONE_*`.
- TidyTag repo: the work goes on branch `pocket-server-version`. It is merged only on the user's
  word. No release from here.
- GPL-3.0. User-facing texts are in English.

## Review Focus

1. **The user is paired in `tidytagphone.ini` and installs 1.1.** The pairing must survive. Test:
   Task 1 `old ini is copied to pocketserver.ini`.
2. **A background download runs while the user lists the same phone.** Both must succeed.
   Test: Task 3 `listing during a transfer on another thread`.
3. **Trash refuses a non-media file.** The file must still be deleted. Test: Task 4
   `trash mode deletes a file the trash refuses` (desktop storage refuses everything).
4. **A thumbnail is asked for a non-image or a too-big image.** The answer must be
   `FS_BITMAP_NONE`, with no download. Test: Task 5.
5. **The app has no version header (2.1.5 and older).** The message must still say "2.0.2 or
   newer". Test: Task 6.

---

### Task 1: Rename to Pocket Server

**Files:**
- Rename: `src/TidyTagPhone.lpr` → `src/PocketServer.lpr`
- Modify: `build.ps1`, `pluginst.inf`, `tests/tcplugintest.lpr`, `src/phoneclient.pas`
  (messages), `README.md`, `.gitignore`

**Interfaces:**
- Produces:
  - The DLL `bin\PocketServer.wfx64` and the zip `bin\PocketServer-<v>.zip`
  - `RootName = 'Pocket Server'`
  - The env vars `POCKETSERVER_INI` and `POCKETSERVER_DISCOVERY_PORT`
  - The ini `pocketserver.ini`

- [ ] **Step 1: Write the failing test.**
  - The test sets `POCKETSERVER_INI` and loads `PocketServer.wfx64`.
  - New test `old ini is copied`:
    1. Before `FsInitW`, write `tidytagphone.ini` next to the test ini with
       `[Phones] x=Old|1.2.3.4|1|t`.
    2. After init, the root lists `Old`.
    3. Then delete the `Old` entry with `FsDeleteFileW('\Old')`.
- [ ] **Step 2:** Run `.\build.ps1` and the test. Expected: FAIL, because the DLL is missing.
- [ ] **Step 3: Rename and implement.**
  - Root name, file names, env vars and texts change.
  - In `FsInitW` and `FsSetDefaultParams`: if `pocketserver.ini` is missing and
    `tidytagphone.ini` exists in the same folder, copy it.
- [ ] **Step 4:** Run the build and the test. Expected: all pass.
- [ ] **Step 5:** Commit `Rename to Pocket Server`.

### Task 2: 4 MB blocks and version info

**Files:**
- Modify: `src/PocketServer.lpr`
- Create: `src/version.rc`
- Modify: `tests/tcplugintest.lpr`

- [ ] **Step 1: Write the failing tests.**
  - The test sizes become `(0, 4194305)`, one byte past a block. The cancel tests use 12 MB
    files.
  - New check: `GetFileVersionInfo` on the DLL gives `1.1.0.0`.
- [ ] **Step 2:** Run. Expected: the version check FAILs.
- [ ] **Step 3: Implement.**
  - `BlockSize = 4194304`.
  - `version.rc` has a VERSIONINFO with FileVersion/ProductVersion 1,1,0,0,
    ProductName "Pocket Server for Total Commander" and LegalCopyright GPL-3.0.
  - Add `{$R version.rc}` in the lpr; FPC calls `windres`.
- [ ] **Step 4:** Run. Expected: all pass.
- [ ] **Step 5:** Commit.

### Task 3: Background copies

**Files:**
- Modify: `src/PocketServer.lpr`, `src/wfxplugin.pas` (BG_* constants)
- Modify: `tests/tcplugintest.lpr`

**Interfaces:**
- Produces:
  - `function FsGetBackgroundFlags: Integer; stdcall` returns
    `BG_DOWNLOAD or BG_UPLOAD or BG_ASK_USER` (1 + 2 + 4).
  - `function TransferPhone(const Name: string): TPhone` gives a new connection that the
    caller frees.

- [ ] **Step 1: Write the failing test `listing during a transfer on another thread`.**
  - A `TThread` downloads a 12 MB file with `FsGetFileW`.
  - Meanwhile the main thread lists `\Testphone\` 5 times.
  - Every listing succeeds, and the download is byte-identical.
  - Check that `FsGetBackgroundFlags = 7`.
- [ ] **Step 2:** Run. Expected: FAIL (the export is missing).
- [ ] **Step 3: Implement.**
  - `FsGetFileW` and `FsPutFileW` use `TransferPhone`: `PhoneByName` from the ini, with no lock
    while data moves.
  - The global lock guards only the ini, the cache and the callbacks' shared state.
  - The other exports keep the cached phone.
- [ ] **Step 4:** Run. Expected: all pass.
- [ ] **Step 5:** Commit.

### Task 4: Trash on delete

**Files:**
- Modify: `src/PocketServer.lpr`, `tests/tcplugintest.lpr`

**Interfaces:**
- Consumes: `TPhone.Trash(Rels): TStringArray` (the refused files) and `TPhone.Delete`.

- [ ] **Step 1: Write the failing tests.** The desktop storage refuses every trash request.
  - `trash mode deletes a file the trash refuses`: the file is gone, and a log line says
    "deleted permanently".
  - `permanent mode`: with `[Options] Delete=permanent` the log has no trash line.
- [ ] **Step 2:** Run. Expected: FAIL (the log line is missing).
- [ ] **Step 3: Implement** in `FsDeleteFileW`:
  - With `Delete=trash` (the default), call `Trash([Rel])`.
  - If the file is refused, call `Delete(Rel)` and log `<rel>: not accepted by the trash, deleted permanently`.
- [ ] **Step 4:** Run. Expected: all pass.
- [ ] **Step 5:** Commit.

### Task 5: Icons and thumbnails

**Files:**
- Create: `res/phone.ico` and `res/add.ico` (16, 32 and 48 px), drawn by
  `tools/make-icons.py` (PIL)
- Create: `src/icons.rc`
- Modify: `src/PocketServer.lpr`, `src/wfxplugin.pas`, `tests/tcplugintest.lpr`

**Interfaces:**
- Produces:
  - `FsExtractCustomIconW(RemoteName: PWideChar; ExtractFlags: Integer; var TheIcon: HICON): Integer`
    gives `FS_ICON_EXTRACTED` for root entries and `FS_ICON_USEDEFAULT` otherwise.
  - `FsGetPreviewBitmapW(RemoteName: PWideChar; Width, Height: Integer; var ReturnedBitmap: HBITMAP): Integer`

- [ ] **Step 1: Write the failing tests.**
  - The icon is not 0 for `\Testphone` and `\Add phone...`. For `\Testphone\top.bin` the
    answer is `FS_ICON_USEDEFAULT`.
  - The preview of `\Testphone\pic.jpg` (a small file) gives `3 or 256`. `RemoteName` then
    holds a local file with the same bytes.
  - `top.bin` gives `0`.
  - A `big.jpg` over 30 MB gives `0`, and no request is sent. Check it with the
    `BytesSent`-free route: the time stays under 1 s.
- [ ] **Step 2:** Run. Expected: FAIL (the exports are missing).
- [ ] **Step 3: Implement.**
  - The icons are loaded with `LoadImage` from the DLL's resources: phone=1, add=2, small or
    large after `FS_ICONFLAG_SMALL`.
  - The preview downloads to `%TEMP%\PocketServer\<random>.<ext>` through the Task 3
    transfer path.
- [ ] **Step 4:** Run. Expected: all pass.
- [ ] **Step 5:** Commit.

### Task 6: App version

**Files:**
- TidyTag repo, branch `pocket-server-version`:
  - `companion/core/.../Server.kt`: a `var appVersion = ""`. When it is set, every response
    gets `X-TidyTag-Version: <v>`.
  - `Main.kt`: the option `--version`.
  - `CompanionService.kt`: set `appVersion` from `versionName`, and add `"version"` to the
    discovery JSON.
  - Test: `ServerTest.versionHeader`.
- This repo:
  - `src/phoneclient.pas`: `TPhone.AppVersion: string`, read from the header after each
    request.
  - `src/PocketServer.lpr`: the old-app message.
  - `tests/tcplugintest.lpr`

- [ ] **Step 1: Write the failing tests.**
  - Kotlin `versionHeader`: with `appVersion = "9.9.9"` every response has the header, and
    without it there is no header.
  - Pascal: start the jar with `--version 9.9.9`, then `P.AppVersion = '9.9.9'`. The old-app
    message (from a 404 on `/v1/delete`) is "Pocket Server on the phone is too old (version
    unknown): 2.0.2 or newer is needed", or "(version 9.9.9)" when the version is known.
- [ ] **Step 2:** Run both. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run `gradlew :core:test :app:assembleDebug` and the plugin test. Expected:
  all pass.
- [ ] **Step 5:** Commit in both repos. Do not merge TidyTag.

### Task 7: README, phone check, release

- [ ] **Step 1: Update the README.**
  - New name, and a note about the rename from TidyTag Phone.
  - The trash option, background copies, thumbnails.
  - Remove the old "TidyTag Phone" plugin in TC under Configuration → Plugins.
- [ ] **Step 2: Phone check, with the user's OK, in the test folder.**
  1. Trash of an mp3 → the file is in the Files app's trash.
  2. Upload/download of 50 MB, timed at 1 MB vs 4 MB blocks.
  3. Background copy.
  4. Thumbnails.
- [ ] **Step 3: Release.**
  1. `gh repo rename PocketServer-TC`.
  2. Rename the local folder.
  3. Tag `v1.1.0`, with the zip `PocketServer-1.1.0.zip`.
