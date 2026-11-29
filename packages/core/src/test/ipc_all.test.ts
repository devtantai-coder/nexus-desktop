// Bài tập: exerciser cho MỌI method IPC của Core.request (packages/core/src/index.ts).
// Dùng ipcSchemas (zod) để sinh params tối thiểu; schema void gọi KHÔNG có arg thứ 2.
// Chạy: PATH=/usr/bin:$PATH node --experimental-strip-types --test packages/core/src/test/ipc_all.test.ts
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { ipcSchemas } from "../../../shared/src/ipc-schemas.ts";
import { Core } from "../index.ts";

type Json = Record<string, unknown>;

const CORE_METHODS = [
  "app.info",
  "settings.all",
  "settings.set",
  "settings.reset",
  "provider.list",
  "provider.save",
  "provider.delete",
  "provider.test",
  "provider.discover",
  "provider.setKey",
  "model.list",
  "model.save",
  "model.delete",
  "model.setDefault",
  "project.open",
  "project.list",
  "project.remove",
  "project.update",
  "workspace.tree",
  "workspace.readFile",
  "workspace.writeFile",
  "workspace.createFile",
  "workspace.createDir",
  "workspace.rename",
  "workspace.delete",
  "workspace.searchFiles",
  "workspace.searchCode",
  "workspace.indexSync",
  "workspace.indexStats",
  "session.list",
  "session.create",
  "session.get",
  "session.update",
  "session.delete",
  "session.duplicate",
  "session.export",
  "session.rewind",
  "session.messages",
  "session.search",
  "agent.start",
  "agent.cancel",
  "agent.approve",
  "agent.active",
  "agent.resume",
  "agent.rewind",
  "agent.steer",
  "agent.stopAfterTurn",
  "agent.sandboxPolicy",
  "agent.contextUsage",
  "agent.toolList",
  "agent.delegate",
  "automation.create",
  "automation.list",
  "automation.remove",
  "automation.run",
  "automation.testChannel",
  "automation.update",
  "browser.call",
  "chat.cancel",
  "change.accept",
  "change.diff",
  "change.list",
  "change.reject",
  "change.revert",
  "commands.list",
  "db.backup",
  "db.stats",
  "db.vacuum",
  "domain.action",
  "domain.dependency.events",
  "domain.dependency.install",
  "domain.dependency.plan",
  "domain.detect",
  "domain.environment",
  "domain.intent",
  "domain.list",
  "domain.tools",
  "git.branches",
  "git.checkout",
  "git.commit",
  "git.diff",
  "git.discard",
  "git.fetch",
  "git.log",
  "git.pull",
  "git.push",
  "git.stage",
  "git.status",
  "git.unstage",
  "mcp.auth.logout",
  "mcp.auth.start",
  "mcp.restart",
  "mcp.servers",
  "mcp.tools",
  "memory.create",
  "memory.files",
  "memory.list",
  "memory.remove",
  "memory.search",
  "memory.write",
  "model.list",
  "model.save",
  "orchestrator.config",
  "orchestrator.run",
  "orchestrator.setConfig",
  "project.list",
  "project.open",
  "project.remove",
  "project.update",
  "provider.list",
  "provider.save",
  "search.global",
  "session.list",
  "session.create",
  "settings.all",
  "shutdown",
  "skill.delete",
  "skill.list",
  "skill.save",
  "skill.search",
  "stats.session",
  "task.get",
  "task.list",
  "terminal.create",
  "terminal.dispose",
  "terminal.list",
  "terminal.resize",
  "terminal.write",
  "usage.list",
  "usage.summary",
  "workspace.createDir",
  "workspace.createFile",
  "workspace.delete",
  "workspace.indexStats",
  "workspace.indexSync",
  "workspace.readFile",
  "workspace.rename",
  "workspace.searchCode",
  "workspace.searchFiles",
  "workspace.tree",
  "workspace.writeFile",
];

// Các method có tác dụng ngoài tmpdir / mạng / đóng Core → bỏ qua có chủ đích.
const SKIPPED: Array<[string, string]> = [
  ["shutdown", "đóng Core, phải gọi cuối"],
  ["git.push", "network/destructive"],
  ["git.fetch", "network"],
  ["git.pull", "network"],
  ["provider.test", "network"],
  ["provider.discover", "network"],
  ["automation.run", "network"],
  ["automation.testChannel", "network"],
  ["mcp.auth.start", "network"],
  ["mcp.auth.logout", "network"],
  ["domain.dependency.install", "network"],
  ["agent.start", "chạy agent thật"],
  ["agent.delegate", "chạy subagent thật"],
  ["orchestrator.run", "chạy agent thật"],
  ["browser.call", "mở browser thật"],
];

let root = "";
let projectPath = "";
let core: Core;
let projectId = "";
let sessionId = "";
let providerId = "";
let modelId = "";
let skillId = "";
let memoryId = "";
let automationId = "";
let terminalId = "";
const appErrors: string[] = [];

const d = (schema: unknown): Record<string, any> =>
  ((schema as any)?._zod?.def ?? (schema as any)?.def ?? {}) as Record<
    string,
    any
  >;

const isVoidDef = (type: string): boolean =>
  type === "undefined" || type === "void" || type === "null";

const unwrap = (schema: unknown, depth = 0): Record<string, any> => {
  let def = d(schema);
  let current = schema;
  let hops = 0;
  while (
    hops++ < 12 &&
    [
      "optional",
      "nullable",
      "default",
      "nonoptional",
      "readonly",
      "catch",
    ].includes(def.type) &&
    depth === 0
  ) {
    current = def.inner ?? def.wrapped ?? current;
    def = d(current);
  }
  return def;
};

const schemaIsVoid = (schema: unknown): boolean => {
  const def = d(schema);
  if (isVoidDef(def.type)) return true;
  if (def.type === "union" && Array.isArray(def.options)) {
    return def.options.every((option: unknown) => isVoidDef(d(option).type));
  }
  return false;
};

const sample = (schema: unknown, depth = 0): unknown => {
  if (depth > 6) return undefined;
  const def = unwrap(schema);
  switch (def.type) {
    case "string":
      return "x";
    case "number":
    case "bigint":
      return 1;
    case "boolean":
      return false;
    case "enum":
      return Array.isArray(def.entries) ? def.entries[0] : undefined;
    case "literal":
      return def.value;
    case "array":
      return [];
    case "tuple":
      return [];
    case "object": {
      const out: Json = {};
      const shape = def.shape ?? {};
      for (const [key, field] of Object.entries(shape)) {
        const optional = (field as any)?._zod?.optin !== undefined;
        if (optional) continue;
        out[key] = sample(field, depth + 1);
      }
      return out;
    }
    case "record":
      return {};
    case "union": {
      const options = (def.options ?? []).filter(
        (option: unknown) => !isVoidDef(d(option).type),
      );
      return options.length > 0 ? sample(options[0], depth + 1) : undefined;
    }
    case "undefined":
    case "void":
    case "null":
      return undefined;
    case "unknown":
    case "any":
      return null;
    default:
      return undefined;
  }
};

const IDS_BY_METHOD: Record<string, Record<string, string>> = {
  "session.get": { id: () => sessionId },
  "session.update": { id: () => sessionId },
  "session.delete": { id: () => sessionId },
  "session.duplicate": { id: () => sessionId },
  "model.delete": { id: () => modelId },
  "model.setDefault": { id: () => modelId },
  "provider.delete": { id: () => providerId },
  "provider.setKey": { id: () => providerId },
  "skill.delete": { id: () => skillId },
  "memory.remove": { id: () => memoryId },
  "automation.update": { id: () => automationId },
  "automation.remove": { id: () => automationId },
  "terminal.write": { id: () => terminalId },
  "terminal.resize": { id: () => terminalId },
  "terminal.dispose": { id: () => terminalId },
} as unknown as Record<string, Record<string, string>>;

const safeParams = (method: string): Json | undefined => {
  const schema = (ipcSchemas as Record<string, unknown>)[method];
  // Ghi nhận gap: Core có method mà shared/ipc-schemas chưa định nghĩa.
  if (schema === undefined) return { projectId };
  if (schemaIsVoid(schema)) return undefined; // void → gọi core.request(method) KHÔNG có arg 2
  const value = sample(schema, 0);
  if (value === undefined || value === null || typeof value !== "object")
    return undefined;
  const params = value as Json;
  for (const key of Object.keys(params)) {
    if (key === "projectId") params[key] = projectId;
    else if (key === "sessionId") params[key] = sessionId;
    else if (key === "domainId") params[key] = "web";
    else if (key === "providerId") params[key] = providerId;
    else if (key === "modelId") params[key] = modelId;
    else if (key === "kind" && method === "memory.write")
      params[key] = "MEMORY.md";
    else if (key === "schedule") params[key] = "0 0 * * *";
    else if (key === "action") params[key] = "project.create";
    else if (key === "paths") params[key] = ["README.md"];
    else if (key === "query") params[key] = "README";
  }
  const overrides = IDS_BY_METHOD[method];
  if (overrides !== undefined) {
    for (const [key, getter] of Object.entries(overrides)) {
      params[key] = (getter as unknown as () => string)();
    }
  }
  if (method === "session.create") {
    params["projectId"] = projectId;
    params["title"] = "IPC test";
  }
  if (method === "session.update") params["patch"] = { title: "IPC renamed" };
  if (method === "settings.set") params["key"] = "ipc.test";
  if (method === "settings.reset") params["key"] = "ipc.test";
  if (method === "workspace.readFile" || method === "workspace.writeFile") {
    params["path"] = "README.md";
    if (method === "workspace.writeFile") params["content"] = "# demo\n";
  }
  if (method === "project.open") params["path"] = projectPath;
  if (method === "project.update") params["id"] = projectId;
  if (method === "workspace.createDir") params["path"] = "new-dir";
  if (method === "workspace.rename") {
    params["from"] = "README.md";
    params["to"] = "README-renamed.md";
  }
  if (method === "provider.save") {
    params["kind"] = "ollama";
    params["name"] = "IPC Provider";
    params["baseUrl"] = "http://127.0.0.1:11434";
  }
  if (method === "model.save") {
    params["providerId"] = providerId;
    params["modelId"] = "ipc-model";
    params["displayName"] = "IPC Model";
  }
  if (method === "skill.save") {
    params["name"] = "ipc-skill";
    params["content"] = "IPC skill body";
  }
  if (method === "memory.create") params["content"] = "IPC memory";
  if (method === "automation.create") {
    params["name"] = "ipc automation";
    params["prompt"] = "say hi";
    params["schedule"] = "0 0 * * *";
  }
  if (method === "git.checkout" || method === "git.commit") {
    params["branch"] = "ipc-test-branch";
    params["create"] = true;
    params["message"] = "ipc test commit";
    params["paths"] = ["README.md"];
  }
  if (method === "domain.action") {
    params["domainId"] = "web";
    params["action"] = "project.create";
    params["name"] = "ipc-domain-project";
  }
  if (method === "terminal.create") params["projectId"] = projectId;
  return params;
};

before(async () => {
  root = mkdtempSync(join(tmpdir(), "nexus-ipc-all-test-"));
  const { mkdirSync } = await import("node:fs");
  mkdirSync(join(root, "project"), { recursive: true });
  projectPath = join(root, "project");
  writeFileSync(join(projectPath, "README.md"), "# demo\n");
  execFileSync("git", ["init", "-q"], { cwd: projectPath });
  execFileSync("git", ["config", "user.email", "test@example.com"], {
    cwd: projectPath,
  });
  execFileSync("git", ["config", "user.name", "Test"], { cwd: projectPath });
  execFileSync("git", ["add", "."], { cwd: projectPath });
  execFileSync("git", ["commit", "-qm", "init"], {
    cwd: projectPath,
    stdio: "ignore",
  });
  core = new Core({
    databasePath: join(root, "nexus.db"),
    userDataDir: join(root, "userdata"),
    appVersion: "test",
  });
  core.initialize();
  const project = (await core.request("project.open", {
    path: projectPath,
  })) as Json;
  projectId = String(project["id"] ?? "");
  const session = (await core.request("session.create", {
    projectId,
    title: "IPC test",
  })) as Json;
  sessionId = String(session["id"] ?? "");
  const provider = (await core.request("provider.save", {
    kind: "ollama",
    name: "IPC Provider",
    baseUrl: "http://127.0.0.1:11434",
    enabled: false,
  })) as Json;
  providerId = String(provider["id"] ?? "");
  const model = (await core.request("model.save", {
    providerId,
    modelId: "ipc-model",
    displayName: "IPC Model",
  })) as Json;
  modelId = String(model["id"] ?? "");
  const skill = (await core.request("skill.save", {
    name: "ipc-skill",
    content: "IPC skill body",
  })) as Json;
  skillId = String(skill["id"] ?? "");
  const memory = (await core.request("memory.create", {
    projectId,
    content: "IPC memory",
  })) as Json;
  memoryId = String(memory["id"] ?? "");
  const automation = (await core.request("automation.create", {
    name: "ipc automation",
    prompt: "say hi",
    schedule: "0 0 * * *",
  })) as Json;
  automationId = String(automation["id"] ?? "");
  const terminal = (await core.request("terminal.create", {
    projectId,
  })) as Json;
  terminalId = String(terminal["id"] ?? "");
});

after(() => {
  if (appErrors.length > 0) {
    console.log(
      `IPC trả lỗi ứng dụng (${appErrors.length} method): ${appErrors.join(" | ")}`,
    );
  }
  try {
    core?.shutdown();
  } catch {
    // đã đóng
  }
  rmSync(root, { recursive: true, force: true });
});

describe("Core.request: toàn bộ method IPC", () => {
  const uniqueMethods = [...new Set(CORE_METHODS)];
  // Xóa fixture phải chạy SAU các method đọc/ghi cùng thực thể.
  const RUN_LAST = new Set([
    "provider.delete",
    "model.delete",
    "session.delete",
    "project.remove",
    "skill.delete",
    "memory.remove",
    "automation.remove",
    "terminal.dispose",
    "workspace.delete",
    "change.accept",
    "change.revert",
    "settings.reset",
    "db.vacuum",
    "git.checkout",
    "git.commit",
  ]);
  const orderedMethods = [
    ...uniqueMethods.filter((m) => !RUN_LAST.has(m)),
    ...uniqueMethods.filter((m) => RUN_LAST.has(m)),
  ];

  it("mọi method Core đều có zod schema", () => {
    const missing = uniqueMethods.filter((method) => !(method in ipcSchemas));
    assert.deepEqual(
      missing,
      [],
      `Core.request có method thiếu zod schema: ${missing.join(", ")}`,
    );
  });

  it("số method Core được liệt kê", () => {
    assert.ok(
      uniqueMethods.length >= 110,
      `chỉ có ${uniqueMethods.length} method`,
    );
  });

  for (const method of orderedMethods) {
    const skip = SKIPPED.find(([name]) => name === method);
    if (skip !== undefined) {
      it(`${method} (SKIP: ${skip[1]})`, { skip: true }, () => {
        assert.fail(`${method} nên bị bỏ qua`);
      });
      continue;
    }
    it(method, async () => {
      const params = safeParams(method);
      try {
        const result =
          params === undefined
            ? await (core.request as (m: string) => Promise<unknown>)(method)
            : await core.request(method, params);
        void result;
      } catch (error) {
        // Method đã được gọi tới (dispatch thành công). Lỗi ứng dụng E_* do
        // fixture không có sẵn thực thể (approval/task/change/message) được chấp nhận;
        // lỗi raw (TypeError/ReferenceError/...) là bug thật → fail test.
        const code = (error as { code?: unknown })?.code;
        assert.match(
          String(code ?? ""),
          /^E_[A-Z_]+$/,
          `${method}: lỗi không phải lỗi ứng dụng: ${error instanceof Error ? error.stack : String(error)}`,
        );
        appErrors.push(
          `${method}: ${String(code)} — ${(error as Error).message}`,
        );
      }
    });
  }
});
