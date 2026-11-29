# nexus-core (Rust)

Rust core for NEXUS Desktop. Two interchangeable front-ends over the same
`Core::request(method, params)` surface:

1. **FFI (in-process)** — `libnexus_core.{so,dll,dylib}` loaded via koffi. The
   Electron main process calls it directly (no process spawn). Preferred mode.
2. **Sidecar (stdio)** — the `nexus-core` binary speaks newline-delimited
   JSON-RPC for hosts that cannot load native libraries.

The Electron host picks FFI → sidecar → TypeScript fallback automatically
(`NEXUS_CORE=ffi|rust|typescript` overrides).

## FFI (C ABI)

```c
void *nexus_core_create(const char *db, const char *user_data, const char *version);
void  nexus_core_set_event_sink(void *h, void (*cb)(const char *event_json, void *ud), void *ud);
int   nexus_core_request(void *h, const char *method, const char *params,
                         char *out, size_t out_cap);   // two-call: out=NULL -> needed size
void  nexus_core_destroy(void *h);
```

`nexus_core_request` returns the required buffer size (incl. NUL) when `out` is
null/too small, else 0 and fills `out` with `{"ok":true,"result":...}` or
`{"ok":false,"error":{"code","message"}}`. The Node loader
(`apps/desktop/src/main/ffi-loader.ts`) wraps this with koffi.

## Wire protocol (sidecar)

One JSON object per line.

```
request  -> {"id": <int>, "method": <str>, "params": <object>}
response -> {"id": <int>, "result": <json>} | {"id": <int>, "error": {"code","message"}}
event    -> {"event": {"type": <str>, "payload": <json>}}
```

`shutdown` is handled by the loop itself.

## Build & run

```bash
cd rust-core
cargo build --release        # -> target/release/nexus-core
cargo test                   # unit tests

# smoke test
printf '%s\n' \
  '{"id":1,"method":"app.info","params":{}}' \
  '{"id":2,"method":"shutdown","params":{}}' \
  | ./target/release/nexus-core
```

Environment: `NEXUS_DB_PATH`, `NEXUS_USER_DATA`, `NEXUS_APP_VERSION`, `NEXUS_DEV`.

## Host integration

`apps/desktop/src/main/core-client.ts` picks the mode automatically:

- **ffi** (preferred) — loads `libnexus_core` via koffi, in-process.
- **rust** — sidecar binary if the FFI library is unavailable.
- **typescript** — in-process TS core fallback.

Override with `NEXUS_CORE=ffi|rust|typescript`. All three expose the same
`request(method, params)` surface and event stream, so unported methods can fall
back per-method during the transition.

## Migration status

All core modules are ported and compile into the crate (unit tests where pure):
`errors`, `events`, `security`, `reasoning_effort`, `util`, `process`, `store`
(full SQLite), `git`, `memory`, `cron` (`nextRunAt` + `deliver` + `CronManager`),
`secrets` (AES-256-GCM), `http`, `workspace` (sandbox), `terminal` (PTY),
`search_index`, `providers`, `tools`, `mcp` (+ `mcp_oauth`), `agent`, `domains`,
`browser` (`browser_url` + Playwright-dependent ops stubbed with `E_METHOD`),
`watcher` (recursive watch is a no-op without an inotify crate; batching helpers
ported).

Dispatcher methods in `src/core.rs` cover the store, git, memory, cron, secrets,
http, workspace, terminal, search-index, browser and pure-helper surfaces, plus
`core.capabilities`. `Providers` and `McpManager` are wired through
`with_providers`/`with_mcp` (fresh `Store`/`SecretStore` per call over the shared
WAL database): `provider.*` (list/get/save/delete/setKey/apiKey/discover/test)
and `mcp.*` (reload/list/listTools/agentTools/call/callServer/authStart/authLogout).
`Agent` is wired through a persistent `with_agent` instance (owns its own Store
connection over the shared WAL DB) for `agent.start`, `agent.resume`,
`agent.cancel`, `agent.cancelAll` and `agent.runAutomation`; the concrete
`tools::Registry` (40 tools) is attached, so the agent runs with real tools
(chat/LLM calls still need a configured provider+model). Not-yet-dispatched
methods return `E_METHOD`. `tools.list`/`tools.execute`/`tools.safePublicUrl` are exposed via a
concrete `tools::Registry` (read_file, write_file, edit_file, delete_file,
copy_file, create_directory, list_directory, list_files, get_file_info,
search_files, search_code, read_multiple_files, execute_command, git_status/diff/
log/commit/checkout, apply_patch, save_memory/search_memory/delete_memory,
web_fetch, run_tests, run_build, install_dependencies, inspect_package,
analyze_errors, find_references, code_tree, repo_map, symbol_search,
verify_changes, memory_file_read/write, list_skills/load_skill/create_skill/
update_skill/delete_skill, browser_open/read/click/fill/press/screenshot/close/
list, mcp_list_servers/list_tools/call, delegate_task/subagent/delegate_parallel
(54 tools in the registry) plus `tools.start_process`/`get_process_output`/
`stop_process`/`stop_all_processes` (persistent `ProcessManager`). Not-yet-
dispatched methods return `E_METHOD`.