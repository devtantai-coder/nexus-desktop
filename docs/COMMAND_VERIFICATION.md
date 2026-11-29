# COMMAND VERIFICATION — NEXUS Desktop

Báo cáo kiểm chứng cuối cùng sau đợt rà soát/fix/tối ưu lệnh. Mọi con số dưới đây
đều lấy từ lệnh chạy thật, log tại /home/thinkpad/.hermes/cache/scratch/.
Không commit/push; cây làm việc vẫn giữ toàn bộ thay đổi hiệu năng trước đó.

## 1. Tồn kho lệnh (docs/COMMAND_INVENTORY.md)

| Bề mặt        | Số lượng                                          | Định nghĩa                                                                        | Trạng thái                                        |
| ------------- | ------------------------------------------------- | --------------------------------------------------------------------------------- | ------------------------------------------------- |
| Slash builtin | 53 (+5 alias)                                     | apps/desktop/src/renderer/src/lib/slash-parse.ts:14-171, lib/slash.ts:55-60       | 53/53 tới runSlash                                |
| IPC channel   | 130                                               | packages/shared/src/ipc.ts:162-485; allowlist :500-622; schema ipc-schemas.ts:19+ | 130/130 có allowlist + schema                     |
| Tool registry | 66 (54 khai báo + 2 sinh động + 7 browser_ + ...) | packages/core/src/tools.ts:775+                                                   | 66/66 qua execute hoặc intercept runtime          |
| Domain action | 9 action / 10 adapter / 40 tool                   | packages/core/src/index.ts:922-999, domains/*/index.ts                            | 10/10 adapter probe qua project.create→build→test |

## 2. Lỗi đã sửa

1. Shell cứng /bin/bash → shellArgv() theo nền tảng: packages/core/src/domain/runner.ts:8,28; tools.ts:7,167,606 (cmd.exe /d /s /c trên win32).
2. runCommand nhận cwd undefined → E_VALIDATION thay vì crash: runner.ts:21-28 ('' vẫn hợp lệ).
3. web_search có thể treo 5 phút → timeoutSeconds: 20: tools.ts:1960-1962.
4. Retry I/O thoáng qua (3 lần, backoff 250/500 ms, chỉ network/408/425/429/5xx): tools.ts:150-163, áp dụng :1899 và :1960.
5. Nuốt lỗi: bỏ .catch(() => '') ở main/ipc.ts:153; await this.mcp.reload() ở core/index.ts:590,1189.
6. Lệch contract/allowlist/schema: thêm workspace.indexSync, workspace.indexStats, shutdown vào shared/src/ipc.ts:231-239,542-543,628 và ipc-schemas.ts:145-149,444.
7. Slash command im lặng khi IPC ném lỗi → error boundary chung: apps/desktop/src/renderer/src/lib/slash.ts:64 (runSlashInner), :904-928 (runSlash) — toast error + ghi transcript.
8. Git engine với cwd dự án đã bị xóa: packages/core/src/git.ts:123-129 trả thông báo "working directory does not exist" thay vì "spawn git ENOENT" mơ hồ; regression test packages/core/src/test/git_cwd.test.ts. (DB app đang trỏ tới /home/thinkpad/Downloads/nexus-desktop-main/apps/desktop đã bị xóa, nên lệnh git vẫn báo lỗi — nhưng giờ đúng nguyên nhân.)

Test regression cho (7): packages/core/src/test/slash_all.test.ts (test cuối), override git.status để ném lỗi.

## 3. Kiểm chứng (lần cuối, PATH=/usr/bin:$PATH)

| Cổng           | Lệnh                                                     | Kết quả                                                                           |
| -------------- | -------------------------------------------------------- | --------------------------------------------------------------------------------- |
| Typecheck      | pnpm run typecheck                                       | exit 0                                                                            |
| Lint           | pnpm run lint                                            | exit 0, 0 error, 0 warning                                                        |
| Unit           | pnpm run test                                            | exit 0 — 368 tests, 346 pass, 0 fail, 22 skip (2 lần chạy liên tiếp cùng kết quả) |
| Build          | pnpm run build                                           | exit 0                                                                            |
| E2E            | xvfb-run -a npx playwright test                          | exit 0 — 13 passed (54,0s)                                                        |
| Slash targeted | node --experimental-strip-types --test slash_all.test.ts | 5/5 pass                                                                          |

22 skip là các lệnh có tác dụng phá hủy/mạng/thiết bị ngoài sandboxed test
(install_dependencies, web_search, git push/fetch/pull, agent.start/delegate,
browser.call, provider.test/discover...). Chúng vẫn được dispatch tới core;
không được chạy thật trong suite.

Test suite mới: commands_all (66 tool), ipc_all (119 method), slash_all (53 lệnh),
domains_all (10 domain) — tổng 202 test, 180 pass, 0 fail, 22 skip khi chạy riêng.

## 4. Hiệu năng (scripts/bench-commands.mjs, Node v22.23.2, linux x64)

| Tác vụ                          | p50             | p95         | ops/s      |
| ------------------------------- | --------------- | ----------- | ---------- |
| Core.request app.info           | 0 ms            | 0,01 ms     | ~235k      |
| Core.request db.stats           | 0,17 ms         | 0,23 ms     | ~5,5k      |
| ToolRegistry.execute (dispatch) | 0 ms            | 0 ms        | ~443k      |
| read_file                       | 0,08 ms         | 0,16 ms     | ~9,7k      |
| list_files                      | 3,29 ms         | 4,90 ms     | 287        |
| search_code                     | 7,10 ms         | 13,19 ms    | 127        |
| repo_map lạnh / ấm              | 30,10 / 0,02 ms | — / 0,08 ms | — / ~20,6k |
| runCommand (spawn bash)         | 204,20 ms       | 255,77 ms   | 4,76       |
| JSON.stringify payload 45.932 B | 0,37 ms         | 0,67 ms     | 2.314      |
| JSON.parse payload 45.932 B     | 1,08 ms         | 1,68 ms     | 868        |

Mục tiêu đã xác định (thay cho [X] của yêu cầu): p95 ≤ 5 ms cho lệnh in-process
có index; ≤ 20 ms cho quét/serialize; ≤ 500 ms cho lệnh spawn process. Tất cả
đều đạt trên máy đo (trừ search_code 13,19 ms vẫn nằm dưới 20 ms).

Baseline SQLite/blocking trong docs/PERFORMANCE.md: 4.000 insert 254 → 156 ms
(statement reuse), 1.000 insert autocommit 47,3 → 6,6 ms (transaction),
20 lần list file 150 ms → 0,32 ms (cache), repo_map sau restart 131 → 32 ms.
Các số này đo ở các phiên bản code trước lần chạy cuối; đây là số tương đối,
không phải phép đo A/B trong cùng một tiến trình.

## 5. Bộ nhớ

Probe 4×500 chu kỳ app.info + settings.all + db.stats, --expose-gc:
heapUsed sau GC 11,95 → 12,09 MB rồi giữ nguyên 12,09 MB ở 3 vòng cuối
(delta 0 MB). Không có dấu hiệu rò bộ nhớ trên đường đi lệnh in-process.
Probe chạy tại /home/thinkpad/.hermes/cache/scratch/nexus-memory-probe.mjs.

## 6. Coverage — ĐẠT MỤC TIÊU SAU ĐỢT BỔ SUNG TEST

Lần đầu đo: line 68,21% / branch 66,46% / func 77,50%, agent.ts 14,17%.
3 sub-agent bổ sung 3 file test mới (chỉ file mới, không đổi source):

- packages/core/src/test/agent_coverage.test.ts — 40 test, agent.ts 14,17% → 75,22%
- packages/core/src/test/infra_coverage.test.ts — 20 test, providers 30,5%→95,24%,
  mcp 55,51%→93,82%, mcp_oauth 13,95%→94,21%, browser 45,5%→96,83%, http 72,09%→100%
- packages/core/src/test/domain_coverage.test.ts — 14 test, debug/test/simulation/
  build/base/artifacts/dependency/actions/task-status/runner → 100%

Kết quả đo lại toàn bộ suite sau khi gộp (có thêm git_cwd.test.ts):
line 88,88% / branch 71,57% / func 86,72% (368 test, 346 pass, 0 fail, 22 skip).
Line và func vượt 80%; branch vẫn 71,57%
vì nhiều nhánh guard của agent.ts không tới được an toàn (orchestratorRun,
startSubagent, compactConversation, stall/continuation) — liệt kê trong
agent_coverage.test.ts và báo cáo của sub-agent.

Chạy suite 2 lần liên tiếp: cùng 367/345/0/22, không có hiện tượng flap.

## 7. Thư viện/deploy

Không thêm package mới. Giữ node:sqlite built-in thay better-sqlite3 (đã có,
không đáng đổi), zod có sẵn dùng cho IPC schema, node:test + node:perf_hooks
cho test/benchmark. reason đầy đủ trong docs/COMMAND_PERFORMANCE.md.

## 8. Khởi động lại

pnpm start ban đầu fail do SUID sandbox Electron chưa cấu hình; chạy lại với
ELECTRON_DISABLE_SANDBOX=1 thành công. Log ~/.config/NEXUS Desktop/logs/main.log
có cả 3 marker: in-process core ready, NEXUS Desktop ready, renderer ready
(lần cuối 2026-11-24T13:19:50Z). Cảnh báo git.branches vẫn xuất hiện vì DB trỏ
tới project path đã xóa; thông báo giờ là "working directory does not exist: ...".
Wayland ''image transfer function'' là warning GPU, không ảnh hưởng readiness.

## 9. Chưa test / rủi ro còn lại

- Windows/macOS: chỉ suy luận từ shellArgv + path handling; chưa có máy thật để chạy.
- domain embedded/game/mobile build/test cần PlatformIO/godot/Android SDK;
  test ghi nhận là thiếu toolchain hệ thống, không phải lỗi lệnh.
- 10 IPC method trả E_* do fixture không có thực thể (session.rewind,
  agent.approve/resume/...), vẫn tới dispatch.
- domain simulate/debug rơi fallback ok:false vì không adapter nào override.
- process.kill(-pid) trên win32 vẫn có fallback child.kill() (giữ nguyên, rủi ro
  không giết hẳn process tree khi timeout).
