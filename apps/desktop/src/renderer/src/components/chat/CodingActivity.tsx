import type React from "react";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Loader2,
  Zap,
} from "lucide-react";
import type { FileChange, TaskDetail, ToolCallRecord } from "@nexus/shared";
import { cn } from "../ui";

function fmtDuration(ms: number): string {
  return ms < 1000 ? `${ms}ms` : `${(ms / 1000).toFixed(1)}s`;
}

/** Tóm tắt tham số chính của tool call để hiển thị gọn (path/command/file). */
function summarizeInput(call: ToolCallRecord): string {
  const input = call.input ?? {};
  for (const key of ["path", "command", "file", "filePath", "query"]) {
    const value = input[key];
    if (typeof value === "string" && value !== "") return value;
  }
  return "";
}

function ToolFeedRow({ call }: { call: ToolCallRecord }): React.JSX.Element {
  const pending =
    call.status === "running" ||
    call.status === "pending" ||
    call.status === "awaiting_approval";
  const failed =
    call.status === "error" || call.status === "denied" || Boolean(call.error);
  const target = call.error?.message ?? summarizeInput(call);
  return (
    <div className="flex items-center gap-2 py-[2px] text-[11.5px]">
      {pending ? (
        <Loader2
          size={11}
          className="shrink-0 animate-spin text-[var(--text-muted)]"
        />
      ) : failed ? (
        <AlertTriangle size={11} className="shrink-0 text-[var(--danger)]" />
      ) : (
        <Check size={11} className="shrink-0 text-[var(--success)]" />
      )}
      <span
        className={cn(
          "shrink-0 font-mono",
          failed ? "text-[var(--danger)]" : "text-[var(--text)]",
        )}
      >
        {call.toolName}
      </span>
      <span className="min-w-0 flex-1 truncate text-[var(--text-faint)]">
        {target}
      </span>
      {call.durationMs ? (
        <span className="shrink-0 tabular-nums text-[10.5px] text-[var(--text-faint)]">
          {fmtDuration(call.durationMs)}
        </span>
      ) : null}
    </div>
  );
}

function FileFeedRow({
  change,
}: {
  change: FileChange;
}): React.JSX.Element {
  return (
    <div className="flex items-center gap-2 py-[2px] text-[11.5px]">
      <Zap size={11} className="shrink-0 text-[var(--accent)]" />
      <span className="min-w-0 flex-1 truncate font-mono text-[var(--text-muted)]">
        {change.path}
      </span>
      {change.addedLines ? (
        <span className="shrink-0 tabular-nums text-[10.5px] text-[var(--success)]">
          +{change.addedLines}
        </span>
      ) : null}
      {change.removedLines ? (
        <span className="shrink-0 tabular-nums text-[10.5px] text-[var(--danger)]">
          -{change.removedLines}
        </span>
      ) : null}
    </div>
  );
}

/**
 * Bảng "coding activity" trực tiếp: liệt kê tool call + thay đổi tệp theo thời gian,
 * cuộn tự động, monospace — tạo cảm giác làm việc nhanh/mạnh trong lúc agent chạy.
 */
export function CodingActivity({
  taskDetail,
  running,
}: {
  taskDetail?: TaskDetail | null;
  running: boolean;
}): React.JSX.Element | null {
  const toolCalls = useMemo(
    () => taskDetail?.toolCalls ?? [],
    [taskDetail],
  );
  const changes = useMemo(
    () => taskDetail?.fileChanges ?? [],
    [taskDetail],
  );
  const [open, setOpen] = useState(true);
  const scrollRef = useRef<HTMLDivElement>(null);

  const items = useMemo(() => {
    const list: Array<{ key: string; at: number; node: React.JSX.Element }> = [];
    for (const call of toolCalls) {
      list.push({
        key: `t-${call.id}`,
        at: call.createdAt,
        node: <ToolFeedRow call={call} />,
      });
    }
    for (const change of changes) {
      list.push({
        key: `f-${change.id}`,
        at: change.createdAt,
        node: <FileFeedRow change={change} />,
      });
    }
    list.sort((a, b) => a.at - b.at);
    return list.slice(-40);
  }, [toolCalls, changes]);

  useEffect(() => {
    if (!open) return;
    const element = scrollRef.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [items.length, open]);

  if (toolCalls.length === 0 && changes.length === 0) return null;

  return (
    <div className="mb-2 rounded-[var(--radius)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5">
      <div className="flex items-center gap-2 pb-1">
        <Zap
          size={12}
          className={cn(
            "shrink-0",
            running ? "text-[var(--accent)]" : "text-[var(--text-faint)]",
          )}
        />
        <span className="text-[11px] font-medium uppercase tracking-[0.08em] text-[var(--text-faint)]">
          Coding activity
        </span>
        {running ? <span className="working-dot shrink-0" /> : null}
        <span className="ml-auto shrink-0 tabular-nums text-[11px] text-[var(--text-faint)]">
          {toolCalls.length} tool · {changes.length} tệp
        </span>
        <button
          type="button"
          onClick={() => setOpen((value) => !value)}
          aria-label={open ? "Ẩn hoạt động" : "Xem hoạt động"}
          className="inline-flex shrink-0 items-center text-[var(--text-faint)] transition-colors hover:text-[var(--text)]"
        >
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        </button>
      </div>
      {open ? (
        <div
          ref={scrollRef}
          className="max-h-[132px] overflow-y-auto overscroll-contain pr-1"
        >
          {items.map((item) => (
            <div key={item.key} className="animate-fade-in">
              {item.node}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}