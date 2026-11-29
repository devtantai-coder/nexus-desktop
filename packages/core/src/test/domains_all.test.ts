// Bài tập: project.create → build → test cho MỌI domain id, đi qua Core IPC thật.
// Chạy: PATH=/usr/bin:$PATH node --experimental-strip-types --test packages/core/src/test/domains_all.test.ts
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";

import { Core } from "../index.ts";

const DOMAIN_IDS = [
  "web",
  "systems",
  "aiml",
  "embedded",
  "devops",
  "security",
  "game",
  "database",
  "mobile",
  "desktop",
];

type Json = Record<string, any>;

const withCore = async (fn: (core: Core) => Promise<void>): Promise<string> => {
  const dir = mkdtempSync(join(tmpdir(), "nexus-domains-all-test-"));
  const core = new Core({
    databasePath: join(dir, "nexus.db"),
    userDataDir: dir,
    appVersion: "test",
  });
  try {
    core.initialize();
    await fn(core);
  } finally {
    core.shutdown();
    rmSync(dir, { recursive: true, force: true });
  }
  return dir;
};

const observed: string[] = [];

describe("domain.action: project.create/build/test cho mọi domain", () => {
  it("registry có đúng 10 domain id", async () => {
    await withCore(async (core) => {
      const list = (await core.request("domain.list", undefined)) as Json[];
      assert.deepEqual(
        list.map((entry) => entry.id),
        DOMAIN_IDS,
      );
    });
  });

  for (const id of DOMAIN_IDS) {
    it(`${id}: create → build → test`, async () => {
      await withCore(async (core) => {
        const created = (await core.request("domain.action", {
          domainId: id,
          action: "project.create",
          name: `probe-${id}`,
        })) as Json;
        assert.equal(
          created.ok,
          true,
          `${id}: create trả ok:false — ${created.error ?? ""}`,
        );
        assert.ok(created.path, `${id}: thiếu path`);

        const build = (await core.request("domain.action", {
          domainId: id,
          action: "build",
          path: created.path,
        })) as Json;
        assert.equal(
          typeof build.ok,
          "boolean",
          `${id}: build.ok không phải boolean`,
        );
        assert.equal(
          typeof build.command,
          "string",
          `${id}: build.command không phải string`,
        );
        assert.ok(
          Array.isArray(build.artifacts),
          `${id}: build.artifacts không phải mảng`,
        );

        const test = (await core.request("domain.action", {
          domainId: id,
          action: "test",
          path: created.path,
        })) as Json;
        assert.equal(
          typeof test.ok,
          "boolean",
          `${id}: test.ok không phải boolean`,
        );
        assert.equal(
          typeof test.command,
          "string",
          `${id}: test.command không phải string`,
        );
        assert.equal(
          typeof test.passed,
          "number",
          `${id}: test.passed không phải số`,
        );
        assert.equal(
          typeof test.failed,
          "number",
          `${id}: test.failed không phải số`,
        );

        observed.push(
          `${id}: build=${build.ok ? "ok" : `fail(${build.reason ?? build.output?.slice(0, 80)})`}` +
            ` test=${test.ok ? "ok" : `fail(${test.reason ?? test.output?.slice(0, 80)})`}`,
        );
      });
    });
  }

  it("tổng kết trạng thái build/test", () => {
    assert.equal(observed.length, DOMAIN_IDS.length);
    console.log(observed.join(" | "));
  });
});
