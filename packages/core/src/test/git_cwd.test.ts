// Regression: cwd dự án đã bị xóa phải báo rõ, không đổ lỗi cho binary git.
// Chạy: node --experimental-strip-types --test packages/core/src/test/git_cwd.test.ts
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { GitEngine } from "../git.ts";

test("GitEngine: cwd không tồn tại -> E_GIT với lý do rõ ràng", async () => {
  const dir = mkdtempSync(join(tmpdir(), "nexus-git-cwd-"));
  const missing = join(dir, "deleted-project");
  try {
    const engine = new GitEngine(missing);
    await assert.rejects(
      () => engine.run(["branch", "--show-current"]),
      (error: unknown) => {
        const message = error instanceof Error ? error.message : String(error);
        assert.match(message, /working directory does not exist/);
        assert.match(
          message,
          new RegExp(missing.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")),
        );
        return true;
      },
    );
    assert.equal(await engine.isRepo(), false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
