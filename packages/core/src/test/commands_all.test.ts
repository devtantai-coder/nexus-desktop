// Bài tập: exerciser cho MỌI tên tool trong ToolRegistry (packages/core/src/tools.ts).
// Chạy: PATH=/usr/bin:$PATH node --experimental-strip-types --test packages/core/src/test/commands_all.test.ts
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";

import { GitEngine } from "../git.ts";
import { Store } from "../store.ts";
import {
  ProcessManager,
  ToolRegistry,
  type ToolContext,
  type ToolMcp,
} from "../tools.ts";
import { Workspace } from "../workspace.ts";
import { ensureDirectory, writeFileAtomic } from "../util.ts";

let root = "";
let store: Store;
let workspace: Workspace;
let git: GitEngine;
let processes: ProcessManager;
let mcp: ToolMcp;
const registry = ToolRegistry.standard();

const SKIPPED_TOOLS = [
  "install_dependencies", // network
  "web_search", // network
  "git_fetch", // network
  "git_pull", // network
  "git_push", // network/destructive
  "delegate_task", // spawn subagent
  "subagent", // spawn subagent
];

const beforeToolNames = [
  "read_file",
  "write_file",
  "edit_file",
  "delete_file",
  "rename_file",
  "move_file",
  "copy_file",
  "create_directory",
  "list_directory",
  "list_files",
  "get_file_info",
  "search_files",
  "search_code",
  "apply_patch",
  "save_memory",
  "search_memory",
  "delete_memory",
  "memory_file_read",
  "memory_file_write",
  "list_skills",
  "load_skill",
  "create_skill",
  "update_skill",
  "delete_skill",
  "code_tree",
  "find_references",
  "execute_command",
  "start_process",
  "get_process_output",
  "stop_process",
  "run_tests",
  "run_build",
  "install_dependencies",
  "inspect_package",
  "analyze_errors",
  "web_fetch",
  "web_search",
  "git_status",
  "git_diff",
  "git_log",
  "git_branch",
  "git_commit",
  "git_checkout",
  "git_fetch",
  "git_pull",
  "git_push",
  "read_multiple_files",
  "repo_map",
  "symbol_search",
  "verify_changes",
  "delegate_task",
  "subagent",
  "browser_open",
  "browser_read",
  "browser_click",
  "browser_fill",
  "browser_press",
  "browser_screenshot",
  "browser_close",
  "browser_list",
  "agent_terminal_read",
  "agent_terminal_write",
  "delegate_parallel",
  "mcp_list_servers",
  "mcp_list_tools",
  "mcp_call",
];

const ctx = (): ToolContext => ({
  store,
  workspace,
  git,
  processes,
  sessionId: "session-test",
  taskId: "task-test",
  projectId: "",
  mcp,
  changes: [],
});

const run = async (
  name: string,
  input: Record<string, unknown> = {},
): Promise<unknown> => registry.execute(name, input, ctx());

let skillId = "";
let savedMemoryId = "";
let processId = "";

before(() => {
  root = mkdtempSync(join(tmpdir(), "nexus-all-tools-test-"));
  ensureDirectory(join(root, "src"));
  writeFileAtomic(
    join(root, "src", "service.ts"),
    "export interface Payload { id: string }\nexport class UserService {\n  run(input: Payload) { return input }\n}\nexport function buildService() { return new UserService() }\n",
  );
  writeFileAtomic(join(root, "README.md"), "# demo\n");
  writeFileAtomic(join(root, "scratch.txt"), "modify me\n");
  execFileSync("git", ["init", "-q"], { cwd: root });
  execFileSync("git", ["config", "user.email", "test@example.com"], {
    cwd: root,
  });
  execFileSync("git", ["config", "user.name", "Test"], { cwd: root });
  execFileSync("git", ["add", "."], { cwd: root });
  execFileSync("git", ["commit", "-qm", "init"], {
    cwd: root,
    stdio: "ignore",
  });
  store = new Store(join(root, "nexus.db"));
  store.migrate();
  workspace = new Workspace(root);
  git = new GitEngine(root);
  processes = new ProcessManager();
  mcp = {
    listServers: async () => [{ id: "demo", running: true }],
    listTools: async () => [{ name: "ping", serverId: "demo" }],
    call: async () => ({ ok: true, echo: "pong" }),
  };
});

after(() => {
  processes.disposeAll();
  store.close();
  rmSync(root, { recursive: true, force: true });
});

describe("ToolRegistry: toàn bộ tool", () => {
  it("registry chứa đúng danh sách tool dự kiến", () => {
    const names = registry.names();
    for (const name of beforeToolNames) {
      assert.ok(names.includes(name), `thiếu tool ${name}`);
    }
    assert.equal(
      new Set(names).size,
      names.length,
      "tên tool không được trùng",
    );
    assert.equal(
      names.length,
      beforeToolNames.length,
      `số tool: ${names.length}`,
    );
  });

  it("read_file", async () => {
    const result = (await run("read_file", { path: "README.md" })) as {
      content: string;
    };
    assert.match(result.content, /# demo/);
  });

  it("write_file", async () => {
    const result = (await run("write_file", {
      path: "written.txt",
      content: "hello\n",
    })) as {
      path: string;
    };
    assert.equal(result.path, "written.txt");
  });

  it("edit_file", async () => {
    const result = (await run("edit_file", {
      path: "scratch.txt",
      oldText: "modify",
      newText: "edited",
    })) as { path: string };
    assert.equal(result.path, "scratch.txt");
  });

  it("delete_file (xóa file rác trong tmpdir)", async () => {
    writeFileAtomic(join(root, "to-delete.txt"), "bye\n");
    const result = await run("delete_file", { path: "to-delete.txt" });
    assert.ok(result);
  });

  it("rename_file", async () => {
    writeFileAtomic(join(root, "rename-me.txt"), "rename\n");
    const result = await run("rename_file", {
      from: "rename-me.txt",
      to: "renamed.txt",
    });
    assert.ok(result);
  });

  it("move_file", async () => {
    writeFileAtomic(join(root, "move-me.txt"), "move\n");
    const result = await run("move_file", {
      from: "move-me.txt",
      to: "moved.txt",
    });
    assert.ok(result);
  });

  it("copy_file", async () => {
    const result = (await run("copy_file", {
      from: "scratch.txt",
      to: "scratch-copy.txt",
    })) as {
      path: string;
    };
    assert.equal(result.path, "scratch-copy.txt");
  });

  it("create_directory", async () => {
    const result = await run("create_directory", { path: "empty-dir" });
    assert.ok(result);
  });

  it("list_directory", async () => {
    const result = await run("list_directory", { path: ".", depth: 1 });
    assert.ok(result);
  });

  it("list_files", async () => {
    const result = await run("list_files", { path: ".", depth: 1 });
    assert.ok(result);
  });

  it("get_file_info", async () => {
    const result = (await run("get_file_info", { path: "README.md" })) as {
      type: string;
    };
    assert.equal(result.type, "file");
  });

  it("search_files", async () => {
    const result = (await run("search_files", {
      query: "service",
    })) as unknown[];
    assert.ok(Array.isArray(result));
  });

  it("search_code", async () => {
    const result = (await run("search_code", {
      query: "UserService",
    })) as unknown[];
    assert.ok(Array.isArray(result));
  });

  it("apply_patch", async () => {
    const result = await run("apply_patch", {
      patch:
        "*** Begin Patch\n*** Add File: patched.txt\n+patched line\n*** End Patch",
    });
    assert.ok(result);
  });

  it("save_memory", async () => {
    const result = (await run("save_memory", {
      content: "ghi chú kiểm tra tool",
      kind: "fact",
      tags: ["test"],
      scope: "project",
    })) as { id?: string };
    assert.ok(result);
    if (typeof result?.id === "string") savedMemoryId = result.id;
  });

  it("search_memory", async () => {
    const result = (await run("search_memory", {
      query: "kiểm tra",
    })) as unknown[];
    assert.ok(Array.isArray(result) || result !== undefined);
  });

  it("delete_memory", async () => {
    const result = await run("delete_memory", {
      id: savedMemoryId || "missing-id",
    });
    assert.ok(result);
  });

  it("memory_file_read (ném vì do agent runtime thực thi)", async () => {
    await assert.rejects(
      () => run("memory_file_read", { kind: "MEMORY.md" }),
      /agent runtime/,
    );
  });

  it("memory_file_write (ném vì do agent runtime thực thi)", async () => {
    await assert.rejects(
      () => run("memory_file_write", { kind: "MEMORY.md", content: "x" }),
      /agent runtime/,
    );
  });

  it("list_skills", async () => {
    const result = (await run("list_skills", {})) as { skills: unknown[] };
    assert.ok(Array.isArray(result.skills));
  });

  it("create_skill", async () => {
    const result = (await run("create_skill", {
      name: "Demo Skill",
      description: "skill để test",
      instructions: "make coffee",
    })) as { id?: string };
    assert.ok(result);
    if (typeof result?.id === "string") skillId = result.id;
  });

  it("load_skill", async () => {
    const result = await run("load_skill", { id: skillId || "demo-skill" });
    assert.ok(result);
  });

  it("update_skill", async () => {
    const result = await run("update_skill", {
      id: skillId || "demo-skill",
      instructions: "make tea",
    });
    assert.ok(result);
  });

  it("delete_skill", async () => {
    const result = await run("delete_skill", { id: skillId || "demo-skill" });
    assert.ok(result);
  });

  it("code_tree", async () => {
    const result = (await run("code_tree", { maxFiles: 20 })) as {
      files: unknown[];
    };
    assert.ok(Array.isArray(result.files));
  });

  it("find_references", async () => {
    const result = (await run("find_references", {
      symbol: "UserService",
    })) as unknown[];
    assert.ok(Array.isArray(result) || result !== undefined);
  });

  it("execute_command", async () => {
    const result = (await run("execute_command", {
      command: "echo hello-from-tool",
    })) as {
      output?: string;
    };
    assert.ok(result);
    assert.match(JSON.stringify(result), /hello-from-tool/);
  });

  it("start_process / get_process_output / stop_process", async () => {
    const started = (await run("start_process", {
      command: "echo started",
    })) as { id: string };
    processId = started.id;
    assert.ok(processId);
    const output = await run("get_process_output", {
      id: processId,
      tailLines: 10,
    });
    assert.ok(output);
    const stopped = await run("stop_process", { id: processId });
    assert.ok(stopped);
  });

  it("run_tests (command tường minh, không chạy suite thật)", async () => {
    const result = await run("run_tests", {
      command: "echo tests-ok",
      timeoutMs: 2000,
    });
    assert.ok(result);
  });

  it("run_build (command tường minh)", async () => {
    const result = await run("run_build", {
      command: "echo build-ok",
      timeoutMs: 2000,
    });
    assert.ok(result);
  });

  it("inspect_package", async () => {
    const result = await run("inspect_package", {});
    assert.ok(result);
  });

  it("analyze_errors (chỉ parse text)", async () => {
    const result = await run("analyze_errors", {
      kind: "text",
      text: "src/service.ts(1,1): error TS1005: bad token",
    });
    assert.ok(result);
  });

  it("web_fetch (URL private bị chặn trước khi ra mạng)", async () => {
    await assert.rejects(
      () => run("web_fetch", { url: "http://127.0.0.1:1/secret" }),
      /Private or local URLs/,
    );
  });

  it("git_status", async () => {
    const result = await run("git_status", {});
    assert.ok(result);
  });

  it("git_diff", async () => {
    const result = await run("git_diff", {});
    assert.ok(result !== undefined);
  });

  it("git_log", async () => {
    const result = (await run("git_log", { limit: 3 })) as {
      entries: unknown[];
    };
    assert.ok(Array.isArray(result.entries));
    assert.ok(result.entries.length >= 1);
  });

  it("git_branch", async () => {
    const result = await run("git_branch", {});
    assert.ok(result);
  });

  it("git_commit (commit rác trong repo tmpdir)", async () => {
    writeFileAtomic(join(root, "commit-me.txt"), "commit\n");
    const result = (await run("git_commit", {
      message: "tool test commit",
      paths: ["commit-me.txt"],
    })) as { hash?: string };
    assert.ok(result);
  });

  it("git_checkout (tạo branch trong repo tmpdir)", async () => {
    const result = await run("git_checkout", {
      branch: "tool-test-branch",
      create: true,
    });
    assert.ok(result !== undefined);
  });

  it("read_multiple_files", async () => {
    const result = (await run("read_multiple_files", {
      paths: ["README.md", "src/service.ts"],
    })) as { files: unknown[] };
    assert.equal(result.files.length, 2);
  });

  it("repo_map", async () => {
    const result = (await run("repo_map", {})) as { totalSymbols: number };
    assert.ok(result.totalSymbols >= 1);
  });

  it("symbol_search", async () => {
    const result = (await run("symbol_search", { query: "UserService" })) as {
      symbols: unknown[];
    };
    assert.ok(result.symbols.length >= 1);
  });

  it("verify_changes (command tường minh)", async () => {
    const result = await run("verify_changes", {
      command: "echo verify-ok",
      timeoutMs: 2000,
    });
    assert.ok(result);
  });

  it("browser_open (ném vì do agent runtime thực thi)", async () => {
    await assert.rejects(
      () => run("browser_open", { url: "https://example.com" }),
      /agent runtime/,
    );
  });

  for (const [name, input] of [
    ["browser_read", { sessionId: "s1" }],
    ["browser_click", { sessionId: "s1", selector: "body" }],
    ["browser_fill", { sessionId: "s1", selector: "input", value: "x" }],
    ["browser_press", { sessionId: "s1", key: "Enter" }],
    ["browser_screenshot", { sessionId: "s1", fullPage: false }],
    ["browser_close", { sessionId: "s1" }],
    ["browser_list", {}],
  ] as Array<[string, Record<string, unknown>]>) {
    it(`${name} (ném vì do agent runtime thực thi)`, async () => {
      await assert.rejects(() => run(name, input), /agent runtime/);
    });
  }

  it("agent_terminal_read (ném vì do agent runtime thực thi)", async () => {
    await assert.rejects(() => run("agent_terminal_read", {}), /agent runtime/);
  });

  it("agent_terminal_write (ném vì do agent runtime thực thi)", async () => {
    await assert.rejects(
      () => run("agent_terminal_write", { data: "x" }),
      /agent runtime/,
    );
  });

  it("delegate_parallel (ném vì do agent runtime thực thi)", async () => {
    await assert.rejects(
      () => run("delegate_parallel", { tasks: [] }),
      /agent runtime/,
    );
  });

  it("mcp_list_servers", async () => {
    const result = (await run("mcp_list_servers", {})) as {
      servers: unknown[];
    };
    assert.equal(result.servers.length, 1);
  });

  it("mcp_list_tools", async () => {
    const result = (await run("mcp_list_tools", { serverId: "demo" })) as {
      tools: unknown[];
    };
    assert.equal(result.tools.length, 1);
  });

  it("mcp_call", async () => {
    const result = (await run("mcp_call", {
      serverId: "demo",
      tool: "ping",
      arguments: { value: 1 },
    })) as { ok: boolean };
    assert.equal(result.ok, true);
  });

  for (const name of SKIPPED_TOOLS) {
    it(`${name} (SKIP: destructive/network/subagent)`, { skip: true }, () => {
      assert.fail(`tool ${name} nên được bỏ qua`);
    });
  }
});
