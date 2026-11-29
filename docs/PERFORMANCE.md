# Performance notes

Hot paths in `@nexus/core` and the measurements behind each optimisation. Reproduce with:

```bash
pnpm bench:performance   # synthetic workspace: 1000 files + SQLite session
pnpm test                # correctness guard rails
```

Numbers below come from one run of `pnpm bench:performance` on a Node 22 desktop
(Linux, WAL SQLite, tmpfs-backed temp dir). Treat them as relative factors, not absolutes.

## 1. SQLite: statement reuse instead of re-preparing

`node:sqlite` has no internal statement cache: every `db.prepare(sql)` compiles the SQL
text again. The store previously prepared a statement inside `query`, `queryOne` and `run`,
i.e. on **every** row read and write.

`Store` now keeps a bounded LRU (256 entries) of compiled `StatementSync` objects and
reuses them, and the row arrays returned by `all()` are no longer copied element by element.

| Operation                      | Before | After  |
| ------------------------------ | ------ | ------ |
| 4000 inserts (micro-benchmark) | 254 ms | 156 ms |

Factor: **~1.6×** on write-heavy paths, more for repeated reads of the same statement.

## 2. SQLite: batched transactions for bulk writes

WAL autocommit costs one commit (and fsync bookkeeping) per statement. `Store.inTransaction`
wraps bulk writers so long operations commit once:

- `sessionDuplicate` (copying a 2000-message session)
- `seedDefaults` (24 settings rows on first launch)

| Operation                     | Before  | After  |
| ----------------------------- | ------- | ------ |
| 1000 inserts, autocommit      | 47.3 ms | —      |
| 1000 inserts, one transaction | —       | 6.6 ms |

Factor: **~7×** for bulk inserts. `duplicateSessionMs` in the benchmark covers the
end-to-end copy of 2000 messages (~75-115 ms including reads and re-inserts).

## 3. SQLite: connection tuning + indexes

`PRAGMA synchronous=NORMAL` (WAL keeps the database consistent across application
crashes), `temp_store=MEMORY`, a 32 MB page cache and a 256 MB mmap window are set once at
open. Indexes added for the queries the agent loop and UI actually run:

| Index                                 | Query it serves                           |
| ------------------------------------- | ----------------------------------------- |
| `idx_messages_status`                 | `failInterruptedMessages` (status scan)   |
| `idx_tool_calls_session_created`      | `toolCallsList({ sessionId })`            |
| `idx_file_changes_session_created`    | `fileChangesList({ sessionId })`          |
| `idx_usage_session`, `idx_usage_task` | `sessionStats`, per-task token accounting |

## 4. Workspace: cached file discovery

`repo_map`, `code_tree`, `symbol_search` and `find_references` all start by walking the
tree. `Workspace.listFilePaths` now memoises the walk for 750 ms and invalidates on every
in-process mutation (`writeFile`, `createDir`, `rename`, `remove`) and whenever the
recursive file watcher reports a change (`WorkspaceWatcher` → `WorkspaceManager.invalidate`).

| Scenario                            | Before  | After   |
| ----------------------------------- | ------- | ------- |
| 20 consecutive listings, 1000 files | ~150 ms | 0.32 ms |

Directory entries are also sorted with a plain code-unit comparison instead of
`localeCompare`, which removes one Intl call per entry during deep walks.

## 5. Workspace: per-file analysis cache (superseded by §8)

First iteration of this work added an in-memory per-workspace analysis LRU
(`{lines, imports, importCount, symbols}`, validated by `mtimeMs`/`ctimeMs`/`inode`/`size` plus a
1.5 s trust window). It made repeat calls ~20-30× faster but lost everything on restart and kept
facts only in the main process. It has since been replaced by the persistent `ProjectIndex`
described in §8, which keeps the same validation rules and adds SQLite persistence; the numbers
in §8 supersede the ones measured here.

## 6. `sanitizeUtf8` fast path

`sanitizeUtf8` ran a per-byte JS decode loop over every string written to the database
(titles, prompts, reasoning, paths, skills, memory). A JavaScript string can only become
invalid UTF-8 through an unpaired surrogate, so a single native regex test now short-circuits
the whole walk:

| Payload                 | Before  | After  |
| ----------------------- | ------- | ------ |
| 10 KB ASCII × 200       | 83.1 ms | 0.3 ms |
| 9.7 KB Vietnamese × 200 | 85.0 ms | 5.6 ms |

Factor: **~280×** for ASCII, **~15×** for Vietnamese text. Behaviour for lone surrogates and
buffer input is unchanged (`packages/core/src/test/base.test.ts`).

## 7. Case-insensitive code search

`searchCode` lowercased every line before matching, allocating a copy of each line. It now
lowercases the file once and splits it, falling back to the old per-line path if lowercasing
changes string length (Unicode edge cases). Roughly 1.2× on the synthetic benchmark, more on
files with long lines; the dominant per-file cost (read + scan) is unchanged.

## 8. Persistent project index (new capability)

`repo_map`, `symbol_search` and `code_tree` used to walk the tree and re-read/re-parse every
source file on each call. They now read a shared `ProjectIndex`
(`packages/core/src/search-index.ts`) that holds per-file facts:

```ts
{ path, language, size, mtimeMs, ctimeMs, inode, lines, importCount, imports[], symbols[] }
```

The index is two-tiered:

- **in memory** — a `Map` per workspace, refreshed on demand with a 1 s TTL and invalidated
  immediately when the workspace epoch changes (any in-process write/rename/remove, or a
  recursive-watcher batch);
- **in SQLite** — the (previously unused) `file_index` table, extended with `ctime_ms`,
  `inode`, `lines`, `import_count`, `imports_json`, `symbols_json`. A sync compares `size`,
  `inode`, `mtime` and `ctime` per file and only re-parses files that actually changed;
  inserts/updates/deletes go through one transaction.

Because state survives restarts, the first `repo_map` after launching the app no longer parses
anything for unchanged files — it loads rows from SQLite and spends one `stat` per file.

| Scenario (1000-file workspace, `repo_map maxFiles=600`) | Time    |
| ------------------------------------------------------- | ------- |
| First call, empty index (cold)                          | ~131 ms |
| Second call in the same turn (warm)                     | 0.55 ms |
| First call after restart (rows loaded from SQLite)      | ~32 ms  |
| `symbol_search` warm                                    | ~1.9 ms |

Factor: **~238×** for repeated calls, **~4×** for the first call after a restart. Edits stay
cheap too: only the changed file is re-parsed (see `stats().parsed` in the tests).

## 9. `readFileSync`: one stat, one read, zero copies (deep round)

`readFileSync` (every file read in the core: tools, search, index, instructions) used to do
`existsSync` + `statSync` (two syscalls), then read in 64 KB chunks with a copy per chunk, then
`Buffer.concat` (another copy) before `toString`. It now stats once (inside the existing
try/catch), and files up to 512 KB — the common case for source files — are read with a single
`readSync` into one buffer and decoded via `subarray(0, got)` with no intermediate copies. Larger
files keep the chunked loop. This is most visible on cold, read-heavy paths:

| Scenario (1000-file workspace)       | Before  | After   |
| ------------------------------------ | ------- | ------- |
| `repo_map` first call, empty index   | ~117 ms | ~102 ms |
| `search_code` (see §10 for the rest) | —       | —       |

## 10. `search_code`: whole-file `indexOf` instead of per-line loops

The case-insensitive path lowercased the file, split it into lines (two full allocations) and ran
`indexOf` per line. It now lowercases once, locates every hit with `indexOf` over the whole text,
and computes line/column only for actual hits (newline walk + `lastIndexOf`). Files with no hit
are never split into lines at all, and the per-file size pre-check was folded into the read
(one stat per file instead of two). Regex mode, empty needles and Unicode length-change fallbacks
keep the legacy per-line semantics.

| Scenario (1000 files, 2 hits) | Before | After  |
| ----------------------------- | ------ | ------ |
| `search_code`                 | ~57 ms | ~45 ms |

Factor: **~1.25×**; the remaining cost is syscall-bound (open/read/close per file).

## 11. SQLite: `INSERT ... RETURNING` for create-then-read paths

`messageCreate`, `sessionCreate`, `taskCreate` and `toolCallCreate` each ran an `INSERT` followed
by a separate `SELECT` read-back (two compiled statements, two steps). They now use a single
`INSERT ... RETURNING <columns>` mapped through the existing row mappers. The agent loop persists
messages, tool calls and usage on every iteration, so this halves the statement count on the
hottest write path. In the autocommit micro-benchmark the per-row cost is unchanged (~95 µs,
commit-dominated); the win is one less statement per create under WAL.

## 12. Allocation and syscall cuts (deep round)

- `globMatch` returns plain equality for wildcard-free patterns (most gitignore lines) and only
  allocates the memo map when a `*`/`?` is actually present.
- `Workspace` compiles `.gitignore` patterns once (negation flag, trailing-slash strip, nested
  `**/` form) instead of re-deriving them per file per walk.
- `Workspace.readFile` and `Workspace.stat` use a single `statSync` for existence, type, size and
  mtime (was 3–4 stats per call); `tree()` sorts with code-unit comparison like `walkFiles`.
- `ProjectIndex.snapshot()` caches the sorted array and rebuilds it only when the file set
  changes — `repo_map`/`symbol_search`/`code_tree` no longer re-sort 20k entries per call.
- `AgentRuntime.filterTools` clones and trims each tool's parameter schema once per registry
  instead of once per LLM turn (54 tools × structuredClone removed from the hot loop).
- Renderer: `agent.usage` invalidations of `session-stats` are coalesced into one refetch per
  500 ms window (was one refetch per LLM call).

## 13. Speed round: bulk copy in SQL, path/content caches, batched commits

- **`sessionDuplicate` in one SQL statement.** The copy of a 2000-message session looped in JS:
  `messageList` (parse every row) → per-message `messageCreate` (stringify + uuid + insert). It is
  now a single `INSERT INTO messages SELECT lower(hex(randomblob(16))), …` — no JS round-trip, no
  JSON re-serialization, no per-row uuid, order preserved via rowid.

  | Scenario                      | Before | After  |
  | ----------------------------- | ------ | ------ |
  | Duplicate session (2000 msgs) | ~96 ms | ~13 ms |

  Factor: **~7×**.

- **`canonicalPath` LRU per workspace** (4096 entries, cleared on invalidation): repeated
  `resolve()` calls in a tool sequence skip the `realpath` syscall.
- **Mtime-validated content cache for `search_code`** (256 files / 16 MB, cleared on
  invalidation): the second and later searches in one agent turn cost one `stat` per file instead
  of open/read/close; `readFileSync` accepts a `knownSize` so the cache path stats exactly once.
- **SQLite tuning**: `wal_autocheckpoint=4000` (fewer checkpoints during write bursts) and
  `cache_size` raised to 64 MB.
- **Agent loop commits once per iteration**: the assistant `messageUpdate` + `usageInsert` pair
  runs inside one `store.transaction()` instead of two autocommits; events stay outside.

## 14. Renderer: editor typing/scroll optimizations

`CodeEditor` (custom textarea overlay + highlighted `<pre>` + minimap) used to re-split and
re-tokenize the whole buffer on every keystroke and re-render React on every scroll event:

- **Single split per edit** — `lines` is computed once per value change and reused by line
  numbers, indent guides, minimap and go-to-line (was 3–4 `split("\n")` per render).
- **Large-file highlight guard** — files over 200 KB skip tokenization and render escaped plain
  text, keeping typing responsive; the textarea remains fully editable.
- **rAF-coalesced scroll state** — DOM scroll sync stays immediate, but the React `setScroll`
  that drives indent guides + minimap viewport is batched to one update per frame (was one
  re-render per scroll event).
- **Debounced, sampled minimap** — redraw is scheduled via `requestAnimationFrame` and files with
  more than 2000 lines are sampled, so the canvas does not issue thousands of `fillRect` calls per
  keystroke.
- `textarea` gained an `aria-label`; the pending scroll rAF is cancelled on unmount.

## Guard rails

- `packages/core/src/test/tools_io.test.ts` — search hits keep line/column accuracy, and
  caches are invalidated when a file is written.
- `packages/core/src/test/search_index.test.ts` — index facts, incremental updates on edit and
  delete, persistence across a restart, shared instance per project, migration idempotency.
- `packages/core/src/test/base.test.ts` — `sanitizeUtf8` fast path preserves valid text and
  still replaces lone surrogates.
- `scripts/bench-performance.mjs` — reproducible numbers for every factor in this document.
