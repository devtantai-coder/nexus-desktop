# HƯỚNG DẪN LỆNH NEXUS (COMMAND_GUIDE)

Phạm vi:slash (`apps/desktop/src/renderer/src/lib/slash*.ts`), IPC (`packages/shared/src/ipc*.ts`, `packages/core/src/index.ts`, `apps/desktop/src/main/ipc.ts`), tool (`packages/core/src/tools.ts`), action domain (`packages/core/src/domains/*`, `packages/core/src/domain/runner.ts`), tiến trình (`packages/core/src/util.ts`). Mọi dòng `file:line` dưới đây đều là đường dẫn tương đối ở gốc repo. Đây là báo cáo review + hướng dẫn dùng, không phải kết quả chạy suite.

## 1. Phát hiện theo mức nghiêm trọng

### CAO

**C1. Shell bị hard-code `/bin/bash -lc` ở ba điểm — mọi lệnh shell hỏng trên Windows**

- `packages/core/src/tools.ts:146-147` (`runShell`), `packages/core/src/tools.ts:586` (`ProcessManager.start`), `packages/core/src/domain/runner.ts:13` (`runCommand`).
- Hệ quả: trên `win32`, `spawn('/bin/bash', …)` trả `ENOENT`. `runShell` nuốt thành `code: -1` (`util.ts:625-629`) nên `execute_command`/`run_tests`/`run_build`/`verify_changes` trông như "lệnh chạy xong nhưng lỗi"; domain build/test trả `ok:false` không rõ lý do; `ProcessManager.start` ném `E_TERMINAL`. `-l` còn load profile người dùng → môi trường không ổn định và chậm.
- Sửa: chọn shell theo `process.platform` (`/bin/sh -c` hoặc bash khi có, `cmd.exe /d /s /c` trên win32), bỏ `-l`, và trả field `spawnError` riêng thay vì `code:-1`.

**C2. Không có ranh giới bắt lỗi cho lệnh slash — lỗi IPC làm lệnh "im lặng vô hiệu"**

- `apps/desktop/src/renderer/src/lib/slash.ts` có 51 lần `await api.*` nhưng chỉ 2 khối `try/catch` (`:695`, `:825`); phần lớn handler như `/grep` (`:357`), `/sync` (`:477`), `/push` (`:495`), `/discard` (`:523`), `/find` (`:676`), `/branch` (`:712`) không bắt lỗi.
- `apps/desktop/src/preload/index.ts:10-14` ném `Error` kèm `.code` khi IPC trả `ok:false`; `apps/desktop/src/renderer/src/components/composer/Composer.tsx:299-317` trả thẳng promise của `runSlash`, rồi `:361` `await` không `catch`.
- Hệ quả: rejected promise lan ra event handler; không toast, không ghi transcript, user thấy lệnh không làm gì. Kết hợp C5 thì `/logs` cũng không có dấu vết.
- Sửa: một `try/catch` bao quanh `switch` trong `runSlash` (hoặc trong `runCommand`/`submit`) để map lỗi thành `toast({level:'error'})`; giữ catch cục bộ chỉ nơi cần invalidate state riêng.

**C3. Timeout không giết được tiến trình trên Windows và trả `exitCode=-1`**

- `packages/core/src/util.ts:633-648`:kill dùng `process.kill(-child.pid, 'SIGKILL')`; negative-PID + `SIGKILL` chỉ có nghĩa trên POSIX. Trên win32 lỗi bị nuốt (`:636-638`), nên `runProcess` báo `timedOut:true` rồi resolve trong khi child vẫn chạy → rò r tài nguyên / treo ngầm.
- `packages/core/src/util.ts:641-645`: `check()` gọi `finish()` ngay, trước event `close`, nên `result.code` luôn là `-1` khi timeout (`finish()` bị `settled` chặn ở `:650`). `domain/runner.ts:16` vì thế trả `ok:false, exitCode:-1`.
- `packages/core/src/util.ts:647`: `timer.unref()` làm timer không giữ event loop; trong tiến trình ngắn hạn timeout có thể không bao giờ chạy.
- Sửa: fallback win32 (`taskkill /PID … /T /F` hoặc `child.kill()`), đặt `result.code = 124`/`137` trong `check()`, giữ timer có ref cho đến khi `finish()`. `ProcessManager.stop` (`tools.ts:647-662`) đã có fallback kill — áp dụng lại cùng mẫu này.

**C4. Command string được đưa thẳng vào shell, không escape**

- `execute_command` (`tools.ts:1600-1625`), `run_tests` (`:1685-1708`), `run_build` (`:1711-1734`), `verify_changes` (`:2217-2260`) nhận `command` rồi `runShell(command, cwd, timeout)`; cwd được `workspace.resolve()` chặn traversal (`:1617`, `workspace.ts:215-224`) nhưng bản thân command là shell tự do (`;`, `|`, backtick…).
- Đây là thiết kế có chủ đích (risk `'exec'` + cổng phê duyệt), và hiện **không** có đường từ prompt chat vào shell: lệnh domain đều là hằng số (`domains/systems/index.ts:91`, `domains/desktop/index.ts:134`, `domains/devops/index.ts:126`…), `input.path` đi qua `safeDomainPath` (`packages/core/src/index.ts:561`). Rủi ro phát sinh nếu sau này ghép du liệu động vào command.
- Sửa: nếu phải ghép input, dùng `spawn(argv[])` hoặc `shell-quote`; giữ nguyên cổng phê duyệt và log audit cho mọi tool `risk:'exec'`.

### TRUNG BÌNH

**C5. Một tệp đính kèm hỏng làm mất cả lô**

- `apps/desktop/src/main/ipc.ts:137` `await fs.stat(filePath)` và `:143` `await fs.readFile(filePath)` không có `catch` (chỉ `:153` có cho file text). Tệp bị xoá giữa lúc mở dialog và đọc, hoặc ảnh không đọc được → toàn bộ handler `workspace.pickFiles` ném lỗi, renderer nhận generic error, mọi attachment khác bị mất.
- Sửa: `try/catch` theo từng file, `logger.warn` rồi `continue`.

**C6. Lỗi best-effort bị nuốt hoàn toàn**

- `packages/core/src/index.ts:589` `void this.mcp.reload().catch(() => undefined)` sau `settings.set`: UI báo đã lưu nhưng server MCP không được nạp lại; `:248` `void this.mcp.close().catch(() => undefined)`; `:299-350` `prewarmIndex()` nuốt mọi lỗi (có comment "best-effort").
- Sửa: phát event/toast hoặc ít nhất `logger.warn('mcp.reload failed', errorPayload(error))`; giữ nguyên hành vi không crash.

**C7. Quan sát lỗi IPC không đầy đủ**

- `apps/desktop/src/main/ipc.ts:188-194` chỉ log khi `code` là `E_INTERNAL` hoặc `E_FS`. Lỗi validation, permission, method-not-found… không được log ở đâu cả; cộng C2/C5 khiến `/logs` (`ipc.ts:75`) vô dụng để truy vấn.
- Sửa: log mọi channel thất bại ở mức warn/debug đã `redactSecrets` (`ipc.ts:18`).

**C8. `countTests` đoán số test bằng regex dễ sai**

- `packages/core/src/domain/runner.ts:25-51`: lấy dòng cuối cùng khớp `\d+ (passed|failed)`, loại `Test Suites?:` nhưng vẫn có thể bắt dòng stack/log có chữ "1 failed"; nhánh ctest giả định đúng chuỗi `"X tests failed out of Y"`.
- Sửa: ưu tiên output có cấu trúc (JSON/JUnit) hoặc giới hạn parse ở block summary cuối cùng.

**C9. Cắt output im lặng, không có cờ `truncated`**

- `packages/core/src/util.ts:597` giới hạn 8 MiB/stream; `packages/core/src/domain/runner.ts:4,14` cắt tiếp xuống 200k ký tự. Không có field báo đã cắt, nên agent/user tưởng output đầy đủ.
- Sửa: trả `{ …output, truncated: boolean, outputBytes }`.

### THẤP

- `util.ts:625-629`: spawn thất bại chỉ trả `code:-1` + `err`, không có `timedOut`/`spawnError` phân biệt — caller không phân biệt "lệnh lỗi" và "không thể khởi động lệnh".
- `apps/desktop/src/main/ipc.ts:199-211`: `isTrustedSender` so khớp cứng `pathname.endsWith('/renderer/index.html')`; nếu production load file URL với dạng path khác (drive letter, URL encode) → mọi IPC bị từ chối `E_PERMISSION`. Sửa: normalize bằng `new URL` + `fileURLToPath`/`path.resolve`.
- `packages/core/src/domains/base.ts:28,41`: `installCommand`/`healthCheck` nội suy `${executable}`; hiện là hằng số do dev khai báo nên an toàn, nhưng là điểm sẽ thành shell injection nếu sau này nhận input động. `deriveRollbackCommand` (`domain/rollback.ts:7-36`) đã làm đúng: whitelist manager + tên package, trả `null` khi không chắc.
- `slash-parse.ts:212-216`: template chỉ hỗ trợ `$ARGUMENTS`; không có `!` bash hay `@file` như opencode. Đây là giới hạn tính năng, không phải lỗi.

**Điểm làm đúng cần giữ:** `util.ts:631-677` dùng `StringDecoder` + cap output + detached process group; `tools.ts:647-662` double-kill khi stop; `agent.ts:2981-2989` retry transient với backoff `600 * 2^attempt` (tối đa 3); `main/ipc.ts:160-194`validate Zod + kiểm tra sender trước khi dispatch; `rollback.ts` từ chối đoán rollback.

## 2. Hướng dẫn dùng nhóm lệnh

### 2.1 Lệnh slash (gõ `/` trong composer)

Danh sách nguồn: `slash-parse.ts:14-171`; parser `parseSlash` tại `:173-178`; alias tại `slash.ts:56-75`; lệnh không biết rơi về custom template rồi về prompt thường (`slash.ts:892-898`).

- **Phiên**: `/new`, `/undo`, `/redo`, `/fork`, `/compact [ý kiến]`, `/export`, `/archive`, `/pin`, `/rename <tên mới>`, `/goal <mục tiêu|done|clear>`, `/resume`. Ví dụ: `/compact chỉ giữ quyết định và việc còn lại`.
- **Code**: `/init`, `/plan <việc>`, `/review`, `/fix <mô tả hoặc lỗi>`, `/test [phạm vi]`, `/memory <nội dung>`, `/grep <mẫu>`, `/find <từ khoá>`, `/open <đường dẫn>`, `/tools`, `/commands`. Ví dụ: `/grep TODO|FIXME`, `/open src/main.ts` (http(s) thì mở trình duyệt, ngược lại mở file manager — `slash.ts:370-383`).
- **Git**: `/commit <message>`, `/diff`, `/status`, `/log [số]`, `/branch [tên]`, `/sync`, `/push`, `/discard <đường dẫn…>`. `/sync` = fetch rồi pull (`slash.ts:475-492`); `/discard` không hoàn tác được — chỉ định rõ đường dẫn.
- **Tác vụ**: `/stop`, `/pause`, `/approve`, `/deny`, `/tasks`, `/usage`, `/stats`, `/context`, `/subagent [vai trò] <prompt>`. Ví dụ: `/subagent librarian tìm tài liệu ở docs/`.
- **Model / Provider**: `/model <tên>`, `/agent <chế độ>`, `/effort <mức>`, `/connect`, `/mcp`. Chế độ hợp lệ: `agent, plan, ask, code, review, debug` (`slash-parse.ts:12`).
- **Cấu hình**: `/sandbox [chế độ]`, `/permissions <read-only|workspace-write|terminal-approval|elevated|unrestricted>`, `/approvals <…>`, `/agents`.
- **View**: `/help`, `/logs`, `/reload`, `/theme`, `/quit`.
- **Alias**: `/skills`, `/prompts` → `/commands`; `/approval` → `/approvals` → `/permissions` (tối đa 8 hop, `slash.ts:69-75`).
- **Lệnh riêng**: đặt template trong `.nexus/commands/<ten>.md` hoặc `.claude/commands/`; chỉ biến `$ARGUMENTS` được thay thế, phần input thừa được nối thêm hai dòng mới (`slash-parse.ts:212-216`).

### 2.2 Tool của agent (`packages/core/src/tools.ts`, registry `commands_all.test.ts:40-42`)

- **Tệp**: `read_file`, `read_multiple_files`, `write_file`, `edit_file`, `apply_patch`, `delete_file`, `copy_file`, `create_directory`, `list_directory`, `list_files`, `get_file_info`. Ví dụ: `read_file({path:"src/index.ts"})`.
- **Tìm kiếm / hiểu code**: `search_files`, `search_code`, `code_tree`, `repo_map`, `symbol_search`, `find_references`, `analyze_errors`. Ví dụ: `symbol_search({query:"runCommand", limit:20})` — dữ liệu lấy từ index, xem mục 3.
- **Nhớ & skill**: `save_memory`, `search_memory`, `delete_memory`, `memory_file_read`, `memory_file_write`, `list_skills`, `load_skill`, `create_skill`, `update_skill`, `delete_skill`.
- **Shell / tiến trình**: `execute_command({command, cwd, timeoutMs})` (mặc định 180s, cap 600s — `tools.ts:1619`), `start_process` → `get_process_output` → `stop_process`, `agent_terminal_read`, `agent_terminal_write`. **Chạy shell cần bash trên POSIX; xem C1/C3/C4.**
- **Build / kiểm chứng**: `run_tests` (mặc định 480s, cap 900s — `:1700`), `run_build` (`:1726`), `verify_changes` (`:2250`), `install_dependencies`, `inspect_package`.
- **Web / Git / MCP / delegate**: `web_fetch`, `web_search`, `browser_open`; `git_status`, `git_diff`, `git_log`, `git_branch`, `git_commit`, `git_checkout`; `mcp_list_servers`, `mcp_list_tools`, `mcp_call`; `delegate_task`, `subagent`, `delegate_parallel`.
- **Domain action** (qua IPC `core.request`): `domain.action` với `domainId`, `action` (`detect|plan|create|build|test|simulate|debug|report`), `path`, `profile`; path phải nằm trong workspace (`index.ts:561`).

## 3. Ghi chú di chuyển (library / API)

- **Chỉ số repo mới**: `packages/core/src/search-index.ts` (file mới) chứa `ProjectIndex`/`projectIndexFor`, export từ `packages/core/src/index.ts:1226`. `code_tree` (`tools.ts:1536-1540`), `repo_map` (`:2130-2148`) và `symbol_search` (`:2194-…`) giờ đọc `projectIndexFor(context.store, context.projectId, workspace).snapshot()` thay vì quét đĩa bằng regex nội bộ. Hệ quả: `context.projectId` là bắt buộc; kết quả có thể cũ cho tới khi index sync. Index được prewarm sau 250 ms khi mở project (`index.ts:299-350`, best-effort) và invalidate qua callback mới của `WorkspaceWatcher` (`index.ts:200`); caller có thể ép bằng IPC `workspace.indexSync` / `workspace.indexStats` (`index.ts` nhánh `request`). Các test cũ ở `tools_io.test.ts:47-107` vẫn tên cũ nhưng nay đi qua index.
- **Symbol/import facts đã dời ra khỏi `tools.ts`**: các hằng `SYMBOL_PATTERNS`, `extractSymbols`, `countImports` bị xoá khỏi `tools.ts` (xem diff) — đừng import chúng từ đây nữa; dùng `ProjectIndex`. `languageForPath` không còn được `tools.ts` import nhưng vẫn export ở `util.ts:366`.
- **Chữ ký `WorkspaceWatcher` đổi**: `new WorkspaceWatcher(events, invalidateProjectId)` (`index.ts:200`) — mọi chỗ khởi tạo cũ truyền 1 đối số phải truyền thêm callback invalidate.
- **Slash helpers**: vẫn import được từ `lib/slash` (`slash.ts:9-16` re-export), nhưng định nghĩa chuẩn ở `lib/slash-parse.ts`; code mới nên import trực tiếp. Contract lệnh không đổi: lệnh lạ trả `false` để composer gửi như prompt thường.
- **Hợp đồng IPC không đổi**: `RpcResult` → preload ném `Error` có `.code` khi `ok:false` (`preload/index.ts:10-14`); code gọi `api.*` phải tự catch (xem C2). Schema input vẫn do `ipcSchemas[channel].safeParse` validate (`main/ipc.ts:166-173`).
- **Mặc định timeout khác nhau giữa các lớp**: `runProcess` 30 s (`util.ts:602`), `runCommand` domain 300 s (`domain/runner.ts:10`), `execute_command` 180 s, `run_tests`/`run_build`/`verify_changes` 480 s. Khi nâng cấp, đừng dựa vào mặc định của lớp dưới; luôn truyền `timeoutMs` rõ ràng.
- **Yêu cầu hệ điều hành**: vì C1, mọi bản chạy POSIX-only hiện tại (bash + POSIX kill). Trước khi hỗ trợ Windows phải đổi cả ba điểm shell + cơ chế kill + kiểm tra sender (C3, C7).

## 4. Checklist phủ kiểm thử

| Bề mặt lệnh                                                | Kiểm chứng hiện có                                                                                                   | Khoảng trống                                                   |
| ---------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------- |
| `parseSlash`, `listCommands`, `expandTemplate`             | `apps/desktop/src/renderer/src/lib/slash-parse.check.ts` (chạy tay: `node --experimental-strip-types …`)             | Chưa tự động hoá trong test runner                             |
| `runSlash` dispatch toàn bộ case + alias + custom fallback | `tests/e2e/app.spec.ts:600-671`, `:750` (mở composer, `/new`, `/help`, `/status`, palette)                           | Chưa test handler đơn lẻ, đặc biệt path lỗi IPC (C2)           |
| IPC validate/sender trust                                  | `tests/e2e/app.spec.ts:85` (path traversal `../../etc/passwd` qua `window.nexus.invoke`)                             | Chưa test unit `isTrustedSender`, chưa test log lỗi (C7)       |
| `ProcessManager` start/output/stop                         | `packages/core/src/test/terminal.test.ts:9,49`; `commands_all.test.ts:257-265`                                       | Chưa test timeout/kill win32 (C3)                              |
| `runProcess`/`runCommand` domain, output cap, `countTests` | Gián tiếp qua `domain.test.ts:130-320`                                                                               | Chưa test timeout, truncated flag, regex `countTests` (C8, C9) |
| Registry tool đầy đủ + shell tool                          | `commands_all.test.ts:101-275` (`execute_command`, `start_process`, `run_tests`, `run_build` với command tường minh) | Chưa test command ghép input / win32 (C1, C4)                  |
| `repo_map`, `symbol_search`, index                         | `tools_io.test.ts:47-107`, `search_index.test.ts:39-118`                                                             | Chưa test stale index sau bulk edit                            |
| Domain create/build/test/simulate/debug + chặn path        | `domain.test.ts:61-376` (build/test thật với node/cmake/pytest; từ chối path ngoài và action lạ)                     | Chưa test action `simulate`/`debug` đầy đủ từng adapter        |
| Rollback & audit                                           | `rollback.test.ts:58-90`                                                                                             | —                                                              |
| IPC domain actions & restore config                        | `domain.test.ts:105-128`, `regressions.test.ts`                                                                      | —                                                              |
| MCP tool list/call                                         | `mcp.test.ts`, `tests/e2e/app.spec.ts:169-330`                                                                       | —                                                              |
| Attachment `workspace.pickFiles`                           | Chưa có                                                                                                              | Cần test tệp biến mất giữa dialog và đọc (C5)                  |
| `settings.set` → MCP reload                                | Chưa có                                                                                                              | Cần test báo lỗi thay vì nuốt (C6)                             |

Khuyến nghị khi vá: thêm unit test cho C2 (mock `api` ném lỗi → assert có toast error), C3 (timeout trả `exitCode` khác `-1` và child bị kill), C5 (một file lỗi vẫn trả các file còn lại), rồi mới đổi implementation. Không chạy full suite trong lần review này.
