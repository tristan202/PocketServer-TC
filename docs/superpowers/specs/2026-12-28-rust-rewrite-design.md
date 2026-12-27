# Pocket Server for Total Commander in Rust

Approved in chat on 2026-12-28.

**Why:** This plugin is the last thing that needs Free Pascal and Lazarus. The user wants to be rid of both.

**Goal:** Version 1.2.0 behaves like 1.1.0, with the same file name, ini file, pairings, aliases and icons, and no
Pascal in the repository. **Not a goal:** new features, a 32-bit build, changes to the protocol or the app.

## Approaches

| Approach | Trade-off |
|---|---|
| **Copy TidyTag's `phone/client.rs` (chosen)** | The repository stands alone; later fixes to the client must be made in both places. |
| Depend on TidyTag's `core` crate | No duplicate code, but all the tag code comes along and changes in TidyTag can break the plugin. |
| A shared crate | Cleanest on paper; one more repository to maintain for one file. |

## Design

- `src/ini.rs`, `src/client.rs`: from TidyTag, plus delete, the app's version, English messages and pairing as
  "Total Commander (PC)". Discovery asks every address of the local net and repeats the question every 300 ms.
- `src/lib.rs`: the `Fs*` exports. A panic is caught in every export, so it cannot take Total Commander down.
- No lock is held while Total Commander's dialogs or the network are waited for: Total Commander may call the
  plugin again on the same thread meanwhile, and Rust's mutexes are not recursive.
- The C runtime is linked statically, so the DLL needs nothing installed.
- `build.ps1` calls `cargo`.

## Steps

1. Port the ini file and the client.
2. Write the exports.
3. Run the unchanged Pascal test program against the Rust DLL: all 86 checks must pass.
4. Rewrite the test in Rust (`tests/plugin.rs`) with the same checks.
5. Delete the Pascal files; update `build.ps1` and the README; version 1.2.0.
6. The user tries it in Total Commander before merge and release.
