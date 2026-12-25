#!/usr/bin/env node
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoUrl = "https://github.com/talha-shah2031/rustpm";

function npmReadme(markdown) {
  return markdown
    .replace(
      /(!?)\[([^\]]*)\]\((?!https?:|#|mailto:)([^)\s]+)((?:\s+"[^"]*")?)\)/g,
      (match, bang, text, path, title) => {
        const base = bang ? `${repoUrl}/raw/HEAD/` : `${repoUrl}/blob/HEAD/`;
        return `${bang}[${text}](${base}${path}${title})`;
      },
    )
    .replace(
      /(<img[^>]+src=")(?!https?:)([^"]+)(")/g,
      `$1${repoUrl}/raw/HEAD/$2$3`,
    );
}

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const version = process.argv[2]?.replace(/^v/, "");
const dist = resolve(root, process.argv[3] ?? "dist");
const scope = process.argv[4]?.toLowerCase();

if (
  !version ||
  !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/.test(version) ||
  (scope !== undefined && !/^@[a-z0-9-]+$/.test(scope))
) {
  console.error("usage: node scripts/prepare-npm.mjs <version> [dist-dir] [@github-owner]");
  process.exit(2);
}

const platforms = [
  { packageDir: "rustpm-linux-x64", asset: "rustpm-x86_64-unknown-linux-musl" },
  { packageDir: "rustpm-linux-arm64", asset: "rustpm-aarch64-unknown-linux-musl" },
];

const rootManifestPath = resolve(root, "packages/rustpm/package.json");
const rootManifest = JSON.parse(readFileSync(rootManifestPath, "utf8"));

const readme = npmReadme(readFileSync(resolve(root, "README.md"), "utf8"));
const license = readFileSync(resolve(root, "LICENSE"), "utf8");

function prepareManifest(manifest, name) {
  manifest.name = scope ? `${scope}/${name}` : name;
  manifest.version = version;
  // GitHub Packages visibility is managed in the package settings.
  manifest.publishConfig = scope
    ? { registry: "https://npm.pkg.github.com" }
    : { access: "public" };
}

for (const { packageDir, asset } of platforms) {
  const packageRoot = resolve(root, "packages", packageDir);
  const manifestPath = resolve(packageRoot, "package.json");
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));

  delete rootManifest.optionalDependencies[manifest.name];
  prepareManifest(manifest, packageDir);
  writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);

  const binDir = resolve(packageRoot, "bin");
  mkdirSync(binDir, { recursive: true });
  const target = resolve(binDir, "rustpm");
  copyFileSync(resolve(dist, asset), target);
  chmodSync(target, 0o755);

  rootManifest.optionalDependencies[manifest.name] = version;
}

prepareManifest(rootManifest, "rustpm");
writeFileSync(rootManifestPath, `${JSON.stringify(rootManifest, null, 2)}\n`);

for (const packageDir of ["rustpm-linux-x64", "rustpm-linux-arm64", "rustpm"]) {
  const packageRoot = resolve(root, "packages", packageDir);
  writeFileSync(resolve(packageRoot, "README.md"), readme);
  writeFileSync(resolve(packageRoot, "LICENSE"), license);
}

console.log(`Prepared rustpm npm packages for version ${version}`);
