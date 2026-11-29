import type React from "react";
import { useCallback, useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api, useAppStore } from "../../kernel";
import { Badge, Button, Input, Select } from "../ui";

export type Row = Record<string, unknown>;

export const str = (value: unknown): string =>
  typeof value === "string" ? value : "";

export const rows = (value: unknown): Row[] =>
  Array.isArray(value) ? (value as Row[]) : [];

export type DomainAction =
  | "project.create"
  | "build"
  | "test"
  | "simulate"
  | "debug"
  | "report";

export function useDomainList() {
  return useQuery({
    queryKey: ["domain-list"],
    queryFn: () => api.domain.list(),
  });
}

export function useDomainTools() {
  return useQuery({
    queryKey: ["domain-tools"],
    queryFn: () => api.domain.tools(),
  });
}

export function useDomainEnvironment() {
  return useQuery({
    queryKey: ["domain-env"],
    queryFn: () => api.domain.environment(),
  });
}

export interface DomainWorkspaceState {
  selected: string;
  setSelected: (id: string) => void;
  projectName: string;
  setProjectName: (value: string) => void;
  projectPath: string;
  setProjectPath: (value: string) => void;
  profile: string;
  setProfile: (value: string) => void;
  files: string[];
  result: Row | null;
  setResult: (value: Row | null) => void;
  plan: Row | null;
  approved: boolean;
  setApproved: (value: boolean) => void;
  installResults: Row[];
  busy: boolean;
  act: (action: DomainAction, extra?: Row) => Promise<Row>;
  createProject: () => Promise<void>;
  run: (action: "build" | "test") => Promise<void>;
  loadPlan: () => Promise<void>;
  installMissing: () => Promise<void>;
}

/**
 * State + IPC actions dùng chung cho mọi workspace domain.
 * `fixedDomain` khoá domain (workspace chuyên sâu); bỏ trống để tự chọn (trung tâm).
 */
export function useDomainWorkspace(fixedDomain?: string): DomainWorkspaceState {
  const toast = useAppStore((state) => state.toast);
  const [selected, setSelected] = useState(fixedDomain ?? "web");
  const [projectName, setProjectName] = useState("");
  const [projectPath, setProjectPath] = useState("");
  const [profile, setProfile] = useState("");
  const [files, setFiles] = useState<string[]>([]);
  const [result, setResult] = useState<Row | null>(null);
  const [plan, setPlan] = useState<Row | null>(null);
  const [approved, setApproved] = useState(false);
  const [installResults, setInstallResults] = useState<Row[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (fixedDomain === undefined) return;
    setSelected(fixedDomain);
    setPlan(null);
    setResult(null);
    setInstallResults([]);
    setProjectPath("");
    setProjectName("");
    setFiles([]);
    setProfile("");
  }, [fixedDomain]);

  const act = useCallback(
    async (action: DomainAction, extra: Row = {}): Promise<Row> => {
      setBusy(true);
      try {
        const output = (await api.domain.action({
          domainId: selected,
          action,
          ...extra,
        })) as Row;
        setResult(output);
        return output;
      } finally {
        setBusy(false);
      }
    },
    [selected],
  );

  const createProject = useCallback(async (): Promise<void> => {
    try {
      const output = await act(
        "project.create",
        projectName.trim() === "" ? {} : { name: projectName.trim() },
      );
      if (output["ok"] !== true)
        throw new Error(str(output["error"]) || "Không tạo được project");
      setProjectPath(str(output["path"]));
      setFiles(rows(output["files"]).map(str).filter(Boolean));
      toast({
        level: "success",
        title: "Đã tạo project",
        body: str(output["path"]),
      });
    } catch (error) {
      toast({
        level: "error",
        title: "Tạo project lỗi",
        body: String((error as Error).message),
      });
    }
  }, [act, projectName, toast]);

  const run = useCallback(
    async (action: "build" | "test"): Promise<void> => {
      if (projectPath === "") {
        toast({
          level: "warning",
          title: "Chưa có project",
          body: "Tạo project trước khi chạy build/test.",
        });
        return;
      }
      try {
        const output = await act(
          action,
          profile === ""
            ? { path: projectPath }
            : { path: projectPath, profile },
        );
        toast({
          level: output["ok"] === true ? "success" : "error",
          title: action === "build" ? "Build" : "Test",
          body: `exit ${String(output["exitCode"] ?? "-")} · ${String(output["durationMs"] ?? 0)} ms`,
        });
      } catch (error) {
        toast({
          level: "error",
          title: `${action} lỗi`,
          body: String((error as Error).message),
        });
      }
    },
    [act, projectPath, profile, toast],
  );

  const loadPlan = useCallback(async (): Promise<void> => {
    try {
      setPlan((await api.domain.dependency.plan(selected)) as Row);
    } catch (error) {
      toast({
        level: "error",
        title: "Không lập kế hoạch được",
        body: String((error as Error).message),
      });
    }
  }, [selected, toast]);

  const installMissing = useCallback(async (): Promise<void> => {
    const missing = rows(plan?.["items"])
      .filter((item) => item["available"] !== true)
      .map((item) => str(item["toolId"]));
    if (missing.length === 0) {
      toast({ level: "info", title: "Không có tool thiếu" });
      return;
    }
    try {
      const output = await api.domain.dependency.install(
        selected,
        missing,
        approved,
      );
      setInstallResults(rows(output));
      toast({ level: "success", title: "Đã xử lý yêu cầu cài đặt" });
    } catch (error) {
      toast({
        level: "error",
        title: "Cài đặt lỗi",
        body: String((error as Error).message),
      });
    }
  }, [plan, selected, approved, toast]);

  return {
    selected,
    setSelected,
    projectName,
    setProjectName,
    projectPath,
    setProjectPath,
    profile,
    setProfile,
    files,
    result,
    setResult,
    plan,
    approved,
    setApproved,
    installResults,
    busy,
    act,
    createProject,
    run,
    loadPlan,
    installMissing,
  };
}

export function SectionCard({
  title,
  actions,
  children,
}: {
  title: string;
  actions?: React.ReactNode;
  children: React.ReactNode;
}): React.JSX.Element {
  return (
    <section className="rounded-[var(--radius)] border border-[var(--border)] p-4">
      <div className="mb-3 flex items-center justify-between gap-3">
        <h2 className="text-[13px] font-medium">{title}</h2>
        {actions}
      </div>
      {children}
    </section>
  );
}

export function ResultPanel({
  result,
}: {
  result: Row | null;
}): React.JSX.Element | null {
  if (result === null) return null;

  // DomainReport: có mảng `tools` + `capabilities` → render có cấu trúc.
  if (Array.isArray(result["tools"])) {
    const capabilities = rows(result["capabilities"]).map(str).filter(Boolean);
    const tools = rows(result["tools"]);
    const notes = rows(result["notes"]).map(str).filter(Boolean);
    return (
      <div className="mt-3 space-y-2 rounded-[var(--radius)] border border-[var(--border)] bg-[var(--bg-inset)] p-3">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[11.5px] text-[var(--text-muted)]">
            domain: {str(result["domainId"]) || "—"} · {tools.length} tools
          </span>
          {capabilities.map((capability) => (
            <Badge key={capability} tone="neutral">
              {capability}
            </Badge>
          ))}
        </div>
        <div className="max-h-[160px] space-y-0.5 overflow-auto font-mono text-[11px] text-[var(--text-muted)]">
          {tools.map((tool) => (
            <p key={str(tool["id"])}>
              {str(tool["name"])}{" "}
              <span className="text-[var(--text-faint)]">
                ({str(tool["executable"])})
              </span>
            </p>
          ))}
        </div>
        {notes.length > 0 ? (
          <ul className="text-[11px] text-[var(--text-faint)]">
            {notes.map((note) => (
              <li key={note}>• {note}</li>
            ))}
          </ul>
        ) : null}
      </div>
    );
  }

  const artifacts = rows(result["artifacts"]).map(str).filter(Boolean);
  const lines: string[] = [
    `ok=${String(result["ok"])} exit=${String(result["exitCode"] ?? "-")} passed=${String(result["passed"] ?? 0)} failed=${String(result["failed"] ?? 0)}`,
  ];
  const command = str(result["command"]);
  if (command !== "") lines.push(`$ ${command}`);
  if (typeof result["durationMs"] === "number")
    lines.push(`duration ${String(result["durationMs"])} ms`);
  if (result["timedOut"] === true) lines.push("timed out");
  const simulator = str(result["simulator"]);
  if (simulator !== "") lines.push(`simulator: ${simulator}`);
  const adapter = str(result["adapter"]);
  if (adapter !== "") lines.push(`adapter: ${adapter}`);
  if (artifacts.length > 0) lines.push(`artifacts: ${artifacts.join(", ")}`);
  const output = str(result["output"] ?? result["reason"] ?? "");
  if (output !== "") lines.push("", output);
  return (
    <pre className="mt-3 max-h-[260px] overflow-auto rounded-[var(--radius)] bg-[var(--bg-inset)] p-3 text-[11px] leading-relaxed">
      {lines.join("\n")}
    </pre>
  );
}

export function ToolTable({
  tools,
  domainId,
}: {
  tools: Row[];
  domainId: string;
}): React.JSX.Element {
  const list = tools.filter((tool) => str(tool["domain"]) === domainId);
  return (
    <div className="max-h-[260px] space-y-2 overflow-auto">
      {list.length === 0 ? (
        <p className="text-[12px] text-[var(--text-faint)]">
          Domain này chưa khai báo tool.
        </p>
      ) : (
        list.map((tool) => {
          const available = tool["availability"] === "available";
          const capabilities = rows(tool["capabilities"]).map(str);
          const install = str(tool["installCommand"]);
          const guide = str(tool["installationGuide"]);
          const permissions = rows(tool["permissions"]).map(str);
          return (
            <div
              key={str(tool["id"])}
              className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] p-2"
            >
              <div className="flex items-center justify-between gap-3">
                <span className="truncate text-[12px]">
                  {str(tool["name"])}{" "}
                  <span className="font-mono text-[10.5px] text-[var(--text-faint)]">
                    {str(tool["executable"])}
                  </span>
                </span>
                <Badge tone={available ? "success" : "neutral"}>
                  {available
                    ? str(tool["version"]).slice(0, 28) || "available"
                    : "missing"}
                </Badge>
              </div>
              {capabilities.length > 0 ? (
                <p className="mt-1 truncate text-[10.5px] text-[var(--text-faint)]">
                  caps: {capabilities.join(", ")}
                  {permissions.length > 0
                    ? ` · perms: ${permissions.join(", ")}`
                    : ""}
                </p>
              ) : null}
              {install !== "" || guide !== "" ? (
                <p className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--text-faint)]">
                  {install !== "" ? `install: ${install}` : guide}
                </p>
              ) : null}
            </div>
          );
        })
      )}
    </div>
  );
}

export function DetectPanel({
  domainId,
}: {
  domainId: string;
}): React.JSX.Element {
  const projectId = useAppStore((state) => state.activeProjectId);
  const detect = useQuery({
    queryKey: ["domain-detect", projectId ?? ""],
    queryFn: () => api.domain.detect(projectId ?? undefined),
    enabled: projectId !== null,
  });
  const match = rows(detect.data).find(
    (entry) => str(entry["domainId"]) === domainId,
  );
  return (
    <SectionCard
      title="Project detection"
      actions={
        <Button
          size="xs"
          variant="secondary"
          disabled={projectId === null}
          onClick={() => void detect.refetch()}
        >
          Làm mới
        </Button>
      }
    >
      {projectId === null ? (
        <p className="text-[12px] text-[var(--text-faint)]">
          Mở một project (sidebar) để detect dấu hiệu domain trong mã nguồn.
        </p>
      ) : match === undefined ? (
        <p className="text-[12px] text-[var(--text-faint)]">
          Không phát hiện dấu hiệu <span className="font-mono">{domainId}</span>{" "}
          trong project đang mở.
        </p>
      ) : (
        <div className="space-y-1 text-[11.5px]">
          <p className="text-[var(--text-muted)]">
            detected · confidence{" "}
            <span className="font-mono">{String(match["confidence"] ?? "")}</span>
          </p>
          <p className="text-[var(--text-faint)]">
            reasons:{" "}
            {rows(match["reasons"])
              .map(str)
              .join(", ") || "—"}
          </p>
        </div>
      )}
    </SectionCard>
  );
}

export function DomainSelect({
  value,
  onChange,
}: {
  value: string;
  onChange: (id: string) => void;
}): React.JSX.Element {
  const domains = useDomainList();
  const options = rows(domains.data).map((domain) => ({
    value: str(domain["id"]),
    label: str(domain["label"]) || str(domain["id"]),
  }));
  return (
    <Select
      ariaLabel="Chọn domain"
      value={value}
      onValueChange={onChange}
      options={options}
      className="h-8 rounded-[var(--radius-sm)] border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[12.5px]"
    />
  );
}

export function DependencyPanel({
  ws,
}: {
  ws: DomainWorkspaceState;
}): React.JSX.Element {
  return (
    <SectionCard
      title="Dependency Manager"
      actions={
        <Button size="xs" variant="secondary" onClick={() => void ws.loadPlan()}>
          Kiểm tra dependencies
        </Button>
      }
    >
      {ws.plan === null ? (
        <p className="text-[12px] text-[var(--text-faint)]">
          Chưa lập kế hoạch. Bấm “Kiểm tra dependencies”.
        </p>
      ) : (
        <>
          <p className="mb-2 text-[11.5px] text-[var(--text-muted)]">
            thiếu:{" "}
            {String((ws.plan["missing"] as string[] | undefined)?.length ?? 0)} ·
            không hỗ trợ:{" "}
            {String(
              (ws.plan["unsupported"] as string[] | undefined)?.length ?? 0,
            )}
          </p>
          <div className="max-h-[170px] space-y-1 overflow-auto">
            {rows(ws.plan["items"]).map((item) => (
              <div
                key={str(item["toolId"])}
                className="flex justify-between gap-3 text-[11.5px]"
              >
                <span>{str(item["name"])}</span>
                <span className="font-mono text-[var(--text-faint)]">
                  {item["available"] === true
                    ? "có sẵn"
                    : item["requiresRoot"] === true
                      ? "cần root"
                      : "có thể cài"}
                </span>
              </div>
            ))}
          </div>
          <label className="mt-3 flex items-center gap-2 text-[12px]">
            <input
              type="checkbox"
              checked={ws.approved}
              onChange={(event) => ws.setApproved(event.target.checked)}
            />
            Tôi xác nhận cho phép cài dependency thuộc domain này
          </label>
          <div className="mt-2">
            <Button
              size="xs"
              variant="secondary"
              onClick={() => void ws.installMissing()}
            >
              Cài tool thiếu
            </Button>
          </div>
          {ws.installResults.length > 0 ? (
            <pre className="mt-3 max-h-[150px] overflow-auto rounded-[var(--radius)] bg-[var(--bg-inset)] p-2 text-[11px]">
              {ws.installResults
                .map(
                  (item) =>
                    `${str(item["toolId"])}: ${str(item["reason"] ?? (item["ok"] === true ? "ok" : "failed"))}${str(item["manualCommand"]) ? ` → ${str(item["manualCommand"])}` : ""}`,
                )
                .join("\n")}
            </pre>
          ) : null}
        </>
      )}
    </SectionCard>
  );
}

export function ProjectRunner({
  ws,
  showSimulateDebug = true,
  profiles = [],
}: {
  ws: DomainWorkspaceState;
  showSimulateDebug?: boolean;
  profiles?: Array<{ value: string; label: string }>;
}): React.JSX.Element {
  return (
    <SectionCard title={`Build & Test · ${ws.selected}`}>
      <div className="flex flex-wrap items-center gap-2">
        <Input
          aria-label="Tên project"
          value={ws.projectName}
          onChange={(event) => ws.setProjectName(event.target.value)}
          placeholder="ten-project"
          className="w-[220px] text-[12px]"
        />
        {profiles.length > 0 ? (
          <Select
            ariaLabel="Build profile"
            value={ws.profile}
            onValueChange={ws.setProfile}
            options={profiles}
            className="h-[26px] rounded-[var(--radius-sm)] border border-[var(--border)] bg-[var(--bg)] px-2 text-[12px]"
          />
        ) : null}
        <Button
          size="xs"
          variant="secondary"
          disabled={ws.busy}
          onClick={() => void ws.createProject()}
        >
          Tạo project
        </Button>
        <Button
          size="xs"
          variant="secondary"
          disabled={ws.busy}
          onClick={() => void ws.run("build")}
        >
          Build
        </Button>
        <Button
          size="xs"
          variant="secondary"
          disabled={ws.busy}
          onClick={() => void ws.run("test")}
        >
          Test
        </Button>
        {showSimulateDebug ? (
          <>
            <Button
              size="xs"
              variant="secondary"
              disabled={ws.busy}
              onClick={() =>
                void ws.act(
                  "simulate",
                  ws.projectPath === "" ? {} : { path: ws.projectPath },
                )
              }
            >
              Simulate
            </Button>
            <Button
              size="xs"
              variant="secondary"
              disabled={ws.busy}
              onClick={() =>
                void ws.act(
                  "debug",
                  ws.projectPath === "" ? {} : { path: ws.projectPath },
                )
              }
            >
              Debug
            </Button>
          </>
        ) : null}
        <Button
          size="xs"
          variant="secondary"
          disabled={ws.busy}
          onClick={() => void ws.act("report", {})}
        >
          Report
        </Button>
      </div>
      {ws.projectPath === "" ? null : (
        <p className="mt-2 break-all font-mono text-[11px] text-[var(--text-faint)]">
          {ws.projectPath}
        </p>
      )}
      {ws.files.length > 0 ? (
        <div className="mt-2 flex flex-wrap gap-1">
          {ws.files.map((file) => (
            <span
              key={file}
              className="rounded-[var(--radius-xs)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-[1px] font-mono text-[10.5px] text-[var(--text-muted)]"
            >
              {file}
            </span>
          ))}
        </div>
      ) : null}
      <ResultPanel result={ws.result} />
    </SectionCard>
  );
}