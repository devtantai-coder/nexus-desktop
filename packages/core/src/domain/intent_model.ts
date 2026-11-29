import type { DomainMatch } from "./types.ts";

/**
 * Bộ phân loại intent bằng model (opt-in). Tách khỏi Core qua dependency injection:
 * hàm `run` nhận (system, user) và trả về text thô của model. Không import Providers
 * để tránh vòng lặp; Core tự bọc `providers.chat` khi gọi.
 *
 * Nguyên tắc: null = không dùng được model (lỗi mạng/parse) → caller fallback về
 * deterministic. Mảng rỗng = model trả JSON hợp lệ nhưng không domain nào khớp →
 * tôn trọng kết quả, không fallback.
 */

export interface ModelIntentInput {
  prompt: string;
  domainIds: string[];
  markers?: string[];
}

export type ModelRunner = (system: string, user: string) => Promise<string>;

const SYSTEM_PROMPT = [
  "Bạn là bộ phân loại ý định phát triển phần mềm.",
  "Cho prompt của người dùng và danh sách domain hợp lệ, chọn tối đa 3 domain phù hợp nhất.",
  'Chỉ trả về JSON là mảng, không thêm bất kỳ chữ nào khác. Mỗi phần tử: {"domainId": string, "confidence": number trong khoảng 0..1, "reasons": string[]}.',
  "reasons là các từ khóa hoặc bằng chứng ngắn gọn. Nếu không có domain nào phù hợp, trả về [].",
].join(" ");

const clampConfidence = (value: unknown): number => {
  const parsed = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(parsed)) return 0;
  if (parsed <= 0) return 0;
  if (parsed > 0.95) return 0.95;
  return Math.round(parsed * 100) / 100;
};

/** Bóc mảng JSON đầu tiên trong text (bỏ qua code fence và chữ thừa). */
const extractJsonArray = (raw: string): unknown[] | null => {
  const fenced = raw.match(/```(?:json)?\s*([\s\S]*?)```/i);
  const text = fenced?.[1] ?? raw;
  const start = text.indexOf("[");
  const end = text.lastIndexOf("]");
  if (start < 0 || end <= start) return null;
  try {
    const parsed: unknown = JSON.parse(text.slice(start, end + 1));
    return Array.isArray(parsed) ? parsed : null;
  } catch {
    return null;
  }
};

export async function classifyWithModel(
  input: ModelIntentInput,
  run: ModelRunner,
): Promise<DomainMatch[] | null> {
  const available = new Set(input.domainIds);
  const user = JSON.stringify({
    prompt: input.prompt,
    markers: input.markers ?? [],
    domains: input.domainIds,
  });

  let raw: string;
  try {
    raw = await run(SYSTEM_PROMPT, user);
  } catch {
    return null;
  }

  const items = extractJsonArray(raw);
  if (items === null) return null;

  const matches: DomainMatch[] = [];
  const seen = new Set<string>();
  for (const item of items) {
    if (item === null || typeof item !== "object") continue;
    const record = item as Record<string, unknown>;
    const domainId =
      typeof record["domainId"] === "string" ? record["domainId"] : "";
    if (domainId === "" || !available.has(domainId) || seen.has(domainId)) continue;
    seen.add(domainId);
    const reasons = Array.isArray(record["reasons"])
      ? record["reasons"]
          .filter((reason): reason is string => typeof reason === "string")
          .slice(0, 6)
      : [];
    matches.push({
      domainId,
      confidence: clampConfidence(record["confidence"]),
      reasons,
    });
  }

  matches.sort(
    (a, b) =>
      b.confidence - a.confidence || a.domainId.localeCompare(b.domainId),
  );
  return matches.slice(0, 3);
}