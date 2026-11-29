import type React from "react";
import { DomainWorkspace } from "./DomainWorkspace";

/**
 * Mỗi workspace domain là một component riêng, dùng chung DomainWorkspace.
 * `hints` là ràng buộc trung thực theo DOMAIN_SUPPORT_MATRIX — không hứa quá.
 */

export function WebWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="web"
      label="Web Development"
      description="HTML/CSS/JS/TS, Node.js, Vite, pnpm/npm/bun và tooling trình duyệt."
      hints={["Node >= 22; build = node --check, test = node --test."]}
    />
  );
}

export function SystemsWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="systems"
      label="Backend & Systems"
      description="C/C++ với CMake + Ninja, build/test bằng ctest."
      hints={["Scope hiện tại: C/C++ (cmake, ninja, ctest). Rust/Go/Java là adapter tiếp theo."]}
      profiles={[
        { value: "debug", label: "Debug" },
        { value: "release", label: "Release" },
      ]}
    />
  );
}

export function AimlWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="aiml"
      label="AI & ML"
      description="Python, PyTorch, transformers, ONNX; train tuyến tính thật."
      hints={[
        "Chỉ báo training xong khi đã chạy thật; torch/transformers phải detect trước.",
        "scikit-learn MISSING — chưa cài.",
      ]}
    />
  );
}

export function EmbeddedWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="embedded"
      label="Embedded"
      description="PlatformIO espressif32/ststm32, arduino-cli."
      hints={[
        "Toolchain esp32/ststm32 phải cài có xác nhận; build/test trả requires-toolchain-install khi thiếu.",
        "Board thật chưa cắm; không giả lập simulator cho board chưa test.",
      ]}
    />
  );
}

export function DatabaseWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="database"
      label="Database & Data"
      description="node:sqlite schema apply + check; client MySQL/PG/Mongo/Redis."
      hints={["Service MySQL/PostgreSQL/Mongo/Redis phải có thật; psql/sqlite3 CLI MISSING."]}
    />
  );
}

export function DevopsWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="devops"
      label="DevOps & Cloud"
      description="Docker/Compose, Dockerfile, CI YAML; validate YAML strict."
      hints={[
        "kubectl/terraform/ansible/helm MISSING (cài có xác nhận).",
        "Deploy cloud cần xác nhận — không tự deploy.",
      ]}
    />
  );
}

export function SecurityWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="security"
      label="Cybersecurity"
      description="nmap loopback authorized-only; permission gate tập trung."
      hints={[
        "Chỉ quét 127.0.0.1/authorized; không attack hệ thống ngoài.",
        "Semgrep/Trivy/gitleaks/bandit/tshark MISSING — adapter khi cài.",
      ]}
    />
  );
}

export function GameWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="game"
      label="Game"
      description="Godot 4 project scaffold; build kiểm tra structure."
      hints={["Cần cài godot (có xác nhận) để chạy headless; test trả requires-install khi thiếu."]}
    />
  );
}

export function MobileWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="mobile"
      label="Mobile"
      description="Android Manifest + MainActivity; iOS trên Linux = UNSUPPORTED."
      hints={["Cần Android SDK/adb + Gradle sau approve; iOS native cần macOS + Xcode."]}
    />
  );
}

export function DesktopWorkspace(): React.JSX.Element {
  return (
    <DomainWorkspace
      domainId="desktop"
      label="Desktop & OS"
      description="Qt 6 Widgets + CMake; build cmake+gcc, test ctest offscreen."
      hints={["kernel/driver chỉ hỗ trợ khi có QEMU VM; electron CLI chạy từ node_modules."]}
      profiles={[
        { value: "debug", label: "Debug" },
        { value: "release", label: "Release" },
      ]}
    />
  );
}