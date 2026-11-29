import React from "react";
import { createRoot } from "react-dom/client";
import { QueryClientProvider } from "@tanstack/react-query";
import { queryClient, useAppStore } from "./kernel";
import { App } from "./App";
import { kernel, mcpPlugin, realtimePlugin } from "./kernel";
import "./lib/tauri-bridge";
import "./styles/globals.css";

/** Lỗi render không được để blank cả app: hiện màn hình lỗi + nút tải lại. */
class RootErrorBoundary extends React.Component<
  { children: React.ReactNode },
  { error: Error | null }
> {
  override state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error): { error: Error } {
    return { error };
  }

  override componentDidCatch(error: Error): void {
    console.error("[nexus] render error", error);
  }

  override render(): React.ReactNode {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 bg-[var(--bg)] px-6 text-center text-[var(--text)]">
        <div className="flex h-9 w-9 items-center justify-center rounded-[var(--radius-lg)] bg-[var(--danger-soft)] text-[14.5px] font-bold text-[var(--danger)]">
          !
        </div>
        <h1 className="text-[17.5px] font-medium">Giao diện gặp lỗi</h1>
        <p className="max-w-[460px] break-words text-[13px] leading-relaxed text-[var(--text-muted)]">
          {error.message}
        </p>
        <button
          type="button"
          onClick={() => window.location.reload()}
          className="mt-1 h-8 rounded-[var(--radius)] bg-[var(--composer-primary)] px-3.5 text-[13px] font-medium text-[var(--text-on-composer-primary)] transition-[filter] hover:brightness-[0.93]"
        >
          Tải lại
        </button>
      </div>
    );
  }
}

function UnsupportedEnvironment(): React.JSX.Element {
  return (
    <div className="flex h-full items-center justify-center bg-[var(--bg)] px-6 text-[var(--text)]">
      <div className="max-w-[420px] space-y-3 text-center">
        <div className="mx-auto flex h-9 w-9 items-center justify-center rounded-[var(--radius-lg)] bg-[var(--accent)] text-[14.5px] font-bold text-[var(--accent-contrast)]">
          N
        </div>
        <h1 className="text-[17.5px] font-medium">Cần chạy NEXUS Desktop</h1>
        <p className="text-[14px] leading-relaxed text-[var(--text-muted)]">
          Giao diện này chỉ hoạt động trong ứng dụng Electron vì cần truy cập
          agent, terminal, git và tệp thật trên máy. Không có dữ liệu minh hoạ
          hay chế độ xem trước.
        </p>
        <p className="text-[13px] text-[var(--text-faint)]">
          Chạy <code className="font-mono">pnpm dev</code> từ thư mục dự án để
          mở ứng dụng.
        </p>
      </div>
    </div>
  );
}

function FatalError({ error }: { error: unknown }): React.JSX.Element {
  const message =
    error instanceof Error ? error.message : typeof error === "string" ? error : "Lỗi không xác định";
  return (
    <div className="flex h-full items-center justify-center bg-[var(--bg)] px-6 text-[var(--text)]">
      <div className="max-w-[460px] space-y-3 text-center">
        <div className="mx-auto flex h-9 w-9 items-center justify-center rounded-[var(--radius-lg)] bg-[var(--danger,#e5484d)] text-[14.5px] font-bold text-white">
          !
        </div>
        <h1 className="text-[17.5px] font-medium">Không thể khởi động NEXUS</h1>
        <p className="break-words text-[13px] leading-relaxed text-[var(--text-muted)]">
          {message}
        </p>
        <p className="text-[13px] text-[var(--text-faint)]">
          Hãy khởi động lại ứng dụng. Nếu vẫn lỗi, kiểm tra console để biết thêm
          chi tiết.
        </p>
      </div>
    </div>
  );
}

function renderFatal(error: unknown): void {
  console.error("[nexus] fatal boot error", error);
  const container = document.getElementById("root");
  if (!container) return;
  createRoot(container).render(
    <React.StrictMode>
      <FatalError error={error} />
    </React.StrictMode>,
  );
}

async function boot(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) throw new Error("Root element missing");
  if (!window.nexus) {
    document.documentElement.dataset.theme = window.matchMedia(
      "(prefers-color-scheme: dark)",
    ).matches
      ? "dark"
      : "light";
    createRoot(container).render(
      <React.StrictMode>
        <UnsupportedEnvironment />
      </React.StrictMode>,
    );
    return;
  }
  await useAppStore.getState().init();
  const popout = new URLSearchParams(window.location.search).get("session");
  if (popout) {
    useAppStore.getState().openSession(popout);
    useAppStore.setState({ sidebarCollapsed: true });
  }
  kernel.plugin(realtimePlugin);
  kernel.plugin(mcpPlugin);
  createRoot(container).render(
    <React.StrictMode>
      <RootErrorBoundary>
        <QueryClientProvider client={queryClient}>
          <App />
        </QueryClientProvider>
      </RootErrorBoundary>
    </React.StrictMode>,
  );
}

window.addEventListener("unhandledrejection", (event) => {
  const reason = event.reason;
  console.error("[nexus] unhandled rejection", reason);
  if (!window.nexus) return;
  event.preventDefault();
  const message =
    reason instanceof Error ? reason.message : String(reason ?? "Lỗi không xác định");
  useAppStore.getState().toast({ level: "error", title: message });
});

window.addEventListener("error", (event) => {
  console.error("[nexus] uncaught error", event.error ?? event.message);
});

void boot().catch(renderFatal);
