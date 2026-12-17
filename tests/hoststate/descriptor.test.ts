import { describe, expect, test } from "bun:test";
import { cpSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { loadHostStateConfig } from "../../src/hoststate/config.js";
import { runtimeToml } from "../../src/hoststate/descriptor.js";

const repoRoot = new URL("../..", import.meta.url).pathname.replace(/\/$/, "");

describe("package runtime.toml", () => {
  test("declares one command table per exported command, in config order", () => {
    const config = {
      package: {
        id: "moc.host-state",
        version: "0.7.0",
        sourceDigest: `sha256:${"a".repeat(64)}`,
        command: "host-state",
        commands: { "host-state": [], "host-load": ["host-load"] },
      },
      collector: {
        acceptedVersions: ["0.7.0"],
        pluginTimeoutMs: 10000,
        transportMarginMs: 2000,
        maxOutputBytes: 16384,
        maxClockSkewMs: 120000,
      },
    };
    expect(runtimeToml(config)).toBe(
      [
        "schema = 1",
        'id = "moc.host-state"',
        'version = "0.7.0"',
        "runtime_api = 1",
        'requires = ["package-commands-v1"]',
        "",
        "[commands.host-state]",
        'program = "bin/moc-host-state"',
        "args = []",
        'expose = "peers"',
        "",
        "[commands.host-load]",
        'program = "bin/moc-host-state"',
        'args = ["host-load"]',
        'expose = "peers"',
        "",
      ].join("\n"),
    );
  });

  test("the repository config declares the collector and the load command", () => {
    const dir = mkdtempSync(join(tmpdir(), "host-state-descriptor-"));
    try {
      for (const name of ["probe.json", "host-state.json"]) {
        cpSync(join(repoRoot, "config", name), join(dir, name));
      }
      const toml = runtimeToml(loadHostStateConfig(join(dir, "host-state.json")));
      expect(toml).toContain('[commands.host-state]\nprogram = "bin/moc-host-state"\nargs = []');
      expect(toml).toContain(
        '[commands.host-load]\nprogram = "bin/moc-host-state"\nargs = ["host-load"]',
      );
      expect(toml.endsWith('expose = "peers"\n')).toBe(true);
      expect(toml.startsWith("schema = 1\n")).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
