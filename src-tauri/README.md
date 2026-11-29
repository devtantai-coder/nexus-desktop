# NEXUS Desktop — Tauri 2 shell

This directory is the Tauri 2 backend. It links the Rust `nexus-core` crate
**in-process** (no FFI, no sidecar) and exposes it to the React renderer through:

- `core_request(method, params)` command — same JSON-RPC surface as before.
- `core-event` event stream — core events forwarded to the webview.

The existing React renderer is reused unchanged: `lib/tauri-bridge.ts` installs
`window.nexus` (invoke/onEvent) on top of `window.__TAURI__` when running under
Tauri, and is a no-op under Electron.

## Layout

```
src-tauri/
  Cargo.toml            # depends on nexus-core (path) + tauri 2
  tauri.conf.json       # frontendDist -> apps/desktop/dist/renderer, devUrl -> :5273
  build.rs
  capabilities/default.json
  src/main.rs           # calls nexus_tauri_lib::run()
  src/lib.rs            # Core setup + core_request/core_ping commands + event sink
```

## Prerequisites (Linux)

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
  libjavascriptcoregtk-4.1-dev librsvg2-dev patchelf
```

## Run

```bash
# from repo root
pnpm --filter @nexus/desktop build      # build the React renderer once
cd src-tauri
cargo tauri dev                          # or: cargo tauri build
```

`cargo tauri dev` starts the Vite dev server (beforeDevCommand) and the Tauri
window. The Rust core (store, providers, tools, agent, git, workspace,
terminal, …) runs in the same process as the webview.

## Notes

- `withGlobalTauri: true` in `tauri.conf.json` is required by the bridge.
- The window title bar uses the native Tauri window; `window.close/minimize/
  toggleMaximize` are mapped in the bridge.
- Build size/time is dominated by the first-time Tauri + SQLite (bundled) compile.