import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, resolve, sep } from "node:path";

import { writeFileAtomic } from "../../util.ts";
import { runCommand } from "../../domain/runner.ts";
import type {
  BuildResult,
  DomainContext,
  DomainMatch,
  Platform,
  ProjectInput,
  ProjectResult,
  SimulationResult,
  TestResult,
  ToolMetadata,
} from "../../domain/types.ts";
import { BaseDomainAdapter, defineTool } from "../base.ts";

const PACKAGE_JSON = JSON.stringify(
  {
    name: "nexus-web-project",
    version: "1.0.0",
    private: true,
    type: "module",
    scripts: { build: "node --check src/main.js", test: "node --test" },
  },
  null,
  2,
);

const MAIN_JS = `export function greet(name) {\n  return \`Hello, \${name}!\`\n}\n`;
const TEST_JS = `import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport { greet } from '../src/main.js'\n\ntest('greet returns a greeting', () => {\n  assert.equal(greet('NEXUS'), 'Hello, NEXUS!')\n})\n`;
const INDEX_HTML = `<!doctype html>\n<html lang="en"><head><meta charset="utf-8"><title>NEXUS Web</title></head><body><script type="module" src="/src/main.js"></script></body></html>\n`;

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".ico": "image/x-icon",
  ".wasm": "application/wasm",
  ".txt": "text/plain; charset=utf-8",
};

export class WebDomain extends BaseDomainAdapter {
  readonly id = "web";
  readonly label = "Web Development";
  readonly description =
    "HTML/CSS/JS/TS, Node.js, Vite, pnpm/npm/bun and browser tooling";
  readonly platforms: Platform[] = ["linux", "darwin", "win32"];
  readonly tools: ToolMetadata[] = [
    defineTool("node", "Node.js", "web", "node", ["runtime", "build", "test"], {
      description:
        "JavaScript runtime used for web projects and test execution",
      installationGuide:
        "Install Node.js >= 22 from nodejs.org or your package manager",
      requiresRoot: true,
    }),
    defineTool("npm", "npm", "web", "npm", ["package-manager"], {
      installationGuide: "Bundled with Node.js",
      installCommand: "corepack enable",
    }),
    defineTool("pnpm", "pnpm", "web", "pnpm", ["package-manager"], {
      installationGuide:
        "corepack enable && corepack prepare pnpm@latest --activate",
      installCommand: "corepack enable",
    }),
    defineTool("bun", "bun", "web", "bun", ["runtime", "package-manager"], {
      installationGuide: "Install from bun.sh",
    }),
  ];

  override detect(context: DomainContext): DomainMatch[] {
    const root = context.workspaceRoot;
    if (root === null) return [];
    const reasons: string[] = [];
    if (existsSync(join(root, "package.json"))) reasons.push("package.json");
    if (
      existsSync(join(root, "vite.config.ts")) ||
      existsSync(join(root, "vite.config.js"))
    ) {
      reasons.push("vite.config");
    }
    if (existsSync(join(root, "index.html"))) reasons.push("index.html");
    if (reasons.length === 0) return [];
    return [
      {
        domainId: this.id,
        confidence: Math.min(1, 0.5 + reasons.length * 0.15),
        reasons,
      },
    ];
  }

  override createProject(
    _context: DomainContext,
    input: ProjectInput,
  ): ProjectResult {
    const root = input.root ?? "";
    if (root === "")
      return { ok: false, path: "", files: [], error: "Missing project root" };
    const files: Array<[string, string]> = [
      ["package.json", PACKAGE_JSON],
      ["index.html", INDEX_HTML],
      ["src/main.js", MAIN_JS],
      ["test/smoke.test.js", TEST_JS],
    ];
    for (const [relative, content] of files) {
      if (!writeFileAtomic(join(root, relative), content)) {
        return {
          ok: false,
          path: root,
          files: [],
          error: `Cannot write ${relative}`,
        };
      }
    }
    return { ok: true, path: root, files: files.map(([relative]) => relative) };
  }

  override async build(
    _context: DomainContext,
    input: { path: string },
  ): Promise<BuildResult> {
    const result = await runCommand(
      "node --check src/main.js",
      input.path,
      120_000,
    );
    return { ...result, artifacts: result.ok ? ["src/main.js"] : [] };
  }

  override async test(
    _context: DomainContext,
    input: { path: string },
  ): Promise<TestResult> {
    const result = await runCommand("node --test", input.path, 180_000);
    return { ...result, passed: 0, failed: 0 };
  }

  /**
   * Mô phỏng headless thật: phục vụ project qua static server trên 127.0.0.1 (port
   * ephemeral), GET `/` và kiểm status/content-type/bytes. Ghi log artifact. Không
   * giả kết quả: thiếu index.html hoặc request lỗi → ok:false kèm lý do.
   */
  override async simulate(
    context: DomainContext,
    input: { path?: string },
  ): Promise<SimulationResult> {
    const root =
      typeof input.path === "string" && input.path !== ""
        ? input.path
        : (context.workspaceRoot ?? "");
    const simulator = "node-static-http";
    if (root === "")
      return { ok: false, simulator, reason: "No project path to simulate" };
    if (!existsSync(join(root, "index.html")))
      return {
        ok: false,
        simulator,
        reason: `No index.html in ${root}`,
        artifacts: [],
      };

    const started = Date.now();
    const server = createServer((request, response) => {
      const urlPath = (request.url ?? "/").split("?")[0] ?? "/";
      const relative = urlPath === "/" ? "index.html" : urlPath.replace(/^\/+/, "");
      const target = resolve(root, relative);
      if (target !== root && !target.startsWith(`${root}${sep}`)) {
        response.statusCode = 403;
        response.end("forbidden");
        return;
      }
      if (!existsSync(target)) {
        response.statusCode = 404;
        response.end("not found");
        return;
      }
      response.setHeader(
        "content-type",
        MIME[extname(target).toLowerCase()] ?? "application/octet-stream",
      );
      try {
        response.end(readFileSync(target));
      } catch {
        response.statusCode = 500;
        response.end("read error");
      }
    });

    try {
      await new Promise<void>((resolvePromise, rejectPromise) => {
        server.once("error", rejectPromise);
        server.listen(0, "127.0.0.1", () => resolvePromise());
      });
      const address = server.address();
      const port =
        typeof address === "object" && address !== null ? address.port : 0;
      const response = await fetch(`http://127.0.0.1:${port}/`, {
        signal: AbortSignal.timeout(10_000),
      });
      const body = await response.text();
      const contentType = response.headers.get("content-type") ?? "";
      const durationMs = Date.now() - started;
      const ok = response.status === 200 && body.length > 0;
      const logPath = join(root, ".nexus", "artifacts", `simulation-${started}.log`);
      const log = [
        `simulator=${simulator}`,
        `url=http://127.0.0.1:${port}/`,
        `status=${response.status}`,
        `content-type=${contentType}`,
        `bytes=${body.length}`,
        `durationMs=${durationMs}`,
        `ok=${ok}`,
      ].join("\n");
      const wrote = writeFileAtomic(logPath, `${log}\n`);
      return {
        ok,
        simulator,
        command: "GET /",
        exitCode: response.status,
        durationMs,
        artifacts: wrote ? [logPath] : [],
        output: `status ${response.status} · ${contentType} · ${body.length} bytes`,
        reason: ok ? undefined : `unexpected status ${response.status}`,
      };
    } catch (error) {
      return {
        ok: false,
        simulator,
        command: "GET /",
        exitCode: -1,
        durationMs: Date.now() - started,
        artifacts: [],
        output: String((error as Error).message),
        reason: "simulation request failed",
      };
    } finally {
      await new Promise<void>((resolvePromise) =>
        server.close(() => resolvePromise()),
      );
    }
  }
}
