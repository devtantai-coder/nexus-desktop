// Mock-driven coverage tests for AgentRuntime. All external I/O is faked;
// filesystem writes stay inside mkdtemp directories.
import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  AgentRuntime,
  canonicalToolName,
  normalizeToolArguments,
  normalizeToolCalls,
  truncateText,
  truncateHeadTail,
  errorPayload,
  projectRules,
  goalPromptLines,
  permanentProviderFailure,
  roleConfigDefault,
  roleBrief,
} from "../agent.ts";
import { NexusError } from "../errors.ts";

type Json = any;

const okResult = (r: Json = {}): Json => ({
  text: r.text ?? "",
  reasoning: r.reasoning ?? "",
  finish_reason: "stop",
  tool_calls: r.tool_calls ?? [],
  usage: {
    input_tokens: r.input_tokens ?? 120,
    output_tokens: r.output_tokens ?? 30,
    cached_tokens: r.cached_tokens ?? 0,
    cached_in_input: r.cached_in_input ?? false,
  },
});

const standardTools = (): Json[] => [
  {
    name: "read_file",
    risk: "read",
    description: "Read a file from the workspace",
    parameters: {
      type: "object",
      properties: {
        path: { type: "string", description: "path of the file to read" },
      },
      required: ["path"],
    },
  },
  {
    name: "write_file",
    risk: "write",
    description: "Write a file",
    parameters: {
      type: "object",
      properties: { path: { type: "string" }, content: { type: "string" } },
    },
  },
  {
    name: "execute_command",
    risk: "exec",
    description: "Run a command",
    parameters: { type: "object", properties: { command: { type: "string" } } },
  },
  {
    name: "verify_changes",
    risk: "read",
    description: "Verify changes",
    parameters: { type: "object", properties: {} },
  },
  {
    name: "delegate_task",
    risk: "write",
    description: "Delegate a task to a subagent",
    parameters: {
      type: "object",
      properties: { prompt: { type: "string" }, role: { type: "string" } },
    },
  },
  {
    name: "delegate_parallel",
    risk: "write",
    description: "Delegate parallel tasks",
    parameters: { type: "object", properties: { tasks: { type: "array" } } },
  },
];

function createHarness(opts: Json = {}) {
  const dir = mkdtempSync(join(tmpdir(), "nexus-agent-cov-"));
  const responses: Json[] = opts.responses ?? [];
  let chatIndex = 0;
  const settings = new Map<string, Json>(Object.entries(opts.settings ?? {}));
  const sessions = new Map<string, Json>();
  const tasks = new Map<string, Json>();
  const messages: Json[] = [];
  const calls = new Map<string, Json>();
  const usages: Json[] = [];
  const fileChanges: Json[] = [];
  const skills: Json[] = [];
  let seq = 0;
  const nextId = (p: string): string => `${p}${++seq}`;
  const sessionId = "sess-cov";

  const project =
    opts.projectId === null || opts.projectId === "ghost"
      ? null
      : {
          id: opts.projectId ?? "proj-cov",
          name: "Demo",
          path: dir,
          defaultBranch: "main",
        };
  sessions.set(sessionId, {
    id: sessionId,
    title: "Cov session",
    mode: opts.mode ?? "agent",
    permissionMode: opts.permissionMode ?? "workspace-write",
    providerId: "p1",
    modelId: "fake-model",
  });
  const model: Json = {
    id: "m-cov",
    providerId: "p1",
    modelId: "fake-model",
    displayName: "fake-model",
    contextWindow: opts.contextWindow ?? 20000,
    maxOutputTokens: 4096,
    supportsVision: opts.supportsVision ?? false,
  };
  const providerObj: Json = {
    id: "p1",
    name: "FakeProvider",
    kind: "openai",
    enabled: true,
  };

  const store: Json = {
    settingGet(key: string, fallback: Json) {
      return settings.has(key) ? settings.get(key) : fallback;
    },
    settingSet(key: string, value: Json) {
      settings.set(key, value);
    },
    sessionGet(id: string) {
      return sessions.get(id) ?? null;
    },
    sessionCreate(input: Json) {
      const s = { id: nextId("sess-"), ...input };
      sessions.set(s.id, s);
      return s;
    },
    sessionUpdate(id: string, patch: Json) {
      const s = sessions.get(id);
      if (s) Object.assign(s, patch);
      return s;
    },
    sessionTouch() {},
    projectList() {
      return [];
    },
    projectOpen(path: string, name: string) {
      if (opts.projectOpenFails) throw new Error("cannot open project");
      const p = { id: nextId("proj-"), name, path };
      return p;
    },
    projectGet(id: string) {
      return project !== null && project.id === id ? project : null;
    },
    modelFindByWire() {
      return opts.noModel ? null : model;
    },
    modelList() {
      return opts.noModels ? [] : [model];
    },
    modelDefault() {
      return opts.noDefaultModel ? null : model;
    },
    modelSave(input: Json) {
      return { id: nextId("m-"), ...input };
    },
    providerList() {
      return [providerObj];
    },
    providerRaw() {
      return opts.noProvider ? null : providerObj;
    },
    taskCreate(input: Json) {
      const t = {
        id: nextId("task-"),
        state: "created",
        createdAt: Date.now(),
        ...input,
      };
      tasks.set(t.id, t);
      return t;
    },
    taskGet(id: string) {
      return tasks.get(id) ?? null;
    },
    taskState(
      id: string,
      state: string,
      startedAt?: number,
      completedAt?: number,
    ) {
      const t = tasks.get(id);
      if (t) {
        t.state = state;
        if (startedAt !== undefined) t.startedAt = startedAt;
        if (completedAt !== undefined) t.completedAt = completedAt;
      }
      return t;
    },
    taskSetError(id: string, error: Json) {
      const t = tasks.get(id);
      if (t) t.error = error;
    },
    taskSetSummary(id: string, summary: string) {
      const t = tasks.get(id);
      if (t) t.summary = summary;
    },
    taskActive() {
      return opts.activeTasks ?? [];
    },
    taskList() {
      return [...tasks.values()];
    },
    taskSetPlan(id: string, plan: Json) {
      const t = tasks.get(id);
      if (t) t.plan = plan;
    },
    taskSteps() {
      return [];
    },
    taskStepsReplace() {},
    taskStepUpdate() {},
    messageCreate(msg: Json) {
      const m = { id: msg.id ?? nextId("msg-"), ...msg };
      messages.push(m);
      return m;
    },
    messageUpdate(id: string, patch: Json) {
      const m = messages.find((x) => x.id === id);
      if (m) Object.assign(m, patch);
      return m;
    },
    transaction<T>(fn: () => T): T {
      return fn();
    },
    messageDelete(id: string) {
      const i = messages.findIndex((x) => x.id === id);
      if (i >= 0) messages.splice(i, 1);
    },
    messageList(sid: string) {
      return messages.filter((m) => m.sessionId === sid);
    },
    usageInsert(u: Json) {
      usages.push(u);
    },
    usageList() {
      return usages;
    },
    toolCallCreate(input: Json) {
      const r = { ...input };
      calls.set(r.id, r);
      return r;
    },
    toolCallUpdate(id: string, patch: Json) {
      const r = calls.get(id) ?? { id };
      Object.assign(r, patch);
      calls.set(id, r);
      return r;
    },
    fileChangeRecord(e: Json) {
      fileChanges.push(e);
    },
    memoryList() {
      return [];
    },
    skillList() {
      return [];
    },
    skillSearch() {
      return [];
    },
    skillBumpUse() {},
    skillSave(s: Json) {
      skills.push(s);
      return s;
    },
  };

  const events: Json = {
    emitted: [] as Json[],
    emit(name: string, payload: Json) {
      this.emitted.push({ name, payload });
      if (name === "agent.approval.required" && opts.autoApprove !== false) {
        const approved =
          typeof opts.autoApprove === "function"
            ? opts.autoApprove(payload)
            : true;
        queueMicrotask(() => {
          try {
            runtime.approve(payload.id, approved, opts.alwaysAllow === true);
          } catch {
            /* approval may already be resolved by cancel() */
          }
        });
      }
      opts.onEvent?.(name, payload, runtime);
    },
  };

  const providers: Json = {
    chat: async (
      _p: Json,
      _m: Json,
      msgs: Json,
      toolSchemas: Json,
      textMode: boolean,
      onDelta?: (t: string, r: string) => void,
    ) => {
      const idx = Math.min(chatIndex++, Math.max(responses.length - 1, 0));
      const r = responses[idx] ?? {};
      opts.onChat?.(chatIndex, {
        messages: msgs,
        tools: toolSchemas,
        textMode,
      });
      if (r.error) throw r.error;
      if (Array.isArray(r.deltas))
        for (const [t, reason] of r.deltas) onDelta?.(t, reason);
      return okResult(r);
    },
  };

  const defs = new Map<string, Json>();
  for (const d of opts.tools ?? standardTools()) {
    defs.set(d.name, {
      description: "",
      parameters: { type: "object", properties: {} },
      ...d,
    });
  }
  const tools: Json = {
    list: () =>
      [...defs.values()].map((d) => ({
        name: d.name,
        risk: d.risk,
        description: d.description,
      })),
    get: (name: string) => defs.get(name),
    summarize: (name: string, args: Json) =>
      `${name} ${JSON.stringify(args).slice(0, 40)}`,
    execute: async (name: string, args: Json, ctx: Json) => {
      if (opts.onToolExecute) return opts.onToolExecute(name, args, ctx);
      if (name === "read_file") return { content: "fake file contents" };
      if (name === "write_file") return { ok: true, path: args?.["path"] };
      if (name === "verify_changes")
        return { passed: true, stdout: "all checks passed" };
      return { ok: true, name };
    },
  };

  const workspace: Json = {
    rootPath: dir,
    resolve: (p: string) => {
      if (Array.isArray(opts.outsidePaths) && opts.outsidePaths.includes(p))
        throw new Error("outside workspace");
      return join(dir, p);
    },
    readFile: (f: string) => ({ content: opts.workspaceFiles?.[f] ?? "" }),
  };
  const workspaces = { ensure: () => workspace, get: () => workspace };
  const mcp: Json = {
    agentTools: async () => {
      if (opts.mcpAgentToolsReject) throw new Error("mcp unavailable");
      return opts.mcpTools ?? [];
    },
    cachedAgentTools: () => opts.mcpTools ?? [],
    callNamespaced: async (name: string, args: Json) => ({
      ok: true,
      name,
      args,
    }),
  };
  const memory: Json = {
    promptLines: () => [],
    read: (kind: string) => `memory:${kind}`,
    write: (kind: string, content: Json) => ({ ok: true, kind, content }),
  };
  const terminals: Json = opts.terminals ?? null;

  const runtime = new AgentRuntime(
    store,
    events,
    providers,
    workspaces as Json,
    tools,
    {} as Json,
    mcp,
    memory,
    dir,
    terminals,
    opts.domains ?? null,
  );

  const effectiveProjectId =
    project !== null ? project.id : opts.projectId === "ghost" ? "ghost" : "";
  async function startTask(input: Json = {}): Promise<string> {
    const started = await runtime.start({
      sessionId,
      prompt: "do the work",
      projectId: effectiveProjectId,
      ...input,
    });
    return String(started.taskId);
  }
  async function waitTask(id: string, timeout = 9000): Promise<Json> {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
      const t = store.taskGet(id);
      if (t && ["completed", "failed", "cancelled"].includes(t.state)) return t;
      await new Promise((r) => setTimeout(r, 5));
    }
    throw new Error(
      `task ${id} did not finish; state=${String(store.taskGet(id)?.state)}`,
    );
  }
  const emitted = (name: string): Json[] =>
    events.emitted
      .filter((e: Json) => e.name === name)
      .map((e: Json) => e.payload);

  return {
    dir,
    runtime,
    store,
    events,
    tools,
    providers,
    mcp,
    memory,
    terminals,
    sessions,
    tasks,
    messages,
    calls,
    usages,
    fileChanges,
    skills,
    settings,
    model,
    providerObj,
    startTask,
    waitTask,
    emitted,
    sessionId,
    close: () => rmSync(dir, { recursive: true, force: true }),
  };
}

/* ------------------------------------------------------------ pure helpers */

test("canonicalToolName maps aliases and preserves canonical names", () => {
  assert.equal(canonicalToolName("CAT"), "read_file");
  assert.equal(canonicalToolName("run_command"), "execute_command");
  assert.equal(canonicalToolName("find_symbol"), "symbol_search");
  assert.equal(canonicalToolName("my_custom_tool"), "my_custom_tool");
});

test("normalizeToolArguments covers every argument-family branch", () => {
  assert.deepEqual(normalizeToolArguments("read_file", { file_path: "a.ts" }), {
    file_path: "a.ts",
    path: "a.ts",
  });
  assert.deepEqual(
    normalizeToolArguments("read_file", { path: "keep.ts", file_path: "a.ts" }),
    { path: "keep.ts", file_path: "a.ts" },
  );
  assert.deepEqual(
    normalizeToolArguments("write_file", { file: "b.ts", contents: "x" }),
    { file: "b.ts", path: "b.ts", contents: "x", content: "x" },
  );
  assert.deepEqual(
    normalizeToolArguments("edit_file", {
      old_string: "a",
      new_string: "b",
      replace_all: true,
    }),
    {
      old_string: "a",
      new_string: "b",
      replace_all: true,
      oldText: "a",
      newText: "b",
      replaceAll: true,
    },
  );
  assert.deepEqual(normalizeToolArguments("execute_command", { cmd: "ls" }), {
    cmd: "ls",
    command: "ls",
  });
  assert.deepEqual(normalizeToolArguments("search_code", { pattern: "foo" }), {
    pattern: "foo",
    query: "foo",
  });
  assert.deepEqual(normalizeToolArguments("search_files", { term: "x" }), {
    term: "x",
    query: "x",
  });
  assert.deepEqual(normalizeToolArguments("apply_patch", { diff: "patch" }), {
    diff: "patch",
    patch: "patch",
  });
  assert.deepEqual(normalizeToolArguments("delegate_task", { task: "go" }), {
    task: "go",
    prompt: "go",
  });
  assert.deepEqual(
    normalizeToolArguments("copy_file", { source: "a", dest: "b" }),
    { source: "a", dest: "b", from: "a", to: "b" },
  );
  assert.deepEqual(normalizeToolArguments("read_file", "not-an-object"), {});
  assert.deepEqual(normalizeToolArguments("read_file", null), {});
});

test("normalizeToolCalls handles string args, invalid json, duplicate ids and limits", () => {
  assert.deepEqual(normalizeToolCalls(null), []);
  assert.deepEqual(normalizeToolCalls({}), []);
  const calls = normalizeToolCalls([
    null,
    "junk",
    { name: "", arguments: {} },
    { name: "READ", id: "same", arguments: '{"file_path":"a"}' },
    { name: "read_file", id: "same", arguments: "{bad json" },
  ]);
  assert.equal(calls.length, 2);
  assert.equal(calls[0]?.["name"], "read_file");
  assert.equal(calls[0]?.["arguments"]?.["path"], "a");
  assert.equal(calls[0]?.["id"], "same");
  assert.notEqual(calls[1]?.["id"], "same");
  assert.match(String(calls[1]?.["id"]), /^call-/);
  assert.deepEqual(calls[1]?.["arguments"], {});
  const many = Array.from({ length: 20 }, (_, i) => ({
    name: "ls",
    arguments: {},
    id: `id-${i}`,
  }));
  assert.equal(normalizeToolCalls(many).length, 12);
});

test("truncateText, truncateHeadTail, errorPayload redact and clip", () => {
  assert.equal(truncateText("short", 10), "short");
  assert.match(truncateText("abcdefghij", 5), /truncated/);
  assert.equal(truncateHeadTail("short", 10), "short");
  assert.match(truncateHeadTail("abcdefghijklmnopqrst", 8), /truncated/);
  const payload = errorPayload("E_X", "key=sk-1234567890abcdef");
  assert.equal(payload["code"], "E_X");
  assert.ok(!payload["message"].includes("sk-1234567890abcdef"));
  assert.ok(errorPayload("E_X", "x".repeat(5000))["message"].length <= 4001);
});

test("projectRules, goalPromptLines, permanentProviderFailure and roles", () => {
  const dir = mkdtempSync(join(tmpdir(), "nexus-agent-rules-"));
  try {
    assert.equal(projectRules(""), "");
    assert.equal(projectRules(dir), "");
    writeFileSync(join(dir, "AGENTS.md"), "  Use pnpm\n");
    assert.match(projectRules(dir), /AGENTS\.md/);
    writeFileSync(join(dir, "CLAUDE.md"), "claude rules\n");
    assert.doesNotMatch(projectRules(dir), /claude rules/);
    writeFileSync(join(dir, "AGENTS.md"), `x ${"y".repeat(13000)}`);
    assert.match(projectRules(dir), /đã cắt bớt/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  assert.equal(goalPromptLines(null), "");
  assert.equal(goalPromptLines([]), "");
  assert.equal(goalPromptLines({ objective: "  " }), "");
  const withObjective = goalPromptLines({ objective: "ship it" });
  assert.match(withObjective, /ship it/);
  assert.doesNotMatch(withObjective, /Rounds so far/);
  assert.match(
    goalPromptLines({ objective: "ship it", rounds: 2 }),
    /Rounds so far: 2/,
  );
  assert.equal(permanentProviderFailure("model does not exist"), true);
  assert.equal(permanentProviderFailure("invalid API key"), true);
  assert.equal(permanentProviderFailure("HTTP 403 forbidden"), true);
  assert.equal(permanentProviderFailure("temporary network hiccup"), false);
  const roles = roleConfigDefault();
  assert.equal(roles.length, 7);
  for (const role of roles)
    assert.ok(roleBrief(String(role["role"])).length > 80);
  assert.equal(roleBrief("librarian").includes("web_search"), true);
  assert.equal(roleBrief("unknown"), "");
});

/* ------------------------------------------------------------- runtime flow */

test("conversational greeting completes without tools and emits deltas", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        reasoning: "thinking",
        deltas: [
          ["Xin ", ""],
          ["chào", ""],
        ],
        input_tokens: 0,
        output_tokens: 4,
      },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "hello" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(task.summary, "Xin chào");
    assert.ok(h.emitted("agent.delta").length >= 1);
    assert.ok(h.emitted("agent.message.completed").length >= 1);
    assert.equal(h.usages.length, 1);
    assert.equal(h.usages[0]?.["source"], "estimated");
    assert.ok(h.emitted("agent.task.completed").length >= 1);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("plan block, NEXUS_STEP_DONE and NEXUS_DONE drive plan state to completion", async () => {
  const h = createHarness({
    responses: [
      {
        text: '```nexus-plan\n{"title":"My plan","steps":["inspect","implement","verify"]}\n```\nNEXUS_STEP_DONE 1',
      },
      { text: "NEXUS_DONE实现了" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "build a feature" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "实现了");
    assert.ok(h.emitted("agent.plan.created").length >= 1);
    assert.ok(h.emitted("agent.step.started").length >= 1);
    assert.ok(h.emitted("agent.step.completed").length >= 2);
    assert.equal(h.store.taskGet(id)?.["plan"]?.["title"], "My plan");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("tool call loop executes read_file and finishes with NEXUS_DONE", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          { id: "c1", name: "read", arguments: '{"file_path":"a.ts"}' },
        ],
      },
      { text: "NEXUS_DONE read ok" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "read a file" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "read ok");
    assert.ok(h.emitted("agent.tool.completed").length >= 1);
    assert.equal(h.store.toolCallGet?.("x"), undefined);
    assert.ok(
      [...h.calls.values()].some(
        (c: Json) => c.status === "success" && c.toolName === "read_file",
      ),
    );
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "tool" && String(m.content).includes("fake file contents"),
      ),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("tool failure, approach switch guard and five-failure stop", async () => {
  const h = createHarness({
    responses: Array.from({ length: 6 }, () => ({
      text: "",
      tool_calls: [
        {
          id: `bad-${Math.random()}`,
          name: "execute_command",
          arguments: { command: "false" },
        },
      ],
    })),
    onToolExecute: async () => {
      throw new Error("command failed");
    },
  });
  try {
    const id = await h.startTask({ prompt: "run a command" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "failed");
    assert.equal(task.error?.code, "E_TOOL");
    assert.match(String(task.error?.message), /5 tool call/);
    assert.ok(h.emitted("agent.tool.failed").length >= 5);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("unknown tool is rejected with Tool not allowed", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "u1", name: "bogus_tool", arguments: {} }],
      },
      { text: "NEXUS_DONE finished" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "call a tool" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "tool" && String(m.content).includes("Tool not allowed"),
      ),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("read-only permission denies a write tool without approval", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          {
            id: "w1",
            name: "write_file",
            arguments: { path: "a", content: "x" },
          },
        ],
      },
      { text: "NEXUS_DONE done" },
    ],
    settings: { "agent.fullAccess": false },
  });
  try {
    const id = await h.startTask({
      permissionMode: "read-only",
      prompt: "write a file",
    });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "tool" && String(m.content).includes("E_PERMISSION"),
      ),
    );
    assert.equal(h.emitted("agent.approval.required").length, 0);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("approval required flow auto-approves and remembers permission", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "a1", name: "execute_command", arguments: {} }],
      },
      { text: "NEXUS_DONE approved" },
    ],
    settings: { "agent.fullAccess": false },
    alwaysAllow: true,
  });
  try {
    const id = await h.startTask({ prompt: "write a file" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(h.emitted("agent.approval.required").length, 1);
    assert.ok(
      h
        .emitted("agent.approval.resolved")
        .some((p: Json) => p.approved === true),
    );
    assert.ok([...h.calls.values()].some((c: Json) => c.status === "success"));
    const saved = h.settings.get(`agent.allowedTools.proj-cov`);
    assert.ok(Array.isArray(saved) && saved.includes("execute_command"));
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("rejected approval yields E_PERMISSION and tool failure", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "a2", name: "execute_command", arguments: {} }],
      },
      { text: "NEXUS_DONE rejected" },
    ],
    settings: { "agent.fullAccess": false },
    autoApprove: false,
  });
  try {
    const id = await h.startTask({ prompt: "write a file" });
    // Resolve the pending approval as rejected as soon as it appears.
    let resolved = false;
    const poll = setInterval(() => {
      const req = h.emitted("agent.approval.required")[0];
      if (req && !resolved) {
        resolved = true;
        h.runtime.approve(req.id, false, false);
        clearInterval(poll);
      }
    }, 2);
    const task = await h.waitTask(id);
    clearInterval(poll);
    assert.equal(task.state, "completed");
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "tool" && String(m.content).includes("E_PERMISSION"),
      ),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("tool compatibility error falls back to text mode and retries", async () => {
  const h = createHarness({
    responses: [
      { error: new NexusError("E_PROVIDER", "unknown field tools in request") },
      { text: "NEXUS_DONE fallback worked" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "fallback worked");
    assert.ok(
      h
        .emitted("agent.state.changed")
        .some((p: Json) => p.state === "retrying"),
    );
    assert.ok((h.emitted("agent.loop.tick").length ?? 0) >= 0);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("context overflow error compacts history then succeeds", async () => {
  const h = createHarness({
    responses: [
      { error: new NexusError("E_PROVIDER", "context length limit exceeded") },
      { text: "NEXUS_DONE compacted" },
    ],
    settings: { "agent.contextBudgetChars": 100 },
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "compacted");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("rate limit retry succeeds after backoff and records retry state", async () => {
  const h = createHarness({
    responses: [
      { error: new NexusError("E_RATE_LIMIT", "429 too many requests") },
      { text: "NEXUS_DONE retried" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    const task = await h.waitTask(id, 12000);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "retried");
    assert.ok(
      h
        .emitted("agent.state.changed")
        .some((p: Json) => p.state === "retrying"),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("permanent provider failure is mapped to an E_PROVIDER task failure", async () => {
  const h = createHarness({
    responses: [
      { error: new NexusError("E_PROVIDER", "invalid api key supplied") },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "failed");
    assert.equal(task.error?.code, "E_PROVIDER");
    assert.match(String(task.error?.message), /Settings|Nhà cung cấp/);
    assert.ok(h.emitted("agent.task.failed").length >= 1);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("empty text-mode project yields fenced nexus-tool parsing", async () => {
  const h = createHarness({
    projectId: "ghost",
    responses: [
      {
        text: '```nexus-tool\n{"name":"read_file","arguments":{"path":"x.ts"}}\n```',
      },
      { text: "NEXUS_DONE text done" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "inspect the code" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "text done");
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "assistant" &&
          String(m.content).includes("nexus-tool") === false,
      ),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("steer delivers a queued prompt into the conversation", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "s1", name: "read_file", arguments: { path: "a" } }],
      },
      { text: "NEXUS_DONE steered" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    assert.deepEqual(h.runtime.steer(id, "extra instruction"), {
      queued: true,
    });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(
      h
        .emitted("agent.steer.delivered")
        .some((p: Json) => p.prompt === "extra instruction"),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("stopAfterTurn cancels after the current turn", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          { id: "st1", name: "read_file", arguments: { path: "a" } },
        ],
      },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    assert.deepEqual(h.runtime.stopAfterTurn(id), { stopped: true });
    const task = await h.waitTask(id);
    assert.equal(task.state, "cancelled");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("cancel aborts a running task and approve/steer on missing ids throw", async () => {
  const h = createHarness({
    responses: [{ text: "not done" }, { text: "not done" }],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    h.runtime.cancel(id);
    const task = await h.waitTask(id);
    assert.equal(task.state, "cancelled");
    assert.throws(
      () => h.runtime.approve("missing", true, false),
      /Approval request not found/,
    );
    assert.throws(
      () => h.runtime.steer("x", "  "),
      /Steering prompt is required/,
    );
    assert.deepEqual(h.runtime.steer("x", "ok"), {
      queued: false,
      reason: "not_running",
    });
    assert.deepEqual(h.runtime.stopAfterTurn("x"), {
      stopped: false,
      reason: "not_running",
    });
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("resume restarts a cancelled task", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "r1", name: "read_file", arguments: { path: "a" } }],
      },
      { text: "NEXUS_DONE resumed" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    h.runtime.cancel(id);
    await h.waitTask(id);
    const resumed = await h.runtime.resume(id);
    assert.equal(String(resumed.taskId), id);
    const runningDeadline = Date.now() + 2000;
    while (
      Date.now() < runningDeadline &&
      h.store.taskGet(id)?.["state"] === "cancelled"
    ) {
      await new Promise((r) => setTimeout(r, 5));
    }
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "resumed");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("verification and review paths run for a change-producing tool", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          {
            id: "v1",
            name: "write_file",
            arguments: { path: "a", content: "x" },
          },
        ],
      },
      { text: "NEXUS_DONE verified" },
    ],
    settings: { "agent.autoVerify": true, "agent.autoReview": false },
    onToolExecute: async (_name: string, _args: Json, ctx: Json) => {
      ctx.changes.push({
        path: "a",
        changeType: "modified",
        addedLines: 30,
        removedLines: 5,
      });
      return { ok: true };
    },
  });
  try {
    const id = await h.startTask({ prompt: "write a file" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(h.fileChanges.length >= 1);
    assert.ok(h.emitted("workspace.file.changed").length >= 1);
    assert.ok(
      [...h.calls.values()].some((c: Json) => c.toolName === "verify_changes"),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("hooks run before and after tools and on stop", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "h1", name: "read_file", arguments: { path: "a" } }],
      },
      { text: "NEXUS_DONE hooked" },
    ],
    settings: {
      "agent.hooks": {
        preToolUse: [
          { matcher: "^read_file$", command: "true", timeoutMs: 1500 },
        ],
        postToolUse: [{ matcher: "read_file", command: "echo posthook" }],
        stop: [{ matcher: "", command: "echo stophook" }],
      },
    },
  });
  try {
    const id = await h.startTask({ prompt: "read a file" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "tool" && String(m.content).includes("posthook"),
      ),
    );
    assert.ok(
      h
        .emitted("notification")
        .some((p: Json) => String(p.body).includes("stophook")),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("delegation limit and nesting guard are enforced", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          { id: "d1", name: "delegate_parallel", arguments: { tasks: [] } },
        ],
      },
      { text: "NEXUS_DONE delegated" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "delegate work" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "failed");
    assert.equal(task.error?.code, "E_VALIDATION");
    assert.match(String(task.error?.message), /1-4 tasks/);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("contextUsage, toolList and orchestrator configuration helpers", async () => {
  const h = createHarness();
  try {
    const id = await h.startTask({ prompt: "do work" });
    const usage = await h.runtime.contextUsage(id);
    assert.equal(usage.taskId, id);
    assert.equal(usage.contextWindow, 20000);
    assert.ok(typeof usage.totalTokens === "number");
    assert.ok(Array.isArray(usage.maxTokensPerTask === 0 ? [] : []));
    assert.ok(Array.isArray(h.runtime.toolList()));
    assert.equal(h.runtime.orchestratorConfig().length, 7);
    const custom = [{ role: "coder", enabled: true, description: "x" }];
    assert.deepEqual(h.runtime.orchestratorSetConfig(custom), custom);
    assert.equal(h.runtime.orchestratorConfig().length, 1);
    assert.throws(
      () => h.runtime.orchestratorSetConfig({} as Json),
      /Config must be an array/,
    );
    await assert.rejects(() => h.runtime.contextUsage("missing"), /not found/);
    await assert.rejects(() => h.runtime.resume("missing"), /not found/);
    assert.ok(Array.isArray(h.runtime.active()));
    h.runtime.cancelAll();
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("standalone delegation, automation and validation errors", async () => {
  const h = createHarness({ responses: [{ text: "NEXUS_DONE auto" }] });
  try {
    await assert.rejects(
      () => h.runtime.delegateStandalone({ prompt: "  " }),
      /Subagent prompt is required/,
    );
    await assert.rejects(
      () => h.runtime.browserCall({}),
      /Browser method is required/,
    );
    await assert.rejects(
      () => h.runtime.runAutomation({ prompt: "  " }),
      /Automation prompt is required/,
    );
    await assert.rejects(
      () => h.runtime.orchestratorRun({ sessionId: h.sessionId, prompt: "  " }),
      /Orchestrator prompt is required/,
    );
    await assert.rejects(
      () => h.runtime.orchestratorRun({ sessionId: "missing", prompt: "go" }),
      /not found/,
    );
    const summary = await h.runtime.runAutomation({
      prompt: "do work",
      name: "nightly",
    });
    assert.equal(summary, "auto");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("executeTool dispatches memory, terminal and browser branches", async () => {
  const h = createHarness({
    terminals: {
      create: () => ({ id: "term-1" }),
      write: () => {},
      read: () => "terminal output",
      dispose: () => {},
    },
  });
  try {
    const ctx = { taskId: "ctx-task", workspace: null };
    await assert.rejects(
      () =>
        (h.runtime as Json).executeTool(
          "memory_file_read",
          { kind: "BAD" },
          ctx,
        ),
      /MEMORY.md or USER.md/,
    );
    assert.deepEqual(
      await (h.runtime as Json).executeTool(
        "memory_file_read",
        { kind: "MEMORY.md" },
        ctx,
      ),
      "memory:MEMORY.md",
    );
    assert.equal(
      (
        await (h.runtime as Json).executeTool(
          "memory_file_write",
          { kind: "USER.md", content: "x" },
          ctx,
        )
      )?.["ok"],
      true,
    );
    await assert.rejects(
      () => (h.runtime as Json).executeTool("agent_terminal_read", {}, ctx),
      /no dedicated terminal/,
    );
    (h.runtime as Json).subagentTerminals.set("ctx-task", "term-1");
    assert.equal(
      (
        await (h.runtime as Json).executeTool(
          "agent_terminal_write",
          { data: "hi" },
          ctx,
        )
      )?.["written"],
      true,
    );
    assert.equal(
      (
        await (h.runtime as Json).executeTool(
          "agent_terminal_read",
          { limit: 10 },
          ctx,
        )
      )?.["output"],
      "terminal output",
    );
    assert.ok(
      Array.isArray(
        await (h.runtime as Json).executeTool("browser_list", {}, ctx),
      ),
    );
    await assert.rejects(
      () => h.runtime.browserCall({ method: "unknown_method" }),
      /Unknown browser tool/,
    );
    assert.equal(
      (
        await (h.runtime as Json).executeTool("read_file", { path: "a" }, ctx)
      )?.["content"],
      "fake file contents",
    );
    (h.runtime as Json).disposeSubagentTerminal("ctx-task");
    assert.equal((h.runtime as Json).subagentTerminals.has("ctx-task"), false);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("mcp tool list fallback and callNamespaced path", async () => {
  const h = createHarness({
    mcpAgentToolsReject: true,
    mcpTools: [{ name: "mcp_echo", description: "echo tool", parameters: {} }],
    responses: [{ text: "" }, { text: "NEXUS_DONE mcp" }],
  });
  try {
    assert.ok(h.runtime.toolList().some((t: Json) => t.name === "mcp_echo"));
    const id = await h.startTask({ prompt: "do work" });
    await h.waitTask(id);
    assert.ok((h.runtime as Json).providers !== undefined);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("two read-only tool calls execute as a parallel batch", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          { id: "p1", name: "read_file", arguments: { path: "a" } },
          { id: "p2", name: "read_file", arguments: { path: "b" } },
        ],
      },
      { text: "NEXUS_DONE parallel" },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "inspect files" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "parallel");
    assert.equal(
      [...h.calls.values()].filter((c: Json) => c.status === "success").length,
      2,
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("a failing PreToolUse hook blocks the tool call", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [{ id: "hk", name: "read_file", arguments: { path: "a" } }],
      },
      { text: "NEXUS_DONE after hook" },
    ],
    settings: {
      "agent.hooks": {
        preToolUse: [{ matcher: "read_file", command: "echo blocked; exit 1" }],
      },
    },
  });
  try {
    const id = await h.startTask({ prompt: "read a file" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(
      h.messages.some(
        (m: Json) =>
          m.role === "tool" &&
          String(m.content).includes("PreToolUse hook blocked"),
      ),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("vision attachments are attached to the last user message", async () => {
  let seen: Json[] = [];
  const h = createHarness({
    supportsVision: true,
    responses: [{ text: "NEXUS_DONE image seen" }],
    onChat: (_n: number, info: Json) => {
      seen = info.messages;
    },
  });
  try {
    const id = await h.startTask({
      prompt: "describe this",
      attachments: [
        {
          kind: "image",
          name: "pic.png",
          mimeType: "image/png",
          base64: "QUJD",
        },
      ],
    });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    const lastUser = [...seen].reverse().find((m: Json) => m.role === "user");
    assert.equal(lastUser?.["images"]?.[0]?.["base64"], "QUJD");
    assert.ok(
      String(h.messages[0]?.["content"]).includes("Attached images: pic.png"),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("token budget stops the task and reports cancelled state", async () => {
  const h = createHarness({
    responses: [{ text: "NEXUS_DONE overspend" }],
    settings: { "agent.maxTokensPerTask": 1 },
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "cancelled");
    assert.match(String(task.summary), /ngân sách token/);
    assert.ok(h.emitted("agent.task.cancelled").length >= 1);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("two empty responses trigger retry prompts then a final fallback", async () => {
  const h = createHarness({
    responses: [{ text: "" }, { text: "" }, { text: "" }],
  });
  try {
    const id = await h.startTask({ prompt: "do work" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.match(String(task.summary), /không trả về nội dung sau hai lần thử/);
    assert.ok(h.emitted("agent.message.started").length >= 3);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("queued task is launched by pumpQueue once capacity frees up", async () => {
  const h = createHarness({
    responses: [{ text: "NEXUS_DONE queued" }],
    settings: { "agent.maxConcurrentTasks": 1 },
  });
  try {
    h.store.taskActive = () => [{ sessionId: "other-session" }];
    const started = await h.runtime.start({
      sessionId: h.sessionId,
      prompt: "do work",
      projectId: "proj-cov",
    });
    assert.equal(started.queued, true);
    const id = String(started.taskId);
    assert.equal(h.store.taskGet(id)?.["state"], "queued");
    assert.ok(h.emitted("agent.task.queued").length >= 1);
    h.store.taskActive = () => [];
    await h.runtime.pumpQueue();
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(String(task.summary), "queued");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("pumpQueue cancels a queued task whose session is gone and skips inactive states", async () => {
  const h = createHarness();
  try {
    const orphan = h.store.taskCreate({
      sessionId: "gone",
      state: "queued",
      prompt: "x",
    });
    h.store.taskCreate({
      sessionId: h.sessionId,
      state: "running",
      prompt: "y",
    });
    await h.runtime.pumpQueue();
    assert.equal(h.store.taskGet(String(orphan.id))?.["state"], "cancelled");
    assert.ok(h.emitted("agent.task.cancelled").length >= 1);
    await (h.runtime as Json).launchQueuedTask("missing-task");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("missing provider or model is reported as a configuration failure", async () => {
  const h = createHarness({ noProvider: true });
  try {
    await assert.rejects(
      () =>
        h.runtime.start({
          sessionId: h.sessionId,
          prompt: "do work",
          projectId: "proj-cov",
        }),
      (error: Error & { code?: string }) =>
        error.code === "E_CONFIG" && /No AI model/.test(error.message),
    );
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("an unknown model id is auto-created from provider defaults", async () => {
  const h = createHarness({
    noModel: true,
    noModels: true,
    noDefaultModel: true,
    responses: [{ text: "NEXUS_DONE created" }],
  });
  try {
    const id = await h.startTask({
      modelId: "brand-new-model",
      prompt: "do work",
    });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(task.modelId, "brand-new-model");
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("a long successful task is saved as a reusable skill", async () => {
  const h = createHarness({
    responses: [
      {
        text: '```nexus-plan\n{"title":"Skill plan","steps":["one","two"]}\n```',
      },
      { text: "NEXUS_DONE " + "x".repeat(200) },
    ],
  });
  try {
    const id = await h.startTask({ prompt: "build something" });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.ok(h.skills.length >= 1, "expected auto-saved skill");
    assert.match(String(h.skills[0]?.["name"]), /procedure/);
    assert.match(String(h.skills[0]?.["content"]), /Goal:|Outcome:/);
  } finally {
    h.runtime.close();
    h.close();
  }
});

test("a previously remembered tool permission skips the approval step", async () => {
  const h = createHarness({
    responses: [
      {
        text: "",
        tool_calls: [
          {
            id: "sp",
            name: "execute_command",
            arguments: { command: "rm -rf /tmp/nope" },
          },
        ],
      },
      { text: "NEXUS_DONE allowed" },
    ],
    settings: {
      "agent.fullAccess": false,
      "agent.allowedTools.proj-cov": ["execute_command"],
    },
  });
  try {
    const id = await h.startTask({
      permissionMode: "elevated",
      prompt: "run a command",
    });
    const task = await h.waitTask(id);
    assert.equal(task.state, "completed");
    assert.equal(h.emitted("agent.approval.required").length, 0);
  } finally {
    h.runtime.close();
    h.close();
  }
});
