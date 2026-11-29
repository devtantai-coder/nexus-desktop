import {
  existsSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
} from "node:fs";
import {
  relative as nodeRelative,
  resolve as nodeResolve,
  sep,
} from "node:path";

import { NexusError } from "./errors.ts";
import type { JsonValue } from "./types.ts";
import {
  basename,
  dirname,
  endsWith,
  ensureDirectory,
  fileExists,
  fileSize,
  globMatch,
  isDirectory,
  isIgnoredName,
  isProbablyBinary,
  isTextExtension,
  languageForPath,
  pathJoin,
  readFileSync,
  split,
  startsWith,
  toLower,
  toPosix,
  trim,
  utf8Prefix,
  writeFileAtomic,
} from "./util.ts";

const MAX_READ_BYTES = 1024 * 1024;
const MAX_WRITE_BYTES = 8 * 1024 * 1024;
const MAX_TREE_ENTRIES = 20_000;

export interface ReadResult {
  content: string;
  language: string;
  size: number;
  truncated: boolean;
  mtimeMs: number;
}

export interface WriteResult {
  path: string;
  size: number;
  created: boolean;
  before?: string;
}

function sanitizeRelative(input: string): string {
  const value = toPosix(trim(input));
  if (value === "" || value === ".") return "";
  if (value.startsWith("/")) {
    throw new NexusError(
      "E_PERMISSION",
      `Absolute paths are not allowed: ${input}`,
    );
  }
  const parts: string[] = [];
  for (const part of split(value, "/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") {
      throw new NexusError(
        "E_PERMISSION",
        `Path traversal is not allowed: ${input}. Use a workspace-relative path without '..'.`,
      );
    }
    parts.push(part);
  }
  return parts.join("/");
}

const stripLeadingSlash = (value: string): string => value.replace(/^\/+/, "");

const insideRoot = (root: string, candidate: string): boolean =>
  candidate === root || startsWith(candidate, `${root}/`);

function nodeFor(
  absolute: string,
  relative: string,
): Record<string, JsonValue> {
  const directory = isDirectory(absolute);
  const node: Record<string, JsonValue> = {
    name: relative === "" ? "." : basename(relative),
    path: relative,
    type: directory ? "directory" : "file",
  };
  if (!directory) {
    node["size"] = fileSize(absolute);
    node["language"] = languageForPath(relative);
  }
  return node;
}

function canonicalPath(path: string): string {
  // weakly_canonical tương đương: nếu có phần path tồn tại, thực thi realpath cho phần đó.
  try {
    return toPosix(realpathSync.native(path));
  } catch {
    try {
      // Walk up tới phần tồn tại rồi realpath… đơn giản hoá: resolve thủ công
      const absolute = nodeResolve(path);
      let current = absolute;
      const tail: string[] = [];
      while (!existsSync(current)) {
        const parent = dirname(current);
        if (parent === current) break;
        tail.unshift(basename(current));
        current = parent;
      }
      try {
        const root = realpathSync.native(current);
        return tail.length > 0
          ? toPosix(`${toPosix(root)}/${tail.join("/")}`)
          : toPosix(root);
      } catch {
        return toPosix(absolute);
      }
    } catch {
      return toPosix(nodeResolve(path));
    }
  }
}

function isRepositoryRoot(candidate: string): boolean {
  const has = (marker: string): boolean =>
    existsSync(pathJoin(candidate, marker));
  if (
    has(".git") ||
    has(".hg") ||
    has("pnpm-workspace.yaml") ||
    has("lerna.json")
  )
    return true;
  if (!has("package.json")) return false;
  const content = readFileSync(pathJoin(candidate, "package.json"), 256 * 1024);
  return content.includes('"workspaces"');
}

export function widenToRepository(start: string): string {
  let current = nodeResolve(start);
  const home = process.env.HOME ?? "/";
  let best = current;
  for (;;) {
    if (isRepositoryRoot(current)) best = current;
    const parent = dirname(current);
    if (parent === current || current === home) break;
    current = parent;
  }
  return toPosix(best);
}

interface CompiledIgnorePattern {
  negated: boolean;
  pattern: string;
  /** Precomputed nested form of the pattern, or "" when not applicable. */
  nested: string;
}

export class Workspace {
  private readonly root: string;
  private ignorePatterns: CompiledIgnorePattern[] = [];
  private readonly ignoreCache = new Map<string, boolean>();
  /** resolved realpath cache: the same paths are resolved by every tool call. */
  private readonly canonicalCache = new Map<string, string>();
  /** Mtime-validated content cache so repeated search_code calls in one turn skip disk reads. */
  private readonly contentCache = new Map<
    string,
    { mtimeMs: number; size: number; content: string }
  >();
  private contentCacheChars = 0;
  /** Short-lived file discovery cache: repeated tool calls in one agent turn avoid re-walking. */
  private fileListCache: {
    limit: number;
    expiresAt: number;
    paths: string[];
  } | null = null;
  /** Bumped whenever the filesystem may have changed, so derived caches can skip re-statting. */
  private epoch = 0;

  constructor(rootPath: string) {
    const absolute = canonicalPath(rootPath);
    if (!isDirectory(absolute))
      throw new NexusError("E_FS", `Not a directory: ${rootPath}`);
    this.root = absolute;
    this.loadIgnorePatterns();
  }

  get rootPath(): string {
    return this.root;
  }

  /** Drops discovery caches; called by workspace mutations and by the file watcher. */
  invalidateCaches(): void {
    this.epoch += 1;
    this.fileListCache = null;
    this.ignoreCache.clear();
    this.canonicalCache.clear();
    this.contentCache.clear();
    this.contentCacheChars = 0;
  }

  /** Memoised realpath; cleared whenever the workspace may have changed. */
  private canonical(path: string): string {
    const cached = this.canonicalCache.get(path);
    if (cached !== undefined) return cached;
    const resolved = canonicalPath(path);
    if (this.canonicalCache.size >= 4096) this.canonicalCache.clear();
    this.canonicalCache.set(path, resolved);
    return resolved;
  }

  /** Monotonic counter of the last cache invalidation (watcher + in-process mutations). */
  get cacheEpoch(): number {
    return this.epoch;
  }

  private loadIgnorePatterns(): void {
    const content = readFileSync(pathJoin(this.root, ".gitignore"), 256 * 1024);
    for (const raw of split(content, "\n")) {
      const line = trim(raw);
      if (line === "" || line.startsWith("#")) continue;
      // Giữ cả pattern phủ định ('!') để isIgnored đánh giá theo thứ tự gốc.
      const negated = line.startsWith("!");
      let pattern = negated ? line.slice(1) : line;
      if (endsWith(pattern, "/")) pattern = pattern.slice(0, -1);
      pattern = stripLeadingSlash(pattern);
      if (pattern === "") continue;
      this.ignorePatterns.push({
        negated,
        pattern,
        // Chỉ pattern có '/' mới thử nhánh `**/`; giữ đúng ngữ nghĩa gitignore cũ.
        nested: pattern.includes("/") ? `**/${pattern}` : "",
      });
    }
  }

  isIgnored(relativePath: string): boolean {
    if (relativePath === "") return false;
    const cached = this.ignoreCache.get(relativePath);
    if (cached !== undefined) return cached;
    let ignored = false;
    for (const part of split(relativePath, "/")) {
      if (isIgnoredName(part)) {
        ignored = true;
        break;
      }
    }
    if (!ignored) {
      const name = basename(relativePath);
      for (const entry of this.ignorePatterns) {
        const pattern = entry.pattern;
        if (
          globMatch(pattern, relativePath) ||
          globMatch(pattern, name) ||
          (entry.nested !== "" && globMatch(entry.nested, relativePath))
        ) {
          // Gitignore: pattern sau cùng thắng; '!' đưa file trở lại danh sách.
          ignored = !entry.negated;
        }
      }
    }
    if (this.ignoreCache.size >= 8192) this.ignoreCache.clear();
    this.ignoreCache.set(relativePath, ignored);
    return ignored;
  }

  /** Trả {absolute, relative}; ném E_PERMISSION khi thoát khỏi root. */
  resolve(relativePath: string): [string, string] {
    const value = toPosix(trim(relativePath));
    if (value && value.startsWith("/")) {
      const absolute = this.canonical(value);
      if (!insideRoot(this.root, absolute)) {
        throw new NexusError(
          "E_PERMISSION",
          `Path escapes the workspace (${this.root}): ${relativePath}. Use a path inside the workspace root.`,
        );
      }
      const relative =
        absolute === this.root
          ? ""
          : toPosix(nodeRelative(this.root, absolute).split(sep).join("/"));
      return [absolute, relative];
    }
    const clean = sanitizeRelative(value);
    const candidate = clean === "" ? this.root : `${this.root}/${clean}`;
    const absolute = this.canonical(candidate);
    if (!insideRoot(this.root, absolute)) {
      throw new NexusError(
        "E_PERMISSION",
        `Path escapes the workspace (${this.root}): ${relativePath}. Use a path inside the workspace root.`,
      );
    }
    let relative = clean;
    if (absolute !== this.root) {
      const rel = nodeRelative(this.root, absolute).split(sep).join("/");
      relative = toPosix(rel);
      if (relative === "") relative = clean;
    }
    return [absolute, relative];
  }

  readFile(relativePath: string): ReadResult {
    const [absolute, relative] = this.resolve(relativePath);
    // One stat for existence, file-ness, size and mtime (was four syscalls).
    let metadata: import("node:fs").Stats;
    try {
      metadata = statSync(absolute);
    } catch {
      throw new NexusError("E_FS", `Cannot read ${relative}: not found`);
    }
    if (!metadata.isFile())
      throw new NexusError("E_FS", `Cannot read ${relative}: not found`);
    const size = metadata.size;
    const limit = Math.min(size, MAX_READ_BYTES);
    const content = readFileSync(absolute, limit);
    if (isProbablyBinary(content)) {
      throw new NexusError("E_FS", `Refusing to read binary file: ${relative}`);
    }
    return {
      content,
      language: languageForPath(relative),
      size,
      truncated: size > limit,
      mtimeMs: metadata.mtimeMs,
    };
  }

  writeFile(
    relativePath: string,
    content: string,
    readBefore = true,
  ): WriteResult {
    const bytes = Buffer.byteLength(content, "utf8");
    if (bytes > MAX_WRITE_BYTES) {
      throw new NexusError(
        "E_FS",
        "File exceeds the write limit (8388608 bytes)",
      );
    }
    const [absolute, relative] = this.resolve(relativePath);
    if (relative === "")
      throw new NexusError(
        "E_PERMISSION",
        "Refusing to overwrite the workspace root",
      );
    if (this.isIgnored(relative)) {
      throw new NexusError(
        "E_PERMISSION",
        `Path is ignored by workspace rules: ${relative}`,
      );
    }
    const result: WriteResult = { path: relative, size: bytes, created: false };
    if (readBefore && fileExists(absolute)) {
      const before = readFileSync(absolute, MAX_WRITE_BYTES);
      if (!isProbablyBinary(before)) result.before = before;
      result.created = false;
    } else {
      result.created = !fileExists(absolute);
    }
    if (!writeFileAtomic(absolute, content)) {
      throw new NexusError("E_FS", `Failed to write ${relative}`);
    }
    this.invalidateCaches();
    return result;
  }

  createFile(relativePath: string, content = ""): Record<string, JsonValue> {
    const result = this.writeFile(relativePath, content, false);
    return {
      name: basename(result.path),
      path: result.path,
      type: "file",
      size: result.size,
      language: languageForPath(result.path),
    };
  }

  createDir(relativePath: string): Record<string, JsonValue> {
    const [absolute, relative] = this.resolve(relativePath);
    if (relative === "")
      throw new NexusError("E_VALIDATION", "A directory name is required");
    if (this.isIgnored(relative)) {
      throw new NexusError(
        "E_PERMISSION",
        `Path is ignored by workspace rules: ${relative}`,
      );
    }
    if (!ensureDirectory(absolute)) {
      throw new NexusError("E_FS", `Failed to create directory ${relative}`);
    }
    this.invalidateCaches();
    return { name: basename(relative), path: relative, type: "directory" };
  }

  rename(from: string, to: string): Record<string, JsonValue> {
    const source = this.resolve(from);
    const target = this.resolve(to);
    if (target[1] === "")
      throw new NexusError(
        "E_PERMISSION",
        "Refusing to overwrite the workspace root",
      );
    if (this.isIgnored(target[1])) {
      throw new NexusError(
        "E_PERMISSION",
        `Path is ignored by workspace rules: ${target[1]}`,
      );
    }
    ensureDirectory(dirname(target[0]));
    try {
      renameSync(source[0], target[0]);
    } catch (error) {
      throw new NexusError(
        "E_FS",
        `Failed to rename ${source[1]} → ${target[1]}: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
    this.invalidateCaches();
    return nodeFor(target[0], target[1]);
  }

  remove(relativePath: string): void {
    const [absolute, relative] = this.resolve(relativePath);
    if (relative === "")
      throw new NexusError(
        "E_PERMISSION",
        "Refusing to delete the workspace root",
      );
    if (this.isIgnored(relative)) {
      throw new NexusError(
        "E_PERMISSION",
        `Path is ignored by workspace rules: ${relative}`,
      );
    }
    try {
      rmSync(absolute, { recursive: true, force: true });
    } catch (error) {
      throw new NexusError(
        "E_FS",
        `Failed to delete ${relative}: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
    this.invalidateCaches();
  }

  stat(relativePath: string): Record<string, JsonValue> {
    const [absolute, relative] = this.resolve(relativePath);
    let metadata: import("node:fs").Stats;
    try {
      metadata = statSync(absolute);
    } catch {
      throw new NexusError("E_FS", `Path not found: ${relative}`);
    }
    const directory = metadata.isDirectory();
    return {
      path: relative,
      type: directory ? "directory" : "file",
      size: directory ? 0 : metadata.size,
      mtimeMs: metadata.mtimeMs,
    };
  }

  exists(relativePath: string): boolean {
    try {
      const [absolute] = this.resolve(relativePath);
      return existsSync(absolute);
    } catch {
      return false;
    }
  }

  tree(relativePath = "", depth = 3): Record<string, JsonValue> {
    const [base, baseRelative] = this.resolve(relativePath);
    const maxDepth = Math.min(Math.max(Math.trunc(depth) || 1, 1), 12);
    let entries = 0;
    let truncated = false;

    const walk = (
      absolute: string,
      relative: string,
      level: number,
    ): Record<string, JsonValue> => {
      if (!isDirectory(absolute)) return nodeFor(absolute, relative);
      const node: Record<string, JsonValue> = {
        name: relative === "" ? "." : basename(relative),
        path: relative,
        type: "directory",
        children: [] as JsonValue[],
      };
      if (level >= maxDepth) {
        node["truncated"] = true;
        return node;
      }
      let dirents: import("node:fs").Dirent[];
      try {
        dirents = readdirSync(absolute, { withFileTypes: true });
      } catch {
        node["truncated"] = true;
        return node;
      }
      dirents.sort((a, b) => {
        const aDir = a.isDirectory();
        const bDir = b.isDirectory();
        if (aDir !== bDir) return aDir ? -1 : 1;
        return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
      });
      for (const dirent of dirents) {
        if (entries >= MAX_TREE_ENTRIES) {
          truncated = true;
          node["truncated"] = true;
          break;
        }
        if (dirent.isSymbolicLink()) continue;
        const childRel =
          relative === "" ? dirent.name : `${relative}/${dirent.name}`;
        if (this.isIgnored(childRel)) continue;
        entries += 1;
        try {
          const child = walk(
            pathJoin(absolute, dirent.name),
            childRel,
            level + 1,
          );
          (node["children"] as JsonValue[]).push(child);
        } catch {
          // bỏ qua node lỗi, giống bản C++
        }
      }
      return node;
    };

    const result = walk(base, baseRelative, 0);
    if (truncated) result["truncated"] = true;
    return result;
  }

  private walkFiles(
    base: string,
    limit: number,
    visitor: (relative: string, absolute: string) => void,
  ): void {
    const [rootAbsolute, rootRelative] = this.resolve(base);
    let visited = 0;
    const walk = (absolute: string, relative: string): void => {
      if (visited >= limit) return;
      let dirents: import("node:fs").Dirent[];
      try {
        dirents = readdirSync(absolute, { withFileTypes: true });
      } catch {
        return;
      }
      dirents.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
      for (const dirent of dirents) {
        if (visited >= limit) return;
        if (dirent.isSymbolicLink()) continue;
        const childRel =
          relative === "" ? dirent.name : `${relative}/${dirent.name}`;
        if (this.isIgnored(childRel)) continue;
        const childAbsolute = pathJoin(absolute, dirent.name);
        if (dirent.isDirectory()) {
          walk(childAbsolute, childRel);
        } else if (dirent.isFile()) {
          visitor(childRel, childAbsolute);
          visited += 1;
        }
      }
    };
    walk(rootAbsolute, rootRelative);
  }

  listFilePaths(limit = 5000): string[] {
    const cap = Math.max(1, Math.trunc(limit) || 5000);
    const now = Date.now();
    const cached = this.fileListCache;
    if (cached && cached.limit >= cap && cached.expiresAt > now)
      return cached.paths.slice(0, cap);
    const paths: string[] = [];
    this.walkFiles("", cap, (relative) => paths.push(relative));
    this.fileListCache = { limit: cap, expiresAt: now + 1500, paths };
    return paths.slice();
  }

  searchFiles(query: string, limit = 50): JsonValue[] {
    const needle = toLower(query);
    const scored: Array<{ score: number; path: string }> = [];
    this.walkFiles("", 5000, (relative) => {
      if (scored.length >= limit * 4) return;
      const lower = toLower(relative);
      const index = lower.indexOf(needle);
      if (index === -1) return;
      const name = basename(lower);
      const nameIndex = name.indexOf(needle);
      let score: number;
      if (nameIndex === 0) score = 6;
      else if (nameIndex !== -1) score = 4;
      else score = 2;
      score += Math.max(0, 3 - split(relative, "/").length * 0.2);
      scored.push({ score, path: relative });
    });
    scored.sort((a, b) => b.score - a.score);
    const result: JsonValue[] = [];
    for (const entry of scored.slice(0, Math.max(1, limit))) {
      result.push({
        path: entry.path,
        score: Math.round(entry.score * 100) / 100,
      });
    }
    return result;
  }

  /**
   * Content for code search with an mtime-validated cache (bounded: 256 files / 16 MB).
   * Returns null for missing, oversized (>512 KB) or binary files — same skip rules as before.
   */
  private searchContent(absolute: string, relative: string): string | null {
    let metadata: import("node:fs").Stats;
    try {
      metadata = statSync(absolute);
    } catch {
      return null;
    }
    if (!metadata.isFile()) return null;
    const hit = this.contentCache.get(relative);
    if (
      hit !== undefined &&
      hit.size === metadata.size &&
      hit.mtimeMs === metadata.mtimeMs
    )
      return hit.content;
    const content = readFileSync(absolute, 512 * 1024 + 1, metadata.size);
    if (content.length > 512 * 1024) return null;
    if (isProbablyBinary(content)) return null;
    if (hit !== undefined) {
      this.contentCacheChars -= hit.content.length;
    } else if (this.contentCache.size >= 256) {
      const oldest = this.contentCache.keys().next().value;
      if (oldest !== undefined) {
        const removed = this.contentCache.get(oldest);
        if (removed !== undefined)
          this.contentCacheChars -= removed.content.length;
        this.contentCache.delete(oldest);
      }
    }
    this.contentCache.set(relative, {
      mtimeMs: metadata.mtimeMs,
      size: metadata.size,
      content,
    });
    this.contentCacheChars += content.length;
    while (this.contentCacheChars > 16 * 1024 * 1024) {
      const oldest = this.contentCache.keys().next().value;
      if (oldest === undefined) break;
      const removed = this.contentCache.get(oldest);
      if (removed !== undefined)
        this.contentCacheChars -= removed.content.length;
      this.contentCache.delete(oldest);
    }
    return content;
  }

  searchCode(query: string, useRegex: boolean, limit = 60): JsonValue[] {
    let matcher: RegExp | null = null;
    let needleLower = "";
    if (useRegex) {
      try {
        matcher = new RegExp(query, "i");
      } catch {
        throw new NexusError(
          "E_VALIDATION",
          `Invalid search pattern: ${query}`,
        );
      }
    } else {
      needleLower = toLower(query);
    }
    const results: JsonValue[] = [];
    // Giữ đúng ngữ nghĩa cũ: limit <= 0 → dừng sau kết quả đầu tiên.
    const cap = Math.max(1, Math.trunc(limit));
    let done = false;
    let scanned = 0;
    // Legacy per-line scan (regex mode, empty needle, or Unicode length-change fallback).
    const scanLines = (
      relative: string,
      lines: string[],
      lowerLines: string[] | null,
    ): void => {
      for (let lineIndex = 0; lineIndex < lines.length; lineIndex += 1) {
        if (done) return;
        const line = lines[lineIndex] as string;
        let column = -1;
        if (matcher) {
          const match = matcher.exec(line);
          if (match) column = match.index + 1;
        } else {
          const haystack = lowerLines
            ? (lowerLines[lineIndex] as string)
            : toLower(line);
          const position = haystack.indexOf(needleLower);
          if (position !== -1) column = position + 1;
        }
        if (column >= 0) {
          results.push({
            path: relative,
            line: lineIndex + 1,
            column,
            preview: trim(utf8Prefix(line, 240)),
          });
          if (results.length >= cap) done = true;
        }
      }
    };
    this.walkFiles("", 5000, (relative, absolute) => {
      if (done) return;
      if (!isTextExtension(relative)) return;
      scanned += 1;
      if (scanned > 5000) return;
      // One stat per file (cache-validated); cached content makes repeat searches
      // in the same turn cost a stat instead of open/read/close.
      const content = this.searchContent(absolute, relative);
      if (content === null) return;
      if (matcher || needleLower === "") {
        scanLines(relative, content.split("\n"), null);
        return;
      }
      // Fast path: lowercase the whole file once and locate every hit with indexOf.
      // Files without a hit are never split into lines — the dominant cost (read +
      // scan) drops to one toLowerCase + one indexOf per file.
      const lower = content.toLowerCase();
      if (lower.length !== content.length) {
        // Unicode lowercasing changed the length: columns would drift, use per-line.
        scanLines(relative, content.split("\n"), lower.split("\n"));
        return;
      }
      let line = 1;
      let lineStart = 0;
      let from = 0;
      for (;;) {
        const position = lower.indexOf(needleLower, from);
        if (position === -1) break;
        let newline = content.indexOf("\n", lineStart);
        while (newline !== -1 && newline < position) {
          line += 1;
          lineStart = newline + 1;
          newline = content.indexOf("\n", lineStart);
        }
        let lineEnd = content.indexOf("\n", position);
        if (lineEnd === -1) lineEnd = content.length;
        results.push({
          path: relative,
          line,
          column: position - lineStart + 1,
          preview: trim(utf8Prefix(content.slice(lineStart, lineEnd), 240)),
        });
        if (results.length >= cap) {
          done = true;
          break;
        }
        // Ngữ nghĩa cũ: chỉ hit ĐẦU TIÊN mỗi dòng — nhảy qua hết dòng này.
        from = lineEnd + 1;
      }
    });
    return results;
  }
}

export class WorkspaceManager {
  private readonly workspaces = new Map<string, Workspace>();

  ensure(projectId: string, root: string): Workspace {
    const canonical = canonicalPath(root);
    const widened = widenToRepository(canonical);
    const normalized = canonicalPath(widened);
    const existing = this.workspaces.get(projectId);
    if (existing && existing.rootPath === normalized) return existing;
    this.workspaces.delete(projectId);
    const workspace = new Workspace(widened);
    this.workspaces.set(projectId, workspace);
    return workspace;
  }

  get(projectId: string): Workspace {
    const workspace = this.workspaces.get(projectId);
    if (!workspace) {
      throw new NexusError(
        "E_FS",
        `Workspace for project ${projectId} is not open`,
      );
    }
    return workspace;
  }

  has(projectId: string): boolean {
    return this.workspaces.has(projectId);
  }

  rootOf(projectId: string): string {
    return this.get(projectId).rootPath;
  }

  /** Clears discovery caches for one workspace after the watcher observed changes. */
  invalidate(projectId: string): void {
    this.workspaces.get(projectId)?.invalidateCaches();
  }

  close(projectId: string): void {
    this.workspaces.delete(projectId);
  }

  closeAll(): void {
    this.workspaces.clear();
  }
}
