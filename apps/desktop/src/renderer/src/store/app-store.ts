import { create } from "zustand";
import type { StoreApi, UseBoundStore } from "zustand";
import type {
  AgentMode,
  AppInfo,
  ApprovalRequest,
  Language,
  PermissionMode,
  TranslationKey,
} from "@nexus/shared";
import { translations } from "@nexus/shared";
import type { PetMood } from "../components/pets/types";
import { api } from "../lib/api";

export type RouteName =
  | "home"
  | "chat"
  | "domain"
  | "scheduled"
  | "plugins"
  | "projects"
  | "harness"
  | "agents"
  | "sessions"
  | "history"
  | "settings"
  | "models";

export interface Route {
  name: RouteName;
  sessionId?: string;
  projectId?: string;
  section?: string;
}

export interface ToastItem {
  id: string;
  level: "info" | "success" | "warning" | "error";
  title: string;
  body?: string;
}

/** Kết quả lệnh slash hiển thị ngay trong dòng chat, kiểu Codex. */
export interface CommandEntry {
  id: string;
  sessionId: string;
  command: string;
  level: ToastItem["level"];
  title: string;
  body: string;
  at: number;
}

export interface LoopTick {
  iteration: number;
  toolCalls: number;
  elapsedMs: number;
  contextTokens: number;
}

export interface LiveMessage {
  messageId: string;
  sessionId: string;
  content: string;
  reasoning: string;
  startedAt: number;
}

export type ThemeMode = "light" | "dark" | "system";
export type Density = "compact" | "comfortable";
export type EditorActivity = "explorer" | "search" | "git" | "run" | "skills";

interface AppState {
  ready: boolean;
  info: AppInfo | null;
  settings: Record<string, unknown>;
  theme: ThemeMode;
  accent: string | null;
  fontSize: number;
  density: Density;
  language: Language;
  route: Route;
  activeProjectId: string | null;
  activeSessionId: string | null;
  activeTaskId: string | null;
  sidebarCollapsed: boolean;
  sidebarWidth: number;
  composerFocusAt: number;
  renameRequestId: string | null;
  toasts: ToastItem[];
  approvals: ApprovalRequest[];
  live: Record<string, LiveMessage>;
  steerQueue: Record<string, number>;
  /** Mood của mini pet dẫn xuất từ agent (transient, không persist). */
  petMood: PetMood;
  /** Domain vừa được intent router chọn cho task gần nhất (transient). */
  lastDomain: { domainId: string; confidence: number } | null;
  loopTicks: Record<string, LoopTick>;
  sendingSessionId: string | null;
  setApprovals: (approvals: ApprovalRequest[]) => void;
  init: () => Promise<void>;
  setTheme: (theme: ThemeMode) => void;
  setAccent: (accent: string | null) => void;
  setFontSize: (size: number) => void;
  setDensity: (density: Density) => void;
  setLanguage: (language: Language) => void;
  setSetting: (key: string, value: unknown) => void;
  navigate: (route: Route) => void;
  openSession: (sessionId: string, projectId?: string) => void;
  /** Tab đang mở (thanh tab kiểu Codex). */
  openTabs: string[];
  closeTab: (sessionId: string) => void;
  /** Tab file đang mở trong giao diện Editor (kiểu Cursor). */
  editorTabs: string[];
  activeEditorPath: string | null;
  openEditorFile: (path: string) => void;
  closeEditorTab: (path: string) => void;
  setActiveEditor: (path: string) => void;
  /** Panel đang mở bên trái (activity bar kiểu VSCode). */
  editorActivity: EditorActivity;
  setEditorActivity: (activity: EditorActivity) => void;
  /** Vị trí con trỏ trong editor (hiển thị ở status bar). */
  editorCursor: { line: number; col: number };
  setEditorCursor: (cursor: { line: number; col: number }) => void;
  editorSidebarWidth: number;
  setEditorSidebarWidth: (width: number) => void;
  setActiveProject: (projectId: string | null) => void;
  setActiveTask: (taskId: string | null) => void;
  setSidebarWidth: (width: number) => void;
  toggleSidebar: () => void;
  focusComposer: () => void;
  /** Prompt của lượt vừa hoàn nguyên, dùng cho `/redo`. */
  undonePrompt: string | null;
  setUndonePrompt: (prompt: string | null) => void;
  paletteOpen: boolean;
  setPaletteOpen: (open: boolean) => void;
  /** Quick Open (Ctrl+P): tìm và mở tệp theo tên trong dự án. */
  quickOpenOpen: boolean;
  setQuickOpenOpen: (open: boolean) => void;
  /** Yêu cầu nhét văn bản vào composer, ví dụ khi chọn lệnh trong bảng lệnh. */
  draftRequest: { text: string; at: number } | null;
  setDraftRequest: (text: string) => void;
  requestRename: (sessionId: string) => void;
  clearRenameRequest: () => void;
  toast: (toast: Omit<ToastItem, "id"> & { id?: string }) => void;
  dismissToast: (id: string) => void;
  commandLog: CommandEntry[];
  pushCommand: (
    sessionId: string,
    entry: Omit<CommandEntry, "id" | "sessionId" | "at">,
  ) => void;
  pushApproval: (approval: ApprovalRequest) => void;
  removeApproval: (id: string) => void;
  startLive: (messageId: string, sessionId: string) => void;
  appendLive: (
    messageId: string,
    delta: string,
    kind: "text" | "reasoning",
  ) => void;
  appendLivePair: (messageId: string, text: string, reasoning: string) => void;
  finishLive: (messageId: string, content?: string) => void;
  clearLive: (messageId: string) => void;
  bumpSteer: (taskId: string, delta: number) => void;
  clearSteer: (taskId: string) => void;
  setSendingSession: (sessionId: string | null) => void;
  setLoopTick: (taskId: string, tick: LoopTick) => void;
  clearLoopTick: (taskId: string) => void;
  setPetMood: (mood: PetMood) => void;
  setLastDomain: (
    value: { domainId: string; confidence: number } | null,
  ) => void;
}

const clamp = (value: number, min: number, max: number): number =>
  Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : min;

let mediaQuery: MediaQueryList | null = null;

function resolveTheme(theme: ThemeMode): "light" | "dark" {
  if (theme !== "system") return theme;
  if (typeof window === "undefined") return "light";
  return window.matchMedia("(prefers-color-scheme: dark)").matches
    ? "dark"
    : "light";
}

export function applyAppearance(state: {
  theme: ThemeMode;
  accent: string | null;
  fontSize: number;
  density: Density;
}): void {
  const root = document.documentElement;
  root.dataset.theme = resolveTheme(state.theme);
  root.dataset.density = state.density;
  root.dataset.accent = state.accent ?? "blue";
  root.style.setProperty("--font-size-base", `${state.fontSize}px`);
  root.style.removeProperty("--accent");
  root.style.removeProperty("--accent-soft");
  root.style.removeProperty("--accent-contrast");
}

let settingsTimer: NodeJS.Timeout | null = null;
const pendingSettings = new Map<string, unknown>();
/** id toast có thể dùng lại (notification); timer cũ phải bị huỷ kẻo xoá toast mới. */
const toastTimers = new Map<string, ReturnType<typeof setTimeout>>();

function persistSetting(key: string, value: unknown): void {
  pendingSettings.set(key, value);
  if (settingsTimer) clearTimeout(settingsTimer);
  settingsTimer = setTimeout(() => {
    const entries = [...pendingSettings.entries()];
    pendingSettings.clear();
    for (const [entryKey, entryValue] of entries) {
      void api.settings.set(entryKey, entryValue).catch(() => undefined);
    }
  }, 250);
}

type LiveFlushSet = (partial: Partial<AppState>) => void;
type LiveFlushGet = () => AppState;
interface PendingLive {
  sessionId: string;
  content: string;
  reasoning: string;
}
const pendingLive = new Map<string, PendingLive>();
let liveFlushTimer: ReturnType<typeof setTimeout> | null = null;

function flushPendingLive(set: LiveFlushSet, get: LiveFlushGet): void {
  if (liveFlushTimer) {
    clearTimeout(liveFlushTimer);
    liveFlushTimer = null;
  }
  if (pendingLive.size === 0) return;
  const next = { ...get().live };
  for (const [messageId, pending] of pendingLive) {
    const current = next[messageId];
    if (current) {
      next[messageId] = {
        ...current,
        content: current.content + pending.content,
        reasoning: current.reasoning + pending.reasoning,
      };
    } else {
      next[messageId] = {
        messageId,
        sessionId: pending.sessionId,
        content: pending.content,
        reasoning: pending.reasoning,
        startedAt: Date.now(),
      };
    }
  }
  pendingLive.clear();
  set({ live: next });
}

function queueLiveFlush(set: LiveFlushSet, get: LiveFlushGet): void {
  if (liveFlushTimer) return;
  // ~30fps: đủ mượt cho text streaming nhưng giảm một nửa công sức render/layout
  // so với flush mỗi frame — đây là điểm nghẽn chính gây giật khi chat.
  liveFlushTimer = setTimeout(() => {
    liveFlushTimer = null;
    flushPendingLive(set, get);
  }, 32);
}

export function createAppStore(): UseBoundStore<StoreApi<AppState>> {
  return create<AppState>((set, get) => ({
    ready: false,
    info: null,
    settings: {},
    theme: "light",
    accent: null,
    fontSize: 16,
    density: "comfortable",
    language: "vi",
    route: { name: "home" },
    activeProjectId: null,
    activeSessionId: null,
    activeTaskId: null,
    sidebarCollapsed: false,
    openTabs: [],
    editorTabs: [],
    activeEditorPath: null,
    editorActivity: "explorer",
    editorCursor: { line: 1, col: 1 },
    editorSidebarWidth: 260,
    sidebarWidth: 340,
    paletteOpen: false,
    quickOpenOpen: false,
    draftRequest: null,
    composerFocusAt: 0,
    renameRequestId: null,
    toasts: [],
    commandLog: [],
    approvals: [],
    live: {},
    steerQueue: {},
    petMood: "idle",
    lastDomain: null,
    loopTicks: {},
    sendingSessionId: null,

    setApprovals: (approvals) => set({ approvals }),

    async init() {
      try {
        const [info, settings] = await Promise.all([
          api.app.info(),
          api.settings.all(),
        ]);
        const rawTheme = settings["appearance.theme"];
        const theme: ThemeMode =
          rawTheme === "dark" || rawTheme === "light" || rawTheme === "system"
            ? rawTheme
            : "light";
        const accent =
          typeof settings["appearance.accent"] === "string"
            ? (settings["appearance.accent"] as string)
            : null;
        const rawFontSize = Number(settings["appearance.fontSize"] ?? 16);
        const fontSize = Number.isFinite(rawFontSize)
          ? clamp(rawFontSize, 12, 18)
          : 16;
        const rawDensity = settings["appearance.density"];
        const density: Density =
          rawDensity === "compact" || rawDensity === "comfortable"
            ? rawDensity
            : "comfortable";
        const rawLanguage = settings["language.locale"];
        const SUPPORTED_LANGUAGES: Language[] = [
          "vi",
          "en",
          "ja",
          "ko",
          "zh",
          "fr",
          "es",
          "de",
          "ru",
          "th",
          "id",
        ];
        const language: Language = SUPPORTED_LANGUAGES.includes(
          rawLanguage as Language,
        )
          ? (rawLanguage as Language)
          : "vi";
        // Giá trị lưu cũ dưới 260px là từ bản dock hẹp — bỏ qua, dùng mặc định rộng hơn.
        const savedWidth = Number(settings["panels.sidebarWidth"] ?? 0);
        const sidebarWidth =
          savedWidth >= 260 ? clamp(savedWidth, 260, 420) : 340;
        const sidebarCollapsed = Boolean(
          settings["panels.sidebarCollapsed"] ?? false,
        );
        const activeProjectId =
          typeof settings["workspace.activeProjectId"] === "string"
            ? (settings["workspace.activeProjectId"] as string)
            : null;
        set({
          ready: true,
          info,
          settings,
          theme,
          accent,
          fontSize,
          density,
          language,
          sidebarWidth,
          sidebarCollapsed,
          activeProjectId,
        });
        applyAppearance({ theme, accent, fontSize, density });
        if (mediaQuery) mediaQuery.removeEventListener("change", onMediaChange);
        mediaQuery = window.matchMedia("(prefers-color-scheme: dark)");
        mediaQuery.addEventListener("change", onMediaChange);
      } catch {
        set({ ready: true });
      }
    },

    setTheme(theme) {
      set({ theme });
      applyAppearance({ ...get(), theme });
      // Một đường ghi duy nhất: gọi API trực tiếp (persistSetting đã bị bỏ để tránh ghi 2 lần).
      void api.app.setNativeTheme(theme).catch(() => undefined);
      void api.settings.set("appearance.theme", theme).catch(() => undefined);
    },
    setAccent(accent) {
      set({ accent });
      applyAppearance({ ...get(), accent });
      void api.settings.set("appearance.accent", accent).catch(() => undefined);
    },
    setFontSize(fontSize) {
      const value = clamp(fontSize, 12, 18);
      set({ fontSize: value });
      applyAppearance({ ...get(), fontSize: value });
      persistSetting("appearance.fontSize", value);
    },
    setDensity(density) {
      set({ density });
      applyAppearance({ ...get(), density });
      void api.settings
        .set("appearance.density", density)
        .catch(() => undefined);
    },
    setLanguage(language) {
      set({ language });
      document.documentElement.lang = language;
      void api.settings.set("language.locale", language).catch(() => undefined);
    },
    setSetting(key, value) {
      set({ settings: { ...get().settings, [key]: value } });
      persistSetting(key, value);
    },
    navigate(route) {
      set({ route });
    },
    openSession(sessionId, projectId) {
      set((state) => ({
        activeSessionId: sessionId,
        ...(projectId ? { activeProjectId: projectId } : {}),
        openTabs: state.openTabs.includes(sessionId)
          ? state.openTabs
          : [...state.openTabs, sessionId].slice(-8),
        route: { name: "chat", sessionId },
      }));
      if (projectId) persistSetting("workspace.activeProjectId", projectId);
    },
    closeTab(sessionId) {
      set((state) => {
        const openTabs = state.openTabs.filter((id) => id !== sessionId);
        const stillOpen =
          state.route.name === "chat" && state.route.sessionId === sessionId;
        const nextId = openTabs[openTabs.length - 1];
        return {
          openTabs,
          ...(stillOpen
            ? nextId
              ? {
                  activeSessionId: nextId,
                  route: { name: "chat" as const, sessionId: nextId },
                }
              : { activeSessionId: null, route: { name: "home" as const } }
            : {}),
        };
      });
    },
    setActiveProject(projectId) {
      set({ activeProjectId: projectId });
      persistSetting("workspace.activeProjectId", projectId);
    },
    setActiveTask(taskId) {
      set({ activeTaskId: taskId });
    },
    openEditorFile(path) {
      set((state) => ({
        editorTabs: state.editorTabs.includes(path)
          ? state.editorTabs
          : [...state.editorTabs, path],
        activeEditorPath: path,
      }));
    },
    closeEditorTab(path) {
      set((state) => {
        const editorTabs = state.editorTabs.filter((item) => item !== path);
        let activeEditorPath = state.activeEditorPath;
        if (activeEditorPath === path) {
          activeEditorPath = editorTabs[editorTabs.length - 1] ?? null;
        }
        return { editorTabs, activeEditorPath };
      });
    },
    setActiveEditor(path) {
      set({ activeEditorPath: path });
    },
    setEditorActivity(editorActivity) {
      set({ editorActivity });
    },
    setEditorCursor(editorCursor) {
      set({ editorCursor });
    },
    setEditorSidebarWidth(width) {
      set({ editorSidebarWidth: clamp(width, 200, 460) });
    },
    setSidebarWidth(width) {
      const value = clamp(width, 260, 420);
      set({ sidebarWidth: value });
      persistSetting("panels.sidebarWidth", value);
    },
    toggleSidebar() {
      const collapsed = !get().sidebarCollapsed;
      set({ sidebarCollapsed: collapsed });
      void api.settings
        .set("panels.sidebarCollapsed", collapsed)
        .catch(() => undefined);
    },
    focusComposer() {
      set({ composerFocusAt: Date.now() });
    },
    undonePrompt: null,
    setUndonePrompt(prompt) {
      set({ undonePrompt: prompt });
    },
    setPaletteOpen(paletteOpen) {
      set({ paletteOpen });
    },
    setQuickOpenOpen(quickOpenOpen) {
      set({ quickOpenOpen });
    },
    setDraftRequest(text) {
      set({ draftRequest: { text, at: Date.now() }, paletteOpen: false });
    },
    requestRename(sessionId) {
      set({ renameRequestId: sessionId });
    },
    clearRenameRequest() {
      set({ renameRequestId: null });
    },
    toast(toast) {
      const id =
        toast.id ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`;
      const oldTimer = toastTimers.get(id);
      if (oldTimer !== undefined) clearTimeout(oldTimer);
      set({ toasts: [...get().toasts, { ...toast, id }].slice(-5) });
      const ttl = toast.level === "error" ? 9000 : 5000;
      toastTimers.set(
        id,
        setTimeout(() => {
          toastTimers.delete(id);
          get().dismissToast(id);
        }, ttl),
      );
    },
    dismissToast(id) {
      const timer = toastTimers.get(id);
      if (timer !== undefined) {
        clearTimeout(timer);
        toastTimers.delete(id);
      }
      set({ toasts: get().toasts.filter((item) => item.id !== id) });
    },
    pushCommand(sessionId, entry) {
      const item: CommandEntry = {
        ...entry,
        id: `cmd-${Date.now()}-${Math.random().toString(16).slice(2)}`,
        sessionId,
        at: Date.now(),
      };
      set({ commandLog: [...get().commandLog, item].slice(-100) });
    },
    pushApproval(approval) {
      if (get().approvals.some((entry) => entry.id === approval.id)) return;
      set({ approvals: [...get().approvals, approval] });
    },
    removeApproval(id) {
      set({ approvals: get().approvals.filter((entry) => entry.id !== id) });
    },
    startLive(messageId, sessionId) {
      pendingLive.delete(messageId);
      set({
        live: {
          ...get().live,
          [messageId]: {
            messageId,
            sessionId,
            content: "",
            reasoning: "",
            startedAt: Date.now(),
          },
        },
      });
    },
    appendLive(messageId, delta, kind) {
      get().appendLivePair(
        messageId,
        kind === "text" ? delta : "",
        kind === "text" ? "" : delta,
      );
    },
    appendLivePair(messageId, text, reasoning) {
      const currentState = get();
      let current = currentState.live[messageId];
      if (!current) {
        current = {
          messageId,
          sessionId: "",
          content: "",
          reasoning: "",
          startedAt: Date.now(),
        };
        set({ live: { ...currentState.live, [messageId]: current } });
      }
      const sessionId = get().live[messageId]?.sessionId ?? "";
      let pending = pendingLive.get(messageId);
      if (!pending) {
        pending = { sessionId, content: "", reasoning: "" };
        pendingLive.set(messageId, pending);
      }
      pending.content += text;
      pending.reasoning += reasoning;
      queueLiveFlush(set, get);
    },
    finishLive(messageId, content) {
      flushPendingLive(set, get);
      const current = get().live[messageId];
      if (!current) return;
      set({
        live: {
          ...get().live,
          [messageId]: { ...current, content: content ?? current.content },
        },
      });
    },
    clearLive(messageId) {
      pendingLive.delete(messageId);
      const next = { ...get().live };
      delete next[messageId];
      set({ live: next });
    },
    bumpSteer(taskId, delta) {
      const current = get().steerQueue[taskId] ?? 0;
      const next = Math.max(0, current + delta);
      const steerQueue = { ...get().steerQueue };
      if (next === 0) delete steerQueue[taskId];
      else steerQueue[taskId] = next;
      set({ steerQueue });
    },
    setSendingSession(sessionId) {
      set({ sendingSessionId: sessionId });
    },
    setPetMood(mood) {
      set({ petMood: mood });
    },
    setLastDomain(value) {
      set({ lastDomain: value });
    },
    setLoopTick(taskId, tick) {
      set({ loopTicks: { ...get().loopTicks, [taskId]: tick } });
    },
    clearLoopTick(taskId) {
      const loopTicks = { ...get().loopTicks };
      delete loopTicks[taskId];
      set({ loopTicks });
    },
    clearSteer(taskId) {
      const steerQueue = { ...get().steerQueue };
      delete steerQueue[taskId];
      set({ steerQueue });
    },
  }));
}

export const useAppStore = createAppStore();

function onMediaChange(): void {
  applyAppearance(useAppStore.getState());
}

export function useT(): (key: TranslationKey) => string {
  const language = useAppStore((state) => state.language);
  return (key: TranslationKey) =>
    (translations[language] as Record<string, string> | undefined)?.[key] ??
    (translations["en"] as Record<string, string> | undefined)?.[key] ??
    translations["vi"][key] ??
    key;
}

export function translate(
  language: Language,
  key: TranslationKey,
  fallback?: string,
): string {
  return (
    (translations[language] as Record<string, string> | undefined)?.[key] ??
    (translations["en"] as Record<string, string> | undefined)?.[key] ??
    translations["vi"][key] ??
    fallback ??
    key
  );
}

export type { AgentMode, PermissionMode };
