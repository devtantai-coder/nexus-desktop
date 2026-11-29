/**
 * BenCH: đo độ trễ / thông lượng dispatch lệnh "command" chạy in-process.
 * Không network, không spawn trừ phần domain runner (cố tình đo riêng).
 * Chạy: node --experimental-strip-types scripts/bench-commands.mjs
 *
 * Phạm vi đo:
 *   - Core.request  (packages/core/src/index.ts)
 *   - ToolRegistry.execute (packages/core/src/tools.ts)
 *   - slash parse/filter (apps/desktop/src/renderer/src/lib/slash-parse.ts)
 *   - domain runner (packages/core/src/domain/runner.ts) — spawn /bin/bash
 *   - serialize payload + blocking sync work (SQLite)
 */
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";

import { Core } from "../packages/core/src/index.ts";
import { Store } from "../packages/core/src/store.ts";
import { ToolRegistry } from "../packages/core/src/tools.ts";
import { Workspace } from "../packages/core/src/workspace.ts";
import { runCommand, countTests } from "../packages/core/src/domain/runner.ts";
import {
  BUILTIN_COMMANDS,
  expandTemplate,
  listCommands,
  parseSlash,
} from "../apps/desktop/src/renderer/src/lib/slash-parse.ts";

const ITER = 400;
const SPAWN_ITER = 24;
const round = (value) => Math.round(value * 100) / 100;
const now = () => Number(process.hrtime.bigint()) / 1e6;

function stats(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const at = (p) =>
    sorted[Math.min(sorted.length - 1, Math.floor((sorted.length - 1) * p))];
  const total = samples.reduce((sum, value) => sum + value, 0);
  return {
    n: samples.length,
    p50: round(at(0.5)),
    p95: round(at(0.95)),
    p99: round(at(0.99)),
    mean: round(total / samples.length),
    opsPerSec: round((samples.length * 1000) / total),
  };
}

async function bench(name, fn, iterations = ITER) {
  for (let index = 0; index < 20; index += 1) await fn(); // warmup JIT + cache
  const samples = [];
  for (let index = 0; index < iterations; index += 1) {
    const start = now();
    await fn();
    samples.push(now() - start);
  }
  return stats(samples);
}

const output = {
  meta: {
    node: process.version,
    platform: process.platform,
    arch: process.arch,
    inProcessIterations: ITER,
    spawnIterations: SPAWN_ITER,
  },
};

const directory = mkdtempSync(join(tmpdir(), "nexus-bench-commands-"));
let core = null;
let store = null;
try {
  const source = join(directory, "src");
  mkdirSync(source);
  for (let index = 0; index < 300; index += 1) {
    writeFileSync(
      join(source, `module-${index}.ts`),
      `export interface Payload${index} { id: string }\n` +
        `export class Service${index} { run(input: Payload${index}) { return input.id } }\n` +
        `export function build${index}() { return new Service${index}() }\n`,
    );
  }

  // ---- Core.request: dispatch async, nhưng phần lớn là sync CPU / SQLite ----
  core = new Core({
    databasePath: join(directory, "bench.db"),
    userDataDir: join(directory, "userdata"),
    appVersion: "bench",
  });
  core.initialize();
  const session = await core.request("session.create", { title: "bench" });

  output.coreRequest = {
    appInfo: await bench("app.info", () => core.request("app.info", {})),
    settingsAll: await bench("settings.all", () =>
      core.request("settings.all", {}),
    ),
    projectList: await bench("project.list", () =>
      core.request("project.list", {}),
    ),
    sessionList: await bench("session.list", () =>
      core.request("session.list", {}),
    ),
    agentToolList: await bench("agent.toolList", () =>
      core.request("agent.toolList", {}),
    ),
    commandsList: await bench("commands.list", () =>
      core.request("commands.list", {}),
    ),
    dbStats: await bench("db.stats", () => core.request("db.stats", {})),
    domainList: await bench("domain.list", () =>
      core.request("domain.list", {}),
    ),
    sessionGet: await bench("session.get", () =>
      core.request("session.get", { id: session.id }),
    ),
    settingsSet: await bench("settings.set", () =>
      core.request("settings.set", { key: "bench.key", value: "bench-value" }),
    ),
  };

  // ---- ToolRegistry.execute ----
  store = new Store(join(directory, "tools.db"));
  store.migrate();
  const project = store.projectOpen(directory, "bench-tools");
  const workspace = new Workspace(directory);
  const registry = ToolRegistry.standard();
  const context = {
    store,
    workspace,
    git: null,
    processes: null,
    sessionId: session.id,
    taskId: "",
    projectId: project.id,
    mcp: null,
    changes: [],
  };
  // Chỉ số được cache theo (workspace, projectId) — workspace + projectId mới = lạnh.
  const coldStore = new Store(join(directory, "cold.db"));
  coldStore.migrate();
  const coldProject = coldStore.projectOpen(directory, "bench-tools-cold");
  const coldWorkspace = new Workspace(directory);
  const coldContext = {
    ...context,
    store: coldStore,
    workspace: coldWorkspace,
    projectId: coldProject.id,
  };
  const coldStart = now();
  await registry.execute("repo_map", { maxFiles: 200 }, coldContext);
  const coldMs = now() - coldStart;
  coldStore.close();

  output.toolRegistry = {
    getFileInfo: await bench("get_file_info", () =>
      registry.execute("get_file_info", { path: "src/module-1.ts" }, context),
    ),
    readFile: await bench("read_file", () =>
      registry.execute("read_file", { path: "src/module-1.ts" }, context),
    ),
    listFiles: await bench("list_files", () =>
      registry.execute("list_files", { path: "src", depth: 1 }, context),
    ),
    searchCode: await bench("search_code", () =>
      registry.execute("search_code", { query: "Service42" }, context),
    ),
    repoMapColdMs: round(coldMs),
    repoMapWarm: await bench("repo_map warm", () =>
      registry.execute("repo_map", { maxFiles: 200 }, context),
    ),
    symbolSearch: await bench("symbol_search", () =>
      registry.execute("symbol_search", { query: "Service42" }, context),
    ),
    registryList: await bench("registry.list", () => registry.list()),
    registrySchemas: await bench("registry.schemas", () => registry.schemas()),
  };

  // ---- Slash: parse/filter/expand thuần CPU, chạy trên renderer ----
  const custom = BUILTIN_COMMANDS.slice(0, 20).map((command) => ({
    name: `x-${command.name}`,
    description: command.description,
  }));
  const longPrompt = `/commit "${"fix: sửa lỗi rất dài ".repeat(60)}"`;
  output.slash = {
    builtinCount: BUILTIN_COMMANDS.length,
    parseShort: await bench("parseSlash short", () =>
      parseSlash("/commit fix: lỗi"),
    ),
    parseLong: await bench("parseSlash long", () => parseSlash(longPrompt)),
    parseEmpty: await bench("parseSlash no slash", () =>
      parseSlash("just a prompt"),
    ),
    listAll: await bench("listCommands all", () => listCommands(custom, "")),
    listFilter: await bench("listCommands filter", () =>
      listCommands(custom, "commit"),
    ),
    listMiss: await bench("listCommands miss", () =>
      listCommands(custom, "zzzz-no-match"),
    ),
    expandTemplate: await bench("expandTemplate", () =>
      expandTemplate("Tóm tắt: $ARGUMENTS", "nội dung dài"),
    ),
  };

  // ---- Domain runner: CỐ TÌNH spawn /bin/bash -lc (không phải in-process) ----
  output.domainRunner = {
    runCommandTrue: await bench(
      "runCommand true",
      () => runCommand("true", directory),
      SPAWN_ITER,
    ),
    runCommandEcho: await bench(
      "runCommand echo",
      () => runCommand("echo x", directory),
      SPAWN_ITER,
    ),
    countTestsHit: await bench("countTests hit", () =>
      countTests("Test Suites: 1 passed, 1 total\nTests: 5 passed, 5 total"),
    ),
    countTestsMiss: await bench("countTests miss", () =>
      countTests("no summary here"),
    ),
  };

  // ---- Serialize payload: chi phí IPC renderer <-> main ----
  const repoMap = await registry.execute(
    "repo_map",
    { maxFiles: 200 },
    context,
  );
  const smallPayload = {
    name: "NEXUS Desktop",
    version: "bench",
    platform: "linux",
  };
  const largePayload = { files: repoMap.files, totalFiles: repoMap.totalFiles };
  const payloadBytes = (value) => Buffer.byteLength(JSON.stringify(value));
  output.serialization = {
    smallBytes: payloadBytes(smallPayload),
    largeBytes: payloadBytes(largePayload),
    largeFiles: repoMap.totalFiles,
    smallStringify: await bench("JSON.stringify small", () =>
      JSON.stringify(smallPayload),
    ),
    largeStringify: await bench(
      "JSON.stringify large",
      () => JSON.stringify(largePayload),
      100,
    ),
    largeParse: await bench(
      "JSON.parse large",
      () => JSON.parse(JSON.stringify(largePayload)),
      100,
    ),
  };

  // ---- Blocking sync work: SQLite insert đồng bộ chặn event loop ----
  const timerStore = new Store(join(directory, "blocking.db"));
  timerStore.migrate();
  const timerSession = timerStore.sessionCreate({ title: "blocking" });
  let tickDelay = -1;
  const scheduledAt = performance.now();
  const timer = setTimeout(() => {
    tickDelay = performance.now() - scheduledAt;
  }, 0);
  for (let index = 0; index < 300; index += 1) {
    timerStore.messageCreate({
      sessionId: timerSession.id,
      role: "user",
      content: `msg ${index}`,
    });
  }
  await new Promise((resolve) => setTimeout(resolve, 0));
  clearTimeout(timer);
  const insertBatch = await bench(
    "300 sync inserts",
    () => {
      for (let index = 0; index < 300; index += 1) {
        timerStore.messageCreate({
          sessionId: timerSession.id,
          role: "user",
          content: `batch ${index}`,
        });
      }
    },
    20,
  );
  output.blocking = {
    insertsPerBatch: 300,
    timerScheduledDelayMs: round(tickDelay),
    batchP50Ms: insertBatch.p50,
    batchP95Ms: insertBatch.p95,
    perInsertUs: round((insertBatch.mean * 1000) / 300),
  };
  timerStore.close();
} finally {
  try {
    core?.shutdown();
  } catch {
    /* đã đóng */
  }
  store?.close();
  rmSync(directory, { recursive: true, force: true });
}

console.log(JSON.stringify(output, null, 2));
