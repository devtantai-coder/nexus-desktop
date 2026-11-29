// Nâng coverage cho command-layer domain runners + renderer helpers.
// Chạy: PATH=/usr/bin:$PATH node --experimental-strip-types --test packages/core/src/test/domain_coverage.test.ts
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { registerHooks } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { ArtifactManager } from "../domain/artifacts.ts";
import { BuildManager } from "../domain/build.ts";
import { DebugManager } from "../domain/debug.ts";
import { DependencyManager } from "../domain/dependency.ts";
import { EnvironmentManager } from "../domain/environment.ts";
import { countTests, runCommand, shellArgv } from "../domain/runner.ts";
import { deriveRollbackCommand } from "../domain/rollback.ts";
import { SimulationManager } from "../domain/simulation.ts";
import { TestManager } from "../domain/test.ts";
import type { DomainContext, Platform, ToolMetadata } from "../domain/types.ts";
import { BaseDomainAdapter, defineTool } from "../domains/base.ts";
import { Store } from "../store.ts";

/* ------------------------------------------------------------------ helpers */

const tempDir = (): string => mkdtempSync(join(tmpdir(), "nexus-dom-cov-"));

const makeContext = (
  platform = "linux",
  tools: Record<string, any> = {},
): DomainContext => ({
  workspaceRoot: null,
  environment: {
    platform: platform as Platform,
    arch: "x64",
    nodeVersion: process.version,
    shell: "",
    pathEntries: [],
    tools,
    detectedAt: Date.now(),
  },
  settings: {},
});

const stubDomain = (overrides: Record<string, any> = {}): any => ({
  id: "probe",
  label: "Probe",
  description: "probe domain",
  platforms: ["linux"] as Platform[],
  tools: [] as ToolMetadata[],
  detect: () => [],
  plan: () => ({ items: [] }),
  createProject: () => ({ ok: false, path: "", files: [] }),
  build: async () => ({
    ok: false,
    command: "",
    exitCode: -1,
    output: "",
    durationMs: 0,
    timedOut: false,
    artifacts: [],
    reason: "no build adapter",
  }),
  test: async () => ({
    ok: false,
    command: "",
    exitCode: -1,
    output: "",
    durationMs: 0,
    timedOut: false,
    passed: 0,
    failed: 0,
    reason: "no test adapter",
  }),
  report: () => ({
    domainId: "probe",
    generatedAt: 0,
    tools: [],
    capabilities: [],
    notes: [],
  }),
  ...overrides,
});

const okCommand = (output: string) => ({
  ok: true,
  command: "probe",
  exitCode: 0,
  output,
  durationMs: 1,
  timedOut: false,
  artifacts: [],
});

/* ------------------------------------------------- renderer kernel mock (ESM) */

// slash_all.test.ts cùng cơ chế: mock '../kernel' bằng registerHooks, không dùng thật IPC.
const KERNEL_SOURCE = `
const call = (ns, name) => (...args) => {
  const key = ns + '.' + name
  const overrides = globalThis.__ACT_API__ ?? {}
  if (Object.prototype.hasOwnProperty.call(overrides, key)) return overrides[key](...args)
  const defaults = globalThis.__ACT_DEFAULTS__ ?? {}
  const value = Object.prototype.hasOwnProperty.call(defaults, key) ? defaults[key] : defaults[name]
  return Promise.resolve(typeof value === 'function' ? value(...args) : (value ?? null))
}
const namespaceFor = (ns) => new Proxy({}, { get: (_t, p) => call(ns, String(p)) })
export const api = new Proxy({}, { get: (_t, p) => namespaceFor(String(p)) })
export const queryClient = { invalidateQueries: async () => { globalThis.__ACT_INVALIDATED__ = true } }
export const qk = new Proxy({}, { get: (_t, p) => (...parts) => [String(p), ...parts] })
export const useAppStore = {
  getState: () => globalThis.__ACT_STORE__,
  setState: (patch) => Object.assign(globalThis.__ACT_STORE__, patch),
}
`;
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "../kernel" || specifier.endsWith("/kernel")) {
      return {
        url: "mock:actions-kernel",
        format: "module",
        shortCircuit: true,
      };
    }
    if (specifier.startsWith(".") && !/\.[cm]?[jt]sx?$/i.test(specifier)) {
      try {
        return nextResolve(`${specifier}.ts`, context);
      } catch {
        // để nextResolve báo lỗi gốc
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === "mock:actions-kernel") {
      return { format: "module", source: KERNEL_SOURCE, shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});

const LIB = "../../../../apps/desktop/src/renderer/src/lib/";
const { openProject, newSession } = await import(`${LIB}actions.ts`);
const { sortTasksByState, taskStateRank } = await import(
  `${LIB}task-status.ts`
);

/* ------------------------------------------------------------ DebugManager */

test("DebugManager: no adapter / unsupported platform / adapter result", async () => {
  const manager = new DebugManager();
  const noAdapter = stubDomain({ id: "plain" });
  assert.deepEqual(await manager.run(noAdapter, makeContext(), { x: 1 }), {
    ok: false,
    adapter: "none",
    reason: "plain has no debug adapter",
  });

  const debug = async (_c: DomainContext, input: any) => ({
    ok: true,
    adapter: "gdb",
    output: String(input.name),
  });
  const withAdapter = stubDomain({ id: "c", debug });
  assert.deepEqual(
    await manager.run(withAdapter, makeContext("win32"), { name: "x" }),
    {
      ok: false,
      adapter: "none",
      reason: "Platform win32 unsupported",
    },
  );
  assert.deepEqual(
    await manager.run(withAdapter, makeContext("linux"), { name: "x" }),
    {
      ok: true,
      adapter: "gdb",
      output: "x",
    },
  );
});

/* ------------------------------------------------------- SimulationManager */

test("SimulationManager: no adapter / unsupported platform / adapter result", async () => {
  const manager = new SimulationManager();
  assert.deepEqual(
    await manager.run(stubDomain({ id: "plain" }), makeContext(), {}),
    {
      ok: false,
      simulator: "none",
      reason: "plain has no simulation adapter",
    },
  );

  const simulate = (_c: DomainContext, input: any) => ({
    ok: true,
    simulator: "qemu",
    output: String(input),
  });
  const domain = stubDomain({ id: "emu", simulate });
  assert.deepEqual(await manager.run(domain, makeContext("darwin"), "a"), {
    ok: false,
    simulator: "none",
    reason: "Platform darwin unsupported",
  });
  assert.deepEqual(await manager.run(domain, makeContext("linux"), "a"), {
    ok: true,
    simulator: "qemu",
    output: "a",
  });
});

/* -------------------------------------------------------------- TestManager */

test("TestManager: unsupported platform / missing path / counted + fallback counts", async () => {
  const manager = new TestManager();
  const dir = tempDir();
  try {
    const domain = stubDomain({
      id: "runner",
      test: async () => okCommand("10 tests passed, 0 tests failed out of 10"),
    });
    assert.deepEqual(
      await manager.run(domain, makeContext("win32"), { path: dir }),
      {
        ok: false,
        command: "",
        exitCode: -1,
        output: "",
        durationMs: 0,
        timedOut: false,
        passed: 0,
        failed: 0,
        reason: "Platform win32 is not supported by runner",
      },
    );

    const missing = join(dir, "does-not-exist-xyz");
    const missingResult = await manager.run(domain, makeContext(), {
      path: missing,
    });
    assert.equal(missingResult.ok, false);
    assert.equal(
      missingResult.reason,
      `Project path does not exist: ${missing}`,
    );
    assert.equal(missingResult.passed, 0);

    const counted = await manager.run(domain, makeContext(), { path: dir });
    assert.equal(counted.passed, 10);
    assert.equal(counted.failed, 0);

    // countTests trả 0/0 → fallback 1 passed khi ok, 1 failed khi không ok.
    const empty = stubDomain({
      id: "runner",
      test: async () => okCommand("no summary"),
    });
    const fallback = await manager.run(empty, makeContext(), { path: dir });
    assert.equal(fallback.passed, 1);
    assert.equal(fallback.failed, 0);

    const failed = stubDomain({
      id: "runner",
      test: async () => ({
        ...okCommand("3 tests passed, 2 tests failed out of 5"),
        ok: false,
      }),
    });
    const failedResult = await manager.run(failed, makeContext(), {
      path: dir,
    });
    assert.equal(failedResult.passed, 3);
    assert.equal(failedResult.failed, 2);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("countTests: CTest / Jest summary / TAP / no match", () => {
  assert.deepEqual(countTests("100% tests passed, 0 tests failed out of 7"), {
    passed: 7,
    failed: 0,
  });
  assert.deepEqual(
    countTests(
      "Test Suites: 1 failed, 1 passed\nTests: 2 failed, 5 passed, 7 total",
    ),
    { passed: 5, failed: 2 },
  );
  assert.deepEqual(countTests("# pass 4\n# fail 1"), { passed: 4, failed: 1 });
  assert.deepEqual(countTests("PASS: 3\nFAIL: 1"), { passed: 3, failed: 1 });
  assert.deepEqual(countTests("nothing here"), { passed: 0, failed: 0 });
});

/* -------------------------------------------- BuildManager + ArtifactManager */

test("BuildManager: unsupported / missing path / success registers artifacts", async () => {
  const dir = tempDir();
  const artifacts = new ArtifactManager();
  const manager = new BuildManager(artifacts);
  try {
    const domain = stubDomain({
      id: "builder",
      build: async () => okCommand("built"),
    });
    const unsupported = await manager.run(domain, makeContext("win32"), {
      path: dir,
    });
    assert.equal(unsupported.ok, false);
    assert.equal(unsupported.exitCode, -1);
    assert.deepEqual(unsupported.artifacts, []);
    assert.match(
      unsupported.reason ?? "",
      /Platform win32 is not supported by builder/,
    );

    const missing = join(dir, "nope");
    const missingResult = await manager.run(domain, makeContext(), {
      path: missing,
    });
    assert.equal(
      missingResult.reason,
      `Project path does not exist: ${missing}`,
    );

    const built = stubDomain({
      id: "builder",
      build: async () => ({
        ...okCommand("built"),
        artifacts: ["dist/a.js", "dist/b.js"],
      }),
    });
    const result = await manager.run(built, makeContext(), { path: dir });
    assert.equal(result.ok, true);
    assert.deepEqual(
      artifacts.listArtifacts(`builder:${dir}`).map((a: any) => a.path),
      ["dist/a.js", "dist/b.js"],
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("ArtifactManager: report get/set, artifact dedupe and defensive copies", () => {
  const manager = new ArtifactManager();
  assert.equal(manager.report("k"), null);
  const report: any = {
    domainId: "d",
    generatedAt: 1,
    tools: [],
    capabilities: [],
    notes: [],
  };
  manager.putReport("k", report);
  assert.equal(manager.report("k"), report);

  assert.deepEqual(manager.listArtifacts("missing"), []);
  manager.addArtifacts("k", ["a", "b", "a"]);
  assert.equal(manager.listArtifacts("k").length, 2);
  manager.addArtifacts("k", ["a", "c"]);
  assert.equal(manager.listArtifacts("k").length, 3);
  const copy = manager.listArtifacts("k") as any[];
  copy[0]!.path = "mutated";
  assert.notEqual((manager.listArtifacts("k")[0] as any).path, "mutated");
});

/* -------------------------------------------------------- BaseDomainAdapter */

class ProbeDomain extends BaseDomainAdapter {
  readonly id = "probe";
  readonly label = "Probe domain";
  readonly description = "Coverage probe";
  readonly platforms: Platform[] = ["linux"];
  readonly tools = [
    defineTool("net", "Net", "probe", "curl", ["network"], {
      permissions: ["exec", "network"],
      supportedPlatforms: ["linux"],
      installCommand: "apt-get install -y curl",
    }),
    defineTool("local", "Local", "probe", "node", ["exec"], {
      requiresRoot: false,
    }),
  ];
}

test("BaseDomainAdapter: defineTool options and every default operation", async () => {
  const domain = new ProbeDomain();
  const tool = domain.tools[0] as ToolMetadata;
  assert.equal(tool.rollbackCommand, "apt-get remove -y curl");
  assert.equal(tool.description, "Net tool for probe development");
  assert.equal(tool.healthCheck, "curl --version");
  assert.deepEqual(tool.permissions, ["exec", "network"]);
  const custom = defineTool("x", "X", "probe", "xbin", ["exec"], {
    description: "custom",
    installCommand: "brew install x",
    rollbackCommand: "brew uninstall x",
    installationGuide: "guide",
    dependencies: ["net"],
    requiresRoot: true,
    supportedPlatforms: ["darwin"],
    healthCheck: "xbin -V",
    permissions: ["network"],
  });
  assert.equal(custom.installationGuide, "guide");
  assert.equal(custom.requiresRoot, true);
  assert.deepEqual(custom.dependencies, ["net"]);
  assert.equal(custom.healthCheck, "xbin -V");

  const context = makeContext("linux", {
    curl: { available: true, version: "8.0" },
    node: { available: false, version: null },
  });
  assert.deepEqual(domain.detect(context), []);
  const plan = domain.plan(context);
  assert.deepEqual(plan.missing, ["local"]);
  assert.ok(plan.items.some((item) => item.risk === "network"));
  assert.equal(domain.createProject(context, {}).ok, false);
  const buildResult = await domain.build(context, { path: "x" });
  assert.equal(buildResult.ok, false);
  assert.match(buildResult.reason ?? "", /probe has no build adapter/);
  const testResult = await domain.test(context, { path: "x" });
  assert.equal(testResult.ok, false);
  assert.match(testResult.reason ?? "", /probe has no test adapter/);
  assert.deepEqual(domain.simulate(context, {}), {
    ok: false,
    simulator: "none",
    reason: "probe has no simulation adapter",
  });
  assert.deepEqual(domain.debug(context, {}), {
    ok: false,
    adapter: "none",
    reason: "probe has no debug adapter",
  });
  const report = domain.report(context);
  assert.deepEqual(report.capabilities.sort(), ["exec", "network"]);
  assert.equal(report.tools[0]?.id, "net");
  const summary = domain.summary();
  assert.equal(summary.toolCount, 2);
  assert.equal(summary.label, "Probe domain");
});

/* --------------------------------------------------------- DependencyManager */

test("DependencyManager: plan + guard branches (unknown/already/denied/platform/no-command/root)", async () => {
  const dir = tempDir();
  const store = new Store(join(dir, "nexus.db"));
  store.migrate();
  try {
    const environment = new EnvironmentManager();
    const manager = new DependencyManager(store, environment);
    const bogus = "nexus-no-such-tool-zzz";
    const domain = stubDomain({
      id: "dep",
      tools: [
        defineTool("already", "Already", "dep", "node", ["exec"], {
          installCommand: "true",
          supportedPlatforms: ["linux"],
        }),
        defineTool("denied", "Denied", "dep", bogus, ["exec"], {
          installCommand: "true",
          supportedPlatforms: ["linux"],
        }),
        defineTool("badplat", "Badplat", "dep", bogus, ["exec"], {
          installCommand: "true",
          supportedPlatforms: ["win32"],
        }),
        defineTool("nocmd", "Nocmd", "dep", bogus, ["exec"], {
          installCommand: null,
          supportedPlatforms: ["linux"],
        }),
        defineTool("root", "Root", "dep", bogus, ["exec"], {
          installCommand: "echo root",
          requiresRoot: true,
          supportedPlatforms: ["linux"],
        }),
      ],
    });
    const context = makeContext("linux", {
      node: {
        available: true,
        version: "v22",
        checkedAt: 0,
        path: "/usr/bin/node",
      },
      curl: { available: false, version: null, checkedAt: 0, path: null },
    });
    const plan = manager.plan(domain, context);
    assert.deepEqual(plan.missing, ["denied", "badplat", "nocmd", "root"]);
    assert.deepEqual(plan.unsupported, ["badplat"]);
    assert.ok(
      plan.items.every(
        (item) => item.risk === "exec" || item.risk === "network",
      ),
    );

    const unknown = await manager.install(
      domain,
      ["not-in-domain"],
      true,
      context,
    );
    assert.equal(unknown[0]?.reason, "Tool does not belong to this domain");
    const already = await manager.install(domain, ["already"], false, context);
    assert.equal(already[0]?.reason, "already-installed");
    assert.equal(already[0]?.verified, true);
    const denied = await manager.install(domain, ["denied"], false, context);
    assert.equal(denied[0]?.reason, "requires-approval");

    const guarded = await manager.install(
      domain,
      ["badplat", "nocmd", "root"],
      true,
      context,
    );
    assert.equal(guarded[0]?.reason, "unsupported-platform");
    assert.equal(guarded[1]?.reason, "no-install-command");
    assert.equal(guarded[2]?.reason, "requires-root");
    assert.equal(guarded[2]?.manualCommand, "echo root");
    assert.ok(guarded[2]?.eventId);
    assert.ok(store.dependencyEvents(20).length >= 1);
  } finally {
    store.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("DependencyManager: install/verify and all rollback outcomes", async () => {
  const dir = tempDir();
  const store = new Store(join(dir, "nexus.db"));
  store.migrate();
  try {
    const manager = new DependencyManager(store, new EnvironmentManager());
    const bogus = "nexus-no-such-tool-zzz";
    const domain = stubDomain({
      id: "dep",
      tools: [
        defineTool("ok", "Ok", "dep", "node", ["exec"], {
          installCommand: "true",
          supportedPlatforms: ["linux"],
        }),
        defineTool("rbok", "Rbok", "dep", bogus, ["exec"], {
          installCommand: "true",
          rollbackCommand: "echo rb-ok",
          supportedPlatforms: ["linux"],
        }),
        defineTool("rbnone", "Rbnone", "dep", bogus, ["exec"], {
          installCommand: "echo custom",
          supportedPlatforms: ["linux"],
        }),
        defineTool("rbfail", "Rbfail", "dep", bogus, ["exec"], {
          installCommand: "true",
          rollbackCommand: "false",
          supportedPlatforms: ["linux"],
        }),
      ],
    });
    // Mọi tool đều "chưa có" trong context → đi vào nhánh chạy lệnh cài đặt thật (lệnh vô hại).
    const results = await manager.install(
      domain,
      ["ok", "rbok", "rbnone", "rbfail"],
      true,
      makeContext(),
    );
    assert.equal(results[0]?.ok, true, JSON.stringify(results[0]));
    assert.equal(results[0]?.verified, true);
    assert.equal(results[0]?.reason, undefined);
    assert.equal(results[1]?.reason, "verify-failed-rolled-back");
    assert.equal(results[1]?.ok, false);
    assert.equal(results[2]?.reason, "verify-failed-rollback-unavailable");
    assert.equal(results[3]?.reason, "verify-failed-rollback-failed");
    assert.ok(results.every((r) => r.eventId !== undefined));
    assert.ok(store.dependencyEvents(20).length >= 6);
  } finally {
    store.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("runner: shellArgv, runCommand validation / success / non-zero / timeout", async () => {
  assert.deepEqual(shellArgv("echo hi"), ["/bin/bash", "-lc", "echo hi"]);
  const dir = tempDir();
  try {
    const ok = await runCommand("printf runner-ok", dir);
    assert.equal(ok.ok, true);
    assert.equal(ok.exitCode, 0);
    assert.match(ok.output, /runner-ok/);
    assert.equal(ok.timedOut, false);
    assert.ok(ok.durationMs >= 0);

    const failed = await runCommand("exit 7", dir);
    assert.equal(failed.ok, false);
    assert.equal(failed.exitCode, 7);

    const timedOut = await runCommand("sleep 3", dir, 60);
    assert.equal(timedOut.timedOut, true);
    assert.equal(timedOut.ok, false);
    assert.equal(timedOut.exitCode, 124);

    const badCwd = await runCommand("echo x", undefined as any).then(
      () => null,
      (error: any) => error,
    );
    assert.equal(badCwd?.code, "E_VALIDATION");
    const badCommand = await runCommand("   ", dir).then(
      () => null,
      (error: any) => error,
    );
    assert.equal(badCommand?.code, "E_VALIDATION");
    const nonString = await runCommand(42 as any, dir).then(
      () => null,
      (error: any) => error,
    );
    assert.equal(nonString?.code, "E_VALIDATION");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("rollback: deriveRollbackCommand cho mọi manager và trường hợp không suy được", () => {
  assert.equal(deriveRollbackCommand(null), null);
  assert.equal(
    deriveRollbackCommand("apt install -y curl"),
    "apt-get remove -y curl",
  );
  assert.equal(
    deriveRollbackCommand("python3 -m pip install -y req"),
    "python3 -m pip uninstall -y req",
  );
  assert.equal(
    deriveRollbackCommand("pip install req"),
    "python3 -m pip uninstall -y req",
  );
  assert.equal(
    deriveRollbackCommand("uv pip install req"),
    "uv pip uninstall req",
  );
  assert.equal(
    deriveRollbackCommand("cargo install tool"),
    "cargo uninstall tool",
  );
  assert.equal(
    deriveRollbackCommand("dnf install -y tool"),
    "dnf remove -y tool",
  );
  assert.equal(
    deriveRollbackCommand("pacman -S tool --noconfirm"),
    "pacman -R tool",
  );
  assert.equal(
    deriveRollbackCommand("brew install tool"),
    "brew uninstall tool",
  );
  assert.equal(
    deriveRollbackCommand("zypper install -y tool"),
    "zypper remove -y tool",
  );
  assert.equal(
    deriveRollbackCommand("npm install -g tool"),
    "npm uninstall -g tool",
  );
  assert.equal(deriveRollbackCommand("echo custom"), null);
});

/* --------------------------------------------------- renderer helper: actions */

const resetRendererStore = (): any => {
  const store = {
    settings: { "app.standaloneChat": true } as Record<string, unknown>,
    activeProjectId: "p0",
    lastDomain: "web",
    opened: undefined as string | undefined,
    route: undefined as any,
    toastMsg: undefined as any,
    openedSession: undefined as any,
    setActiveProject(id: string) {
      this.opened = id;
    },
    navigate(route: any) {
      this.route = route;
    },
    toast(message: any) {
      this.toastMsg = message;
    },
    openSession(id: string, projectId: string) {
      this.openedSession = { id, projectId };
    },
  };
  (globalThis as any).__ACT_STORE__ = store;
  (globalThis as any).__ACT_API__ = {};
  (globalThis as any).__ACT_INVALIDATED__ = false;
  (globalThis as any).__ACT_DEFAULTS__ = {
    "projects.pick": { path: "/tmp/probe-project" },
    "projects.open": { id: "p1" },
    "sessions.create": { id: "s1", projectId: null },
  };
  return store;
};

test("openProject: success, no selection, IPC error", async () => {
  const dir = tempDir();
  try {
    let store = resetRendererStore();
    await openProject();
    assert.equal(store.opened, "p1");
    assert.equal((globalThis as any).__ACT_INVALIDATED__, true);
    assert.deepEqual(store.route, { name: "home" });

    store = resetRendererStore();
    (globalThis as any).__ACT_DEFAULTS__["projects.pick"] = null;
    await openProject();
    assert.equal(store.opened, undefined);
    assert.equal(store.route, undefined);

    store = resetRendererStore();
    (globalThis as any).__ACT_API__["projects.pick"] = async () => {
      throw new Error("picker down");
    };
    await openProject();
    assert.equal(store.toastMsg.level, "error");
    assert.match(store.toastMsg.body, /picker down/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("newSession: explicit options, standalone defaults and IPC error", async () => {
  let created: any = null;
  let store = resetRendererStore();
  (globalThis as any).__ACT_API__["sessions.create"] = async (input: any) => {
    created = input;
    return { id: "s explicit", projectId: input.projectId };
  };
  assert.equal(
    await newSession({
      projectId: "px",
      mode: "plan" as any,
      title: "Tiêu đề",
    }),
    "s explicit",
  );
  assert.equal(created.projectId, "px");
  assert.equal(created.mode, "plan");
  assert.equal(created.title, "Tiêu đề");
  assert.deepEqual(store.openedSession, { id: "s explicit", projectId: "px" });
  assert.equal((globalThis as any).__ACT_INVALIDATED__, true);

  store = resetRendererStore();
  store.settings["agent.defaultMode"] = "review";
  store.settings["agent.permissionMode"] = "elevated";
  created = null;
  (globalThis as any).__ACT_API__["sessions.create"] = async (input: any) => {
    created = input;
    return { id: "s default", projectId: null };
  };
  assert.equal(await newSession(), "s default");
  assert.equal(created.projectId, null, "standalone chat không gán projectId");
  assert.equal(created.mode, "review");
  assert.equal(created.permissionMode, "elevated");

  store = resetRendererStore();
  (globalThis as any).__ACT_API__["sessions.create"] = async () => {
    throw new Error("create down");
  };
  assert.equal(await newSession(), null);
  assert.equal(store.toastMsg.level, "error");
  assert.match(store.toastMsg.body, /create down/);
});

/* -------------------------------------------- renderer helper: task-status */

test("task-status: rank known/unknown states and stable sort", () => {
  assert.equal(taskStateRank("running"), 0);
  assert.equal(taskStateRank("waiting_tool"), 1);
  assert.equal(taskStateRank("completed"), 9);
  assert.equal(taskStateRank("not-a-state"), 10);
  const tasks = [
    { id: "a", state: "completed" },
    { id: "b", state: "running" },
    { id: "c", state: "unknown-x" },
    { id: "d", state: "queued" },
  ];
  assert.deepEqual(
    (sortTasksByState(tasks) as Array<{ id: string; state: string }>).map(
      (t) => t.id,
    ),
    ["b", "d", "a", "c"],
  );
  assert.deepEqual(
    tasks.map((t) => t.id),
    ["a", "b", "c", "d"],
    "sort không được đổi mảng gốc",
  );
});
