# G9 Splitter 3 (Rust)

The G9 Splitter engine rewritten in Rust, with the same web interface as G9 Splitter 2
(served from `../G9-Splitter-2/web`, built into the .exe).

- `src/core.rs` – settings, zone maths, remembered apps, shortcuts (no Windows calls; `cargo test`)
- `src/w32.rs` – Windows calls (windows, monitors, icons, previews, registry)
- `src/engine.rs` – the engine thread: placing windows, games, layouts, the interface's actions
- `src/msgthread.rs` – shortcuts, focus changes, the "show zones" boxes, waking a running copy
- `src/server.rs` – the local web server for the interface (127.0.0.1 + token)
- `src/ui.rs` – tray icon and the WebView2 window (only exists while open)
- `src/startup.rs` – start with Windows (Task Scheduler / Run list)

Build: `cargo build --release` on Windows (MSVC), or `cargo build --release --target x86_64-pc-windows-gnu`
elsewhere (then ship `WebView2Loader.dll` next to the .exe).

Updating a running copy: put the new file next to it as `G9 Splitter 3.exe.new`; it swaps itself
and restarts within a few seconds.
