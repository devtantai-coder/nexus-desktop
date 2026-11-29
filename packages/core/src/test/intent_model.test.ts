import assert from "node:assert/strict";
import { test } from "node:test";

import { classifyWithModel } from "../domain/intent_model.ts";

const domains = ["web", "systems", "aiml"];

test("model intent: parses clean JSON array and clamps confidence", async () => {
  const result = await classifyWithModel(
    { prompt: "build a react site", domainIds: domains },
    async () =>
      '```json\n[{"domainId":"web","confidence":1.4,"reasons":["react"]}]\n```',
  );
  assert.equal(result?.length, 1);
  assert.equal(result?.[0]?.domainId, "web");
  assert.equal(result?.[0]?.confidence, 0.95);
  assert.deepEqual(result?.[0]?.reasons, ["react"]);
});

test("model intent: drops unknown domains and duplicate ids", async () => {
  const result = await classifyWithModel(
    { prompt: "x", domainIds: domains },
    async () =>
      '[{"domainId":"game","confidence":0.9},{"domainId":"web","confidence":0.5},{"domainId":"web","confidence":0.99}]',
  );
  assert.equal(result?.length, 1);
  assert.equal(result?.[0]?.domainId, "web");
  assert.equal(result?.[0]?.confidence, 0.5);
});

test("model intent: sorts by confidence and caps at three", async () => {
  const result = await classifyWithModel(
    { prompt: "x", domainIds: domains },
    async () =>
      '[{"domainId":"systems","confidence":0.4},{"domainId":"aiml","confidence":0.8},{"domainId":"web","confidence":0.6}]',
  );
  assert.deepEqual(
    result?.map((match) => match.domainId),
    ["aiml", "web", "systems"],
  );
});

test("model intent: empty array is respected (no fallback signal)", async () => {
  const result = await classifyWithModel(
    { prompt: "hello", domainIds: domains },
    async () => "[]",
  );
  assert.deepEqual(result, []);
});

test("model intent: returns null when runner throws", async () => {
  const result = await classifyWithModel(
    { prompt: "x", domainIds: domains },
    async () => {
      throw new Error("network");
    },
  );
  assert.equal(result, null);
});

test("model intent: returns null when output is not JSON", async () => {
  const result = await classifyWithModel(
    { prompt: "x", domainIds: domains },
    async () => "sorry, I cannot help with that",
  );
  assert.equal(result, null);
});

test("model intent: tolerates prose around JSON", async () => {
  const result = await classifyWithModel(
    { prompt: "x", domainIds: domains },
    async () =>
      'Here you go: [{"domainId":"aiml","confidence":0.7,"reasons":["torch"]}] thanks',
  );
  assert.equal(result?.[0]?.domainId, "aiml");
  assert.equal(result?.[0]?.confidence, 0.7);
});