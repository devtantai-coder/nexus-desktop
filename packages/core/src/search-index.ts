/**
 * Persistent project index: derived per-file facts (line counts, imports, symbols) that survive
 * restarts and are updated incrementally.
 *
 * Tools such as `repo_map`, `symbol_search` and `code_tree` previously re-walked the tree and
 * re-read every source file on each call. The index keeps the parsed facts in memory and in the
 * `file_index` table, so a repeat call costs one stat per file and no parsing at all — and a call
 * after a restart costs no file reads for unchanged files.
 */
import { statSync } from "node:fs";
import { extname } from "node:path";

import type { Store } from "./store.ts";
import {
  isProbablyBinary,
  isTextExtension,
  languageForPath,
  pathJoin,
  readFileSync,
  split,
  startsWith,
  toLower,
  trim,
} from "./util.ts";
import type { Workspace } from "./workspace.ts";

export interface IndexedSymbol {
  name: string;
  kind: string;
  line: number;
}

export interface IndexedFile {
  path: string;
  language: string;
  size: number;
  mtimeMs: number;
  ctimeMs: number;
  inode: number;
  lines: number;
  imports: string[];
  importCount: number;
  symbols: IndexedSymbol[];
}

export interface IndexStats {
  /** Files currently in the index. */
  files: number;
  /** Files re-parsed in the last sync. */
  parsed: number;
  /** Files whose cached facts were reused in the last sync. */
  reused: number;
  /** Files dropped from the index in the last sync. */
  removed: number;
  lastSyncMs: number;
}

type SymbolPatternList = Array<[RegExp, string]>;

const SYMBOL_PATTERNS: Record<string, SymbolPatternList> = {
  ts: [
    [
      /^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(?:async\s+)?function\s+([A-Za-z_$][\w$]*)/,
      "function",
    ],
    [/^\s*(?:export\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)/, "class"],
    [/^\s*(?:export\s+)?interface\s+([A-Za-z_$][\w$]*)/, "interface"],
    [/^\s*(?:export\s+)?type\s+([A-Za-z_$][\w$]*)\s*=/, "type"],
    [/^\s*(?:export\s+)?enum\s+([A-Za-z_$][\w$]*)/, "enum"],
    [
      /^\s*(?:export\s+)?const\s+([A-Za-z_$][\w$]*)\s*=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*=>/,
      "function",
    ],
    [
      /^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=/,
      "variable",
    ],
  ],
  py: [
    [/^\s*(?:async\s+)?def\s+(\w+)/, "function"],
    [/^\s*class\s+(\w+)/, "class"],
  ],
  go: [
    [/^\s*func\s+(?:\([^)]*\)\s*)?(\w+)/, "function"],
    [/^\s*type\s+(\w+)/, "type"],
  ],
  rs: [
    [/^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)/, "function"],
    [/^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+(\w+)/, "struct"],
    [/^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+(\w+)/, "enum"],
    [/^\s*(?:pub(?:\([^)]*\))?\s+)?trait\s+(\w+)/, "trait"],
  ],
  cpp: [
    [/^\s*(?:class|struct|enum(?:\s+class)?)\s+(\w+)/, "type"],
    [
      /^\s*(?:[\w:<>~*&]+\s+)+\**(\w+)\s*\([^;]*\)\s*(?:const)?\s*\{?/,
      "function",
    ],
  ],
  managed: [
    [
      /^\s*(?:public|private|protected|internal|static|final|abstract|open|sealed|\s)*\s*(?:class|interface|enum|struct|object)\s+(\w+)/,
      "type",
    ],
    [
      /^\s*(?:public|private|protected|internal|static|final|abstract|override|suspend|\s)+\s*(?:[\w<>[\],?]+\s+)(\w+)\s*\(/,
      "function",
    ],
  ],
  ruby: [
    [/^\s*def\s+(\w+[?!=]?)/, "function"],
    [/^\s*(?:class|module)\s+(\w+)/, "type"],
  ],
};

const BLOCKED_SYMBOL_NAMES = new Set([
  "if",
  "for",
  "while",
  "switch",
  "catch",
  "return",
  "sizeof",
  "new",
  "delete",
]);

const MAX_SYMBOLS_PER_FILE = 60;

function symbolPatternsFor(extension: string): SymbolPatternList {
  if ([".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"].includes(extension)) {
    return SYMBOL_PATTERNS["ts"] as SymbolPatternList;
  }
  if (extension === ".py") return SYMBOL_PATTERNS["py"] as SymbolPatternList;
  if (extension === ".go") return SYMBOL_PATTERNS["go"] as SymbolPatternList;
  if (extension === ".rs") return SYMBOL_PATTERNS["rs"] as SymbolPatternList;
  if (
    [".c", ".h", ".cpp", ".cc", ".cxx", ".hpp", ".hh", ".hxx"].includes(
      extension,
    )
  ) {
    return SYMBOL_PATTERNS["cpp"] as SymbolPatternList;
  }
  if ([".java", ".kt", ".cs", ".swift"].includes(extension)) {
    return SYMBOL_PATTERNS["managed"] as SymbolPatternList;
  }
  if (extension === ".rb") return SYMBOL_PATTERNS["ruby"] as SymbolPatternList;
  return [];
}

export function extractSymbols(path: string, content: string): IndexedSymbol[] {
  const patterns = symbolPatternsFor(toLower(extname(path)));
  if (patterns.length === 0) return [];
  const symbols: IndexedSymbol[] = [];
  let lineNumber = 1;
  for (const line of split(content, "\n")) {
    for (const [pattern, kind] of patterns) {
      const match = pattern.exec(line);
      if (match === null || !match[1]) continue;
      const name = match[1];
      if (BLOCKED_SYMBOL_NAMES.has(name)) continue;
      if (symbols.length >= MAX_SYMBOLS_PER_FILE) return symbols;
      symbols.push({ name, kind, line: lineNumber });
      break;
    }
    lineNumber += 1;
  }
  return symbols;
}

const countTrailingLineBreaks = (content: string): number =>
  content === "" ? 0 : content.endsWith("\n") ? 1 : 0;

/** Derives the facts the agent tools need from one file's text. */
export function analyzeFileContent(
  path: string,
  content: string,
): Omit<IndexedFile, "path" | "size" | "mtimeMs" | "ctimeMs" | "inode"> {
  const imports: string[] = [];
  let importCount = 0;
  let lines = 0;
  for (const line of split(content, "\n")) {
    lines += 1;
    const trimmed = trim(line);
    if (
      startsWith(trimmed, "import ") ||
      startsWith(trimmed, "from ") ||
      startsWith(trimmed, "#include") ||
      startsWith(trimmed, "use ") ||
      startsWith(trimmed, "require(") ||
      startsWith(trimmed, "using ")
    ) {
      importCount += 1;
      if (imports.length < 30) imports.push(trimmed.slice(0, 200));
    }
  }
  lines -= countTrailingLineBreaks(content);
  return {
    language: languageForPath(path),
    lines,
    imports,
    importCount,
    symbols: extractSymbols(path, content),
  };
}

const MAX_INDEXED_FILES = 20_000;
const MAX_INDEXED_BYTES = 512 * 1024;
/** Default freshness window: repeated tool calls inside one agent turn reuse the snapshot. */
const DEFAULT_SYNC_TTL_MS = 1000;

export class ProjectIndex {
  private readonly files = new Map<string, IndexedFile>();
  private readonly store: Store;
  /** `null` for ad-hoc workspaces without a persisted project row (memory-only index). */
  private readonly projectId: string | null;
  private readonly workspace: Workspace;
  private loaded = false;
  private syncedAt = 0;
  private epoch = -1;
  /** Cached sorted view; rebuilt only when the file set changes (callers only iterate). */
  private sorted: IndexedFile[] | null = null;
  private stats: IndexStats = {
    files: 0,
    parsed: 0,
    reused: 0,
    removed: 0,
    lastSyncMs: 0,
  };

  constructor(store: Store, projectId: string | null, workspace: Workspace) {
    this.store = store;
    this.projectId = projectId;
    this.workspace = workspace;
  }

  /** Snapshot of the indexed files (sorted by path), refreshing stale entries first. */
  snapshot(options: { ttlMs?: number; force?: boolean } = {}): IndexedFile[] {
    this.sync(options);
    if (this.sorted === null) {
      this.sorted = [...this.files.values()].sort((a, b) =>
        a.path < b.path ? -1 : a.path > b.path ? 1 : 0,
      );
    }
    return this.sorted;
  }

  file(path: string): IndexedFile | null {
    return this.files.get(path) ?? null;
  }

  statsSnapshot(): IndexStats {
    return { ...this.stats, files: this.files.size };
  }

  /** Loads persisted rows, then reconciles them with the filesystem. Cheap when nothing changed. */
  sync(options: { ttlMs?: number; force?: boolean } = {}): void {
    const started = Date.now();
    const ttlMs = options.ttlMs ?? DEFAULT_SYNC_TTL_MS;
    const epoch = this.workspace.cacheEpoch;
    if (
      options.force !== true &&
      this.syncedAt > 0 &&
      this.epoch === epoch &&
      started - this.syncedAt < ttlMs
    ) {
      return;
    }
    if (!this.loaded) this.loadFromStore();

    const paths = this.workspace.listFilePaths(MAX_INDEXED_FILES);
    const seen = new Set<string>();
    const upserts: IndexedFile[] = [];
    let parsed = 0;
    let reused = 0;

    for (const relativePath of paths) {
      if (!isTextExtension(relativePath)) continue;
      let metadata;
      try {
        metadata = statSync(pathJoin(this.workspace.rootPath, relativePath));
      } catch {
        continue;
      }
      if (!metadata.isFile() || metadata.size > MAX_INDEXED_BYTES) continue;
      seen.add(relativePath);
      const existing = this.files.get(relativePath);
      // Node reports sub-millisecond mtime/ctime, so compare with a small tolerance rather than
      // equality: exact compares would re-parse every file on each sync.
      if (
        existing !== undefined &&
        existing.size === metadata.size &&
        existing.inode === Number(metadata.ino) &&
        Math.abs(existing.mtimeMs - metadata.mtimeMs) < 0.5 &&
        Math.abs(existing.ctimeMs - metadata.ctimeMs) < 0.5
      ) {
        reused += 1;
        continue;
      }
      const entry = this.parseFile(relativePath, metadata);
      if (entry === null) continue;
      this.files.set(relativePath, entry);
      upserts.push(entry);
      parsed += 1;
    }

    const removals: string[] = [];
    for (const path of this.files.keys()) {
      if (seen.has(path)) continue;
      this.files.delete(path);
      removals.push(path);
    }

    if (upserts.length > 0 || removals.length > 0) {
      if (this.projectId !== null)
        this.store.fileIndexSync(this.projectId, upserts, removals);
      this.sorted = null;
    }
    this.stats = {
      files: this.files.size,
      parsed,
      reused,
      removed: removals.length,
      lastSyncMs: Date.now() - started,
    };
    this.syncedAt = Date.now();
    this.epoch = epoch;
  }

  private parseFile(
    relativePath: string,
    metadata: {
      size: number;
      mtimeMs: number;
      ctimeMs: number;
      ino: number | bigint;
    },
  ): IndexedFile | null {
    const content = readFileSync(
      pathJoin(this.workspace.rootPath, relativePath),
      MAX_INDEXED_BYTES,
    );
    if (isProbablyBinary(content)) return null;
    const facts = analyzeFileContent(relativePath, content);
    return {
      path: relativePath,
      size: metadata.size,
      mtimeMs: metadata.mtimeMs,
      ctimeMs: metadata.ctimeMs,
      inode: Number(metadata.ino),
      ...facts,
    };
  }

  private loadFromStore(): void {
    this.loaded = true;
    this.sorted = null;
    if (this.projectId === null) return;
    const rows = this.store.fileIndexLoad(this.projectId);
    for (const row of rows) {
      const path = typeof row["path"] === "string" ? row["path"] : "";
      if (path === "") continue;
      const entry = rowToIndexedFile(row);
      if (entry !== null) this.files.set(path, entry);
    }
  }
}

function rowToIndexedFile(row: Record<string, unknown>): IndexedFile | null {
  const path = typeof row["path"] === "string" ? row["path"] : "";
  if (path === "") return null;
  const symbols = parseJsonArray(row["symbols_json"]);
  const imports = parseJsonArray(row["imports_json"]);
  return {
    path,
    language:
      typeof row["language"] === "string"
        ? row["language"]
        : languageForPath(path),
    size: Number(row["size"] ?? 0),
    mtimeMs: Number(row["mtime_ms"] ?? 0),
    ctimeMs: Number(row["ctime_ms"] ?? 0),
    inode: Number(row["inode"] ?? 0),
    lines: Number(row["lines"] ?? 0),
    imports: imports.filter(
      (entry): entry is string => typeof entry === "string",
    ),
    importCount: Number(row["import_count"] ?? imports.length),
    symbols: symbols.filter(
      (entry): entry is IndexedSymbol =>
        entry !== null &&
        typeof entry === "object" &&
        typeof (entry as IndexedSymbol).name === "string",
    ),
  };
}

function parseJsonArray(value: unknown): unknown[] {
  if (typeof value !== "string" || value === "") return [];
  try {
    const parsed = JSON.parse(value);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

const indexes = new WeakMap<Workspace, Map<string, ProjectIndex>>();

/** Shared index for one (workspace, project) pair; tools call this instead of re-reading files. */
export function projectIndexFor(
  store: Store,
  projectId: string,
  workspace: Workspace,
): ProjectIndex {
  let byProject = indexes.get(workspace);
  if (byProject === undefined) {
    byProject = new Map();
    indexes.set(workspace, byProject);
  }
  const persisted = projectId === "" ? null : projectId;
  const key = persisted ?? `root:${workspace.rootPath}`;
  const existing = byProject.get(key);
  if (existing !== undefined) return existing;
  const created = new ProjectIndex(store, persisted, workspace);
  byProject.set(key, created);
  return created;
}
