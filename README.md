# Pocket Server for Total Commander

A file system plugin for [Total Commander](https://www.ghisler.com/) that reaches the files on an
Android phone over Wi-Fi. You don't need a USB cable, developer mode, ADB or extra drivers.

On the phone it uses **Pocket Server** (formerly TidyTag Companion), the free Android app that
also connects [TidyTag](https://github.com/tristan202/TidyTag) to the phone. Pocket Server is a
small server that serves the phone's shared storage on your local network.

> **Upgrading from TidyTag Phone 1.0?** The plugin was renamed with the app. Install 1.1, then
> remove the old "TidyTag Phone" plugin under Configuration → Options → Plugins → File system
> plugins. Your paired phones and their names are carried over.

## Requirements

- Total Commander, 64-bit.
- An Android phone with Android 11 or newer, on the same Wi-Fi as the PC.
- Pocket Server **2.0.2 or newer**. Get `PocketServer-<version>.apk` from the
  [TidyTag releases](https://github.com/tristan202/TidyTag/releases). Older versions cannot delete
  files.

## Install

1. On the phone, install Pocket Server and open it.
2. Give the app access to the files when it asks.
3. Switch the app on. The dot turns green ("Ready").
4. Download `PocketServer-<version>.zip` from this repository's
   [releases](https://github.com/tristan202/PocketServer-TC/releases).
5. Open the zip in Total Commander and accept the install.

## Use

The plugin appears in Total Commander under **Network Neighborhood** as **Pocket Server**.

| What | How |
|---|---|
| Pair a phone | Open **Add phone...** and type the six-digit code from the app. Keep the phone's screen on meanwhile. You land in the phone's storage. |
| Open a phone | Double-click it in the plugin's root. |
| Copy and move | F5 and F6, both ways between the PC and the phone. Total Commander can run them in the background. Copies within the phone are done by the phone itself, so the data never crosses Wi-Fi. |
| Rename | Shift+F6. |
| Create folders | F7. |
| Delete | F8. Files go to Android's trash, where they can be restored for about 30 days (Files app → Trash). A file the trash refuses is deleted permanently. Folders are deleted permanently. |
| Thumbnails | Ctrl+Shift+F1 shows thumbnails of pictures (jpg, png, gif, bmp up to 30 MB). |
| Rename a phone | Shift+F6 on the phone in the plugin's root. The name is only used in Total Commander. |
| Forget a phone | F8 on the phone in the plugin's root. Only the pairing is removed. Nothing on the phone is touched. |

In the app's list of paired PCs, the pairing appears as "Total Commander (<PC name>)". Remove it
there to lock the PC out.

### Good to know

- **Uploads are safe.** An upload is written to a temporary file next to the target first. The
  target is only replaced when the upload is complete. A cancelled or dropped upload leaves the
  old file as it was, and the app removes the temporary file later.
- **File dates are kept** in both directions.
- **Where the settings are:** Pairings and phone names are kept in `pocketserver.ini`, next to
  Total Commander's `wincmd.ini`.
- **Delete without the trash:** Add this to `pocketserver.ini`:

  ```ini
  [Options]
  Delete=permanent
  ```
- **The phone is not found:** Check that the app is switched on and that the phone is on the same
  network as the PC, then try again. If Windows asks whether Total Commander may use the network,
  allow it on private networks.
- **Security:** The connection is plain HTTP on the local network. It is protected by the pairing
  token, but it is not encrypted. Use it on your own Wi-Fi.

## Building

You need [Rust](https://rustup.rs/) with the MSVC toolchain (`x86_64-pc-windows-msvc`). Run:

```powershell
.\build.ps1
```

This builds `PocketServer.wfx64` and the install zip `PocketServer-<version>.zip` in `bin\`. The
version comes from `Cargo.toml`.

## Tests

`cargo test` runs the tests that need nothing else. `tests\plugin.rs` builds the plugin DLL, loads it
and calls its functions like Total Commander does. It runs against `companion-desktop.jar`, the
Pocket Server for the desktop, which serves a scratch folder like a phone. Build the jar in the
TidyTag repository with JDK 17:

```powershell
companion\gradlew.bat -p companion :core:desktopJar
```

Then run:

```powershell
$env:POCKETSERVER_TEST_JAR = '<path to companion-desktop.jar>'
$env:POCKETSERVER_TEST_JAVA = '<path to java.exe>' # not needed when java is on the PATH
cargo test -- --include-ignored
```

The tests cover:

- pairing, listing, and pairings carried over from TidyTag Phone 1.0
- uploads and downloads: empty files, the 4 MB block border, names with æøå and Ω, file dates,
  overwrite, cancelling and moving
- browsing during a background copy
- folders, renaming and copying on the phone, and deleting with and without the trash
- icons and thumbnails, the DLL's version, and an app that is too old
- renaming and forgetting phones
- a phone that cannot be reached, and one that misses the first search

The tests only touch a scratch folder in `%TEMP%`.

## Files

| File | Contents |
|---|---|
| `src/lib.rs` | The plugin: Total Commander's Fs* functions |
| `src/tc.rs` | The parts of Total Commander's plugin interface (`fsplugin.h`) the plugin uses |
| `src/client.rs` | Pocket Server protocol client, copied from TidyTag |
| `src/ini.rs` | The settings file, copied from TidyTag |
| `build.rs`, `res/` | Version info and icons; `tools/make-icons.py` draws the icons |
| `pluginst.inf` | Install information for Total Commander |

The protocol is described in TidyTag's
[docs/phone-protocol.md](https://github.com/tristan202/TidyTag/blob/main/docs/phone-protocol.md).

## License

GPL-3.0, like TidyTag. See [LICENSE](LICENSE).
