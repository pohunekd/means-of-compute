import { describe, expect, test } from "bun:test";
import { cpSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { HostStateConfig } from "../../src/hoststate/config.js";
import { loadHostStateConfig } from "../../src/hoststate/config.js";

const repoRoot = new URL("../..", import.meta.url).pathname.replace(/\/$/, "");

const PACKAGE = {
  id: "moc.host-state",
  version: "0.7.0",
  sourceDigest: `sha256:${"a".repeat(64)}`,
  command: "host-state",
  commands: { "host-state": [], "host-load": ["host-load"] },
};

const COLLECTOR = {
  acceptedVersions: ["0.7.0"],
  pluginTimeoutMs: 10000,
  transportMarginMs: 2000,
  maxOutputBytes: 16384,
  maxClockSkewMs: 120000,
};

function withTempDir<T>(prefix: string, body: (dir: string) => T): T {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  try {
    return body(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function loadWritten(config: unknown): { config?: HostStateConfig; error?: Error } {
  return withTempDir("host-state-config-", (dir) => {
    cpSync(join(repoRoot, "config", "probe.json"), join(dir, "probe.json"));
    writeFileSync(join(dir, "host-state.json"), JSON.stringify(config));
    try {
      return { config: loadHostStateConfig(join(dir, "host-state.json")) };
    } catch (error) {
      return { error: error as Error };
    }
  });
}

describe("host-state config commands", () => {
  test("a package lists every command it exports with its arguments", () => {
    const { config, error } = loadWritten({ package: PACKAGE, collector: COLLECTOR });
    expect(error).toBeUndefined();
    expect(config?.package.command).toBe("host-state");
    expect(config?.package.commands).toEqual({
      "host-state": [],
      "host-load": ["host-load"],
    });
  });

  test("the repository config exports both commands and keeps the collector default", () => {
    const live = withTempDir("host-state-config-live-", (dir) => {
      for (const name of ["probe.json", "host-state.json"]) {
        cpSync(join(repoRoot, "config", name), join(dir, name));
      }
      return loadHostStateConfig(join(dir, "host-state.json"));
    });
    expect(Object.keys(live.package.commands).sort()).toEqual(["host-load", "host-state"]);
    // No argument keeps host-state the default command of the binary.
    expect(live.package.commands[live.package.command]).toEqual([]);
    expect(live.package.commands["host-load"]).toEqual(["host-load"]);
  });

  test("the collector's command must be one of the exported commands", () => {
    const { error } = loadWritten({
      package: { ...PACKAGE, commands: { "host-load": ["host-load"] } },
      collector: COLLECTOR,
    });
    expect(error?.message).toBe("config host-state.json: invalid package.commands");
  });

  test("commands must be a non-empty object", () => {
    for (const commands of [undefined, {}, [], "host-load"]) {
      const { error } = loadWritten({
        package: { ...PACKAGE, commands },
        collector: COLLECTOR,
      });
      expect(error?.message).toBe("config host-state.json: invalid package.commands");
    }
  });

  test("a command name and its arguments are rejected when malformed", () => {
    const badName = loadWritten({
      package: { ...PACKAGE, commands: { "host-state": [], "Host-Load": ["host-load"] } },
      collector: COLLECTOR,
    });
    expect(badName.error?.message).toBe(
      "config host-state.json: invalid package.commands.Host-Load",
    );

    const notAList = loadWritten({
      package: { ...PACKAGE, commands: { "host-state": [], "host-load": "host-load" } },
      collector: COLLECTOR,
    });
    expect(notAList.error?.message).toBe(
      "config host-state.json: invalid package.commands.host-load",
    );

    const badArg = loadWritten({
      package: { ...PACKAGE, commands: { "host-state": [], "host-load": ["host load"] } },
      collector: COLLECTOR,
    });
    expect(badArg.error?.message).toBe(
      "config host-state.json: invalid package.commands.host-load",
    );
  });

  test("an unknown package key is rejected", () => {
    const { error } = loadWritten({
      package: { ...PACKAGE, commandArgs: [] },
      collector: COLLECTOR,
    });
    expect(error?.message).toBe("config host-state.json: invalid package.commandArgs");
  });
});
