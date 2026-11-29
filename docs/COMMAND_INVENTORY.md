# NEXUS Desktop — Command Inventory (tĩnh, chưa chạy runtime)

Phạm vi: 4 bề mặt lệnh — slash (53 builtin + 5 alias), IPC (130 channel), tools (63 = 54 tĩnh + 9 sinh động), domain actions (10 adapter / 9 action). Dữ liệu trích xuất bằng regex từ source tree tại `/home/thinkpad/Downloads/agent`; mọi dòng `file:line` là đường dẫn tương đối repo. **Trạng thái là đánh giá tĩnh (wiring present/absent), KHÔNG phải kết quả chạy thật.** `pass` = đủ các lớp bắt buộc trong source; `fail` = thiếu lớp hoặc có bằng chứng tĩnh chắc chắn lỗi; `unknown` = có lớp nhưng chưa probe runtime.

Lớp wiring IPC (5): type contract (`packages/shared/src/ipc.ts`) → allowlist `IPC_CHANNELS` (cùng file) → zod schema (`packages/shared/src/ipc-schemas.ts`) → dispatch: main-local `apps/desktop/src/main/ipc.ts` HOẶC core `packages/core/src/index.ts` → wrapper renderer `apps/desktop/src/renderer/src/lib/api.ts`. Preload chỉ chuyển `invoke`, không có map riêng.

## Tóm tắt

| Bề mặt         | Tổng                           | Đủ wiring | Thiếu / lỗi | Ghi chú                                                          |
| -------------- | ------------------------------ | --------- | ----------- | ---------------------------------------------------------------- |
| Slash          | 53 builtin + 5 alias           | 53        | 0 fail      | `/approvals` không có case nhưng đi qua ALIASES → permissions    |
| IPC            | 130                            | 130       | 0           | allowlist/schema đầy đủ; 15 channel xử lý ở main, 119 ở core     |
| Tools          | 63                             | 63        | 0 fail      | 54 tĩnh + 2 moveTool + 7 browser_* sinh động; chưa probe runtime |
| Domain actions | 10 domain / 40 tool / 9 action | —         | —           | action chạy qua `domain.action`, chưa probe runtime              |

## 1. Slash commands

Định nghĩa: `apps/desktop/src/renderer/src/lib/slash-parse.ts:14-171`. Thực thi: `apps/desktop/src/renderer/src/lib/slash.ts` (`runSlash`). Parser `parseSlash` ở `slash-parse.ts:173`; custom commands từ `commands.list` ở `:181`.

Alias (`slash.ts:55-60`, resolve ở `:69-75`): `approvals → permissions`, `approval → approvals → permissions`, `skills → commands`, `prompts → commands`. Tất cả đều có đích cuối có case; không có lệnh alias nào bị rơi.

| Lệnh         | Định nghĩa         | runSlash case                        | Wiring               | Trạng thái    | Bằng chứng / rủi ro                           |
| ------------ | ------------------ | ------------------------------------ | -------------------- | ------------- | --------------------------------------------- |
| /new         | slash-parse.ts:15  | slash.ts:104                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /undo        | slash-parse.ts:17  | slash.ts:108                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /fork        | slash-parse.ts:21  | slash.ts:132                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /compact     | slash-parse.ts:23  | slash.ts:142                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /export      | slash-parse.ts:28  | slash.ts:146                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /memory      | slash-parse.ts:30  | slash.ts:216                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /model       | slash-parse.ts:35  | slash.ts:154                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /agent       | slash-parse.ts:37  | slash.ts:193                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /init        | slash-parse.ts:43  | slash.ts:225                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /redo        | slash-parse.ts:47  | slash.ts:438                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /plan        | slash-parse.ts:49  | slash.ts:229                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /review      | slash-parse.ts:54  | slash.ts:243                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /fix         | slash-parse.ts:56  | slash.ts:261                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /test        | slash-parse.ts:62  | slash.ts:269                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /commit      | slash-parse.ts:68  | slash.ts:277                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /diff        | slash-parse.ts:73  | slash.ts:310                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /status      | slash-parse.ts:74  | slash.ts:330                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /stop        | slash-parse.ts:75  | slash.ts:735                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /pause       | slash-parse.ts:76  | slash.ts:529                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /approve     | slash-parse.ts:77  | slash.ts:544                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /deny        | slash-parse.ts:78  | slash.ts:545                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /goal        | slash-parse.ts:80  | slash.ts:557                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /sandbox     | slash-parse.ts:86  | slash.ts:593                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /permissions | slash-parse.ts:92  | slash.ts:628                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /tools       | slash-parse.ts:97  | slash.ts:660                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /grep        | slash-parse.ts:99  | slash.ts:347                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /open        | slash-parse.ts:105 | slash.ts:370                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /tasks       | slash-parse.ts:110 | slash.ts:384                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /usage       | slash-parse.ts:111 | slash.ts:399                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /logs        | slash-parse.ts:112 | slash.ts:409                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /archive     | slash-parse.ts:113 | slash.ts:420                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /pin         | slash-parse.ts:114 | slash.ts:428                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /find        | slash-parse.ts:116 | slash.ts:670                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /log         | slash-parse.ts:121 | slash.ts:688                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /rename      | slash-parse.ts:123 | slash.ts:449                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /stats       | slash-parse.ts:128 | slash.ts:463                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /sync        | slash-parse.ts:129 | slash.ts:475                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /push        | slash-parse.ts:130 | slash.ts:493                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /discard     | slash-parse.ts:132 | slash.ts:505                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /branch      | slash-parse.ts:138 | slash.ts:708                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /resume      | slash-parse.ts:143 | slash.ts:744                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /context     | slash-parse.ts:144 | slash.ts:759                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /help        | slash-parse.ts:145 | slash.ts:882                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /connect     | slash-parse.ts:146 | slash.ts:208                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /mcp         | slash-parse.ts:147 | slash.ts:212                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /reload      | slash-parse.ts:148 | slash.ts:220                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /approvals   | slash-parse.ts:150 | alias → permissions (slash.ts:56,72) | parse+alias+dispatch | pass (static) | Không có case riêng nhưng resolve qua ALIASES |
| /agents      | slash-parse.ts:155 | slash.ts:784                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /subagent    | slash-parse.ts:157 | slash.ts:793                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /commands    | slash-parse.ts:162 | slash.ts:774                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /effort      | slash-parse.ts:164 | slash.ts:842                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /theme       | slash-parse.ts:169 | slash.ts:870                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |
| /quit        | slash-parse.ts:170 | slash.ts:877                         | parse+dispatch       | pass (static) | case tồn tại; chưa chạy UI                    |

## 2. IPC channels

| Channel                   | Contract   | Allowlist  | Schema             | Dispatch  | Renderer wrapper      | Trạng thái    | Ghi chú                                                              |
| ------------------------- | ---------- | ---------- | ------------------ | --------- | --------------------- | ------------- | -------------------------------------------------------------------- |
| app.info                  | ipc.ts:163 | ipc.ts:492 | ipc-schemas.ts:20  | main:48   | api.ts:52             | pass (static) | —                                                                    |
| app.openExternal          | ipc.ts:164 | ipc.ts:493 | ipc-schemas.ts:21  | main:61   | api.ts:53             | pass (static) | —                                                                    |
| app.showItemInFolder      | ipc.ts:165 | ipc.ts:494 | ipc-schemas.ts:22  | main:67   | api.ts:54             | pass (static) | —                                                                    |
| app.openLogs              | ipc.ts:166 | ipc.ts:495 | ipc-schemas.ts:23  | main:70   | api.ts:55             | pass (static) | —                                                                    |
| app.logs                  | ipc.ts:167 | ipc.ts:496 | ipc-schemas.ts:24  | main:75   | api.ts:56             | pass (static) | —                                                                    |
| app.setNativeTheme        | ipc.ts:168 | ipc.ts:497 | ipc-schemas.ts:25  | main:76   | api.ts:57             | pass (static) | —                                                                    |
| app.notify                | ipc.ts:169 | ipc.ts:498 | ipc-schemas.ts:26  | main:87   | api.ts:59             | pass (static) | —                                                                    |
| app.setPreventSleep       | ipc.ts:170 | ipc.ts:499 | ipc-schemas.ts:31  | main:79   | api.ts:267            | pass (static) | —                                                                    |
| window.popout             | ipc.ts:172 | ipc.ts:500 | ipc-schemas.ts:33  | main:96   | api.ts:268            | pass (static) | —                                                                    |
| window.minimize           | ipc.ts:173 | ipc.ts:501 | ipc-schemas.ts:34  | main:101  | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| window.toggleMaximize     | ipc.ts:174 | ipc.ts:502 | ipc-schemas.ts:35  | main:104  | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| window.close              | ipc.ts:175 | ipc.ts:503 | ipc-schemas.ts:36  | main:111  | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| window.state              | ipc.ts:176 | ipc.ts:504 | ipc-schemas.ts:37  | main:114  | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| settings.all              | ipc.ts:178 | ipc.ts:505 | ipc-schemas.ts:39  | core:581  | api.ts:63             | pass (static) | —                                                                    |
| settings.set              | ipc.ts:179 | ipc.ts:506 | ipc-schemas.ts:40  | core:583  | api.ts:64             | pass (static) | —                                                                    |
| settings.reset            | ipc.ts:180 | ipc.ts:507 | ipc-schemas.ts:41  | core:592  | api.ts:65             | pass (static) | —                                                                    |
| provider.list             | ipc.ts:182 | ipc.ts:508 | ipc-schemas.ts:43  | core:597  | api.ts:68             | pass (static) | —                                                                    |
| provider.save             | ipc.ts:183 | ipc.ts:509 | ipc-schemas.ts:44  | core:599  | api.ts:76             | pass (static) | —                                                                    |
| provider.delete           | ipc.ts:184 | ipc.ts:510 | ipc-schemas.ts:78  | core:605  | api.ts:77             | pass (static) | —                                                                    |
| provider.test             | ipc.ts:185 | ipc.ts:511 | ipc-schemas.ts:79  | core:608  | api.ts:78             | pass (static) | —                                                                    |
| provider.discover         | ipc.ts:186 | ipc.ts:512 | ipc-schemas.ts:80  | core:610  | api.ts:79             | pass (static) | —                                                                    |
| provider.setKey           | ipc.ts:187 | ipc.ts:513 | ipc-schemas.ts:81  | core:612  | api.ts:80             | pass (static) | —                                                                    |
| model.list                | ipc.ts:189 | ipc.ts:514 | ipc-schemas.ts:83  | core:617  | api.ts:83             | pass (static) | —                                                                    |
| model.save                | ipc.ts:190 | ipc.ts:515 | ipc-schemas.ts:84  | core:621  | api.ts:98             | pass (static) | —                                                                    |
| model.delete              | ipc.ts:191 | ipc.ts:516 | ipc-schemas.ts:101 | core:639  | api.ts:99             | pass (static) | —                                                                    |
| model.setDefault          | ipc.ts:192 | ipc.ts:517 | ipc-schemas.ts:102 | core:642  | api.ts:100            | pass (static) | —                                                                    |
| project.pick              | ipc.ts:194 | ipc.ts:518 | ipc-schemas.ts:104 | main:119  | api.ts:103            | pass (static) | —                                                                    |
| project.open              | ipc.ts:195 | ipc.ts:519 | ipc-schemas.ts:105 | core:645  | api.ts:104            | pass (static) | —                                                                    |
| project.list              | ipc.ts:196 | ipc.ts:520 | ipc-schemas.ts:106 | core:647  | api.ts:105            | pass (static) | —                                                                    |
| project.remove            | ipc.ts:197 | ipc.ts:521 | ipc-schemas.ts:107 | core:653  | api.ts:106            | pass (static) | —                                                                    |
| project.update            | ipc.ts:198 | ipc.ts:522 | ipc-schemas.ts:108 | core:660  | api.ts:108            | pass (static) | —                                                                    |
| workspace.tree            | ipc.ts:200 | ipc.ts:523 | ipc-schemas.ts:114 | core:665  | api.ts:112            | pass (static) | —                                                                    |
| workspace.readFile        | ipc.ts:204 | ipc.ts:524 | ipc-schemas.ts:119 | core:669  | api.ts:113            | pass (static) | —                                                                    |
| workspace.writeFile       | ipc.ts:208 | ipc.ts:525 | ipc-schemas.ts:120 | core:680  | api.ts:115            | pass (static) | —                                                                    |
| workspace.createFile      | ipc.ts:212 | ipc.ts:526 | ipc-schemas.ts:125 | core:688  | api.ts:117            | pass (static) | —                                                                    |
| workspace.createDir       | ipc.ts:216 | ipc.ts:527 | ipc-schemas.ts:130 | core:692  | api.ts:119            | pass (static) | —                                                                    |
| workspace.rename          | ipc.ts:217 | ipc.ts:528 | ipc-schemas.ts:131 | core:696  | api.ts:121            | pass (static) | —                                                                    |
| workspace.delete          | ipc.ts:218 | ipc.ts:529 | ipc-schemas.ts:132 | core:700  | api.ts:122            | pass (static) | —                                                                    |
| workspace.searchFiles     | ipc.ts:219 | ipc.ts:530 | ipc-schemas.ts:133 | core:705  | api.ts:124            | pass (static) | —                                                                    |
| workspace.searchCode      | ipc.ts:223 | ipc.ts:531 | ipc-schemas.ts:138 | core:709  | api.ts:126            | pass (static) | —                                                                    |
| workspace.pickFiles       | ipc.ts:227 | ipc.ts:532 | ipc-schemas.ts:144 | main:126  | api.ts:128            | pass (static) | —                                                                    |
| session.list              | ipc.ts:232 | ipc.ts:533 | ipc-schemas.ts:146 | core:729  | api.ts:132            | pass (static) | —                                                                    |
| session.create            | ipc.ts:236 | ipc.ts:534 | ipc-schemas.ts:153 | core:733  | api.ts:141            | pass (static) | —                                                                    |
| session.get               | ipc.ts:248 | ipc.ts:535 | ipc-schemas.ts:166 | core:753  | api.ts:142            | pass (static) | —                                                                    |
| session.update            | ipc.ts:249 | ipc.ts:536 | ipc-schemas.ts:167 | core:758  | api.ts:155            | pass (static) | —                                                                    |
| session.delete            | ipc.ts:250 | ipc.ts:537 | ipc-schemas.ts:182 | core:780  | api.ts:156            | pass (static) | —                                                                    |
| session.duplicate         | ipc.ts:251 | ipc.ts:538 | ipc-schemas.ts:183 | core:804  | api.ts:157            | pass (static) | —                                                                    |
| session.messages          | ipc.ts:252 | ipc.ts:539 | ipc-schemas.ts:184 | core:806  | api.ts:158            | pass (static) | —                                                                    |
| session.rewind            | ipc.ts:253 | ipc.ts:540 | ipc-schemas.ts:185 | core:775  | api.ts:160            | pass (static) | —                                                                    |
| session.export            | ipc.ts:257 | ipc.ts:541 | ipc-schemas.ts:186 | core:808  | api.ts:161            | pass (static) | —                                                                    |
| agent.start               | ipc.ts:259 | ipc.ts:542 | ipc-schemas.ts:188 | core:810  | api.ts:175            | pass (static) | —                                                                    |
| agent.cancel              | ipc.ts:272 | ipc.ts:543 | ipc-schemas.ts:200 | core:812  | api.ts:176,246        | pass (static) | —                                                                    |
| agent.approve             | ipc.ts:273 | ipc.ts:544 | ipc-schemas.ts:201 | core:815  | api.ts:178            | pass (static) | —                                                                    |
| agent.resume              | ipc.ts:277 | ipc.ts:545 | ipc-schemas.ts:206 | core:821  | api.ts:179            | pass (static) | —                                                                    |
| agent.steer               | ipc.ts:278 | ipc.ts:546 | ipc-schemas.ts:207 | core:823  | api.ts:180            | pass (static) | —                                                                    |
| agent.contextUsage        | ipc.ts:282 | ipc.ts:547 | ipc-schemas.ts:208 | core:825  | api.ts:182            | pass (static) | —                                                                    |
| agent.stopAfterTurn       | ipc.ts:283 | ipc.ts:548 | ipc-schemas.ts:209 | core:827  | api.ts:183            | pass (static) | —                                                                    |
| agent.rewind              | ipc.ts:287 | ipc.ts:549 | ipc-schemas.ts:210 | core:829  | api.ts:184            | pass (static) | —                                                                    |
| agent.active              | ipc.ts:288 | ipc.ts:550 | ipc-schemas.ts:211 | core:831  | api.ts:185            | pass (static) | —                                                                    |
| agent.sandboxPolicy       | ipc.ts:289 | ipc.ts:552 | ipc-schemas.ts:213 | core:833  | api.ts:187            | pass (static) | —                                                                    |
| agent.toolList            | ipc.ts:296 | ipc.ts:551 | ipc-schemas.ts:212 | core:848  | api.ts:186            | pass (static) | —                                                                    |
| agent.delegate            | ipc.ts:300 | ipc.ts:553 | ipc-schemas.ts:214 | core:850  | api.ts:189            | pass (static) | —                                                                    |
| browser.call              | ipc.ts:311 | ipc.ts:554 | ipc-schemas.ts:222 | core:852  | api.ts:192            | pass (static) | —                                                                    |
| automation.list           | ipc.ts:312 | ipc.ts:555 | ipc-schemas.ts:232 | core:854  | api.ts:195            | pass (static) | —                                                                    |
| automation.create         | ipc.ts:313 | ipc.ts:556 | ipc-schemas.ts:233 | core:856  | api.ts:196            | pass (static) | —                                                                    |
| automation.update         | ipc.ts:314 | ipc.ts:557 | ipc-schemas.ts:242 | core:864  | api.ts:198            | pass (static) | —                                                                    |
| automation.remove         | ipc.ts:318 | ipc.ts:558 | ipc-schemas.ts:253 | core:873  | api.ts:199            | pass (static) | —                                                                    |
| automation.run            | ipc.ts:319 | ipc.ts:559 | ipc-schemas.ts:254 | core:876  | api.ts:200            | pass (static) | —                                                                    |
| automation.testChannel    | ipc.ts:320 | ipc.ts:560 | ipc-schemas.ts:255 | core:878  | api.ts:202            | pass (static) | —                                                                    |
| skill.list                | ipc.ts:324 | ipc.ts:561 | ipc-schemas.ts:260 | core:883  | api.ts:205            | pass (static) | —                                                                    |
| skill.search              | ipc.ts:325 | ipc.ts:562 | ipc-schemas.ts:261 | core:885  | api.ts:206            | pass (static) | —                                                                    |
| skill.save                | ipc.ts:329 | ipc.ts:563 | ipc-schemas.ts:265 | core:890  | api.ts:207            | pass (static) | —                                                                    |
| skill.delete              | ipc.ts:330 | ipc.ts:564 | ipc-schemas.ts:274 | core:892  | api.ts:208            | pass (static) | —                                                                    |
| memory.files              | ipc.ts:332 | ipc.ts:565 | ipc-schemas.ts:276 | core:895  | api.ts:211            | pass (static) | —                                                                    |
| memory.write              | ipc.ts:336 | ipc.ts:566 | ipc-schemas.ts:277 | core:897  | api.ts:213            | pass (static) | —                                                                    |
| memory.list               | ipc.ts:340 | ipc.ts:567 | ipc-schemas.ts:281 | core:904  | api.ts:214            | pass (static) | —                                                                    |
| memory.create             | ipc.ts:344 | ipc.ts:568 | ipc-schemas.ts:287 | core:909  | api.ts:215            | pass (static) | —                                                                    |
| memory.remove             | ipc.ts:345 | ipc.ts:569 | ipc-schemas.ts:294 | core:911  | api.ts:216            | pass (static) | —                                                                    |
| memory.search             | ipc.ts:346 | ipc.ts:570 | ipc-schemas.ts:295 | core:914  | api.ts:217            | pass (static) | —                                                                    |
| session.search            | ipc.ts:350 | ipc.ts:571 | ipc-schemas.ts:299 | core:916  | api.ts:163            | pass (static) | —                                                                    |
| domain.list               | ipc.ts:355 | ipc.ts:572 | ipc-schemas.ts:305 | core:922  | api.ts:220            | pass (static) | —                                                                    |
| domain.detect             | ipc.ts:356 | ipc.ts:573 | ipc-schemas.ts:306 | core:924  | api.ts:221            | pass (static) | —                                                                    |
| domain.environment        | ipc.ts:360 | ipc.ts:574 | ipc-schemas.ts:307 | core:931  | api.ts:223            | pass (static) | —                                                                    |
| domain.intent             | ipc.ts:364 | ipc.ts:575 | ipc-schemas.ts:308 | core:933  | api.ts:225            | pass (static) | —                                                                    |
| domain.tools              | ipc.ts:368 | ipc.ts:576 | ipc-schemas.ts:312 | core:943  | api.ts:226            | pass (static) | —                                                                    |
| domain.dependency.plan    | ipc.ts:369 | ipc.ts:577 | ipc-schemas.ts:313 | core:950  | api.ts:228            | pass (static) | —                                                                    |
| domain.dependency.install | ipc.ts:373 | ipc.ts:578 | ipc-schemas.ts:314 | core:954  | api.ts:230            | pass (static) | —                                                                    |
| domain.dependency.events  | ipc.ts:377 | ipc.ts:579 | ipc-schemas.ts:319 | core:966  | api.ts:231            | pass (static) | —                                                                    |
| domain.action             | ipc.ts:381 | ipc.ts:580 | ipc-schemas.ts:322 | core:970  | api.ts:240            | pass (static) | —                                                                    |
| task.list                 | ipc.ts:393 | ipc.ts:581 | ipc-schemas.ts:331 | core:1003 | api.ts:244            | pass (static) | —                                                                    |
| task.get                  | ipc.ts:397 | ipc.ts:582 | ipc-schemas.ts:338 | core:1005 | api.ts:245            | pass (static) | —                                                                    |
| chat.cancel               | ipc.ts:399 | ipc.ts:583 | ipc-schemas.ts:340 | core:1016 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| git.status                | ipc.ts:401 | ipc.ts:584 | ipc-schemas.ts:342 | core:1023 | api.ts:249            | pass (static) | —                                                                    |
| git.diff                  | ipc.ts:402 | ipc.ts:585 | ipc-schemas.ts:343 | core:1027 | api.ts:251            | pass (static) | —                                                                    |
| git.log                   | ipc.ts:406 | ipc.ts:586 | ipc-schemas.ts:348 | core:1034 | api.ts:253            | pass (static) | —                                                                    |
| git.branches              | ipc.ts:407 | ipc.ts:587 | ipc-schemas.ts:349 | core:1038 | api.ts:254            | pass (static) | —                                                                    |
| git.stage                 | ipc.ts:411 | ipc.ts:588 | ipc-schemas.ts:350 | core:1042 | api.ts:255            | pass (static) | —                                                                    |
| git.unstage               | ipc.ts:412 | ipc.ts:589 | ipc-schemas.ts:351 | core:1048 | api.ts:256            | pass (static) | —                                                                    |
| git.commit                | ipc.ts:413 | ipc.ts:590 | ipc-schemas.ts:352 | core:1054 | api.ts:258            | pass (static) | —                                                                    |
| git.checkout              | ipc.ts:417 | ipc.ts:591 | ipc-schemas.ts:357 | core:1069 | api.ts:260            | pass (static) | —                                                                    |
| git.fetch                 | ipc.ts:421 | ipc.ts:592 | ipc-schemas.ts:362 | core:1081 | api.ts:261            | pass (static) | —                                                                    |
| git.pull                  | ipc.ts:422 | ipc.ts:593 | ipc-schemas.ts:363 | core:1082 | api.ts:262            | pass (static) | —                                                                    |
| git.push                  | ipc.ts:423 | ipc.ts:594 | ipc-schemas.ts:364 | core:1083 | api.ts:263            | pass (static) | —                                                                    |
| git.discard               | ipc.ts:424 | ipc.ts:595 | ipc-schemas.ts:365 | core:1101 | api.ts:264            | pass (static) | —                                                                    |
| terminal.create           | ipc.ts:426 | ipc.ts:596 | ipc-schemas.ts:367 | core:1107 | api.ts:271            | pass (static) | —                                                                    |
| terminal.write            | ipc.ts:430 | ipc.ts:597 | ipc-schemas.ts:376 | core:1121 | api.ts:272            | pass (static) | —                                                                    |
| terminal.resize           | ipc.ts:431 | ipc.ts:598 | ipc-schemas.ts:377 | core:1124 | api.ts:273            | pass (static) | —                                                                    |
| terminal.dispose          | ipc.ts:432 | ipc.ts:599 | ipc-schemas.ts:382 | core:1131 | api.ts:274            | pass (static) | —                                                                    |
| terminal.list             | ipc.ts:433 | ipc.ts:600 | ipc-schemas.ts:383 | core:1134 | api.ts:275            | pass (static) | —                                                                    |
| change.list               | ipc.ts:435 | ipc.ts:601 | ipc-schemas.ts:385 | core:1136 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| change.diff               | ipc.ts:439 | ipc.ts:602 | ipc-schemas.ts:392 | core:1138 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| change.accept             | ipc.ts:443 | ipc.ts:603 | ipc-schemas.ts:393 | core:1148 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| change.reject             | ipc.ts:444 | ipc.ts:604 | ipc-schemas.ts:394 | core:1150 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| change.revert             | ipc.ts:445 | ipc.ts:605 | ipc-schemas.ts:395 | core:1155 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| orchestrator.config       | ipc.ts:447 | ipc.ts:606 | ipc-schemas.ts:397 | core:1160 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| orchestrator.setConfig    | ipc.ts:448 | ipc.ts:607 | ipc-schemas.ts:398 | core:1162 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| orchestrator.run          | ipc.ts:449 | ipc.ts:608 | ipc-schemas.ts:416 | core:1164 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| usage.summary             | ipc.ts:454 | ipc.ts:610 | ipc-schemas.ts:422 | core:1168 | api.ts:285            | pass (static) | —                                                                    |
| usage.list                | ipc.ts:458 | ipc.ts:611 | ipc-schemas.ts:423 | core:1170 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| stats.session             | ipc.ts:459 | ipc.ts:609 | ipc-schemas.ts:424 | core:1166 | api.ts:278            | pass (static) | —                                                                    |
| db.stats                  | ipc.ts:461 | ipc.ts:612 | ipc-schemas.ts:426 | core:1172 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| db.backup                 | ipc.ts:462 | ipc.ts:613 | ipc-schemas.ts:427 | core:1174 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| db.vacuum                 | ipc.ts:463 | ipc.ts:614 | ipc-schemas.ts:428 | core:1180 | none (call trực tiếp) | pass (static) | Không có wrapper riêng trong api.ts — UI phải gọi `call()` trực tiếp |
| commands.list             | ipc.ts:465 | ipc.ts:616 | ipc-schemas.ts:430 | core:1195 | api.ts:282            | pass (static) | —                                                                    |
| mcp.servers               | ipc.ts:467 | ipc.ts:617 | ipc-schemas.ts:432 | core:1183 | api.ts:291            | pass (static) | —                                                                    |
| mcp.tools                 | ipc.ts:468 | ipc.ts:618 | ipc-schemas.ts:433 | core:1185 | api.ts:293            | pass (static) | —                                                                    |
| mcp.restart               | ipc.ts:469 | ipc.ts:619 | ipc-schemas.ts:434 | core:1187 | api.ts:294            | pass (static) | —                                                                    |
| mcp.auth.start            | ipc.ts:470 | ipc.ts:620 | ipc-schemas.ts:435 | core:1190 | api.ts:295            | pass (static) | —                                                                    |
| mcp.auth.logout           | ipc.ts:474 | ipc.ts:621 | ipc-schemas.ts:436 | core:1192 | api.ts:296            | pass (static) | —                                                                    |
| search.global             | ipc.ts:476 | ipc.ts:615 | ipc-schemas.ts:438 | core:1197 | api.ts:288            | pass (static) | —                                                                    |

## 3. Tools (ToolRegistry)

Định nghĩa/registration: `packages/core/src/tools.ts`. Intercept runtime: `packages/core/src/agent.ts:842` (`executeTool`), `agent.ts:257-280` (normalize args), `agent.ts:3500` (delegate_parallel), `agent.ts:843` (browser_* → `this.browser.call`).

9 tool sinh động (không có `name:` literal): `rename_file` tools.ts:964, `move_file` tools.ts:965, `browser_open` tools.ts:2309, `browser_read` :2329, `browser_click` :2335, `browser_fill` :2341, `browser_press` :2347, `browser_screenshot` :2353, `browser_close` :2359, `browser_list` :2364.

| Tool                 | Định nghĩa    | Runtime interception | Trạng thái    | Ghi chú |
| -------------------- | ------------- | -------------------- | ------------- | ------- |
| read_file            | tools.ts:775  | registry execute     | pass (static) |         |
| write_file           | tools.ts:836  | registry execute     | pass (static) |         |
| edit_file            | tools.ts:866  | registry execute     | pass (static) |         |
| delete_file          | tools.ts:903  | registry execute     | pass (static) |         |
| copy_file            | tools.ts:968  | registry execute     | pass (static) |         |
| create_directory     | tools.ts:996  | registry execute     | pass (static) |         |
| list_directory       | tools.ts:1011 | registry execute     | pass (static) |         |
| list_files           | tools.ts:1029 | registry execute     | pass (static) |         |
| get_file_info        | tools.ts:1047 | registry execute     | pass (static) |         |
| search_files         | tools.ts:1062 | registry execute     | pass (static) |         |
| search_code          | tools.ts:1081 | registry execute     | pass (static) |         |
| apply_patch          | tools.ts:1105 | registry execute     | pass (static) |         |
| save_memory          | tools.ts:1251 | registry execute     | pass (static) |         |
| search_memory        | tools.ts:1283 | registry execute     | pass (static) |         |
| delete_memory        | tools.ts:1314 | registry execute     | pass (static) |         |
| memory_file_read     | tools.ts:1330 | registry execute     | pass (static) |         |
| memory_file_write    | tools.ts:1345 | registry execute     | pass (static) |         |
| list_skills          | tools.ts:1363 | registry execute     | pass (static) |         |
| load_skill           | tools.ts:1383 | registry execute     | pass (static) |         |
| create_skill         | tools.ts:1411 | registry execute     | pass (static) |         |
| update_skill         | tools.ts:1447 | registry execute     | pass (static) |         |
| delete_skill         | tools.ts:1482 | registry execute     | pass (static) |         |
| code_tree            | tools.ts:1520 | registry execute     | pass (static) |         |
| find_references      | tools.ts:1557 | registry execute     | pass (static) |         |
| execute_command      | tools.ts:1601 | registry execute     | pass (static) |         |
| start_process        | tools.ts:1628 | registry execute     | pass (static) |         |
| get_process_output   | tools.ts:1650 | registry execute     | pass (static) |         |
| stop_process         | tools.ts:1672 | registry execute     | pass (static) |         |
| run_tests            | tools.ts:1685 | registry execute     | pass (static) |         |
| run_build            | tools.ts:1711 | registry execute     | pass (static) |         |
| install_dependencies | tools.ts:1737 | registry execute     | pass (static) |         |
| inspect_package      | tools.ts:1771 | registry execute     | pass (static) |         |
| analyze_errors       | tools.ts:1808 | registry execute     | pass (static) |         |
| web_fetch            | tools.ts:1850 | registry execute     | pass (static) |         |
| web_search           | tools.ts:1925 | registry execute     | pass (static) |         |
| git_status           | tools.ts:1980 | registry execute     | pass (static) |         |
| git_diff             | tools.ts:1989 | registry execute     | pass (static) |         |
| git_log              | tools.ts:2012 | registry execute     | pass (static) |         |
| git_branch           | tools.ts:2027 | registry execute     | pass (static) |         |
| git_commit           | tools.ts:2036 | registry execute     | pass (static) |         |
| git_checkout         | tools.ts:2057 | registry execute     | pass (static) |         |
| read_multiple_files  | tools.ts:2094 | registry execute     | pass (static) |         |
| repo_map             | tools.ts:2130 | registry execute     | pass (static) |         |
| symbol_search        | tools.ts:2178 | registry execute     | pass (static) |         |
| verify_changes       | tools.ts:2217 | registry execute     | pass (static) |         |
| delegate_task        | tools.ts:2261 | registry execute     | pass (static) |         |
| subagent             | tools.ts:2286 | registry execute     | pass (static) |         |
| browser_open         | tools.ts:2309 | registry execute     | pass (static) |         |
| agent_terminal_read  | tools.ts:2383 | registry execute     | pass (static) |         |
| agent_terminal_write | tools.ts:2397 | registry execute     | pass (static) |         |
| delegate_parallel    | tools.ts:2412 | registry execute     | pass (static) |         |
| mcp_list_servers     | tools.ts:2431 | registry execute     | pass (static) |         |
| mcp_list_tools       | tools.ts:2443 | registry execute     | pass (static) |         |
| mcp_call             | tools.ts:2458 | registry execute     | pass (static) |         |

## 4. Domain actions

Action trong `domain.action` (`packages/core/src/index.ts:970-1000`): `project.create` :975, `report` :981, `build` :990, `test` :993, `simulate` :997, `debug` :998; action không rõ → `E_VALIDATION` :999. Các channel liên quan: `domain.list` :922, `domain.detect` :924, `domain.environment` :931, `domain.intent` :933, `domain.tools` :943, `domain.dependency.plan` :950, `domain.dependency.install` :954, `domain.dependency.events` :966.

UI gọi `api.domain.action` tại `apps/desktop/src/renderer/src/lib/api.ts:240`, `apps/desktop/src/renderer/src/pages/DomainPage.tsx:39`.

Dispatcher: `packages/core/src/index.ts:970` (`domain.action`). Registry: `packages/core/src/domain/registry.ts`. Runner: `packages/core/src/domain/runner.ts:7` (`runCommand`) — timeout/cross-platform cần probe riêng. Base fallback ở `packages/core/src/domains/base.ts` trả `ok:false` thay vì kết quả giả.

| Domain   | Adapter class                                  | Tool IDs (defineTool file:line)                                  | Override methods                                   | Trạng thái                   |
| -------- | ---------------------------------------------- | ---------------------------------------------------------------- | -------------------------------------------------- | ---------------------------- |
| aiml     | packages/core/src/domains/aiml/index.ts:87     | python3@94; pip@100; uv@104; pytest@110; jupyter@115             | detect@122; createProject@143; build@161; test@170 | unknown (chưa probe runtime) |
| database | packages/core/src/domains/database/index.ts:49 | sqlite3@56; psql@61; mysql@67; mongosh@70; redis-cli@74          | detect@82; createProject@99; build@115; test@124   | unknown (chưa probe runtime) |
| desktop  | packages/core/src/domains/desktop/index.ts:59  | cmake@65; qmake6@70; gdb@77; electron@94                         | detect@100; createProject@117; build@133; test@142 | unknown (chưa probe runtime) |
| devops   | packages/core/src/domains/devops/index.ts:54   | docker@61; kubectl@68; terraform@74; ansible@78; helm@83         | detect@89; createProject@108; build@125; test@130  | unknown (chưa probe runtime) |
| embedded | packages/core/src/domains/embedded/index.ts:58 | esptool@88; openocd@105                                          | detect@124; createProject@142; build@158; test@176 | unknown (chưa probe runtime) |
| game     | packages/core/src/domains/game/index.ts:53     | godot@59; blender@65; gltf-validator@70                          | detect@76; createProject@93; build@110; test@119   | unknown (chưa probe runtime) |
| mobile   | packages/core/src/domains/mobile/index.ts:55   | adb@62; flutter@67; javac@71; mvn@77                             | detect@84; createProject@104; build@120; test@129  | unknown (chưa probe runtime) |
| security | packages/core/src/domains/security/index.ts:41 | nmap@48; tshark@55; semgrep@61; trivy@65; gitleaks@70; bandit@73 | detect@79; createProject@96; build@112; test@117   | unknown (chưa probe runtime) |
| systems  | packages/core/src/domains/systems/index.ts:33  | cargo@46; go@50                                                  | detect@56; createProject@75; build@90; test@99     | unknown (chưa probe runtime) |
| web      | packages/core/src/domains/web/index.ts:34      | node@40; npm@45; pnpm@49; bun@53                                 | detect@58; createProject@71; build@88; test@93     | unknown (chưa probe runtime) |

## 5. Rủi ro đã thấy (tĩnh)

- `shutdown` có dispatch tại `packages/core/src/index.ts:1199` NHƯNG không có trong `IpcContract`, `IPC_CHANNELS` hay `ipcSchemas` — dead dispatch, không thể gọi từ renderer. **fail (tĩnh)**.
- `/approvals` (slash-parse.ts:150) không có case `runSlash` nhưng được alias → permissions (slash.ts:56,72) — **không phải lỗi**.
- `domain/runner.ts:11` chạy mọi lệnh domain qua `/bin/bash -lc`; timeout mặc định 300_000ms (`:10`) — rủi ro hang và không chạy trên Windows. Chưa probe.
- Dirty tree: `packages/core/src/search-index.ts`, `packages/core/src/test/search_index.test.ts`, `docs/PERFORMANCE.md`, `scripts/bench-performance.mjs` chưa track; IPC `workspace.indexSync`/`indexStats` phụ thuộc index mới — chưa kiểm tra runtime.
- 14/130 IPC channel không có dispatch trong core mà có handler local main (15 handler local) — hợp lệ, nhưng nếu gọi qua `core.request` trực tiếp sẽ rơi vào nhánh unknown.
- Void-schema channel (`app.info`, `settings.all`, v.v.) sẽ reject `{}` — probes phải gọi `invoke(method)` không đối số thứ 2 (xem skill desktop-app-feature-wiring).
- `app.openExternal` (main/ipc.ts:59-64) chỉ cho http(s) — chặn `file:`/`javascript:`; các channel khác không có kiểm tra URL tương tự.
- `runCommand` (domain/runner.ts:7) là điểm thực thi shell cho mọi domain action — rủi ro hang/timeout/cross-platform; chưa probe.

## 6. Giới hạn

Không chạy typecheck/lint/test/build/E2E; không probe Electron/runtime. Đã chạy `node --experimental-strip-types apps/desktop/src/renderer/src/lib/slash-parse.check.ts` → `slash-parse checks ok` (exit 0); self-check này chỉ phủ parser, không phủ `runSlash`, IPC, tool hay domain action. Bảng này chỉ trả lời "có được nối dây không", không trả lời "có chạy đúng không".
