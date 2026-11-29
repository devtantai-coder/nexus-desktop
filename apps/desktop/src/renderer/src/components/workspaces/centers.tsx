import type React from "react";
import { useState } from "react";
import { api, useAppStore } from "../../kernel";
import { Button, Input } from "../ui";
import {
  DependencyPanel,
  DomainSelect,
  ProjectRunner,
  ResultPanel,
  SectionCard,
  rows,
  str,
  useDomainWorkspace,
  type DomainAction,
  type DomainWorkspaceState,
} from "./shared";

function DomainPicker({
  ws,
}: {
  ws: DomainWorkspaceState;
}): React.JSX.Element {
  return (
    <SectionCard title="Domain">
      <div className="flex flex-wrap items-center gap-2">
        <DomainSelect
          value={ws.selected}
          onChange={(id) => {
            ws.setSelected(id);
            ws.setResult(null);
          }}
        />
        <span className="text-[11.5px] text-[var(--text-faint)]">
          Chọn domain để chạy build/test mô phỏng/debug bằng tool thật.
        </span>
      </div>
    </SectionCard>
  );
}

function SingleActionRunner({
  ws,
  action,
  label,
}: {
  ws: DomainWorkspaceState;
  action: DomainAction;
  label: string;
}): React.JSX.Element {
  return (
    <SectionCard title={label}>
      <div className="flex flex-wrap items-center gap-2">
        <Input
          aria-label="Tên project"
          value={ws.projectName}
          onChange={(event) => ws.setProjectName(event.target.value)}
          placeholder="ten-project"
          className="w-[200px] text-[12px]"
        />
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
          variant="primary"
          disabled={ws.busy}
          onClick={() =>
            void ws.act(
              action,
              ws.projectPath === "" ? {} : { path: ws.projectPath },
            )
          }
        >
          {label}
        </Button>
      </div>
      {ws.projectPath === "" ? null : (
        <p className="mt-2 break-all font-mono text-[11px] text-[var(--text-faint)]">
          {ws.projectPath}
        </p>
      )}
      <ResultPanel result={ws.result} />
    </SectionCard>
  );
}

export function BuildCenter(): React.JSX.Element {
  const ws = useDomainWorkspace();
  return (
    <div className="space-y-5">
      <header>
        <h2 className="text-[15px] font-semibold">Build Center</h2>
        <p className="mt-1 text-[12.5px] text-[var(--text-muted)]">
          Chạy build/test thật cho project của domain đang chọn; artifact và
          exit code lấy trực tiếp từ IPC.
        </p>
      </header>
      <DomainPicker ws={ws} />
      <ProjectRunner ws={ws} showSimulateDebug={false} />
    </div>
  );
}

export function SimulationCenter(): React.JSX.Element {
  const ws = useDomainWorkspace();
  return (
    <div className="space-y-5">
      <header>
        <h2 className="text-[15px] font-semibold">Simulation Center</h2>
        <p className="mt-1 text-[12.5px] text-[var(--text-muted)]">
          Mô phỏng theo capability thật của domain. Domain chưa có simulator trả
          <span className="font-mono"> ok:false</span> kèm lý do — không giả board.
        </p>
      </header>
      <DomainPicker ws={ws} />
      <SingleActionRunner ws={ws} action="simulate" label="Simulate" />
    </div>
  );
}

export function DebugCenter(): React.JSX.Element {
  const ws = useDomainWorkspace();
  return (
    <div className="space-y-5">
      <header>
        <h2 className="text-[15px] font-semibold">Debug Center</h2>
        <p className="mt-1 text-[12.5px] text-[var(--text-muted)]">
          Adapter GDB/OpenOCD khi có; domain chưa có adapter trả
          <span className="font-mono"> ok:false</span> kèm lý do.
        </p>
      </header>
      <DomainPicker ws={ws} />
      <SingleActionRunner ws={ws} action="debug" label="Debug" />
    </div>
  );
}

export function DependencyCenter(): React.JSX.Element {
  const ws = useDomainWorkspace();
  const toast = useAppStore((state) => state.toast);
  const [events, setEvents] = useState<Record<string, unknown>[]>([]);

  const loadEvents = async (): Promise<void> => {
    try {
      setEvents(rows(await api.domain.dependency.events(20)));
    } catch (error) {
      toast({
        level: "error",
        title: "Không tải được audit log",
        body: String((error as Error).message),
      });
    }
  };

  return (
    <div className="space-y-5">
      <header>
        <h2 className="text-[15px] font-semibold">Dependency Manager</h2>
        <p className="mt-1 text-[12.5px] text-[var(--text-muted)]">
          Plan → approve → install → verify → audit log. Chỉ cài tool thuộc
          domain đang chọn khi có xác nhận; auto-rollback khi verify fail.
        </p>
      </header>
      <DomainPicker ws={ws} />
      <DependencyPanel ws={ws} />
      <SectionCard
        title="Audit log"
        actions={
          <Button size="xs" variant="secondary" onClick={() => void loadEvents()}>
            Tải log
          </Button>
        }
      >
        {events.length === 0 ? (
          <p className="text-[12px] text-[var(--text-faint)]">
            Chưa tải log. Bấm “Tải log” để đọc bản ghi gần đây.
          </p>
        ) : (
          <div className="max-h-[200px] space-y-1 overflow-auto font-mono text-[11px]">
            {events.map((event, index) => (
              <p key={index} className="text-[var(--text-muted)]">
                {str(event["action"])} · {str(event["domainId"])} ·{" "}
                {str(event["toolId"])} · {str(event["createdAt"])}
              </p>
            ))}
          </div>
        )}
      </SectionCard>
    </div>
  );
}