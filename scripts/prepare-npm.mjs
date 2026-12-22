#!/usr/bin/env node
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const version = process.argv[2]?.replace(/^v/, "");
const dist = resolve(root, process.argv[3] ?? "dist");

if (
  !version ||
  !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/.test(version)
) {
  console.error("usage: node scripts/prepare-npm.mjs <version> [dist-dir]");
  process.exit(2);
}

const platforms = [
  { packageDir: "rustpm-linux-x64", asset: "rustpm-x86_64-unknown-linux-musl" },
  { packageDir: "rustpm-linux-arm64", asset: "rustpm-aarch64-unknown-linux-musl" },
];

const rootManifestPath = resolve(root, "packages/rustpm/package.json");
const rootManifest = JSON.parse(readFileSync(rootManifestPath, "utf8"));

for (const { packageDir, asset } of platforms) {
  const packageRoot = resolve(root, "packages", packageDir);
  const manifestPath = resolve(packageRoot, "package.json");
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));

  manifest.version = version;
  writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);

  const binDir = resolve(packageRoot, "bin");
  mkdirSync(binDir, { recursive: true });
  const target = resolve(binDir, "rustpm");
  copyFileSync(resolve(dist, asset), target);
  chmodSync(target, 0o755);

  rootManifest.optionalDependencies[manifest.name] = version;
}

rootManifest.version = version;
writeFileSync(rootManifestPath, `${JSON.stringify(rootManifest, null, 2)}\n`);

console.log(`Prepared rustpm npm packages for version ${version}`);
