import assert from "node:assert/strict";
import { test } from "node:test";

import {
  anthropicEffort,
  geminiEffort,
  normalizeEffort,
  ollamaEffort,
  openAIEffort,
  resolveEffort,
} from "../reasoning-effort.ts";

test("effort: normalizeEffort chuẩn hoá giá trị lạ về medium", () => {
  assert.equal(normalizeEffort("HIGH"), "high");
  assert.equal(normalizeEffort("  low "), "low");
  assert.equal(normalizeEffort("extreme"), "medium");
  assert.equal(normalizeEffort(undefined), "medium");
});

test("effort: resolveEffort tắt khi không hỗ trợ, giữ none", () => {
  assert.equal(
    resolveEffort({ supportsReasoning: false, reasoningEffort: "high" }),
    "",
  );
  assert.equal(
    resolveEffort({ supportsReasoning: true, reasoningEffort: "none" }),
    "none",
  );
  assert.equal(
    resolveEffort({ supportsReasoning: true, reasoningEffort: "high" }),
    "high",
  );
});

test("effort: resolveEffort chọn mức gần nhất trong supportedReasoningEfforts", () => {
  const model = {
    supportsReasoning: true,
    reasoningEffort: "max",
    supportedReasoningEfforts: ["low", "medium"],
  };
  assert.equal(resolveEffort(model), "medium");
});

test("effort: openAIEffort gửi đúng giá trị, none", () => {
  assert.deepEqual(
    openAIEffort({ supportsReasoning: true, reasoningEffort: "xhigh" }),
    { reasoning_effort: "xhigh" },
  );
  assert.deepEqual(
    openAIEffort({ supportsReasoning: true, reasoningEffort: "max" }),
    { reasoning_effort: "max" },
  );
  assert.deepEqual(
    openAIEffort({ supportsReasoning: true, reasoningEffort: "none" }),
    { reasoning_effort: "none" },
  );
  assert.equal(
    openAIEffort({ supportsReasoning: false, reasoningEffort: "high" }),
    null,
  );
});

test("effort: anthropic 4.7+ dùng adaptive + output_config.effort", () => {
  const frag = anthropicEffort(
    { modelId: "claude-opus-5-5", supportsReasoning: true, reasoningEffort: "high" },
    8192,
  );
  assert.deepEqual(frag, {
    thinking: { type: "adaptive" },
    output_config: { effort: "high" },
  });
});

test("effort: anthropic ≤4.5 dùng budget_tokens legacy", () => {
  const frag = anthropicEffort(
    { modelId: "claude-opus-4-5-20251101", supportsReasoning: true, reasoningEffort: "high" },
    8192,
  );
  assert.equal(frag?.["thinking"]?.["type"], "enabled");
  assert.ok((frag?.["thinking"]?.["budget_tokens"] as number) < 8192);
});

test("effort: anthropic none → null", () => {
  assert.equal(
    anthropicEffort(
      { modelId: "claude-opus-5-5", supportsReasoning: true, reasoningEffort: "none" },
      8192,
    ),
    null,
  );
});

test("effort: gemini 3+ dùng thinkingLevel, 2.5 dùng thinkingBudget", () => {
  const g4 = geminiEffort({
    modelId: "gemini-4-neon",
    supportsReasoning: true,
    reasoningEffort: "xhigh",
  });
  assert.deepEqual(g4, { thinkingConfig: { thinkingLevel: "XHIGH" } });

  const g25 = geminiEffort({
    modelId: "gemini-2.5-pro",
    supportsReasoning: true,
    reasoningEffort: "medium",
  });
  assert.equal(g25?.["thinkingConfig"]?.["thinkingBudget"], 8192);
});

test("effort: ollamaEffort bật cờ think, none → null", () => {
  assert.deepEqual(
    ollamaEffort({ supportsReasoning: true, reasoningEffort: "low" }),
    { think: true },
  );
  assert.equal(
    ollamaEffort({ supportsReasoning: true, reasoningEffort: "none" }),
    null,
  );
});