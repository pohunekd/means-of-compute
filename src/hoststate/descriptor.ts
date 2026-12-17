import type { HostStateConfig } from "./config.js";

/** Descriptor schema the package store understands. */
export const PACKAGE_SCHEMA = "1";
/** Runtime API generation this package needs. */
export const PACKAGE_RUNTIME_API = "1";
/** The one binary every command of the package runs. */
export const PACKAGE_PROGRAM = "bin/moc-host-state";
/** Runtime features the package needs from the host. */
export const PACKAGE_REQUIRES: readonly string[] = ["package-commands-v1"];

/**
 * The runtime.toml of the package: one `[commands.<name>]` table per command
 * the config exports, in config order, all pointing at the package binary.
 */
export function runtimeToml(config: HostStateConfig): string {
  const commandTables = Object.entries(config.package.commands).map(([name, args]) =>
    [
      `[commands.${name}]`,
      `program = ${JSON.stringify(PACKAGE_PROGRAM)}`,
      `args = [${args.map((arg) => JSON.stringify(arg)).join(", ")}]`,
      `expose = "peers"`,
      "",
    ].join("\n"),
  );
  return [
    `schema = ${PACKAGE_SCHEMA}`,
    `id = ${JSON.stringify(config.package.id)}`,
    `version = ${JSON.stringify(config.package.version)}`,
    `runtime_api = ${PACKAGE_RUNTIME_API}`,
    `requires = [${PACKAGE_REQUIRES.map((feature) => JSON.stringify(feature)).join(", ")}]`,
    "",
    ...commandTables,
  ].join("\n");
}
