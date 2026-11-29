import type React from "react";
import { useState } from "react";
import { api, useAppStore } from "../kernel";
import { Button, Input } from "../components/ui";
import { rows, str } from "../components/workspaces/shared";
import {
  findWorkspace,
  WORKSPACES,
  WORKSPACE_GROUPS,
} from "../components/workspaces/registry";

export function DomainPage(): React.JSX.Element {
  const route = useAppStore((state) => state.route);
  const navigate = useAppStore((state) => state.navigate);
  const toast = useAppStore((state) => state.toast);
  const active = findWorkspace(route.section);

  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const [useModel, setUseModel] = useState(false);

  const detect = async (): Promise<void> => {
    const text = prompt.trim();
    if (text === "" || busy) return;
    setBusy(true);
    try {
      const top = rows(await api.domain.intent(text, undefined, useModel))[0];
      const domainId = str(top?.["domainId"]);
      if (domainId === "") {
        toast({
          level: "warning",
          title: "Không nhận ra domain",
          body: "Thử prompt cụ thể hơn (docker, cmake, torch, arduino…).",
        });
        return;
      }
      navigate({ name: "domain", section: domainId });
      toast({
        level: "info",
        title: `Đã mở workspace ${domainId}`,
        body: `confidence ${String(top?.["confidence"] ?? "")}`,
      });
    } catch (error) {
      toast({
        level: "error",
        title: "Detect lỗi",
        body: String((error as Error).message),
      });
    } finally {
      setBusy(false);
    }
  };

  const Active = active.component;

  return (
    <div className="mx-auto h-full w-full max-w-[1180px] overflow-auto px-7 py-6">
      <header className="mb-4">
        <h1 className="text-[19px] font-semibold">Universal Workspace</h1>
        <p className="mt-1 text-[12.5px] text-[var(--text-muted)]">
          14 workspace chuyên sâu (10 domain + 4 trung tâm) — mọi số liệu gọi IPC
          thật, không trang rỗng.
        </p>
      </header>

      <section className="mb-4 flex flex-wrap items-center gap-2">
        <Input
          aria-label="Mô tả tác vụ"
          value={prompt}
          onChange={(event) => setPrompt(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") void detect();
          }}
          placeholder="Mô tả tác vụ để tự mở workspace: huấn luyện torch, sửa lỗi cmake, docker compose…"
          className="min-w-[260px] flex-1 text-[12px]"
        />
        <Button
          size="xs"
          variant="secondary"
          disabled={busy}
          onClick={() => void detect()}
        >
          {busy ? "Đang soi…" : "Detect & mở workspace"}
        </Button>
        <label className="inline-flex items-center gap-1.5 text-[11.5px] text-[var(--text-muted)]">
          <input
            type="checkbox"
            checked={useModel}
            onChange={(event) => setUseModel(event.target.checked)}
            className="size-3.5 accent-[var(--accent)]"
          />
          Dùng model (AI)
        </label>
      </section>

      <nav className="mb-5 space-y-2">
        {WORKSPACE_GROUPS.map((group) => {
          const items = WORKSPACES.filter(
            (workspace) => workspace.group === group.id,
          );
          if (items.length === 0) return null;
          const GroupIcon = group.icon;
          return (
            <div key={group.id} className="flex flex-wrap items-center gap-1.5">
              <span className="inline-flex items-center gap-1 pr-1 text-[11px] font-medium uppercase tracking-wide text-[var(--text-faint)]">
                <GroupIcon size={12} />
                {group.label}
              </span>
              {items.map((workspace) => {
                const Icon = workspace.icon;
                const isActive = active.id === workspace.id;
                return (
                  <button
                    key={workspace.id}
                    type="button"
                    aria-pressed={isActive}
                    onClick={() =>
                      navigate({ name: "domain", section: workspace.id })
                    }
                    className={`inline-flex items-center gap-1.5 rounded-[var(--radius-sm)] border px-2.5 py-1.5 text-[12px] transition-colors ${
                      isActive
                        ? "border-[var(--accent)] bg-[var(--bg-hover)] text-[var(--text)]"
                        : "border-[var(--border)] text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text)]"
                    }`}
                  >
                    <Icon size={14} />
                    {workspace.label}
                  </button>
                );
              })}
            </div>
          );
        })}
      </nav>

      <Active />
    </div>
  );
}