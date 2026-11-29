import type React from "react";
import { useEffect, useState } from "react";
import { CalendarClock, Pause, Play, Plus, Trash2 } from "lucide-react";
import type { AgentMode, PermissionMode } from "@nexus/shared";
import { useAppStore } from "../kernel";
import { Button, Dialog, Field, Input, Select } from "../components/ui";
import {
  makeSchedule,
  readSchedules,
  runScheduleNow,
  writeSchedules,
} from "../lib/schedules";
import type { Schedule } from "../lib/schedules";

const PRESETS = [15, 60, 360, 1440];
const PRESET_LABEL: Record<number, string> = {
  15: "15 phút",
  60: "1 giờ",
  360: "6 giờ",
  1440: "1 ngày",
};

function everyLabel(minutes: number): string {
  return PRESET_LABEL[minutes] ?? `${minutes} phút`;
}

function nextLabel(timestamp: number): string {
  const diff = timestamp - Date.now();
  if (diff <= 0) return "đến hạn";
  const minutes = Math.round(diff / 60_000);
  if (minutes < 60) return `sau ${minutes} phút`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `sau ${hours} giờ`;
  return `sau ${Math.round(hours / 24)} ngày`;
}

export function ScheduledPage(): React.JSX.Element {
  const toast = useAppStore((state) => state.toast);
  const activeProjectId = useAppStore((state) => state.activeProjectId);
  const [list, setList] = useState<Schedule[]>([]);
  const [dialog, setDialog] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [every, setEvery] = useState(60);
  const [customEvery, setCustomEvery] = useState("");
  const [mode, setMode] = useState<AgentMode>("agent");
  const [permission, setPermission] =
    useState<PermissionMode>("workspace-write");
  const [runningId, setRunningId] = useState<string | null>(null);

  useEffect(() => {
    void readSchedules().then(setList);
  }, []);

  const save = async (next: Schedule[]): Promise<void> => {
    setList(next);
    await writeSchedules(next);
  };

  const add = async (): Promise<void> => {
    const minutes = every === -1 ? Number(customEvery) : every;
    if (!prompt.trim() || !Number.isFinite(minutes) || minutes <= 0) {
      toast({
        level: "warning",
        title: "Chưa hợp lệ",
        body: "Nhập yêu cầu và khoảng thời gian lặp lại.",
      });
      return;
    }
    const schedule = makeSchedule({
      prompt: prompt.trim(),
      everyMinutes: minutes,
      projectId: activeProjectId,
      mode,
      permissionMode: permission,
    });
    await save([schedule, ...list]);
    setDialog(false);
    setPrompt("");
    setCustomEvery("");
    toast({ level: "success", title: "Đã tạo lịch" });
  };

  const runNow = async (schedule: Schedule): Promise<void> => {
    setRunningId(schedule.id);
    try {
      await runScheduleNow(schedule);
      setList(await readSchedules());
    } catch (error) {
      toast({
        level: "error",
        title: "Chạy lịch lỗi",
        body: (error as Error).message,
      });
    } finally {
      setRunningId(null);
    }
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="drag-region flex h-[52px] shrink-0 items-center justify-between px-4">
        <h1 className="text-[14px] font-medium text-[var(--text)]">
          Tác vụ hẹn giờ
        </h1>
        <button
          type="button"
          onClick={() => setDialog(true)}
          className="no-drag flex h-7 items-center gap-1.5 rounded-full bg-[var(--accent)] px-3 text-[13px] text-[var(--accent-contrast)] transition-opacity hover:opacity-90"
        >
          <Plus size={14} />
          Tạo lịch
        </button>
      </div>

      <div className="scrollbar-none min-h-0 flex-1 overflow-y-auto px-4 pb-6">
        {list.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-3 text-center">
            <span className="flex h-11 w-11 items-center justify-center rounded-[var(--radius-xl)] bg-[var(--bg-elevated)] text-[var(--text-muted)] shadow-[var(--shadow-card)]">
              <CalendarClock size={20} strokeWidth={1.6} />
            </span>
            <h2 className="text-[17px] font-medium text-[var(--text)]">
              Chưa có lịch nào
            </h2>
            <p className="max-w-[380px] text-[13px] leading-5 text-[var(--text-faint)]">
              Đặt lịch để agent tự động chạy việc định kỳ — kiểm tra CI, dọn
              dẹp, nhắc việc — mà bạn không phải nhớ.
            </p>
            <button
              type="button"
              onClick={() => setDialog(true)}
              className="mt-1 flex h-8 items-center gap-1.5 rounded-full bg-[var(--accent)] px-3.5 text-[13px] text-[var(--accent-contrast)]"
            >
              <Plus size={14} />
              Tạo lịch
            </button>
          </div>
        ) : (
          <div className="mx-auto w-full max-w-[736px]">
            {list.map((schedule) => (
              <div
                key={schedule.id}
                className="group mb-1.5 flex items-center gap-3 rounded-[12.5px] border border-[var(--border)] px-3 py-2.5"
              >
                <CalendarClock
                  size={16}
                  className="shrink-0 text-[var(--text-faint)]"
                />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-[14px] text-[var(--text)]">
                      {schedule.title}
                    </span>
                    <span
                      className={`shrink-0 rounded-full px-1.5 py-px text-[10.5px] leading-4 ${
                        schedule.enabled
                          ? "bg-[var(--success-soft)] text-[var(--success)]"
                          : "bg-[var(--bg-hover)] text-[var(--text-faint)]"
                      }`}
                    >
                      {schedule.enabled ? "Đang bật" : "Tạm dừng"}
                    </span>
                  </div>
                  <div className="mt-0.5 truncate text-[12.5px] text-[var(--text-faint)]">
                    mỗi {everyLabel(schedule.everyMinutes)} · lần tới{" "}
                    {nextLabel(schedule.nextRunAt)}
                    {schedule.lastRunAt
                      ? ` · đã chạy ${new Date(schedule.lastRunAt).toLocaleString()}`
                      : ""}
                  </div>
                </div>
                <button
                  type="button"
                  aria-label={schedule.enabled ? "Tạm dừng" : "Bật lại"}
                  onClick={() =>
                    void save(
                      list.map((item) =>
                        item.id === schedule.id
                          ? { ...item, enabled: !item.enabled }
                          : item,
                      ),
                    )
                  }
                  className="icon-btn-sm"
                >
                  {schedule.enabled ? <Pause size={15} /> : <Play size={15} />}
                </button>
                <button
                  type="button"
                  aria-label="Chạy ngay"
                  disabled={runningId === schedule.id}
                  onClick={() => void runNow(schedule)}
                  className="icon-btn-sm disabled:opacity-40"
                >
                  <Play size={15} />
                </button>
                <button
                  type="button"
                  aria-label="Xoá lịch"
                  onClick={() =>
                    void save(list.filter((item) => item.id !== schedule.id))
                  }
                  className="icon-btn-sm opacity-0 group-hover:opacity-100"
                >
                  <Trash2 size={15} />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      <Dialog
        open={dialog}
        onOpenChange={setDialog}
        title="Tác vụ hẹn giờ mới"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDialog(false)}>
              Huỷ
            </Button>
            <Button variant="primary" onClick={() => void add()}>
              Tạo
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-3">
          <Field label="Yêu cầu">
            <Input
              autoFocus
              value={prompt}
              onChange={(event) => setPrompt(event.target.value)}
              placeholder="Kiểm tra CI và báo lỗi mới"
            />
          </Field>
          <Field label="Lặp lại mỗi">
            <Select
              value={String(every)}
              options={[
                ...PRESETS.map((minutes) => ({
                  value: String(minutes),
                  label: everyLabel(minutes),
                })),
                { value: "-1", label: "Tùy chỉnh…" },
              ]}
              onValueChange={(value: string) => setEvery(Number(value))}
              ariaLabel="Lặp lại mỗi"
            />
          </Field>
          {every === -1 ? (
            <Field label="Số phút">
              <Input
                type="number"
                min={1}
                value={customEvery}
                onChange={(event) => setCustomEvery(event.target.value)}
                placeholder="Ví dụ: 45"
              />
            </Field>
          ) : null}
          <Field label="Chế độ">
            <Select
              value={mode}
              options={[
                { value: "agent", label: "Agent" },
                { value: "plan", label: "Plan" },
                { value: "review", label: "Review" },
              ]}
              onValueChange={(value: string) => setMode(value as AgentMode)}
              ariaLabel="Chế độ"
            />
          </Field>
          <Field label="Quyền hạn">
            <Select
              value={permission}
              options={[
                { value: "read-only", label: "Chỉ đọc" },
                { value: "workspace-write", label: "Ghi dự án" },
                { value: "unrestricted", label: "Toàn quyền" },
              ]}
              onValueChange={(value: string) =>
                setPermission(value as PermissionMode)
              }
              ariaLabel="Quyền hạn"
            />
          </Field>
        </div>
      </Dialog>
    </div>
  );
}