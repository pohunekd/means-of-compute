import { dirname, join } from "node:path";
import { loadConfig, readJson } from "../probe/config.js";

export type HostStatePackage = {
  readonly id: string;
  readonly version: string;
  readonly sourceDigest: string;
  readonly command: string;
  /** Every command the package exports, mapped to its arguments. */
  readonly commands: Readonly<Record<string, readonly string[]>>;
};

export type HostStateCollector = {
  readonly acceptedVersions: readonly string[];
  readonly pluginTimeoutMs: number;
  readonly transportMarginMs: number;
  readonly maxOutputBytes: number;
  readonly maxClockSkewMs: number;
};

export type HostStateConfig = {
  readonly package: HostStatePackage;
  readonly collector: HostStateCollector;
};

const packageIdPattern = /^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$/;
const versionPattern = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
const sourceDigestPattern = /^sha256:[0-9a-f]{64}$/;
const commandPattern = /^[a-z][a-z0-9-]{0,31}$/;
const commandArgPattern = /^[A-Za-z0-9_./=-]{1,64}$/;

function fail(key: string): never {
  throw new Error(`config host-state.json: invalid ${key}`);
}

function integerInRange(value: unknown, min: number, max: number): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= min && value <= max;
}

export function loadHostStateConfig(path: string): HostStateConfig {
  const raw = readJson<unknown>(path);
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    fail("package");
  }
  const root = raw as Record<string, unknown>;
  if (!("package" in root)) {
    fail("package");
  }
  if (!("collector" in root)) {
    fail("collector");
  }
  for (const key of Object.keys(root)) {
    if (key !== "package" && key !== "collector") {
      fail("package");
    }
  }
  const pkg = root["package"];
  if (typeof pkg !== "object" || pkg === null || Array.isArray(pkg)) {
    fail("package");
  }
  const fields = pkg as Record<string, unknown>;
  const expectedPackageKeys = ["id", "version", "sourceDigest", "command", "commands"];
  for (const key of expectedPackageKeys) {
    if (!(key in fields)) {
      fail(`package.${key}`);
    }
  }
  for (const key of Object.keys(fields)) {
    if (!expectedPackageKeys.includes(key)) {
      fail(`package.${key}`);
    }
  }
  const id = fields["id"];
  if (typeof id !== "string" || !packageIdPattern.test(id)) {
    fail("package.id");
  }
  const version = fields["version"];
  if (typeof version !== "string" || !versionPattern.test(version)) {
    fail("package.version");
  }
  const sourceDigest = fields["sourceDigest"];
  if (typeof sourceDigest !== "string" || !sourceDigestPattern.test(sourceDigest)) {
    fail("package.sourceDigest");
  }
  const command = fields["command"];
  if (typeof command !== "string" || !commandPattern.test(command)) {
    fail("package.command");
  }
  const commandsRaw = fields["commands"];
  if (typeof commandsRaw !== "object" || commandsRaw === null || Array.isArray(commandsRaw)) {
    fail("package.commands");
  }
  const commandFields = commandsRaw as Record<string, unknown>;
  const commandNames = Object.keys(commandFields);
  if (commandNames.length === 0 || commandNames.length > 8) {
    fail("package.commands");
  }
  const commands: Record<string, string[]> = {};
  for (const name of commandNames) {
    if (!commandPattern.test(name)) {
      fail(`package.commands.${name}`);
    }
    const args = commandFields[name];
    if (
      !Array.isArray(args) ||
      args.length > 4 ||
      !args.every((arg): arg is string => typeof arg === "string" && commandArgPattern.test(arg))
    ) {
      fail(`package.commands.${name}`);
    }
    commands[name] = [...args] as string[];
  }
  if (!(command in commands)) {
    fail("package.commands");
  }
  const collectorRaw = root["collector"];
  if (typeof collectorRaw !== "object" || collectorRaw === null || Array.isArray(collectorRaw)) {
    fail("collector");
  }
  const collectorFields = collectorRaw as Record<string, unknown>;
  const expectedCollectorKeys = [
    "acceptedVersions",
    "pluginTimeoutMs",
    "transportMarginMs",
    "maxOutputBytes",
    "maxClockSkewMs",
  ];
  for (const key of expectedCollectorKeys) {
    if (!(key in collectorFields)) {
      fail(`collector.${key}`);
    }
  }
  for (const key of Object.keys(collectorFields)) {
    if (!expectedCollectorKeys.includes(key)) {
      fail(`collector.${key}`);
    }
  }
  const acceptedVersions = collectorFields["acceptedVersions"];
  if (
    !Array.isArray(acceptedVersions) ||
    acceptedVersions.length === 0 ||
    new Set(acceptedVersions).size !== acceptedVersions.length ||
    !acceptedVersions.every((v): v is string => typeof v === "string" && versionPattern.test(v)) ||
    !acceptedVersions.includes(version)
  ) {
    fail("collector.acceptedVersions");
  }
  const pluginTimeoutMs = collectorFields["pluginTimeoutMs"];
  if (!integerInRange(pluginTimeoutMs, 1000, 60000)) {
    fail("collector.pluginTimeoutMs");
  }
  const probeConfig = loadConfig(join(dirname(path), "probe.json"));
  if (pluginTimeoutMs <= probeConfig.localModelsTimeoutMs) {
    fail("collector.pluginTimeoutMs");
  }
  const transportMarginMs = collectorFields["transportMarginMs"];
  if (!integerInRange(transportMarginMs, 500, 30000)) {
    fail("collector.transportMarginMs");
  }
  const maxOutputBytes = collectorFields["maxOutputBytes"];
  // The daemon enforces its own output ceiling at 131072 bytes, so the
  // collector cap cannot exceed it.
  if (!integerInRange(maxOutputBytes, 1024, 131072)) {
    fail("collector.maxOutputBytes");
  }
  const maxClockSkewMs = collectorFields["maxClockSkewMs"];
  if (!integerInRange(maxClockSkewMs, 0, 600000)) {
    fail("collector.maxClockSkewMs");
  }
  return {
    package: {
      id,
      version,
      sourceDigest,
      command,
      commands,
    },
    collector: {
      acceptedVersions: [...acceptedVersions] as readonly string[],
      pluginTimeoutMs,
      transportMarginMs,
      maxOutputBytes,
      maxClockSkewMs,
    },
  };
}
