export function stripInternalBlocks(content: string): string {
  // Fast path: hầu hết nội dung không có block nội bộ → tránh 3 regex replace mỗi token.
  if (!/nexus-plan|nexus-tool|NEXUS_DONE/i.test(content)) {
    return content.replace(/^\s+/, "");
  }
  return content
    .replace(/```nexus-plan[\s\S]*?(?:```|$)/gi, "")
    .replace(/```nexus-tool[\s\S]*?(?:```|$)/gi, "")
    .replace(/\bNEXUS_DONE\b/g, "")
    .replace(/^\s+/, "");
}
