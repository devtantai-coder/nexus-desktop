# Hiệu năng dispatch lệnh NEXUS Desktop

Đo bằng `node --experimental-strip-types scripts/bench-commands.mjs` trên:
Node v22.23.2, linux, x64. Mỗi ca in-process chạy 20 lần khởi động + 400 lần đo;
ca spawn chạy 24 lần. Mọi số liệu dưới đây là số đo thực của lần chạy đó, làm tròn
0,01 ms. Đơn vị ms; `ops/s` = thông lượng.

Bảng giải thích cột: `p50` = trung vị, `p95` = phân vị 95 (mục tiêu cần tối ưu),
`ops/s` = lệnh/giây. Các ca dưới 0,01 ms/ lần hiện con số 0 do làm tròn.

## 1. Core.request — packages/core/src/index.ts:564

Dispatch là switch sync, nhưng đa số nhánh gọi SQLite `node:sqlite`.

| method         | p50  | p95  | p99  | ops/s  |
| -------------- | ---- | ---- | ---- | ------ |
| app.info       | 0    | 0,01 | 0,01 | 234788 |
| project.list   | 0,01 | 0,01 | 0,03 | 89287  |
| agent.toolList | 0    | 0,01 | 0,05 | 149966 |
| settings.set   | 0,01 | 0,01 | 0,02 | 78415  |
| session.get    | 0,02 | 0,02 | 0,03 | 61310  |
| domain.list    | 0,02 | 0,03 | 0,04 | 49302  |
| session.list   | 0,02 | 0,04 | 0,06 | 43305  |
| settings.all   | 0,06 | 0,10 | 0,12 | 15450  |
| commands.list  | 0,08 | 0,12 | 0,16 | 11538  |
| db.stats       | 0,17 | 0,23 | 0,35 | 5471   |

Kết luận: bản thân switch dispatch không đáng kể. Chỉ `db.stats` và
`commands.list` là chạm filesystem/SQLite nhiều nhất; cả hai vẫn dưới 0,25 ms
ở p95 — không cần tối ưu.

## 2. ToolRegistry.execute — packages/core/src/tools.ts:757

| tool                             | p50              | p95   | p99   | ops/s  |
| -------------------------------- | ---------------- | ----- | ----- | ------ |
| registry.list (không execute)    | 0                | 0     | 0     | 443409 |
| registry.schemas (không execute) | 0                | 0,01  | 0,02  | 234602 |
| get_file_info                    | 0,04             | 0,08  | 0,09  | 18375  |
| read_file                        | 0,08             | 0,16  | 0,19  | 9711   |
| symbol_search (index ấm)         | 0,06             | 0,19  | 0,21  | 12574  |
| repo_map (index ấm)              | 0,02             | 0,08  | 0,19  | 20657  |
| list_files / workspace.tree      | 3,29             | 4,90  | 5,54  | 287    |
| search_code                      | 7,10             | 13,19 | 15,58 | 127    |
| repo_map (index lạnh, 300 tệp)   | 30,10 ms (1 lần) | —     | —     | —      |

`execute()` ở tools.ts:757 là tra cứu Map + gọi hàm: không đo được (0 ms).
Chi phí nằm ở thân tool. `repo_map` lạnh tốn 30,1 ms để dựng chỉ số lần đầu;
các lần sau 0,02–0,08 ms — cache theo `(workspace, projectId)` ở
packages/core/src/search-index.ts:375 có hiệu quả rõ rệt. Hai ngoại lệ cần theo
dõi là `list_files` (4,9 ms p95) và `search_code` (13,19 ms p95) vì quét cây
thư mục thay vì dùng chỉ số đã dựng.

## 3. Slash commands — apps/desktop/src/renderer/src/lib/slash-parse.ts

Bộ lệnh có 53 builtin + 20 lệnh giả. Đây là CPU thuần trên renderer.

| thao tác                        | p50  | p95  | ops/s   |
| ------------------------------- | ---- | ---- | ------- |
| parseSlash (không có `/`)       | 0    | 0    | 2681774 |
| parseSlash (chuỗi 1,2 KB)       | 0    | 0    | 1235224 |
| parseSlash (`/commit fix: lỗi`) | 0    | 0    | 1218925 |
| expandTemplate (`$ARGUMENTS`)   | 0    | 0    | 1648669 |
| listCommands (tất cả)           | 0    | 0,01 | 289792  |
| listCommands (khớp `commit`)    | 0,03 | 0,05 | 33001   |
| listCommands (không khớp)       | 0,02 | 0,02 | 43380   |

`listCommands` (slash-parse.ts:184) sort lại toàn bộ danh sách mỗi lần gõ
phím nhưng vẫn 0,05 ms p95 — không đáng đổi sang cache. `parseSlash` và
`expandTemplate` nhanh tới mức không đo được bằng hrtime ở cấp 0,01 ms.

## 4. Domain runner — packages/core/src/domain/runner.ts:7

`runCommand` gọi `runProcess(['/bin/bash','-lc',command])` ở runner.ts:13 —
đây làSpawn process, không phải in-process.

| ca                         | p50    | p95    | p99    | ops/s  |
| -------------------------- | ------ | ------ | ------ | ------ |
| `runCommand('true')`       | 204,20 | 255,77 | 268,60 | 4,76   |
| `runCommand('echo x')`     | 216,28 | 328,51 | 336,86 | 4,26   |
| countTests (có summary)    | 0      | 0      | 0      | 743707 |
| countTests (không summary) | 0      | 0      | 0      | 491071 |

Chi phí cố định để spawn `/bin/bash -lc` là ~200–330 ms, cao hơn mọi thao tác
in-process từ 3 đến 4 bậc. `countTests` ở runner.ts:25 là regex thuần, không
đáng kể. `runProcess` (packages/core/src/util.ts:599) dùng `detached: true` +
giết nhóm tiến trình và `timer.unref()` — đúng, giữ chi phí quản trị thấp.

## 5. Chi phí serialize payload IPC

Core.request trả `Json` qua IPC renderer/main nên payload phải `JSON.stringify`
ở chiều gửi và `JSON.parse` ở chiều nhận.

| payload                    | kích thước | p50  | p95  | ops/s  |
| -------------------------- | ---------- | ---- | ---- | ------ |
| app.info (61 B) stringify  | 61 B       | 0    | 0    | 618418 |
| repo_map 200 tệp stringify | 45932 B    | 0,22 | 0,42 | 4062   |
| repo_map 200 tệp parse     | 45932 B    | 0,54 | 0,94 | 1584   |

45 KB payload tốn ~0,42 ms stringify + ~0,94 ms parse p95 (~1,36 ms khứ hồi).
Nhỏ hơn một lần spawn process (~200 ms) tới 150 lần. Nên tiếp tục trả dữ liệu
có cấu trúc qua IPC thay vì ép domain runner sinh output rồi parse lại text.

## 6. Công việc đồng bộ chặn event loop

300 lần `store.messageCreate` liên tiếp (SQLite sync):

- p50 của cả lô: 372,82 ms; p95: 716,14 ms.
- Trung bình 1524 µs / lần insert.
- Timer `setTimeout(..., 0)` được xếp trước lô bị trễ 346,46 ms.

Đây là nguồn giật UI lớn nhất trong toàn bộ phép đo. Mọi thao tác ghi hàng
loạt phải chia nhỏ (≤ 50 hàng/lô + `await` giữa các lô) hoặc đưa ra worker;
không được gọi trực tiếp từ renderer/main thread trong lúc người dùng gõ.

## 7. Mục tiêu p95 cụ thể và biện minh

- **Tầng 1 — dispatch in-process + đọc đã có index** (Core.request ở mục 1,
  ToolRegistry.execute, slash, get_file_info/read_file/repo_map ấm):
  **p95 ≤ 5 ms**. Cao nhất đo được ở tầng này là `db.stats` 0,23 ms — dư ~21 lần.
  Ngưỡng 5 ms đủ rộng cho GC và IPC mà vẫn dưới một frame 16,7 ms, nên UI không
  thấy độ trễ khi gõ lệnh.
- **Tầng 2 — in-process quét/serialize** (list_files, search_code, JSON 45 KB):
  **p95 ≤ 20 ms**. Đo được 4,90 / 13,19 / 0,94 ms. Đặt 20 ms để `search_code`
  trên repo lớn hơn 300 tệp vẫn nằm trong ngưỡng; nếu vượt, dùng chỉ số ở
  search-index.ts thay vì quét lại (`packages/core/src/tools.ts:1081`,
  `:1029` là hai file:line cần sửa trước tiên).
- **Tầng 3 — lệnh spawn process** (domain runner, execute_command, run_tests,
  run_build): **p95 ≤ 500 ms** trên máy đo này, với điều kiện bỏ lần chạy đầu
  (cold page cache). Đo được 255,77–328,51 ms, dư ~1,5–2 lần. 500 ms là ngưỡng
  cảm nhận được của người dùng khi bấm nút chạy lệnh; cao hơn 500 ms phải hiện
  trạng thái "đang chạy". Không đặt ngưỡng này cho tầng 1 vì spawn bị chi phí
  cố định của OS, không tối ưu được bằng sửa code JS.

Mục tiêu tổng: p95 ≤ 5 ms cho 100% lệnh local in-process thông thường;
≥ 500 ms chỉ chấp nhận được ở lệnh có spawn process và phải có UI chờ.

## 8. Review dependency (package.json + pnpm-lock.yaml)

Hiện tại chỉ có 10 devDependency đã cài: `@eslint/js`, `@playwright/test`,
`@types/node`, `eslint`, `eslint-plugin-react-hooks`, `globals`, `prettier`,
`typescript@5.9.3` (pinExact), `typescript-eslint`, `zod@^4.6.7`.
`packages/core/package.json` có `dependencies: {}` — lõi không phụ thuộc
package nào. `pnpm-lock.yaml` không có dòng `sqlite` nào.

Khuyến nghị — **không thêm dependency mới**:

- Đo hiệu năng dùng `node:perf_hooks`/`process.hrtime.bigint()` (có sẵn trong
  script này) thay vì thêm `tinybench`/`mitata`. Script hiện đã tự tính
  p50/p95/p99 và ops/s, đủ để so sánh trước/sau.
- Giữ `node:sqlite` (`DatabaseSync` ở packages/core/src/store.ts:1). Đây là
  built-in của Node 22 (đã khớp `engines.node >= 22` ở package.json:7-9).
  Thay bằng `better-sqlite3` hoặc `sql.js` sẽ kéo native build/binary lớn mà
  phép đo không cho thấy lợi ích — `db.stats` đã chỉ 0,23 ms p95.
- `zod` đã cài sẵn (package.json:34). Có thể dùng để thay các hàm hand-rolled
  `requiredString`/`jsonStr` (index.ts:91) nếu muốn, nhưng validate không phải
  điểm nghẽn (dispatch < 0,01 ms) nên không ưu tiên đổi.
- Các package đã cài khác (`eslint@9`, `prettier@3`, `typescript-eslint@8`,
  `@playwright/test@1.65`) đều maintained tốt; giữ nguyên, không nâng cấp
  ngoài chu kỳ thường.
- Một phát hiện cần sửa (không phải dependency mới): khi chạy script này Node
  in cảnh báo `MODULE_TYPELESS_PACKAGE_JSON` cho
  `apps/desktop/src/renderer/src/lib/slash-parse.ts` và phải "reparse as ES
  module", gây overhead khi tải. Thêm `"type": "module"` vào
  `apps/desktop/package.json:1` để bỏ overhead đó. Đây là sửa config, không
  thêm package.

## 9. Ghi chú cross-platform

- `runCommand` (packages/core/src/domain/runner.ts:13) hard-code `/bin/bash -lc`:
  chạy được trên linux/darwin, **không chạy trên win32**. Cần chọn shell theo
  `process.platform` (`cmd.exe /d /s /c` hoặc PowerShell) nếu hỗ trợ Windows;
  thời gian spawn trên Windows cũng thường cao hơn do Defender, nên ngưỡng
  500 ms ở mục 7 chỉ áp dụng cho máy đo linux này.
- `app.info` (packages/core/src/index.ts:567-580) đã map đúng
  `process.platform` sang `darwin`/`win32`/`linux` — tốt, giữ nguyên.
- `node:sqlite` yêu cầu Node ≥ 22 (đã cam kết trong `engines`). Trên Windows
  binary Node phải là bản chính thức; bản tự build không có SQLite tích hợp.
- `pnpm` workspace (`pnpm-workspace.yaml`) và script `bench:performance` hiện
  có trong package.json:21; script này (`scripts/bench-commands.mjs`) chạy
  trực tiếp bằng `node --experimental-strip-types ...` để không phải sửa
  package.json. Dùng dấu `/` trong `pathJoin`, không `\` riêng của Windows.
- Bảng số liệu lấy từ một máy; p95 phụ thuộc tốc độ đĩa, page cache và tải hệ
  thống. Chạy lại script trên từng nền tảng trước khi dùng ngưỡng làm SLO.
