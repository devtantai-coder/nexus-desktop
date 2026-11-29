import type { Json } from "./providers.ts";
import { jsonStr, startsWith, toLower, trim } from "./util.ts";

/**
 * Chuẩn hoá "reasoning effort" và dịch sang payload đặc thù từng provider.
 *
 * `reasoningEffort` (DB: none|minimal|low|medium|high|xhigh|max) là mức trung
 * lập. Mỗi provider có trường và tập giá trị riêng, thay đổi theo phiên bản
 * model — module này là cầu nối duy nhất:
 *   - OpenAI (Chat Completions): `reasoning_effort` = none|minimal|low|medium|high|xhigh|max
 *   - Anthropic 4.7+:  `thinking:{type:"adaptive"}` + `output_config:{effort}` (low..max)
 *   - Anthropic ≤4.5:  `thinking:{type:"enabled", budget_tokens}` (legacy)
 *   - Gemini 3+:       `generationConfig.thinkingConfig.thinkingLevel` (MINIMAL..XHIGH)
 *   - Gemini ≤2.5:     `generationConfig.thinkingConfig.thinkingBudget` (int)
 *   - Ollama:          `think: true`
 */

export const VALID_EFFORTS = [
  "none",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
] as const;

export type ReasoningEffort = (typeof VALID_EFFORTS)[number];

const EFFORT_SET = new Set<string>(VALID_EFFORTS);
const ORDER: readonly string[] = VALID_EFFORTS;

/** Chuẩn hoá một chuỗi effort bất kỳ; giá trị lạ → "medium". */
export function normalizeEffort(value: unknown): ReasoningEffort {
  const effort = toLower(trim(typeof value === "string" ? value : ""));
  return EFFORT_SET.has(effort) ? (effort as ReasoningEffort) : "medium";
}

/** Model id đã bỏ tiền tố "models/" và viết thường. */
function wireId(model: Json): string {
  let id = jsonStr(model, "modelId");
  if (startsWith(id, "models/")) id = id.slice(7);
  return toLower(id);
}

/**
 * Effort hiệu dụng, đã kẹp theo `supportedReasoningEfforts` nếu model khai báo.
 * Trả "" khi model không hỗ trợ reasoning. Giữ nguyên "none" (mỗi provider tự
 * quyết định tắt/mặc định). Nếu mức yêu cầu không được hỗ trợ, chọn mức gần
 * nhất không vượt quá nó.
 */
export function resolveEffort(model: Json): ReasoningEffort | "" {
  if (!model || typeof model !== "object") return "";
  if (model["supportsReasoning"] !== true) return "";
  const requested = normalizeEffort(model["reasoningEffort"]);
  const supported = Array.isArray(model["supportedReasoningEfforts"])
    ? model["supportedReasoningEfforts"].filter(
        (item): item is string =>
          typeof item === "string" && EFFORT_SET.has(item),
      )
    : [];
  if (supported.length === 0 || supported.includes(requested)) return requested;
  const target = ORDER.indexOf(requested);
  let best = supported[0] as ReasoningEffort;
  for (const item of supported) {
    if (ORDER.indexOf(item) <= target && ORDER.indexOf(item) > ORDER.indexOf(best))
      best = item as ReasoningEffort;
  }
  return best;
}

/* ------------------------------------------------------------------- OpenAI */

/**
 * OpenAI Chat Completions: `reasoning_effort`. Gửi đúng giá trị đã chuẩn hoá
 * (none|minimal|low|medium|high|xhigh|max); việc model có nhận hay không do
 * `supportedReasoningEfforts` (resolveEffort) đã lọc.
 */
export function openAIEffort(model: Json): Record<string, Json> | null {
  const effort = resolveEffort(model);
  if (effort === "") return null;
  return { reasoning_effort: effort };
}

/* ---------------------------------------------------------------- Anthropic */

/** [major, minor] từ id kiểu "claude-opus-4-5-2025...". */
function anthropicVersion(id: string): [number, number] {
  const pair = id.match(/(\d+)[-.](\d+)/);
  if (pair) return [Number(pair[1]), Number(pair[2])];
  const single = id.match(/(\d+)/);
  return single ? [Number(single[1]), 0] : [0, 0];
}

/** Anthropic effort chỉ có low..max; minimal/none không hợp lệ. */
function anthropicLevel(effort: ReasoningEffort): ReasoningEffort {
  if (effort === "minimal" || effort === "none") return "low";
  return effort;
}

/**
 * Anthropic Messages:
 *   - Model 4.7+ (adaptive only): `thinking:{type:"adaptive"}` + `output_config.effort`.
 *     Gửi `type:"enabled"` sẽ bị 400.
 *   - Model ≤4.5 (extended only): `thinking:{type:"enabled", budget_tokens}`.
 * Trả null khi không bật thinking (none / không hỗ trợ).
 */
export function anthropicEffort(
  model: Json,
  maxTokens: number,
): Record<string, Json> | null {
  const effort = resolveEffort(model);
  if (effort === "" || effort === "none") return null;
  const [major, minor] = anthropicVersion(wireId(model));
  const extendedOnly = major < 4 || (major === 4 && minor <= 5);
  if (extendedOnly) {
    const budget = Math.min(
      THINKING_BUDGET[effort],
      Math.max(maxTokens - 1, 0),
    );
    if (budget < 1024) return null;
    return { thinking: { type: "enabled", budget_tokens: budget } };
  }
  return {
    thinking: { type: "adaptive" },
    output_config: { effort: anthropicLevel(effort) },
  };
}

/** Ngân sách token thinking cho Anthropic extended (≤4.5). */
const THINKING_BUDGET: Record<ReasoningEffort, number> = {
  none: 0,
  minimal: 1024,
  low: 4096,
  medium: 8192,
  high: 16384,
  xhigh: 24576,
  max: 32768,
};

/* ------------------------------------------------------------------- Gemini */

function geminiMajor(id: string): number {
  const match = id.match(/(\d+)/);
  return match ? Number(match[1]) : 0;
}

/** Gemini thinkingLevel enum (generateContent REST). */
const GEMINI_LEVEL: Record<ReasoningEffort, string> = {
  none: "MINIMAL",
  minimal: "MINIMAL",
  low: "LOW",
  medium: "MEDIUM",
  high: "HIGH",
  xhigh: "XHIGH",
  max: "XHIGH",
};

/**
 * Gemini `generationConfig.thinkingConfig`:
 *   - Gemini 3+ (gồm 4): `thinkingLevel`. Gemini 4 KHÔNG nhận `thinkingBudget`.
 *   - Gemini ≤2.5: `thinkingBudget` (int; 0 = tắt).
 * Trả null khi none / không hỗ trợ.
 */
export function geminiEffort(model: Json): Record<string, Json> | null {
  const effort = resolveEffort(model);
  if (effort === "" || effort === "none") return null;
  const major = geminiMajor(wireId(model));
  if (major >= 3) {
    return { thinkingConfig: { thinkingLevel: GEMINI_LEVEL[effort] } };
  }
  return { thinkingConfig: { thinkingBudget: THINKING_BUDGET[effort] } };
}

/* ------------------------------------------------------------------- Ollama */

/** Ollama: cờ `think` bật/tắt suy nghĩ. */
export function ollamaEffort(model: Json): Record<string, Json> | null {
  const effort = resolveEffort(model);
  if (effort === "" || effort === "none") return null;
  return { think: true };
}