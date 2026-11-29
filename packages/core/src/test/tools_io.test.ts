import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { Store } from "../store.ts";
import { Workspace } from "../workspace.ts";
import { ToolRegistry } from "../tools.ts";
import type { ToolContext } from "../tools.ts";
import { writeFileAtomic, ensureDirectory } from "../util.ts";

let tempDir = "";
let store: Store;
let workspace: Workspace;

const context = (): ToolContext => ({
  store,
  workspace,
  git: null,
  processes: null,
  sessionId: "",
  taskId: "",
  projectId: "",
  mcp: null,
  changes: [],
});

before(() => {
  tempDir = mkdtempSync(join(tmpdir(), "nexus-tools-test-"));
  ensureDirectory(join(tempDir, "src"));
  writeFileAtomic(
    join(tempDir, "src/service.ts"),
    "import { x } from './x'\nexport interface Payload { id: string }\nexport class UserService {\n  run(input: Payload) { return input }\n}\nexport function createService() { return new UserService() }\n",
  );
  writeFileAtomic(join(tempDir, "README.md"), "# demo\n");
  store = new Store(join(tempDir, "nexus.db"));
  store.migrate();
  workspace = new Workspace(tempDir);
});

after(() => {
  store.close();
  rmSync(tempDir, { recursive: true, force: true });
});

describe("deep tools", () => {
  it("repo_map tìm tối thiểu 3 symbols", async () => {
    const registry = ToolRegistry.standard();
    const map = (await registry.execute("repo_map", {}, context())) as {
      totalSymbols: number;
      files: unknown[];
    };
    assert.ok(
      map.totalSymbols >= 3,
      `expected >= 3 symbols, got ${map.totalSymbols}`,
    );
  });

  it("symbol_search tìm UserService", async () => {
    const registry = ToolRegistry.standard();
    const result = (await registry.execute(
      "symbol_search",
      { query: "Service" },
      context(),
    )) as {
      symbols: unknown[];
    };
    assert.ok(result.symbols.length >= 1);
  });

  it("search_code giữ khớp không phân biệt hoa thường và trả đúng số dòng", () => {
    const hits = workspace.searchCode("USERSERVICE", false, 10) as Array<{
      path: string;
      line: number;
      column: number;
    }>;
    const hit = hits.find((entry) => entry.path === "src/service.ts");
    assert.ok(hit, "phải tìm thấy khai báo UserService dù query viết hoa");
    assert.equal(hit.line, 3);
    assert.equal(hit.column, 14);
  });

  it("search_code chỉ trả hit đầu tiên mỗi dòng (ngữ nghĩa grep cũ)", () => {
    writeFileAtomic(
      join(tempDir, "multi.ts"),
      "aa needle bb needle cc\nno match here\nneedle at start\n",
    );
    const hits = workspace.searchCode("needle", false, 60) as Array<{
      path: string;
      line: number;
      column: number;
    }>;
    const own = hits.filter((entry) => entry.path === "multi.ts");
    assert.deepEqual(
      own.map((entry) => [entry.line, entry.column]),
      [
        [1, 4],
        [3, 1],
      ],
    );
  });

  it("search_code limit=0 giữ hành vi cũ: dừng sau kết quả đầu", () => {
    assert.equal(workspace.searchCode("needle", false, 0).length, 1);
  });

  it("search_code dùng cache nội dung nhưng vẫn thấy file vừa ghi", () => {
    writeFileAtomic(join(tempDir, "cached.ts"), "alpha needle\n");
    const first = workspace.searchCode("alpha", false, 10) as Array<{
      path: string;
    }>;
    assert.ok(first.some((entry) => entry.path === "cached.ts"));
    const again = workspace.searchCode("alpha", false, 10) as Array<{
      path: string;
    }>;
    assert.deepEqual(
      again.map((entry) => entry.path),
      first.map((entry) => entry.path),
    );
    writeFileAtomic(join(tempDir, "cached.ts"), "beta needle\n");
    const after = workspace.searchCode("beta", false, 10) as Array<{
      path: string;
    }>;
    assert.ok(
      after.some((entry) => entry.path === "cached.ts"),
      "nội dung mới phải thấy ngay sau khi ghi",
    );
    assert.equal(workspace.searchCode("alpha", false, 10).length, 0);
  });

  it("isIgnored: prune thư mục theo .gitignore và IGNORED_NAMES thắng negation", () => {
    ensureDirectory(join(tempDir, "cache"));
    writeFileAtomic(join(tempDir, "cache/keep.ts"), "x\n");
    writeFileAtomic(join(tempDir, ".gitignore"), "cache/\n!cache/keep.ts\n");
    const local = new Workspace(tempDir);
    assert.equal(local.isIgnored("cache"), true, "thư mục bị prune");
    assert.ok(
      !local.listFilePaths(500).some((p) => p.startsWith("cache/")),
      "file trong thư mục bị prune không xuất hiện",
    );
  });

  it("cache phân tích file được làm mới khi nội dung đổi", async () => {
    const registry = ToolRegistry.standard();
    const first = (await registry.execute(
      "symbol_search",
      { query: "FreshWorker" },
      context(),
    )) as {
      symbols: Array<{ name: string }>;
    };
    assert.equal(first.symbols.length, 0, "chưa có symbol trước khi ghi file");

    workspace.writeFile("src/fresh.ts", "export class FreshWorker {}\n", false);
    assert.ok(
      workspace.listFilePaths(100).includes("src/fresh.ts"),
      "danh sách file phải được làm mới sau khi ghi",
    );

    const second = (await registry.execute(
      "symbol_search",
      { query: "FreshWorker" },
      context(),
    )) as { symbols: Array<{ name: string }> };
    assert.ok(second.symbols.some((symbol) => symbol.name === "FreshWorker"));
  });

  it("repo_map đếm dòng khớp quy ước cũ (bỏ dòng trống cuối tệp)", async () => {
    const registry = ToolRegistry.standard();
    const map = (await registry.execute("repo_map", {}, context())) as {
      files: Array<{ path: string; lines: number }>;
    };
    const readme = map.files.find((file) => file.path === "README.md");
    assert.ok(readme, "README.md phải có trong repo map");
    assert.equal(readme.lines, 1, 'nội dung "# demo\\n" là 1 dòng');
  });

  it("read_multiple_files đọc 2 files", async () => {
    const registry = ToolRegistry.standard();
    const result = (await registry.execute(
      "read_multiple_files",
      { paths: ["src/service.ts", "README.md"] },
      context(),
    )) as { files: Array<{ path: string; content?: string }> };
    assert.equal(result.files.length, 2);
    const service = result.files.find((file) => file.path === "src/service.ts");
    assert.ok(service?.content?.includes("class UserService"));
  });
});
