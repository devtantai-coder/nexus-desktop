import type { ComponentType } from "react";
import {
  Boxes,
  BrainCircuit,
  Bug,
  Container,
  Cpu,
  Database,
  Gamepad2,
  Globe,
  Hammer,
  LayoutDashboard,
  Microchip,
  Monitor,
  Package,
  PlayCircle,
  ShieldCheck,
  Smartphone,
} from "lucide-react";
import { OverviewWorkspace } from "./OverviewWorkspace";
import {
  AimlWorkspace,
  DatabaseWorkspace,
  DesktopWorkspace,
  DevopsWorkspace,
  EmbeddedWorkspace,
  GameWorkspace,
  MobileWorkspace,
  SecurityWorkspace,
  SystemsWorkspace,
  WebWorkspace,
} from "./domains";
import {
  BuildCenter,
  DebugCenter,
  DependencyCenter,
  SimulationCenter,
} from "./centers";

export type WorkspaceGroup = "overview" | "domain" | "center";

export interface WorkspaceDefinition {
  /** Id dùng làm route.section và khoá component. */
  id: string;
  /** Nhãn ngắn trên thanh điều hướng. */
  label: string;
  group: WorkspaceGroup;
  icon: ComponentType<{ size?: number }>;
  component: ComponentType;
}

/**
 * 14 workspace chuyên sâu: 10 domain + 4 trung tâm (Build/Debug/Simulation/Dependency).
 * Overview là trang tổng quan mặc định (giữ nguyên hợp đồng E2E cũ).
 */
export const WORKSPACES: WorkspaceDefinition[] = [
  {
    id: "overview",
    label: "Tổng quan",
    group: "overview",
    icon: LayoutDashboard,
    component: OverviewWorkspace,
  },
  {
    id: "web",
    label: "Web",
    group: "domain",
    icon: Globe,
    component: WebWorkspace,
  },
  {
    id: "systems",
    label: "Systems",
    group: "domain",
    icon: Cpu,
    component: SystemsWorkspace,
  },
  {
    id: "aiml",
    label: "AI/ML",
    group: "domain",
    icon: BrainCircuit,
    component: AimlWorkspace,
  },
  {
    id: "embedded",
    label: "Embedded",
    group: "domain",
    icon: Microchip,
    component: EmbeddedWorkspace,
  },
  {
    id: "database",
    label: "Database",
    group: "domain",
    icon: Database,
    component: DatabaseWorkspace,
  },
  {
    id: "devops",
    label: "DevOps",
    group: "domain",
    icon: Container,
    component: DevopsWorkspace,
  },
  {
    id: "security",
    label: "Security",
    group: "domain",
    icon: ShieldCheck,
    component: SecurityWorkspace,
  },
  {
    id: "game",
    label: "Game",
    group: "domain",
    icon: Gamepad2,
    component: GameWorkspace,
  },
  {
    id: "mobile",
    label: "Mobile",
    group: "domain",
    icon: Smartphone,
    component: MobileWorkspace,
  },
  {
    id: "desktop",
    label: "Desktop",
    group: "domain",
    icon: Monitor,
    component: DesktopWorkspace,
  },
  {
    id: "build",
    label: "Build Center",
    group: "center",
    icon: Hammer,
    component: BuildCenter,
  },
  {
    id: "debug",
    label: "Debug Center",
    group: "center",
    icon: Bug,
    component: DebugCenter,
  },
  {
    id: "simulation",
    label: "Simulation Center",
    group: "center",
    icon: PlayCircle,
    component: SimulationCenter,
  },
  {
    id: "dependencies",
    label: "Dependency Manager",
    group: "center",
    icon: Package,
    component: DependencyCenter,
  },
];

export const WORKSPACE_GROUPS: Array<{
  id: WorkspaceGroup;
  label: string;
  icon: ComponentType<{ size?: number }>;
}> = [
  { id: "overview", label: "Tổng quan", icon: LayoutDashboard },
  { id: "domain", label: "Domain", icon: Boxes },
  { id: "center", label: "Trung tâm", icon: Hammer },
];

export function findWorkspace(id: string | undefined): WorkspaceDefinition {
  return (
    WORKSPACES.find((workspace) => workspace.id === id) ??
    (WORKSPACES[0] as WorkspaceDefinition)
  );
}