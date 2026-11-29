import type React from "react";
import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { AgentMode, Attachment, PermissionMode } from "@nexus/shared";
import { api, queryClient, qk, useAppStore } from "../kernel";
import { Composer } from "../components/composer/Composer";

export function HomePage(): React.JSX.Element {
  const toast = useAppStore((state) => state.toast);
  const activeProjectId = useAppStore((state) => state.activeProjectId);
  const navigate = useAppStore((state) => state.navigate);
  const settings = useAppStore((state) => state.settings);
  const focusComposerAt = useAppStore((state) => state.composerFocusAt);

  const [pending, setPending] = useState<string | null>(null);
  const [draftKey, setDraftKey] = useState(0);
  const draftRequest = useAppStore((state) => state.draftRequest);
  useEffect(() => {
    if (draftRequest) {
      setPending(draftRequest.text);
      setDraftKey((key) => key + 1);
    }
  }, [draftRequest]);
  const { data: models = [] } = useQuery({
    queryKey: qk.models,
    queryFn: () => api.models.list(),
  });
  const defaultModel = models.find((model) => model.isDefault);

  const start = async (
    prompt: string,
    attachments: Attachment[],
    mode: AgentMode,
  ): Promise<void> => {
    const permissionMode =
      (settings["agent.permissionMode"] as PermissionMode) ?? "workspace-write";
    try {
      const session = await api.sessions.create({
        projectId: activeProjectId,
        mode,
        permissionMode,
        title: prompt.slice(0, 60) || "Hội thoại mới",
        ...(defaultModel
          ? {
              providerId: defaultModel.providerId,
              modelId: defaultModel.modelId,
              modelVariant: defaultModel.variant ?? "",
            }
          : {}),
      });
      useAppStore.setState({ activeSessionId: session.id });
      navigate({ name: "chat", sessionId: session.id });
      await queryClient.invalidateQueries({ queryKey: ["sessions"] });
      const result = await api.agent.start({
        sessionId: session.id,
        prompt: prompt || "Bắt đầu làm việc với dự án này.",
        mode,
        permissionMode,
        ...(defaultModel
          ? {
              providerId: defaultModel.providerId,
              modelId: defaultModel.modelId,
              modelVariant: defaultModel.variant ?? "",
            }
          : {}),
        ...(activeProjectId ? { projectId: activeProjectId } : {}),
        ...(attachments.length ? { attachments } : {}),
      });
      useAppStore.getState().setActiveTask(result.taskId);
    } catch (error) {
      toast({
        level: "error",
        title: "Không bắt đầu được tác vụ",
        body: (error as Error).message,
      });
    }
  };

  // Home tối giản kiểu ChatGPT/Raycast: chỉ ô chat ở giữa, không tiêu đề,
  // không gợi ý — mọi thao tác khác đã có ở sidebar và trong composer.
  return (
    <div className="animate-fade-in flex h-full min-h-0 flex-col bg-[var(--bg)]">
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center overflow-y-auto px-6 py-6">
        <div className="w-full max-w-[620px]">
          <Composer
            hero
            draft={pending ?? undefined}
            draftKey={draftKey}
            onSubmitPrompt={(prompt, attachments, mode) =>
              void start(prompt, attachments, mode)
            }
            defaultMode={(settings["agent.defaultMode"] as AgentMode) ?? "agent"}
            defaultPermission={
              (settings["agent.permissionMode"] as PermissionMode) ??
              "workspace-write"
            }
            autoFocusKey={focusComposerAt}
            placeholder="Hỏi bất cứ điều gì…"
          />
        </div>
      </div>
    </div>
  );
}