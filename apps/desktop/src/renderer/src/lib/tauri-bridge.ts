// Tauri 2 bridge: installs `window.nexus` (invoke/onEvent) when running under
// Tauri, so the existing React renderer works unchanged. No-op under Electron.
import type { NexusEventEnvelope } from "@nexus/shared";

type AnyRecord = Record<string, unknown>;

function install(): void {
  const w = window as unknown as { __TAURI__?: AnyRecord; nexus?: unknown };
  if (!w.__TAURI__ || w.nexus) return;
  const tauri = w.__TAURI__ as {
    core: { invoke: (cmd: string, args?: AnyRecord) => Promise<unknown> };
    event: {
      listen: (
        e: string,
        cb: (ev: { payload: unknown }) => void,
      ) => Promise<() => void>;
    };
    window?: {
      getCurrentWindow: () => {
        close: () => Promise<void>;
        minimize: () => Promise<void>;
        toggleMaximize: () => Promise<void>;
      };
    };
  };

  const invoke = async (channel: string, input?: unknown): Promise<unknown> => {
    if (channel === "window.close")
      return tauri.window?.getCurrentWindow().close();
    if (channel === "window.minimize")
      return tauri.window?.getCurrentWindow().minimize();
    if (channel === "window.toggleMaximize")
      return tauri.window?.getCurrentWindow().toggleMaximize();
    if (channel === "project.pick")
      return tauri.core
        .invoke("pick_directory")
        .then((p) => (p ? { path: p as string } : null));
    return tauri.core.invoke("core_request", {
      method: channel,
      params: input ?? {},
    });
  };

  const onEvent = (
    listener: (envelope: NexusEventEnvelope) => void,
  ): (() => void) => {
    let unlisten: (() => void) | null = null;
    void tauri.event
      .listen("core-event", (ev) => listener(ev.payload as NexusEventEnvelope))
      .then((fn) => {
        unlisten = fn;
      });
    return () => unlisten?.();
  };

  // Detect platform thật (không hardcode) — menu bar/traffic lights dùng giá trị này.
  const ua = navigator.userAgent;
  const platform = /Mac/i.test(ua)
    ? "macos"
    : /Win/i.test(ua)
      ? "windows"
      : "linux";
  w.nexus = { platform, invoke, onEvent };
}

install();
