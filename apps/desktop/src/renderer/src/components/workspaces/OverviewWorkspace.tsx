import type React from "react";
import { Button } from "../ui";
import {
  DependencyPanel,
  ProjectRunner,
  SectionCard,
  ToolTable,
  rows,
  str,
  useDomainEnvironment,
  useDomainList,
  useDomainTools,
  useDomainWorkspace,
} from "./shared";

/** Trang tổng quan: Domain Explorer + môi trường + dependency + build/test. */
export function OverviewWorkspace(): React.JSX.Element {
  const ws = useDomainWorkspace();
  const domains = useDomainList();
  const environment = useDomainEnvironment();
  const tools = useDomainTools();

  const domainRows = rows(domains.data);
  const env = (environment.data ?? {}) as Record<string, unknown>;

  return (
    <div className="space-y-5">
      <section>
        <h2 className="mb-2 text-[13px] font-medium">Domain Explorer</h2>
        <div className="flex flex-wrap gap-2">
          {domainRows.map((domain) => {
            const id = str(domain["id"]);
            return (
              <button
                key={id}
                type="button"
                onClick={() => {
                  ws.setSelected(id);
                  ws.setResult(null);
                }}
                aria-pressed={ws.selected === id}
                className={`rounded-[var(--radius)] border px-3 py-2 text-left transition-colors ${
                  ws.selected === id
                    ? "border-[var(--accent)] bg-[var(--bg-hover)]"
                    : "border-[var(--border)] hover:bg-[var(--bg-hover)]"
                }`}
              >
                <span className="block text-[12.5px] font-medium">
                  {str(domain["label"]) || id}
                </span>
                <span className="block text-[11px] text-[var(--text-faint)]">
                  {String(domain["toolCount"] ?? 0)} tools ·{" "}
                  {str(domain["description"]).slice(0, 60)}
                </span>
              </button>
            );
          })}
        </div>
      </section>

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
        <SectionCard
          title="Environment"
          actions={
            <Button
              size="xs"
              variant="secondary"
              onClick={() => void environment.refetch()}
            >
              Làm mới
            </Button>
          }
        >
          <div className="space-y-1 font-mono text-[11.5px] text-[var(--text-muted)]">
            <p>
              platform: {str(env["platform"])} · arch: {str(env["arch"])}
            </p>
            <p>
              node: {str(env["nodeVersion"])} · PATH:{" "}
              {rows(env["pathEntries"]).length} mục
            </p>
            <p>shell: {str(env["shell"]) || "—"}</p>
          </div>
        </SectionCard>

        <SectionCard title={`Tools · ${ws.selected}`}>
          <ToolTable tools={rows(tools.data)} domainId={ws.selected} />
        </SectionCard>
      </div>

      <DependencyPanel ws={ws} />
      <ProjectRunner ws={ws} />
    </div>
  );
}