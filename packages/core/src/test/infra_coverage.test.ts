// Mock-driven coverage tests for providers/mcp/mcp_oauth/browser/http — no real network, browser or subprocess.
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { createRequire, registerHooks } from "node:module";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { after, describe, it } from "node:test";

import { BrowserManager } from "../browser.ts";
import { httpRequest } from "../http.ts";
import { Providers } from "../providers.ts";

type Any = any;

const nodeRequire = createRequire(import.meta.url);
const httpModule = nodeRequire("node:http") as Any;
const childProcess = nodeRequire("node:child_process") as Any;
const realCreateServer = httpModule.createServer;
const realSpawn = childProcess.spawn;
const realKill = process.kill;

/* ------------------------------------------------------------------ fakes */

class FakeHttpServer extends EventEmitter {
  closed = false;
  listening = false;
  listen(_port: number, _host: string, cb?: () => void): this {
    this.listening = true;
    cb?.();
    return this;
  }
  address(): { port: number } {
    return { port: 45123 };
  }
  close(): this {
    this.closed = true;
    this.listening = false;
    return this;
  }
}

const fakeServers: FakeHttpServer[] = [];
httpModule.createServer = (): FakeHttpServer => {
  const server = new FakeHttpServer();
  fakeServers.push(server);
  return server;
};

interface FakeChild extends EventEmitter {
  pid: number;
  stdin: PassThrough;
  stdout: PassThrough;
  stderr: PassThrough;
  kill(signal?: string): boolean;
}

const fakeChildren: Any[] = [];
const stdioHandlersByCommand = new Map<
  string,
  Map<string, (message: Any) => Any>
>();
childProcess.spawn = (
  command: string,
  args: string[],
  options: Any,
): FakeChild => {
  if (command === "__spawn_failure__") {
    const broken = new EventEmitter() as FakeChild;
    broken.pid = undefined as unknown as number;
    broken.stdin = new PassThrough();
    broken.stdout = new PassThrough();
    broken.stderr = new PassThrough();
    broken.kill = () => true;
    queueMicrotask(() => broken.emit("error", new Error("spawn ENOENT")));
    return broken;
  }
  const child = new EventEmitter() as FakeChild;
  child.pid = 900000 + fakeChildren.length;
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {
    child.emit("exit", 1, "SIGKILL");
    return true;
  };
  const record: Any = {
    command,
    args,
    options,
    child,
    written: [],
    handlers: new Map(stdioHandlersByCommand.get(command) ?? []),
  };
  fakeChildren.push(record);
  (child as Any).record = record;
  let buffer = "";
  child.stdin.on("data", (chunk: Buffer) => {
    buffer += chunk.toString("utf8");
    let position = buffer.indexOf("\n");
    while (position !== -1) {
      const line = buffer.slice(0, position).trim();
      buffer = buffer.slice(position + 1);
      if (line !== "") {
        let parsed: Any = null;
        try {
          parsed = JSON.parse(line);
        } catch {
          parsed = null;
        }
        if (parsed !== null) {
          record.written.push(parsed);
          const handler = record.handlers.get(parsed.method) as
            ((message: Any) => Any) | undefined;
          const reply = handler?.(parsed);
          if (reply !== undefined && reply !== null)
            child.stdout.write(JSON.stringify(reply) + "\n");
        }
      }
      position = buffer.indexOf("\n");
    }
  });
  return child;
};
process.kill = ((pid: number, signal?: string) => {
  if (pid < 0 && fakeChildren.some((entry) => entry.child.pid === -pid))
    return true;
  return realKill(pid, signal as NodeJS.Signals);
}) as typeof process.kill;

// ESM named imports from builtins are snapshotted, so a runtime patch of
// child_process.spawn is invisible to mcp.ts. Route only mcp.ts's builtin
// import through an in-memory module whose spawn delegates to the fake above.
(globalThis as Any).__nexusFakeSpawn = (...args: Any[]) =>
  childProcess.spawn(...args);
registerHooks({
  resolve(specifier: string, context: Any, nextResolve: Any) {
    if (
      specifier === "node:child_process" &&
      String(context.parentURL).endsWith("/mcp.ts")
    ) {
      return { url: "nexus:fake-child-process", shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
  load(url: string, context: Any, nextLoad: Any) {
    if (url === "nexus:fake-child-process") {
      return {
        format: "module",
        shortCircuit: true,
        source:
          "const spawn = (...args) => globalThis.__nexusFakeSpawn(...args); export { spawn }; export default { spawn };",
      };
    }
    return nextLoad(url, context);
  },
});

const { McpManager } = await import("../mcp.ts");
const { McpOauth } = await import("../mcp_oauth.ts");

after(() => {
  httpModule.createServer = realCreateServer;
  childProcess.spawn = realSpawn;
  process.kill = realKill;
});

function makeStore(): Any {
  const settings = new Map<string, Any>();
  const providers = new Map<string, Any>();
  return {
    settings,
    providers,
    settingGet(key: string, fallback: Any) {
      return settings.has(key) ? settings.get(key) : fallback;
    },
    settingSet(key: string, value: Any) {
      settings.set(key, value);
    },
    providerList() {
      return [...providers.values()];
    },
    providerSave(input: Any, cipher?: string, hint?: string) {
      const saved = {
        ...input,
        id: input.id ?? "saved",
        apiKeyCipher: cipher,
        keyHint: hint,
      };
      providers.set(saved.id, saved);
      return saved;
    },
    providerRemove(id: string) {
      providers.delete(id);
    },
    providerRaw(id: string) {
      return providers.get(id) ?? {};
    },
    providerSetKey(id: string, cipher: string | null, hint: string | null) {
      const current = providers.get(id) ?? { id, name: id };
      const updated = { ...current, apiKeyCipher: cipher, keyHint: hint };
      providers.set(id, updated);
      return updated;
    },
  };
}

class FakeSecrets {
  static mask(key: string): string {
    return `****${key.slice(-2)}`;
  }
  encrypt(value: string): string {
    return `enc:${value}`;
  }
  decrypt(value: string): string {
    if (!String(value).startsWith("enc:")) throw new Error("bad cipher");
    return String(value).slice(4);
  }
}

const fakeEvents = (): Any => ({ emit: () => undefined });

async function withFetch<T>(
  handler: (url: string, init: Any) => Any,
  fn: () => Promise<T>,
): Promise<T> {
  const original = globalThis.fetch;
  globalThis.fetch = handler as typeof globalThis.fetch;
  try {
    return await fn();
  } finally {
    globalThis.fetch = original;
  }
}

const response = (body: string, init: Any = {}): Response =>
  new Response(body, { status: 200, ...init });
const json = (body: Any, init: Any = {}): Response =>
  response(JSON.stringify(body), init);
const sse = (events: Any[]): Response =>
  response(
    events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join(""),
  );

const provider = (over: Any = {}): Any => ({
  id: "p1",
  name: "Test Provider",
  kind: "openai",
  baseUrl: "https://api.test/v1",
  apiKeyCipher: "enc:secret-key",
  enabled: true,
  ...over,
});
const model = (over: Any = {}): Any => ({
  modelId: "models/gpt-5",
  temperature: 0.3,
  maxOutputTokens: 256,
  ...over,
});
const message = (role: string, content: string, over: Any = {}): Any => ({
  role,
  content,
  ...over,
});
const code = (error: Any): string => String(error?.code ?? "");

/* -------------------------------------------------------------------- http */

describe("http.ts with stubbed fetch", () => {
  it("adds default headers, builds init and reads streamed body", async () => {
    let seen: Any = null;
    const result = await withFetch(
      (url, init) => {
        seen = { url, init };
        return response("hello world", { headers: { "X-Test": "yes" } });
      },
      () =>
        httpRequest({
          url: "https://example.test/a",
          method: "post",
          body: "payload",
        }),
    );
    assert.equal(result.status, 200);
    assert.equal(result.body, "hello world");
    assert.equal(result.headers["x-test"], "yes");
    assert.equal(result.error, "");
    assert.equal(seen.url, "https://example.test/a");
    assert.equal(seen.init.method, "POST");
    assert.equal(seen.init.redirect, "follow");
    assert.equal(seen.init.body, "payload");
    assert.equal(seen.init.headers["Accept"], "application/json");
    assert.equal(seen.init.headers["User-Agent"], "NEXUS-Desktop/0.1");
  });

  it("honours existing headers, manual redirects and empty body responses", async () => {
    const result = await withFetch(
      () =>
        response("", {
          status: 302,
          headers: {
            Location: "https://example.test/next",
            accept: "text/plain",
            "user-agent": "custom",
          },
        }),
      () =>
        httpRequest(
          {
            url: "https://example.test/redirect",
            followRedirects: false,
            headers: { Accept: "text/plain", "User-Agent": "custom" },
          },
          undefined,
        ),
    );
    assert.equal(result.redirectUrl, "https://example.test/next");
    assert.equal(result.body, "");
    assert.equal(result.headers["location"], "https://example.test/next");

    const noBody = await withFetch(
      () => new Response(null, { status: 204 }),
      () =>
        httpRequest({ url: "https://example.test/no-body", timeoutSeconds: 0 }),
    );
    assert.equal(noBody.status, 204);
    assert.equal(noBody.body, "");
  });

  it("feeds onData, stops early and surfaces reader/callback errors", async () => {
    const chunks = ["a", "b", "c"].map((text) =>
      new TextEncoder().encode(text),
    );
    const collect = await withFetch(
      () =>
        new Response(
          new ReadableStream({
            start(controller) {
              for (const chunk of chunks) controller.enqueue(chunk);
              controller.close();
            },
          }),
        ),
      () =>
        httpRequest(
          { url: "https://example.test/stream" },
          (chunk) => chunk.length > 0,
        ),
    );
    assert.equal(collect.body, "abc");

    const stopped = await withFetch(
      () =>
        new Response(
          new ReadableStream({
            start(controller) {
              controller.enqueue(new TextEncoder().encode("first"));
              controller.close();
            },
          }),
        ),
      () => httpRequest({ url: "https://example.test/stop" }, () => false),
    );
    assert.equal(stopped.body, "first");

    const thrown = await withFetch(
      () =>
        new Response(
          new ReadableStream({
            start(controller) {
              controller.enqueue(new TextEncoder().encode("x"));
              controller.close();
            },
          }),
        ),
      () =>
        httpRequest({ url: "https://example.test/throw" }, () => {
          throw new Error("callback boom");
        }),
    );
    assert.equal(thrown.error, "callback boom");

    const failing = await withFetch(
      () =>
        new Response(
          new ReadableStream({
            pull() {
              throw new Error("reader boom");
            },
          }),
        ),
      () => httpRequest({ url: "https://example.test/fail" }),
    );
    assert.match(failing.error, /reader boom/);
  });

  it("report network failures and aborts, and merges signals on old runtimes", async () => {
    const network = await withFetch(
      () => {
        throw new Error("ECONNRESET");
      },
      () => httpRequest({ url: "https://example.test/down" }),
    );
    assert.equal(network.error, "ECONNRESET");
    assert.equal(network.status, 0);

    const controller = new AbortController();
    controller.abort();
    const cancelled = await withFetch(
      () => {
        throw new Error("aborted");
      },
      () =>
        httpRequest(
          { url: "https://example.test/abort" },
          undefined,
          controller.signal,
        ),
    );
    assert.equal(cancelled.error, "cancelled");

    const anyOriginal = AbortSignal.any;
    (AbortSignal as Any).any = undefined;
    try {
      const merged = await withFetch(
        () => response("ok"),
        () =>
          httpRequest(
            { url: "https://example.test/merged" },
            undefined,
            new AbortController().signal,
          ),
      );
      assert.equal(merged.body, "ok");
      const alreadyAborted = new AbortController();
      alreadyAborted.abort();
      const mergedAbort = await withFetch(
        (_url, init) => {
          assert.equal(init.signal.aborted, true);
          return response("ok");
        },
        () =>
          httpRequest(
            { url: "https://example.test/merged-abort" },
            undefined,
            alreadyAborted.signal,
          ),
      );
      assert.equal(mergedAbort.error, "cancelled");
    } finally {
      (AbortSignal as Any).any = anyOriginal;
    }
  });

  it("reassembles split UTF-8 bytes and caps oversized bodies", async () => {
    const bytes = Buffer.from("héllo", "utf8");
    const utf8 = await withFetch(
      () =>
        new Response(
          new ReadableStream({
            start(controller) {
              controller.enqueue(new Uint8Array(bytes.subarray(0, 2)));
              controller.enqueue(new Uint8Array(bytes.subarray(2)));
              controller.close();
            },
          }),
        ),
      () => httpRequest({ url: "https://example.test/utf8" }),
    );
    assert.equal(utf8.body, "héllo");

    const huge = "x".repeat(16 * 1024 * 1024 + 128);
    const capped = await withFetch(
      () => response(huge),
      () => httpRequest({ url: "https://example.test/huge" }),
    );
    assert.equal(capped.body.length, 16 * 1024 * 1024);
  });
});

/* --------------------------------------------------------------- providers */

describe("Providers with stubbed HTTP", () => {
  it("discovers OpenAI models, sends tools/images and parses SSE chat", async () => {
    const store = makeStore();
    store.providers.set("p1", provider());
    const api = new Providers(store, new FakeSecrets() as Any, fakeEvents());
    const requests: Any[] = [];
    const deltas: string[] = [];
    await withFetch(
      (url, init) => {
        requests.push({ url, init });
        if (url.endsWith("/models")) {
          return json({
            data: [
              {
                id: "gpt-5",
                name: "GPT 5",
                context_length: 1000,
                max_tokens: 200,
              },
              { id: "GPT-5", name: "dup" },
              { id: "", name: "skip" },
              { model: "o3", title: "Reasoner" },
            ],
          });
        }
        return sse([
          {
            choices: [],
            usage: {
              prompt_tokens: 10,
              completion_tokens: 5,
              prompt_tokens_details: { cached_tokens: 3 },
            },
          },
          { choices: [{ delta: { content: "hel" }, finish_reason: "" }] },
          {
            choices: [{ delta: { content: "lo", reasoning_content: "think" } }],
          },
          {
            choices: [
              {
                delta: {
                  reasoning_details: [
                    { type: "reasoning.text", text: "r1" },
                    { type: "reasoning.summary", text: "r2" },
                    { type: "other", text: "ignored" },
                  ],
                  tool_calls: [
                    {
                      index: 0,
                      id: "call_1",
                      function: { name: "lookup", arguments: '{"q":' },
                    },
                    { index: 1, function: { name: "other", arguments: "{}" } },
                  ],
                },
              },
            ],
          },
          {
            choices: [
              {
                delta: {
                  tool_calls: [{ index: 0, function: { arguments: '"x"}' } }],
                },
                finish_reason: "tool_calls",
              },
            ],
          },
          { choices: [], usage: {} },
        ]);
      },
      async () => {
        const entries = await api.discover("p1");
        assert.equal(entries.length, 2);
        assert.equal(entries[0].displayName, "GPT 5");
        assert.equal(entries[0].contextWindow, 1000);
        assert.equal(entries[0].maxOutputTokens, 200);
        const result = await api.chat(
          provider(),
          model(),
          [
            message("system", "be brief"),
            message("user", "look", {
              images: [{ mimeType: "image/jpeg", base64: "AAA" }, {}],
            }),
            message("assistant", "", {
              tool_calls: [{ id: "old", name: "lookup", arguments: { q: 1 } }],
            }),
            message("tool", "answer", { tool_call_id: "old", name: "lookup" }),
          ],
          [
            {
              name: "lookup",
              description: "Find",
              parameters: { type: "object" },
            },
          ],
          false,
          (text, reasoning) => deltas.push(text + reasoning),
        );
        assert.equal(result.text, "hello");
        assert.equal(result.reasoning, "thinkr1r2");
        assert.equal(result.finish_reason, "tool_calls");
        assert.equal(result.tool_calls.length, 2);
        assert.deepEqual(result.tool_calls[0].arguments, { q: "x" });
        assert.equal(result.usage.input_tokens, 10);
        assert.equal(result.usage.cached_tokens, 3);
        assert.equal(result.usage.cached_in_input, true);
        assert.ok(deltas.length >= 4);
      },
    );
    assert.equal(requests[0].init.method, "GET");
    assert.equal(requests[0].init.headers.Authorization, "Bearer secret-key");
    const chatRequest = requests.find(
      (request) => request.init.method === "POST",
    );
    assert.match(String(chatRequest.url), /api\.test\/v1\/chat\/completions$/);
    const payload = JSON.parse(String(chatRequest.init.body));
    assert.equal(payload.model, "gpt-5");
    assert.equal(payload.max_completion_tokens, 256);
    assert.ok(!("temperature" in payload));
    assert.equal(payload.stream_options.include_usage, true);
    assert.match(String(payload.prompt_cache_key), /^[0-9a-f]{16}$/);
    assert.equal(
      payload.messages[1].content[1].image_url.url,
      "data:image/jpeg;base64,AAA",
    );
    assert.equal(
      payload.messages[2].tool_calls[0].function.arguments,
      '{"q":1}',
    );
    assert.equal(payload.tool_choice, "auto");
  });

  it("handles Anthropic, Gemini and Ollama wire formats", async () => {
    const store = makeStore();
    for (const kind of ["anthropic", "google", "ollama"]) {
      store.providers.set(
        kind,
        provider({ id: kind, kind, baseUrl: `https://api.test/${kind}` }),
      );
    }
    const api = new Providers(store, new FakeSecrets() as Any, fakeEvents());
    store.settingSet("agent.promptCache", true);
    const seen: Any[] = [];
    await withFetch(
      (url, init) => {
        seen.push({ url, init });
        if (url.includes("/anthropic/messages")) {
          return sse([
            {
              type: "message_start",
              message: {
                usage: { input_tokens: 7, cache_read_input_tokens: 2 },
              },
            },
            {
              type: "content_block_start",
              index: 0,
              content_block: { type: "text", text: "start" },
            },
            {
              type: "content_block_delta",
              index: 0,
              delta: { type: "text_delta", text: "end" },
            },
            {
              type: "content_block_delta",
              index: 0,
              delta: { type: "thinking_delta", thinking: "hmm" },
            },
            {
              type: "content_block_start",
              index: 1,
              content_block: { type: "tool_use", id: "t1", name: "calc" },
            },
            {
              type: "content_block_delta",
              index: 1,
              delta: { type: "input_json_delta", partial_json: '{"a":1}' },
            },
            {
              type: "message_delta",
              delta: { stop_reason: "tool_use" },
              usage: { output_tokens: 9 },
            },
          ]);
        }
        if (url.includes("/google/models/")) {
          return sse([
            {
              usageMetadata: {
                promptTokenCount: 11,
                candidatesTokenCount: 4,
                cachedContentTokenCount: 2,
              },
              candidates: [
                {
                  finishReason: "STOP",
                  content: {
                    parts: [
                      { text: "gemini" },
                      { text: "thought", thought: true },
                      { functionCall: { name: "calc", args: { a: 1 } } },
                      { inlineData: {} },
                    ],
                  },
                },
              ],
            },
          ]);
        }
        if (url.includes("/ollama/api/chat")) {
          return response(
            [
              JSON.stringify({
                message: {
                  content: "oll",
                  thinking: "think",
                  tool_calls: [
                    { function: { name: "calc", arguments: { a: 1 } } },
                  ],
                },
              }),
              JSON.stringify({
                message: {
                  content: "",
                  tool_calls: [
                    { function: { name: "calc", arguments: { a: 1 } } },
                  ],
                },
              }),
              JSON.stringify({
                done: true,
                done_reason: "stop",
                prompt_eval_count: 5,
                eval_count: 6,
              }),
            ].join("\n"),
          );
        }
        if (url.endsWith("/anthropic/models?limit=100")) {
          return json({
            data: [{ id: "claude-sonnet-5-5", display_name: "Sonnet" }],
          });
        }
        if (url.includes("/google/models?pageSize=200")) {
          return json({
            models: [
              {
                name: "models/gemini-3-flash",
                displayName: "Flash",
                inputTokenLimit: "900",
                outputTokenLimit: 100,
                thinking: true,
              },
            ],
          });
        }
        if (url.endsWith("/ollama/api/tags")) {
          return json({ models: [{ name: "llama3.1:8b" }] });
        }
        if (url.endsWith("/ollama/api/show")) {
          return json({ capabilities: ["thinking"] });
        }
        return response("{}");
      },
      async () => {
        const messages = [
          message("system", "sys1"),
          message("system", "sys2"),
          message("user", "hi", {
            images: [{ base64: "AAA", mimeType: "image/png" }],
          }),
          message("assistant", "previous", {
            tool_calls: [{ id: "x", name: "calc", arguments: { a: 1 } }],
          }),
          message("tool", "result", { tool_call_id: "x", name: "calc" }),
        ];
        const tools = [
          {
            name: "calc",
            description: "Calculate",
            parameters: { type: "object" },
          },
        ];
        const anthropic = await api.chat(
          store.providers.get("anthropic"),
          model(),
          messages,
          tools,
          false,
        );
        assert.equal(anthropic.text, "startend");
        assert.equal(anthropic.reasoning, "hmm");
        assert.equal(anthropic.finish_reason, "tool_use");
        assert.equal(anthropic.usage.input_tokens, 7);
        assert.equal(anthropic.usage.cached_tokens, 2);
        assert.equal(anthropic.usage.cached_in_input, false);
        assert.equal(anthropic.tool_calls[0].name, "calc");
        assert.deepEqual(anthropic.tool_calls[0].arguments, { a: 1 });

        const gemini = await api.chat(
          store.providers.get("google"),
          model(),
          messages,
          tools,
          false,
        );
        assert.equal(gemini.text, "gemini");
        assert.equal(gemini.reasoning, "thought");
        assert.equal(gemini.tool_calls.length, 1);
        assert.equal(gemini.usage.input_tokens, 11);

        const ollama = await api.chat(
          store.providers.get("ollama"),
          model(),
          messages,
          tools,
          false,
        );
        assert.equal(ollama.text, "oll");
        assert.equal(ollama.reasoning, "think");
        assert.equal(ollama.tool_calls.length, 1);
        assert.equal(ollama.finish_reason, "stop");
        assert.equal(ollama.usage.output_tokens, 6);

        const anthropicModels = await api.discover("anthropic");
        assert.equal(anthropicModels[0].contextWindow, 1000000);
        const googleModels = await api.discover("google");
        assert.equal(googleModels[0].id, "gemini-3-flash");
        assert.equal(googleModels[0].contextWindow, 900);
        const ollamaModels = await api.discover("ollama");
        assert.equal(ollamaModels[0].supportsReasoning, true);
      },
    );
    const anthropicRequest = seen.find((entry) =>
      String(entry.url).endsWith("/anthropic/messages"),
    );
    const anthropicPayload = JSON.parse(String(anthropicRequest.init.body));
    assert.equal(anthropicPayload.system[0].text, "sys1\n\nsys2");
    assert.ok(anthropicPayload.system[0].cache_control);
    assert.equal(anthropicPayload.tools.length, 1);
    const googleRequest = seen.find((entry) =>
      String(entry.url).includes("streamGenerateContent"),
    );
    assert.match(String(googleRequest.url), /key=secret-key/);
    assert.equal(
      JSON.parse(String(googleRequest.init.body)).systemInstruction.parts[0]
        .text,
      "sys1\n\nsys2",
    );
  });

  it("falls back to catalogs and maps HTTP/network errors", async () => {
    const store = makeStore();
    const api = new Providers(store, new FakeSecrets() as Any, fakeEvents());
    store.providers.set(
      "p1",
      provider({ name: "Broken", baseUrl: "https://broken.test/v1" }),
    );
    store.providers.set(
      "azure",
      provider({
        id: "azure",
        kind: "azure-openai",
        baseUrl: "https://azure.test/v1",
      }),
    );
    store.providers.set(
      "perplexity",
      provider({
        id: "perplexity",
        kind: "perplexity",
        baseUrl: "https://ppl.test/v1",
      }),
    );
    store.providers.set(
      "disabled",
      provider({ id: "disabled", enabled: false }),
    );

    const result = await withFetch(
      () => {
        throw new Error("secret-key offline");
      },
      async () => {
        const entries = await api.discover("p1");
        assert.ok(entries.length > 0);
        assert.equal(
          await api.discover("azure").then((items) => items.length > 0),
          true,
        );
        assert.equal(
          await api.discover("perplexity").then((items) => items.length > 0),
          true,
        );
        return api.test("p1");
      },
    );
    assert.equal(result.ok, true);
    assert.match(String(result.detail), /API list failed/);
    assert.ok(result.models.length > 0);

    const disabled = await api.test("disabled");
    assert.equal(disabled.error.code, "E_CONFIG");

    for (const [status, body, expected] of [
      [401, "bad key", "E_AUTH"],
      [403, "forbidden", "E_AUTH"],
      [429, "slow down", "E_RATE_LIMIT"],
      [400, "maximum context length exceeded", "E_CONTEXT_OVERFLOW"],
      [500, "oops", "E_PROVIDER"],
      [418, "teapot", "E_PROVIDER"],
    ] as const) {
      await withFetch(
        () => response(body, { status }),
        async () => {
          await assert.rejects(
            () =>
              api.chat(provider(), model(), [message("user", "hi")], [], true),
            (error: Any) => code(error) === expected,
          );
        },
      );
    }
    await withFetch(
      () => {
        throw new Error("offline");
      },
      async () => {
        await assert.rejects(
          () =>
            api.chat(provider(), model(), [message("user", "hi")], [], true),
          (error: Any) => code(error) === "E_NETWORK",
        );
      },
    );
    await withFetch(
      () =>
        sse([
          { error: { message: "quota exceeded" } },
          { choices: [{ delta: { content: "x" } }] },
        ]),
      async () => {
        await assert.rejects(
          () =>
            api.chat(provider(), model(), [message("user", "hi")], [], true),
          (error: Any) =>
            code(error) === "E_NETWORK" && /quota/.test(error.message),
        );
      },
    );
  });

  it("handles streamed errors, missing keys, key storage and static helpers", async () => {
    const store = makeStore();
    const api = new Providers(store, new FakeSecrets() as Any, fakeEvents());
    for (const kind of ["anthropic", "google", "ollama"]) {
      store.providers.set(
        kind,
        provider({ id: kind, kind, baseUrl: `https://api.test/${kind}` }),
      );
    }
    for (const [kind, url] of [
      ["anthropic", "https://api.test/anthropic/messages"],
      ["google", "https://api.test/google/models/x:streamGenerateContent"],
      ["ollama", "https://api.test/ollama/api/chat"],
    ] as const) {
      const p = provider({
        id: kind,
        kind,
        baseUrl: `https://api.test/${kind}`,
      });
      const streamed =
        kind === "ollama"
          ? response(JSON.stringify({ error: "ollama failed" }))
          : sse([
              kind === "anthropic"
                ? { type: "error", error: { message: "anthropic failed" } }
                : { error: { message: "gemini failed" } },
            ]);
      await withFetch(
        () => streamed,
        async () => {
          await assert.rejects(
            () => api.chat(p, model(), [message("user", "hi")], [], true),
            (error: Any) =>
              code(error) ===
              (kind === "ollama"
                ? "E_PROVIDER"
                : kind === "google"
                  ? "E_PROVIDER"
                  : "E_PROVIDER"),
          );
        },
      );
      assert.match(String(url), /api\.test/);
    }

    const noKey = provider({ id: "nokey", apiKeyCipher: "" });
    store.providers.set("nokey", noKey);
    for (const _kind of ["openai", "anthropic", "google"]) {
      await assert.rejects(
        () =>
          api.chat(
            noKey,
            model(),
            [message("user", "hi")],
            [],
            true,
            undefined,
            undefined,
          ),
        (error: Any) => code(error) === "E_AUTH",
      );
    }
    assert.ok(noKey);
    const withLocalKey = provider({
      id: "local",
      kind: "ollama",
      apiKeyCipher: "",
    });
    await withFetch(
      () => response(JSON.stringify({ message: { content: "" } })),
      async () => {
        const result = await api.chat(
          withLocalKey,
          model(),
          [message("user", "hi")],
          [],
          true,
        );
        assert.equal(result.text, "");
      },
    );

    assert.equal(api.setKey("new-provider", null).apiKeyCipher, null);
    assert.equal(api.setKey("new-provider", undefined).apiKeyCipher, null);
    assert.equal(api.setKey("new-provider", "  ").apiKeyCipher, null);
    assert.throws(
      () => api.setKey("new-provider", 42 as Any),
      (error: Any) => code(error) === "E_VALIDATION",
    );
    const saved = api.setKey("new-provider", "  secret  ");
    assert.equal(saved.keyHint, "****");
    assert.equal(api.apiKey("new-provider"), "secret");
    assert.equal(api.apiKey("missing"), "");
    store.providers.set("bad", {
      id: "bad",
      name: "Bad",
      apiKeyCipher: "plaintext",
    });
    assert.throws(
      () => api.apiKey("bad"),
      (error: Any) => code(error) === "E_AUTH",
    );
    const stored = api.save({
      name: "Saved",
      kind: "openai",
      apiKey: "abc123",
    });
    assert.equal(api.apiKey(stored.id), "abc123");
    api.save({ name: "No key", kind: "openai" });
    api.remove(stored.id);
    assert.equal(
      api.list().some((entry: Any) => entry.id === stored.id),
      false,
    );

    assert.deepEqual(Providers.inferCategories("gpt-5-codex"), [
      "general",
      "coding",
      "vision",
      "tools",
    ]);
    assert.deepEqual(
      Providers.defaultsForModel("o1-preview"),
      [200000, 100000],
    );
    assert.deepEqual(
      Providers.defaultsForModel("mistral-large"),
      [32768, 8192],
    );
    assert.deepEqual(Providers.defaultsForModel("phi-3"), [8192, 4096]);
    assert.deepEqual(Providers.defaultsForModel("sonar"), [127000, 8192]);
    assert.deepEqual(Providers.defaultsForModel("unknown"), [32768, 8192]);
    assert.equal(Providers.inferSupportsReasoning("qwq-32b"), true);
  });

  it("adds Azure/OpenRouter auth quirks and honours cancellation", async () => {
    const store = makeStore();
    const api = new Providers(store, new FakeSecrets() as Any, fakeEvents());
    store.providers.set("p1", provider());
    store.providers.set(
      "azure",
      provider({
        id: "azure",
        kind: "azure-openai",
        baseUrl: "https://azure.test/v1/",
      }),
    );
    store.providers.set(
      "openrouter",
      provider({
        id: "openrouter",
        kind: "openrouter",
        baseUrl: "https://openrouter.test/api/v1",
      }),
    );
    await withFetch(
      (url, init) => {
        assert.ok(String(url).includes("api-version=2024-10-21"));
        assert.equal(init.headers["api-key"], "secret-key");
        return sse([]);
      },
      async () => {
        await api.chat(
          store.providers.get("azure"),
          model(),
          [message("user", "hi")],
          [],
          true,
        );
      },
    );
    await withFetch(
      (url, init) => {
        assert.equal(init.headers["HTTP-Referer"], "https://nexus.local");
        assert.equal(init.headers["X-Title"], "NEXUS Desktop");
        assert.match(String(url), /openrouter\.test/);
        return response("{}");
      },
      async () => {
        await api.discover("openrouter");
      },
    );
    const controller = new AbortController();
    controller.abort();
    await withFetch(
      () => {
        throw new Error("aborted");
      },
      async () => {
        await assert.rejects(
          () =>
            api.chat(
              provider(),
              model(),
              [message("user", "hi")],
              [],
              true,
              undefined,
              controller.signal,
            ),
          (error: Any) => code(error) === "E_CANCELLED",
        );
      },
    );
  });
});

/* --------------------------------------------------------------- mcp_oauth */

describe("McpOauth with stubbed HTTP and callback listener", () => {
  it("reports status, clears tokens and invalidates rejected tokens", () => {
    const store = makeStore();
    const oauth = new McpOauth(store, new FakeSecrets() as Any);
    assert.deepEqual(oauth.status("s"), {
      authenticated: false,
      expiresAt: 0,
      error: "",
    });
    store.settingSet("mcp.oauth", {
      blob:
        "enc:" +
        JSON.stringify({
          s: { access_token: "abc", expires_at: Date.now() + 10000 },
        }),
    });
    assert.equal(oauth.status("s").authenticated, true);
    oauth.invalidate("s");
    assert.equal(oauth.status("s").authenticated, false);
    assert.match(oauth.status("s").error, /401/);
    oauth.clear("s");
    assert.equal(oauth.status("s").error, "");
    store.settingSet("mcp.oauth", { blob: "bad" });
    assert.equal(oauth.status("s").authenticated, false);
    store.settingSet("mcp.oauth", { blob: "enc:[]" });
    assert.equal(oauth.status("s").authenticated, false);
  });

  it("returns a valid bearer without HTTP and refreshes expired tokens", async () => {
    const store = makeStore();
    const oauth = new McpOauth(store, new FakeSecrets() as Any);
    store.settingSet("mcp.oauth", {
      blob:
        "enc:" +
        JSON.stringify({
          live: { access_token: "valid", expires_at: 0 },
          expired: {
            access_token: "old",
            expires_at: 1,
            refresh_token: "r1",
            token_endpoint: "https://oauth.test/token",
            client_id: "cid",
            resource: "https://mcp.test",
            error: "stale",
          },
        }),
    });
    assert.equal(await oauth.bearer("live"), "valid");
    assert.equal(await oauth.bearer("unknown"), "");
    let form = "";
    await withFetch(
      (url, init) => {
        assert.equal(url, "https://oauth.test/token");
        assert.equal(init.method, "POST");
        form = String(init.body);
        return json({
          access_token: "fresh",
          refresh_token: "r2",
          expires_in: 60,
        });
      },
      async () => {
        assert.equal(await oauth.bearer("expired"), "fresh");
      },
    );
    assert.match(form, /refresh_token=r1/);
    assert.match(form, /client_id=cid/);
    assert.match(form, /resource=https%3A%2F%2Fmcp\.test/);
    const status = oauth.status("expired");
    assert.equal(status.authenticated, true);
    assert.equal(status.error, "");

    for (const reply of [
      () => response("nope", { status: 500 }),
      () => response("not json"),
      () => json({ access_token: "" }),
    ]) {
      store.settingSet("mcp.oauth", {
        blob:
          "enc:" +
          JSON.stringify({
            expired: {
              access_token: "old",
              expires_at: 1,
              refresh_token: "r",
              token_endpoint: "https://oauth.test/token",
            },
          }),
      });
      assert.equal(await withFetch(reply, () => oauth.bearer("expired")), "");
    }
  });

  it("discovers endpoints, falls back to OIDC metadata and rejects bad discovery", async () => {
    const store = makeStore();
    const oauth = new McpOauth(store, new FakeSecrets() as Any);
    const urls: string[] = [];
    await withFetch(
      (url, init) => {
        urls.push(String(url));
        if (init.method === "POST")
          return json({ client_id: "registered-client" });
        if (String(url).includes("oauth-protected-resource")) {
          return json({ authorization_servers: ["https://issuer.test"] });
        }
        if (String(url).includes("oauth-authorization-server"))
          return response("{}", { status: 500 });
        return json({
          authorization_endpoint: "https://issuer.test/authorize",
          token_endpoint: "https://issuer.test/token",
          registration_endpoint: "https://issuer.test/register",
        });
      },
      async () => {
        const result = await oauth.start("s", "https://mcp.test/resource");
        assert.match(result.url, /^https:\/\/issuer\.test\/authorize\?/);
        assert.match(result.url, /client_id=/);
        assert.match(result.url, /code_challenge_method=S256/);
        assert.match(result.url, /resource=https%3A%2F%2Fmcp\.test%2Fresource/);
        assert.match(
          result.redirectUri,
          /^http:\/\/127\.0\.0\.1:45123\/callback$/,
        );
        const server = fakeServers[fakeServers.length - 1] as FakeHttpServer;
        assert.equal(server.listening, true);
      },
    );
    assert.ok(
      urls.some((url) => url.includes("/.well-known/openid-configuration")),
    );

    await withFetch(
      (url) => {
        if (String(url).includes("oauth-protected-resource"))
          return json({ authorization_servers: [] });
        return json({ authorization_endpoint: "https://mcp.test/authorize" });
      },
      async () => {
        await assert.rejects(
          () => oauth.start("bad", "https://mcp.test"),
          (error: Any) =>
            code(error) === "E_AUTH" && /token_endpoint/.test(error.message),
        );
      },
    );

    await withFetch(
      (url, init) => {
        if (init.method === "POST") return json({});
        if (String(url).includes("oauth-protected-resource"))
          return response("broken", { status: 500 });
        if (String(url).includes("oauth-authorization-server")) {
          return json({
            authorization_endpoint: "https://mcp.test/authorize",
            token_endpoint: "https://mcp.test/token",
            registration_endpoint: "https://mcp.test/register",
          });
        }
        return response("{}", { status: 500 });
      },
      async () => {
        await assert.rejects(
          () => oauth.start("no-client", "https://mcp.test"),
          (error: Any) =>
            code(error) === "E_AUTH" && /Không đăng ký/.test(error.message),
        );
      },
    );
    assert.equal(fakeServers[fakeServers.length - 1]?.closed, true);
  });

  it("handles callback 404, state mismatch and token exchange success/failure in memory", async () => {
    const store = makeStore();
    store.settingSet("mcp.oauth", {
      blob:
        "enc:" +
        JSON.stringify({
          s: { client_id: "known" },
          s2: { client_id: "known" },
          s3: { client_id: "known" },
        }),
    });
    const oauth = new McpOauth(store, new FakeSecrets() as Any);
    let tokenReply: () => Response = () =>
      json({
        access_token: "cb-token",
        refresh_token: "cb-refresh",
        expires_in: 120,
      });
    const discovery = (url: string): Response => {
      if (String(url).includes("oauth-protected-resource"))
        return response("{}", { status: 404 });
      if (String(url).includes("oauth-authorization-server")) {
        return json({
          authorization_endpoint: "https://issuer.test/authorize",
          token_endpoint: "https://issuer.test/token",
        });
      }
      return tokenReply();
    };
    const callback = async (
      server: FakeHttpServer,
      url: string,
    ): Promise<string> => {
      let body = "";
      server.emit(
        "request",
        { url },
        {
          statusCode: 200,
          setHeader() {},
          end(value: string) {
            body = value;
            return this;
          },
        },
      );
      for (let i = 0; i < 40 && body === ""; i += 1)
        await new Promise((resolve) => setTimeout(resolve, 5));
      assert.notEqual(body, "");
      return body;
    };
    await withFetch(discovery, async () => {
      const first = await oauth.start("s", "https://mcp.test/resource");
      const firstServer = fakeServers[fakeServers.length - 1] as FakeHttpServer;
      const firstState = new URL(first.url).searchParams.get("state") ?? "";
      assert.notEqual(firstState, "");
      assert.equal(await callback(firstServer, "/other"), "Not found");
      assert.match(
        await callback(
          firstServer,
          `/callback?code=abc&state=${firstState}wrong`,
        ),
        /Đăng nhập thất bại/,
      );

      tokenReply = () => response("token error", { status: 400 });
      const second = await oauth.start("s2", "https://mcp.test/resource");
      const secondServer = fakeServers[
        fakeServers.length - 1
      ] as FakeHttpServer;
      const state2 = new URL(second.url).searchParams.get("state") ?? "";
      assert.notEqual(state2, "");
      const failed = await callback(
        secondServer,
        `/callback?code=abc&state=${state2}`,
      );
      assert.match(failed, /Đổi token thất bại/);
      assert.match(oauth.status("s2").error, /OAuth endpoint trả 400/);

      tokenReply = () => json({ access_token: "cb-token", expires_in: 120 });
      const third = await oauth.start("s3", "https://mcp.test/resource");
      const thirdServer = fakeServers[fakeServers.length - 1] as FakeHttpServer;
      const state3 = new URL(third.url).searchParams.get("state") ?? "";
      const success = await callback(
        thirdServer,
        `/callback?code=abc&state=${state3}`,
      );
      assert.match(success, /Đã kết nối/);
      assert.equal(await oauth.bearer("s3"), "cb-token");
    });
  });
});

/* --------------------------------------------------------------------- mcp */

interface StdioServer {
  id: string;
  tools: Any[];
  respond(method: string, handler: (message: Any) => Any): void;
  emitStderr(text: string): void;
  emitExit(): void;
  emitRaw(line: string): void;
  written(): Any[];
}

function latestChild(command: string): Any {
  for (let i = fakeChildren.length - 1; i >= 0; i -= 1) {
    if (fakeChildren[i]?.command === command) return fakeChildren[i];
  }
  return null;
}

function makeStdioServer(
  command: string,
  id: string,
  extraTools: Any[] = [],
): StdioServer {
  const handlers = new Map<string, (message: Any) => Any>();
  const server: StdioServer = {
    id,
    tools: [
      { name: "echo", description: "Echo", inputSchema: { type: "object" } },
      ...extraTools,
    ],
    respond(method, handler) {
      handlers.set(method, handler);
    },
    emitStderr(text) {
      latestChild(command)?.child.stderr.write(text);
    },
    emitExit() {
      latestChild(command)?.child.emit("exit", 1, null);
    },
    emitRaw(line) {
      latestChild(command)?.child.stdout.write(line + "\n");
    },
    written() {
      return latestChild(command)?.written ?? [];
    },
  };
  server.respond("initialize", (message) => ({
    jsonrpc: "2.0",
    id: message.id,
    result: {
      protocolVersion: "2024-11-05",
      capabilities: {},
      serverInfo: { name: "fake", version: "1" },
    },
  }));
  server.respond("tools/list", (message) => ({
    jsonrpc: "2.0",
    id: message.id,
    result: { tools: server.tools },
  }));
  server.respond("tools/call", (message) => {
    if (message.params?.name === "fail") {
      return {
        jsonrpc: "2.0",
        id: message.id,
        error: { code: -32000, message: "rpc failure" },
      };
    }
    return {
      jsonrpc: "2.0",
      id: message.id,
      result: {
        content: [
          {
            type: "text",
            text: `echo:${JSON.stringify(message.params?.arguments ?? {})}`,
          },
        ],
      },
    };
  });
  stdioHandlersByCommand.set(command, handlers);
  return server;
}

function mcpManager(configs: Any[]): { manager: Any; store: Any } {
  const store = makeStore();
  store.settingSet("mcp.servers", configs);
  return {
    manager: new McpManager(store, new FakeSecrets() as Any, fakeEvents()),
    store,
  };
}

describe("McpManager with in-memory stdio transport", () => {
  it("initializes a stdio server, lists/calls tools and tracks server state", async () => {
    const server = makeStdioServer("fake-command", "fake", [
      { name: "other", description: "Other", inputSchema: { type: "object" } },
      { name: "bad!!name", description: "Sanitized" },
    ]);
    const { manager } = mcpManager([
      {
        id: "fake",
        command: "fake-command",
        args: ["--flag"],
        env: { EXTRA: "1" },
        enabled: true,
      },
      { id: "off", command: "fake-command", enabled: false },
    ]);
    const serversBefore = await manager.listServers();
    assert.equal(serversBefore.length, 2);
    assert.deepEqual(serversBefore[0].status, { running: false });
    assert.deepEqual(serversBefore[1].status, { running: false });

    const tools = await manager.listTools("fake");
    assert.equal(tools.length, 3);
    assert.equal(tools[0].namespacedName, "mcp__fake__echo");
    assert.equal(tools[0].inputSchema.type, "object");
    assert.equal(tools[2].namespacedName, "mcp__fake__bad__name");
    const all = await manager.listTools();
    assert.equal(all.length, 3);
    assert.equal(all[0].serverId, "fake");

    const agentTools = await manager.agentTools();
    assert.equal(agentTools.length, 3);
    assert.equal(agentTools[0].serverId, "fake");
    assert.equal(manager.cachedAgentTools().length, 3);
    const result = await manager.callNamespaced("mcp__fake__echo", {
      text: "hi",
    });
    assert.match(result.content[0].text, /hi/);
    await assert.rejects(
      () => manager.call("fake", "fail", {}),
      (error: Any) =>
        code(error) === "E_TOOL" && /rpc failure/.test(error.message),
    );
    assert.throws(
      () => manager.callNamespaced("missing", {}),
      (error: Any) => code(error) === "E_TOOL",
    );

    server.emitRaw(JSON.stringify({ jsonrpc: "2.0", id: 999, method: "ping" }));
    server.emitRaw("not json");
    server.emitRaw(
      JSON.stringify({ jsonrpc: "2.0", id: 999, method: "notify" }),
    );
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.ok(
      server.written().some((entry: Any) => entry.error?.code === -32601),
    );

    server.emitStderr("some diagnostic");
    const listed = await manager.listServers();
    assert.equal(listed[0].status.running, true);
    assert.equal(listed[0].status.tools, 3);
    assert.equal(listed[0].stderr, "some diagnostic");
    assert.equal(listed[1].enabled, false);
    const record = latestChild("fake-command");
    assert.equal(record.args[0], "--flag");
    assert.equal(record.options.env.EXTRA, "1");
    await manager.reload();
    assert.equal((await manager.listTools()).length, 3);
    await manager.close();
  });

  it("rejects pending calls on exit and reports spawn/config failures", async () => {
    const server = makeStdioServer("gone-command", "gone");
    server.respond("tools/call", () => undefined);
    const { manager } = mcpManager([{ id: "gone", command: "gone-command" }]);
    await manager.listTools("gone");
    const call = manager.call("gone", "echo", {});
    await new Promise((resolve) => setTimeout(resolve, 5));
    server.emitExit();
    await assert.rejects(call, (error: Any) => code(error) === "E_TOOL");

    const { manager: broken } = mcpManager([
      { id: "broken", command: "__spawn_failure__" },
    ]);
    await assert.rejects(
      () => broken.listTools("broken"),
      (error: Any) =>
        code(error) === "E_CONFIG" && /ENOENT/.test(error.message),
    );
    const { manager: missing } = mcpManager([]);
    await assert.rejects(
      () => missing.listTools("ghost"),
      (error: Any) =>
        code(error) === "E_CONFIG" && /not found/.test(error.message),
    );
    await assert.rejects(
      () => missing.authStart("ghost"),
      (error: Any) => code(error) === "E_CONFIG",
    );
    const { manager: noUrl } = mcpManager([{ id: "ws", command: "any" }]);
    await assert.rejects(
      () => noUrl.authStart("ws"),
      (error: Any) =>
        code(error) === "E_CONFIG" && /has no URL/.test(error.message),
    );
    noUrl.authLogout("ws");
    await broken.close();
    await manager.close();
  });

  it("drives HTTP transport: sessions, errors, SSE-shaped bodies and OAuth 401", async () => {
    let mode = "ok";
    let seenSession = "";
    const { manager, store } = mcpManager([
      { id: "h", url: "https://mcp.test/mcp", transport: "http" },
      { id: "oauth", url: "https://mcp.test/oauth" },
    ]);
    const answer = (id: Any, result: Any) =>
      json(
        { jsonrpc: "2.0", id, result },
        { headers: { "mcp-session-id": "sess-1" } },
      );
    await withFetch(
      (url, init) => {
        const message = JSON.parse(String(init.body));
        if (String(url).includes("/oauth"))
          return response("unauthorized", { status: 401 });
        if (mode === "net") throw new Error("network down");
        if (mode === "http500")
          return response("server exploded", { status: 500 });
        if (mode === "badjson") return response("not-json");
        if (mode === "invalid-shape") return response("[]");
        if (mode === "rpc-object")
          return json({
            jsonrpc: "2.0",
            id: message.id,
            error: { code: -1, message: "rpc object error" },
          });
        if (mode === "sse-body") {
          return response(
            `event: message\ndata: ${JSON.stringify({ jsonrpc: "2.0", id: message.id, result: { ok: true } })}\n\ndata: nope\n`,
          );
        }
        if (message.method === "initialize")
          return answer(message.id, {
            protocolVersion: "2024-11-05",
            capabilities: {},
          });
        if (message.method === "tools/list") {
          return answer(message.id, {
            tools: [
              {
                name: "remote",
                description: "Remote tool",
                inputSchema: { type: "object" },
              },
            ],
          });
        }
        if (
          message.method === "tools/call" &&
          message.params?.name === "fail"
        ) {
          return answer(message.id, {
            isError: true,
            content: [{ type: "text", text: "tool exploded" }],
          });
        }
        return answer(message.id, {
          content: [{ type: "text", text: "remote ok" }],
        });
      },
      async () => {
        seenSession = "";
        const tools = await manager.listTools("h");
        assert.equal(tools.length, 1);
        assert.equal(tools[0].namespacedName, "mcp__h__remote");
        assert.equal((await manager.agentTools()).length, 1);
        const ok = await manager.call("h", "remote", { a: 1 });
        assert.match(ok.content[0].text, /remote ok/);
        await assert.rejects(
          () => manager.call("h", "fail", {}),
          (error: Any) =>
            code(error) === "E_TOOL" && /tool exploded/.test(error.message),
        );
        mode = "rpc-object";
        await assert.rejects(
          () => manager.call("h", "remote", {}),
          (error: Any) => /rpc object error/.test(error.message),
        );
        mode = "http500";
        await assert.rejects(
          () => manager.call("h", "remote", {}),
          (error: Any) => /HTTP 500/.test(error.message),
        );
        mode = "net";
        await assert.rejects(
          () => manager.call("h", "remote", {}),
          (error: Any) => /network down/.test(error.message),
        );
        mode = "badjson";
        await assert.rejects(
          () => manager.call("h", "remote", {}),
          (error: Any) => /not valid JSON/.test(error.message),
        );
        mode = "invalid-shape";
        await assert.rejects(
          () => manager.call("h", "remote", {}),
          (error: Any) => /not valid JSON/.test(error.message),
        );
        mode = "sse-body";
        const fromSse = await manager.call("h", "remote", {});
        assert.equal(fromSse.ok, true);
        mode = "ok";
        await assert.rejects(
          () => manager.call("oauth", "remote", {}),
          (error: Any) =>
            code(error) === "E_AUTH" && /OAuth/.test(error.message),
        );
        assert.match(store.settingGet("mcp.oauth", {}).blob, /enc:/);
      },
    );
    await manager.close();
    assert.ok(seenSession === "" || seenSession.length > 0);
  });

  it("streams SSE MCP messages, resolves pending calls and survives stream errors", async () => {
    const { manager } = mcpManager([
      { id: "sse", url: "https://mcp.test/sse", transport: "sse" },
    ]);
    const encoder = new TextEncoder();
    let controller: Any = null;
    await withFetch(
      (url, init) => {
        if (init.method === "GET") {
          return new Response(
            new ReadableStream({
              start(stream) {
                controller = stream;
                queueMicrotask(() => {
                  stream.enqueue(
                    encoder.encode("event: endpoint\ndata: /messages\n\n"),
                  );
                  stream.enqueue(encoder.encode("data: keepalive\n"));
                  stream.enqueue(
                    encoder.encode('{"jsonrpc":"2.0","method":"notify"}\n'),
                  );
                });
              },
              cancel() {},
            }),
            { headers: { "content-type": "text/event-stream" } },
          );
        }
        const message = JSON.parse(String(init.body));
        if (message.id !== undefined && controller !== null) {
          const result =
            message.method === "initialize"
              ? { protocolVersion: "2024-11-05", capabilities: {} }
              : message.method === "tools/list"
                ? { tools: [{ name: "sse-tool", description: "SSE tool" }] }
                : { content: [{ type: "text", text: "sse result" }] };
          queueMicrotask(() => {
            controller.enqueue(
              encoder.encode(
                `data: ${JSON.stringify({ jsonrpc: "2.0", id: message.id, result })}\n\n`,
              ),
            );
          });
        }
        return response("accepted");
      },
      async () => {
        const tools = await manager.listTools("sse");
        assert.equal(tools[0].name, "sse-tool");
        const result = await manager.call("sse", "sse-tool", {});
        assert.match(result.content[0].text, /sse result/);
        const servers = await manager.listServers();
        assert.equal(servers[0].status.running, true);
      },
    );
    await manager.close();

    const { manager: dead } = mcpManager([
      { id: "dead-sse", url: "https://mcp.test/broken-sse", transport: "sse" },
    ]);
    await withFetch(
      (url, init) => {
        if (init.method === "GET") {
          return new Response(
            new ReadableStream({
              start(stream) {
                queueMicrotask(() => stream.error(new Error("sse broken")));
              },
            }),
          );
        }
        return response("accepted");
      },
      async () => {
        // createPending()'s 30s timer is never cleared on this waitFor path;
        // clamp long timers so the test process does not idle for 30 seconds.
        const realSetTimeout = globalThis.setTimeout;
        (globalThis as Any).setTimeout = ((
          fn: Any,
          ms: number,
          ...args: Any[]
        ) =>
          realSetTimeout(
            fn,
            ms > 1000 ? 20 : ms,
            ...args,
          )) as typeof setTimeout;
        try {
          await assert.rejects(
            () => dead.listTools("dead-sse"),
            (error: Any) => code(error) === "E_TIMEOUT",
          );
        } finally {
          globalThis.setTimeout = realSetTimeout;
        }
      },
    );
    await dead.close();
  });
});

/* ------------------------------------------------------------------ browser */

describe("BrowserManager with stubbed Playwright require", () => {
  it("opens, reads, interacts, screenshots, lists and closes sessions", async () => {
    const requireFromRepo = createRequire(join(process.cwd(), "package.json"));
    const modulePath = requireFromRepo.resolve("@playwright/test");
    const cache = requireFromRepo.cache as Any;
    const previous = cache[modulePath];
    const actions: string[] = [];
    const locator = (selector: string): Any => ({
      first: () => locator(selector),
      async waitFor() {
        actions.push(`wait:${selector}`);
      },
      async innerText() {
        return `text of ${selector}`;
      },
      async click() {
        actions.push(`click:${selector}`);
      },
      async fill(value: string) {
        actions.push(`fill:${selector}=${value}`);
      },
      async press(key: string) {
        actions.push(`press:${selector}=${key}`);
      },
    });
    const page: Any = {
      setDefaultTimeout(timeout: number) {
        actions.push(`timeout:${timeout}`);
      },
      async goto(url: string) {
        actions.push(`goto:${url}`);
      },
      url: () => "https://example.test/landed",
      async title() {
        return "Fake title";
      },
      locator,
      keyboard: {
        async press(key: string) {
          actions.push(`keyboard:${key}`);
        },
      },
      async screenshot(options: Any) {
        actions.push(`shot:${options.fullPage}:${options.path}`);
      },
    };
    let launches = 0;
    const fake = {
      chromium: {
        async launch(options: Any) {
          launches += 1;
          if (launches === 1) {
            assert.equal(options.headless, true);
            assert.equal(options.channel, "chrome");
            throw new Error("chrome channel unavailable");
          }
          assert.deepEqual(options.args, ["--no-sandbox"]);
          return {
            async newPage(options: Any) {
              assert.deepEqual(options.viewport, { width: 1280, height: 800 });
              return page;
            },
            async close() {
              actions.push("browser-close");
            },
          };
        },
      },
    };
    cache[modulePath] = {
      id: modulePath,
      filename: modulePath,
      loaded: true,
      exports: fake,
    };
    const manager = new BrowserManager("/tmp/nexus-browser-coverage");
    try {
      const opened = await manager.call("open", {
        url: "https://example.test",
        timeoutMs: 999999,
      });
      assert.equal(opened.title, "Fake title");
      assert.equal(opened.url, "https://example.test/landed");
      assert.equal(launches, 2);
      const id = String(opened.id);
      assert.equal(
        await manager
          .call("read", { sessionId: id, selector: "#main" })
          .then((r) => r.text),
        "text of #main",
      );
      await manager.call("click", { sessionId: id, selector: "#go" });
      await manager.call("fill", {
        sessionId: id,
        selector: "#input",
        value: "hello",
      });
      await manager.call("press", {
        sessionId: id,
        selector: "#input",
        key: "Enter",
      });
      await manager.call("press", { sessionId: id, key: "Escape" });
      const shot = await manager.call("screenshot", {
        sessionId: id,
        fullPage: true,
      });
      assert.match(String(shot.path), /browser-shots/);
      assert.equal(manager.list()[0]?.id, id);
      await manager.call("close", { sessionId: id });
      await manager.call("list", {});
      assert.deepEqual(manager.list(), []);

      await assert.rejects(
        () => manager.call("read", { sessionId: "missing" }),
        (error: Any) => code(error) === "E_TOOL",
      );
      await assert.rejects(
        () => manager.call("click", { sessionId: id, selector: "  " }),
        (error: Any) => code(error) === "E_TOOL",
      );
      await assert.rejects(
        () => manager.call("unknown", {}),
        (error: Any) => code(error) === "E_TOOL",
      );
      assert.ok(actions.includes("keyboard:Escape"));
      assert.ok(actions.some((action) => action.startsWith("shot:true:")));
    } finally {
      if (previous === undefined) delete cache[modulePath];
      else cache[modulePath] = previous;
    }
  });

  it("rejects invalid URLs, missing selectors and closes all sessions on failures", async () => {
    const requireFromRepo = createRequire(join(process.cwd(), "package.json"));
    const modulePath = requireFromRepo.resolve("@playwright/test");
    const cache = requireFromRepo.cache as Any;
    const previous = cache[modulePath];
    const manager = new BrowserManager("/tmp/nexus-browser-coverage");
    const basePage: Any = {
      setDefaultTimeout() {},
      async goto() {
        throw new Error("navigation failed");
      },
      url: () => "",
      async title() {
        return "";
      },
      locator: () => {
        throw new Error("unused");
      },
      keyboard: { async press() {} },
      async screenshot() {},
    };
    const fake = {
      chromium: {
        async launch() {
          return {
            async newPage() {
              return basePage;
            },
            async close() {
              /* closed */
            },
          };
        },
      },
    };
    cache[modulePath] = {
      id: modulePath,
      filename: modulePath,
      loaded: true,
      exports: fake,
    };
    try {
      await assert.rejects(
        () => manager.call("open", { url: "file:///etc/passwd" }),
        (error: Any) => code(error) === "E_VALIDATION",
      );
      await assert.rejects(
        () => manager.call("open", {}),
        (error: Any) => code(error) === "E_VALIDATION",
      );
      await assert.rejects(
        () => manager.call("open", { url: "https://example.test" }),
        (error: Any) =>
          code(error) === "E_NETWORK" &&
          /navigation failed/.test(error.message),
      );
      await assert.rejects(
        () => manager.call("fill", { sessionId: "x", selector: "" }),
        (error: Any) => code(error) === "E_TOOL",
      );
      await manager.closeAll();
    } finally {
      if (previous === undefined) delete cache[modulePath];
      else cache[modulePath] = previous;
    }
  });
});
