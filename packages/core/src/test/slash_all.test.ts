// Bài tập: parseSlash/listCommands/expandTemplate (thuần) + MỌI lệnh BUILTIN_COMMANDS
// qua runSlash với store/kernel/api được mock bằng node:module registerHooks.
// Chạy: PATH=/usr/bin:$PATH node --experimental-strip-types --test packages/core/src/test/slash_all.test.ts
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";

const LIB = "../../../../apps/desktop/src/renderer/src/lib/";

// Kernel mock: mọi api.<ns>.<method>() đều đi qua bảng defaults/overrides toàn cục.
const KERNEL_SOURCE = `
const method = (ns, name) => (...args) => {
  const key = ns + '.' + name
  const overrides = globalThis.__API_OVERRIDES__ ?? {}
  if (Object.prototype.hasOwnProperty.call(overrides, key)) return overrides[key](...args)
  if (Object.prototype.hasOwnProperty.call(overrides, name)) return overrides[name](...args)
  const defaults = globalThis.__API_DEFAULTS__ ?? {}
  const value = Object.prototype.hasOwnProperty.call(defaults, key) ? defaults[key] : defaults[name]
  return Promise.resolve(typeof value === 'function' ? value(...args) : (value ?? null))
}
const namespaceFor = (ns) => new Proxy({}, { get: (_t, p) => method(ns, String(p)) })
export const api = new Proxy({}, { get: (_t, p) => namespaceFor(String(p)) })
export const queryClient = { invalidateQueries: async () => undefined, invalidateQueries: async () => undefined }
export const qk = new Proxy({}, { get: (_t, p) => (...parts) => [String(p), ...parts] })
export const useAppStore = {
  getState: () => globalThis.__MOCK_STORE__,
  setState: (patch) => Object.assign(globalThis.__MOCK_STORE__, patch),
}
`;

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "../kernel" || specifier.endsWith("/kernel")) {
      return { url: "mock:nexus-kernel", format: "module", shortCircuit: true };
    }
    // Một số import renderer dùng đường dẫn không đuôi .ts.
    if (specifier.startsWith(".") && !/\.[cm]?[jt]sx?$/i.test(specifier)) {
      try {
        return nextResolve(`${specifier}.ts`, context);
      } catch {
        // giữ nguyên để nextResolve báo lỗi gốc
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === "mock:nexus-kernel") {
      return { format: "module", source: KERNEL_SOURCE, shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});

const { BUILTIN_COMMANDS, expandTemplate, listCommands, parseSlash } =
  await import(`${LIB}slash-parse.ts`);
const { runSlash } = await import(`${LIB}slash.ts`);

Object.defineProperty(globalThis, "navigator", {
  value: { clipboard: { writeText: async () => undefined } },
  configurable: true,
});
(globalThis as any).window = { close: () => undefined };

const defaults: Record<string, unknown> = {
  messages: [
    { id: "m1", role: "user", content: "first" },
    { id: "m2", role: "assistant", content: "reply" },
    { id: "m3", role: "user", content: "last" },
  ],
  rewind: { removed: 2, reverted: 1 },
  duplicate: { id: "copy-id", projectId: "p1" },
  export: { markdown: "# export" },
  get: { pinned: false, permissionMode: "workspace-write", mode: "agent" },
  create: { id: "new-id", projectId: "p1" },
  update: { ok: true },
  list: [
    {
      id: "m1",
      modelId: "gpt-5",
      displayName: "OpenAI/GPT-5",
      providerId: "p1",
      isDefault: true,
      reasoningEffort: "medium",
      variant: "",
    },
  ],
  status: {
    clean: false,
    files: [{ path: "a.ts" }],
    isRepo: true,
    branch: "main",
    ahead: 0,
    behind: 0,
  },
  diff: { diff: "diff --git a/a.ts b/a.ts\n+change" },
  log: [{ hash: "abcdef1234567", subject: "init" }],
  branches: { current: "main", all: ["main"] },
  commit: { hash: "abcdef1234567" },
  searchCode: [{ path: "a.ts", line: 1, preview: "TODO" }],
  tools: [{ name: "read_file" }],
  sandboxPolicy: {
    rules: [{ risk: "read", inside: "allow", outside: "deny" }],
  },
  active: [],
  delegate: { title: "sub", sessionId: "sub-session" },
  summary: {
    requests: 1,
    estimatedCostUsd: 0.1,
    inputTokens: 10,
    outputTokens: 20,
  },
  stats: {
    turns: 1,
    inputTokens: 10,
    outputTokens: 20,
    cachedTokens: 0,
    ttftCount: 0,
    ttftMs: 0,
  },
  "stats.session": {
    turns: 1,
    inputTokens: 10,
    outputTokens: 20,
    cachedTokens: 0,
    ttftCount: 0,
    ttftMs: 0,
  },
  "search.global": {
    files: [{ path: "a.ts", line: 1 }],
    sessions: [],
    tasks: [],
  },
  "app.logs": ["line-one", "line-two"],
  approve: { ok: true },
  "git.fetch": "fetched",
  "git.pull": "pulled",
  "git.push": "pushed",
  "git.discard": null,
  stopAfterTurn: { stopped: true },
  contextUsage: {
    percent: 10,
    totalTokens: 100,
    contextWindow: 1000,
    messageCount: 2,
    toolCount: 1,
  },
};
(globalThis as any).__API_DEFAULTS__ = defaults;
(globalThis as any).__API_OVERRIDES__ = {};

const resetStore = (): void => {
  (globalThis as any).__MOCK_STORE__ = {
    settings: {},
    theme: "dark",
    approvals: [{ id: "approval-1" }],
    undonePrompt: null,
    toasts: [],
    commands: [],
    toast(payload: unknown) {
      this.toasts.push(payload);
    },
    pushCommand(sessionId: string, payload: unknown) {
      this.commands.push({ sessionId, ...(payload as object) });
    },
    setSetting(key: string, value: unknown) {
      this.settings[key] = value;
    },
    setTheme(next: string) {
      this.theme = next;
    },
    focusComposer() {},
    setUndonePrompt(value: unknown) {
      this.undonePrompt = value;
    },
    removeApproval(id: string) {
      this.approvals = this.approvals.filter(
        (entry: { id: string }) => entry.id !== id,
      );
    },
    openSession() {},
    navigate() {},
    setActiveProject() {},
  };
};

const makeCtx = (overrides: Record<string, unknown> = {}) => {
  const sent: Array<{ prompt: string; mode?: string }> = [];
  const drafts: string[] = [];
  const ctx = {
    sessionId: "s1",
    projectId: "p1",
    taskId: "t1",
    mode: "agent",
    running: false,
    custom: [] as Array<{
      name: string;
      description: string;
      template: string;
      source: string;
      path: string;
    }>,
    send: async (prompt: string, mode?: string) => {
      sent.push({ prompt, mode });
    },
    setDraft: (text: string) => {
      drafts.push(text);
    },
    ...overrides,
  };
  return { ctx, sent, drafts };
};

test("parseSlash: các dạng cơ bản", () => {
  assert.deepEqual(parseSlash("/new"), { name: "new", input: "" });
  assert.deepEqual(parseSlash("/model  gpt-5 "), {
    name: "model",
    input: "gpt-5",
  });
  assert.deepEqual(parseSlash("/New"), { name: "new", input: "" });
  assert.deepEqual(parseSlash("/goal\txong"), { name: "goal", input: "xong" });
  assert.deepEqual(parseSlash("/diff\nx"), { name: "diff", input: "x" });
  assert.equal(parseSlash("hello"), null);
  assert.equal(parseSlash(""), null);
  assert.deepEqual(parseSlash("/"), { name: "", input: "" });
  assert.deepEqual(parseSlash("/agent review"), {
    name: "agent",
    input: "review",
  });
});

test("listCommands + expandTemplate", () => {
  assert.equal(listCommands([], "").length, BUILTIN_COMMANDS.length);
  assert.deepEqual(
    listCommands([], "und").map((c: { name: string }) => c.name),
    ["undo"],
  );
  assert.equal(
    listCommands([], "tóm tắt").some(
      (c: { name: string }) => c.name === "compact",
    ),
    true,
  );
  const custom = [
    {
      name: "deploy",
      description: "Ship to staging",
      template: "Ship $ARGUMENTS",
      source: "project" as const,
      path: "x",
    },
  ];
  assert.equal(listCommands(custom, "dep")[0]?.category, "Lệnh riêng");
  assert.equal(listCommands(custom, "staging")[0]?.name, "deploy");
  assert.equal(expandTemplate("Fix $ARGUMENTS now", "auth"), "Fix auth now");
  assert.equal(expandTemplate("Review this", "extra"), "Review this\n\nextra");
  assert.equal(expandTemplate("Review this", ""), "Review this");
});

test("runSlash: MỌI lệnh built-in được xử lý", async () => {
  assert.ok(BUILTIN_COMMANDS.length >= 50);
  for (const command of BUILTIN_COMMANDS) {
    resetStore();
    const { ctx } = makeCtx();
    const handled = await runSlash(command.name, "test-input", ctx as any);
    assert.equal(handled, true, `lệnh /${command.name} không được xử lý`);
  }
});

test("runSlash: lệnh riêng và alias", async () => {
  resetStore();
  const { ctx, sent } = makeCtx({
    custom: [
      {
        name: "deploy",
        description: "Ship",
        template: "Ship $ARGUMENTS",
        source: "project",
        path: ".nexus/commands/deploy.md",
      },
    ],
  });
  assert.equal(await runSlash("deploy", "staging", ctx as any), true);
  assert.equal(sent.at(-1)?.prompt, "Ship staging");

  resetStore();
  const aliasCtx = makeCtx();
  assert.equal(
    await runSlash("approvals", "workspace-write", aliasCtx.ctx as any),
    true,
  );
  assert.equal(
    (globalThis as any).__MOCK_STORE__.settings["agent.permissionMode"],
    "workspace-write",
  );

  resetStore();
  const unknownCtx = makeCtx();
  assert.equal(
    await runSlash("khong-ton-tai", "", unknownCtx.ctx as any),
    false,
  );
});

test("runSlash: IPC ném lỗi vẫn trả về và hiện error toast", async () => {
  resetStore();
  const overrides = (globalThis as any).__API_OVERRIDES__ as Record<
    string,
    unknown
  >;
  overrides["git.status"] = async () => {
    throw new Error("IPC down");
  };
  try {
    const { ctx } = makeCtx();
    assert.equal(await runSlash("status", "", ctx as any), true);
    const state = (globalThis as any).__MOCK_STORE__;
    assert.equal(state.toasts.at(-1)?.level, "error");
    assert.match(String(state.toasts.at(-1)?.body), /IPC down/);
    assert.equal(state.commands.at(-1)?.level, "error");
  } finally {
    delete overrides["git.status"];
  }
});
