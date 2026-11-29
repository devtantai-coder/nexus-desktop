import type React from "react";
import { Badge } from "../ui";
import {
  DependencyPanel,
  DetectPanel,
  ProjectRunner,
  SectionCard,
  ToolTable,
  rows,
  str,
  useDomainList,
  useDomainTools,
  useDomainWorkspace,
} from "./shared";

export interface DomainWorkspaceProps {
  domainId: string;
  label: string;
  description?: string;
  hints?: string[];
  profiles?: Array<{ value: string; label: string }>;
}

/**
 * Workspace chuyên sâu cho một domain. Mọi số liệu lấy từ IPC thật
 * (domain.list/tools/environment/action/dependency) — không có trang rỗng.
 */
export function DomainWorkspace({
  domainId,
  label,
  description,
  hints = [],
  profiles = [],
}: DomainWorkspaceProps): React.JSX.Element {
  const ws = useDomainWorkspace(domainId);
  const domains = useDomainList();
  const tools = useDomainTools();

  const summary = rows(domains.data).find(
    (domain) => str(domain["id"]) === domainId,
  );
  const resolvedLabel = str(summary?.["label"]) || label;
  const resolvedDescription = str(summary?.["description"]) || description || "";
  const capabilities = rows(summary?.["capabilities"]).map(str).filter(Boolean);
  const platforms = rows(summary?.["platforms"]).map(str).filter(Boolean);

  const domainTools = rows(tools.data).filter(
    (tool) => str(tool["domain"]) === domainId,
  );
  const availableCount = domainTools.filter(
    (tool) => tool["availability"] === "available",
  ).length;
  const missingTools = domainTools
    .filter((tool) => tool["availability"] !== "available")
    .map((tool) => str(tool["name"]))
    .filter(Boolean);

  return (
    <div className="space-y-5">
      <header className="rounded-[var(--radius)] border border-[var(--border)] bg-[var(--bg-surface)] p-4">
        <div className="flex flex-wrap items-center gap-2">
          <h2 className="text-[15px] font-semibold">{resolvedLabel}</h2>
          <Badge tone="neutral">{domainId}</Badge>
          <Badge tone={missingTools.length === 0 ? "success" : "warning"}>
            {availableCount}/{domainTools.length} tools
          </Badge>
          {capabilities.slice(0, 6).map((capability) => (
            <Badge key={capability} tone="neutral">
              {capability}
            </Badge>
          ))}
        </div>
        {resolvedDescription === "" ? null : (
          <p className="mt-1 text-[12.5px] text-[var(--text-muted)]">
            {resolvedDescription}
          </p>
        )}
        {platforms.length > 0 ? (
          <p className="mt-1 font-mono text-[11px] text-[var(--text-faint)]">
            platforms: {platforms.join(", ")}
          </p>
        ) : null}
        {missingTools.length > 0 ? (
          <p className="mt-1 text-[11px] text-[var(--warning)]">
            missing: {missingTools.slice(0, 5).join(", ")}
            {missingTools.length > 5 ? ` +${missingTools.length - 5}` : ""} — cài
            có xác nhận trong Dependency Manager.
          </p>
        ) : null}
        {hints.length > 0 ? (
          <ul className="mt-2 space-y-0.5 text-[11.5px] text-[var(--text-faint)]">
            {hints.map((hint) => (
              <li key={hint}>• {hint}</li>
            ))}
          </ul>
        ) : null}
      </header>

      <ProjectRunner ws={ws} profiles={profiles} />
      <DetectPanel domainId={domainId} />

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
        <SectionCard title={`Tools · ${domainId}`}>
          <ToolTable tools={rows(tools.data)} domainId={domainId} />
        </SectionCard>
        <DependencyPanel ws={ws} />
      </div>
    </div>
  );
}