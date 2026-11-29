import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { ProjectIndex, projectIndexFor } from "../search-index.ts";
import { Store } from "../store.ts";
import { ensureDirectory, writeFileAtomic } from "../util.ts";
import { Workspace } from "../workspace.ts";

function withProject(
  fn: (context: {
    store: Store;
    workspace: Workspace;
    dir: string;
    projectId: string;
  }) => void,
): void {
  const dir = mkdtempSync(join(tmpdir(), "nexus-index-test-"));
  ensureDirectory(join(dir, "src"));
  writeFileAtomic(
    join(dir, "src/service.ts"),
    "import { helper } from './helper'\nexport interface Payload { id: string }\nexport class UserService {\n  run(input: Payload) { return helper(input) }\n}\n",
  );
  writeFileAtomic(
    join(dir, "src/util.ts"),
    "export function helper(value: string) { return value }\n",
  );
  let store: Store | null = null;
  try {
    store = new Store(join(dir, "nexus.db"));
    store.migrate();
    const project = store.projectOpen(dir, "index-test");
    fn({
      store,
      workspace: new Workspace(dir),
      dir,
      projectId: String(project["id"]),
    });
  } finally {
    store?.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

test("project index: dựng facts từ đĩa và tái sử dụng mà không đọc lại file", () => {
  withProject(({ store, workspace, projectId }) => {
    const index = new ProjectIndex(store, projectId, workspace);
    const first = index.snapshot({ force: true });
    assert.equal(first.length, 2);
    const service = first.find((entry) => entry.path === "src/service.ts");
    assert.ok(service, "phải index src/service.ts");
    assert.equal(service.lines, 5);
    assert.equal(service.importCount, 1);
    assert.ok(service.symbols.some((symbol) => symbol.name === "UserService"));
    const firstStats = index.statsSnapshot();
    assert.equal(firstStats.parsed, 2, "lần đầu phải parse cả 2 file");

    const second = index.snapshot({ force: true });
    const secondStats = index.statsSnapshot();
    assert.equal(second.length, 2);
    assert.equal(secondStats.parsed, 0, "lần hai không được parse lại");
    assert.equal(secondStats.reused, 2);
    assert.deepEqual(
      second.map((entry) => entry.path),
      first.map((entry) => entry.path),
      "snapshot phải ổn định và đã sắp xếp",
    );
  });
});

test("project index: cập nhật tăng dần khi file đổi và khi file bị xoá", () => {
  withProject(({ store, workspace, projectId }) => {
    const index = new ProjectIndex(store, projectId, workspace);
    index.snapshot({ force: true });

    workspace.writeFile(
      "src/service.ts",
      "export class RenamedService {\n  run() { return 1 }\n}\nexport class SecondService {}\n",
      false,
    );
    const afterEdit = index.snapshot();
    const service = afterEdit.find((entry) => entry.path === "src/service.ts");
    assert.ok(service, "file vẫn phải có trong index");
    assert.equal(
      index.statsSnapshot().parsed,
      1,
      "chỉ file đổi mới bị parse lại",
    );
    assert.ok(
      service.symbols.some((symbol) => symbol.name === "RenamedService"),
    );
    assert.ok(!service.symbols.some((symbol) => symbol.name === "UserService"));

    workspace.remove("src/util.ts");
    const afterRemove = index.snapshot();
    assert.ok(
      !afterRemove.some((entry) => entry.path === "src/util.ts"),
      "file bị xoá phải biến mất",
    );
    assert.equal(index.statsSnapshot().removed, 1);
  });
});

test("project index: lưu vào SQLite và nạp lại khi khởi động lại", () => {
  withProject(({ store, workspace, projectId, dir }) => {
    const index = new ProjectIndex(store, projectId, workspace);
    index.snapshot({ force: true });
    const rows = store.fileIndexLoad(projectId);
    assert.equal(rows.length, 2, "index phải được persist vào file_index");

    // Workspace mới = tiến trình mới: nạp từ SQLite trước khi stat lại đĩa.
    const restarted = new ProjectIndex(store, projectId, new Workspace(dir));
    const snapshot = restarted.snapshot({ force: true });
    assert.equal(snapshot.length, 2);
    const service = snapshot.find((entry) => entry.path === "src/service.ts");
    assert.ok(service?.symbols.some((symbol) => symbol.name === "UserService"));
    assert.equal(
      restarted.statsSnapshot().parsed,
      0,
      "file không đổi thì không được parse lại sau restart",
    );
  });
});

test("project index: chia sẻ một instance cho cùng workspace + project", () => {
  withProject(({ store, workspace, projectId }) => {
    const first = projectIndexFor(store, projectId, workspace);
    const second = projectIndexFor(store, projectId, workspace);
    assert.equal(first, second, "phải dùng chung index để cache có tác dụng");
    const unscoped = projectIndexFor(store, "", workspace);
    assert.notEqual(
      first,
      unscoped,
      "index không có project vẫn phải tách riêng",
    );
    const snapshot = unscoped.snapshot();
    assert.equal(
      snapshot.length,
      2,
      "index không project vẫn hoạt động (chỉ trong bộ nhớ)",
    );
  });
});

test("store: migrate idempotent và file_index lưu đủ facts", () => {
  withProject(({ store, workspace, projectId }) => {
    store.migrate();
    store.migrate();
    new ProjectIndex(store, projectId, workspace).snapshot({ force: true });
    const rows = store.fileIndexLoad(projectId);
    assert.equal(rows.length, 2);
    const row = rows.find((entry) => entry["path"] === "src/service.ts");
    assert.ok(row !== undefined);
    for (const key of [
      "lines",
      "import_count",
      "imports_json",
      "symbols_json",
      "ctime_ms",
      "inode",
    ]) {
      assert.ok(key in row, `file_index thiếu cột ${key}`);
    }
  });
});
