/**
 * Highlighter tối giản, không thư viện — đủ cho overlay editor.
 * Trả về HTML đã escape với các span token để đặt dưới textarea trong suốt.
 * Không dùng dangerouslySetInnerHTML với dữ liệu thô: mọi ký tự đều được escape.
 */

const ESCAPE: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
};

function escapeHtml(text: string): string {
  return text.replace(/[&<>]/g, (char) => ESCAPE[char] ?? char);
}

export type TokenKind =
  "comment" | "string" | "number" | "keyword" | "type" | "punct";

interface Rule {
  kind: TokenKind;
  re: RegExp;
}

const KEYWORDS = new Set([
  "abstract",
  "and",
  "as",
  "assert",
  "async",
  "await",
  "bool",
  "break",
  "case",
  "catch",
  "char",
  "class",
  "const",
  "continue",
  "def",
  "default",
  "delete",
  "do",
  "double",
  "elif",
  "else",
  "enum",
  "export",
  "extends",
  "false",
  "final",
  "finally",
  "float",
  "for",
  "from",
  "function",
  "global",
  "if",
  "implements",
  "import",
  "in",
  "instanceof",
  "int",
  "interface",
  "is",
  "lambda",
  "let",
  "long",
  "namespace",
  "new",
  "none",
  "not",
  "null",
  "or",
  "package",
  "private",
  "protected",
  "public",
  "raise",
  "return",
  "short",
  "static",
  "struct",
  "super",
  "switch",
  "this",
  "throw",
  "true",
  "try",
  "type",
  "typeof",
  "var",
  "void",
  "while",
  "with",
  "yield",
  "fn",
  "impl",
  "trait",
  "match",
  "mut",
  "pub",
  "use",
  "mod",
  "self",
  "func",
  "go",
  "chan",
  "defer",
  "select",
  "range",
  "nil",
]);

const TYPES = new Set([
  "string",
  "number",
  "boolean",
  "object",
  "any",
  "unknown",
  "never",
  "void",
  "int",
  "float",
  "double",
  "char",
  "bool",
  "list",
  "dict",
  "str",
  "String",
  "Number",
  "Boolean",
  "Object",
  "Array",
  "Promise",
  "Record",
  "Partial",
  "Readonly",
  "Map",
  "Set",
  "Date",
  "Error",
]);

const STRING_RE = /"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`/y;
const LINE_COMMENT_RE = /\/\/[^\n]*|#[^\n]*/y;
const BLOCK_COMMENT_RE = /\/\*[\s\S]*?\*\//y;
const NUMBER_RE = /\b(?:0[xX][0-9a-fA-F]+|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)\b/y;
const WORD_RE = /[A-Za-z_$][A-Za-z0-9_$]*/y;
const PUNCT_RE = /[{}()[\].,;:+\-*/%=<>!&|?^~]+/y;

const RULES: Rule[] = [
  { kind: "comment", re: BLOCK_COMMENT_RE },
  { kind: "comment", re: LINE_COMMENT_RE },
  { kind: "string", re: STRING_RE },
  { kind: "number", re: NUMBER_RE },
  { kind: "punct", re: PUNCT_RE },
  { kind: "keyword", re: WORD_RE },
];

/** Phân loại một từ khoá/định danh thành token. */
function classifyWord(word: string): TokenKind | null {
  if (KEYWORDS.has(word)) return "keyword";
  if (TYPES.has(word)) return "type";
  return null;
}

/**
 * Highlight một chuỗi mã nguồn. Trả về HTML an toàn (đã escape).
 * Thuật toán quét tuyến tính, ưu tiên comment > string > number > word > punct.
 */
export function highlight(code: string): string {
  let html = "";
  let index = 0;
  const length = code.length;

  while (index < length) {
    let matched = false;
    for (const rule of RULES) {
      rule.re.lastIndex = index;
      const match = rule.re.exec(code);
      if (!match || match.index !== index) continue;
      const token = match[0];
      if (rule.kind === "keyword") {
        const kind = classifyWord(token);
        if (kind) {
          html += `<span class="tok-${kind}">${escapeHtml(token)}</span>`;
        } else {
          html += escapeHtml(token);
        }
      } else if (rule.kind === "punct") {
        html += `<span class="tok-punct">${escapeHtml(token)}</span>`;
      } else {
        html += `<span class="tok-${rule.kind}">${escapeHtml(token)}</span>`;
      }
      index += token.length;
      matched = true;
      break;
    }
    if (!matched) {
      html += escapeHtml(code.charAt(index));
      index += 1;
    }
  }
  return html;
}
