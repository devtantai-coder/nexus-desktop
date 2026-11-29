/**
 * Micro-benchmarks for the hot paths touched by the performance work:
 * file discovery caching, symbol/repo-map indexing, case-insensitive code search,
 * SQLite statement reuse and transactional bulk writes.
 *
 *   pnpm bench:performance
 */
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { Store } from "../packages/core/src/store.ts";
import { ToolRegistry } from "../packages/core/src/tools.ts";
import { Workspace } from "../packages/core/src/workspace.ts";

const round = (value) => Math.round(value * 100) / 100;
const measure = async (fn) => {
  const started = process.hrtime.bigint();
  const value = await fn();
  return { value, ms: Number(process.hrtime.bigint() - started) / 1e6 };
};

const directory = mkdtempSync(join(tmpdir(), "nexus-perf-"));
let store = null;
try {
  const source = join(directory, "src");
  mkdirSync(source);
  for (let index = 0; index < 1000; index += 1) {
    writeFileSync(
      join(source, `module-${index}.ts`),
      "import { helper } from '../helper'\n" +
        `export interface Payload${index} { id: string }\n` +
        `export class Service${index} {\n  run(input: Payload${index}) { return helper(input) }\n}\n` +
        `export function build${index}() { return new Service${index}() }\n`,
    );
  }

  const workspace = new Workspace(directory);
  const firstListing = await measure(() => workspace.listFilePaths(2000));
  const warmListings = await measure(() => {
    for (let index = 0; index < 20; index += 1) workspace.listFilePaths(2000);
  });
  const search = await measure(() =>
    workspace.searchCode("SERVICE999", false, 2000),
  );

  store = new Store(join(directory, "bench.db"));
  store.migrate();
  const project = store.projectOpen(directory, "benchmark");
  const registry = ToolRegistry.standard();
  const context = {
    store,
    workspace,
    git: null,
    processes: null,
    sessionId: "",
    taskId: "",
    projectId: project.id,
    mcp: null,
    changes: [],
  };
  const coldMap = await measure(() =>
    registry.execute("repo_map", { maxFiles: 600 }, context),
  );
  const warmMap = await measure(() =>
    registry.execute("repo_map", { maxFiles: 600 }, context),
  );
  const warmSymbols = await measure(() =>
    registry.execute("symbol_search", { query: "Service42" }, context),
  );
  // Restart simulation: new Workspace (empty in-memory index) over the same SQLite file.
  const restartedWorkspace = new Workspace(directory);
  const restartMap = await measure(() =>
    registry.execute(
      "repo_map",
      { maxFiles: 600 },
      {
        ...context,
        workspace: restartedWorkspace,
      },
    ),
  );

  const session = store.sessionCreate({
    projectId: project.id,
    title: "benchmark",
  });
  const insert = await measure(() => {
    for (let index = 0; index < 2000; index += 1) {
      store.messageCreate({
        sessionId: session.id,
        role: "user",
        content: `message ${index}`,
      });
    }
  });
  const list = await measure(() => store.messageList(session.id));
  const duplicate = await measure(() => store.sessionDuplicate(session.id));

  console.log(
    JSON.stringify(
      {
        workspace: {
          files: firstListing.value.length,
          listColdMs: round(firstListing.ms),
          listWarm20Ms: round(warmListings.ms),
          searchHits: search.value.length,
          searchMs: round(search.ms),
        },
        indexing: {
          repoMapColdMs: round(coldMap.ms),
          repoMapWarmMs: round(warmMap.ms),
          repoMapSpeedup: round(coldMap.ms / warmMap.ms),
          repoMapFiles: coldMap.value.totalFiles,
          symbolSearchWarmMs: round(warmSymbols.ms),
          repoMapAfterRestartMs: round(restartMap.ms),
          repoMapRestartFiles: restartMap.value.totalFiles,
        },
        sqlite: {
          inserted: 2000,
          insertMs: round(insert.ms),
          insertPerRowUs: round((insert.ms * 1000) / 2000),
          listMs: round(list.ms),
          duplicateSessionMs: round(duplicate.ms),
        },
      },
      null,
      2,
    ),
  );
} finally {
  store?.close();
  rmSync(directory, { recursive: true, force: true });
}
