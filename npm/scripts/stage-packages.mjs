#!/usr/bin/env node
"use strict";

import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..", "..");

const TARGETS = [
  {
    pkgName: "@diasgarcia/thoth-win32-x64",
    dirName: "thoth-win32-x64",
    slug: "windows-x86_64",
    ext: "zip",
    binName: "thoth.exe",
    os: ["win32"],
    cpu: ["x64"],
    description: "Prebuilt Windows x64 binary for @diasgarcia/thoth",
  },
  {
    pkgName: "@diasgarcia/thoth-linux-x64",
    dirName: "thoth-linux-x64",
    slug: "linux-x86_64",
    ext: "tar.gz",
    binName: "thoth",
    os: ["linux"],
    cpu: ["x64"],
    description: "Prebuilt Linux x64 binary for @diasgarcia/thoth",
  },
  {
    pkgName: "@diasgarcia/thoth-darwin-arm64",
    dirName: "thoth-darwin-arm64",
    slug: "macos-aarch64",
    ext: "tar.gz",
    binName: "thoth",
    os: ["darwin"],
    cpu: ["arm64"],
    description: "Prebuilt macOS arm64 binary for @diasgarcia/thoth",
  },
];

function parseArgs(argv) {
  const args = {
    version: null,
    dist: path.join(REPO_ROOT, "dist"),
    out: path.join(REPO_ROOT, "dist", "npm"),
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--version" && argv[i + 1]) {
      args.version = argv[++i].replace(/^v/, "");
    } else if (arg === "--dist" && argv[i + 1]) {
      args.dist = path.resolve(argv[++i]);
    } else if (arg === "--out" && argv[i + 1]) {
      args.out = path.resolve(argv[++i]);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  if (!args.version) {
    const cargoToml = fs.readFileSync(path.join(REPO_ROOT, "Cargo.toml"), "utf8");
    const match = cargoToml.match(/^version\s*=\s*"([^"]+)"/m);
    if (!match) {
      throw new Error("Could not determine version from Cargo.toml (pass --version)");
    }
    args.version = match[1];
  }

  return args;
}

function extractArchive(archivePath, extractDir, ext) {
  fs.mkdirSync(extractDir, { recursive: true });
  if (ext === "zip") {
    if (process.platform === "win32") {
      execFileSync(
        "powershell",
        [
          "-NoProfile",
          "-Command",
          `Expand-Archive -Path '${archivePath.replace(/'/g, "''")}' -DestinationPath '${extractDir.replace(/'/g, "''")}' -Force`,
        ],
        { stdio: "inherit" }
      );
    } else {
      execFileSync("unzip", ["-oq", archivePath, "-d", extractDir], { stdio: "inherit" });
    }
  } else {
    execFileSync("tar", ["-xzf", archivePath, "-C", extractDir], { stdio: "inherit" });
  }
}

function main() {
  const { version, dist, out } = parseArgs(process.argv.slice(2));
  const tag = `v${version}`;

  fs.rmSync(out, { recursive: true, force: true });
  fs.mkdirSync(out, { recursive: true });

  const licensePath = path.join(REPO_ROOT, "LICENSE");
  const tmpExtractRoot = path.join(out, "_extract");

  try {
    for (const target of TARGETS) {
      const archiveName = `thoth-${tag}-${target.slug}.${target.ext}`;
      const archivePath = path.join(dist, archiveName);
      if (!fs.existsSync(archivePath)) {
        throw new Error(`Missing release archive: ${archivePath}`);
      }

      const extractDir = path.join(tmpExtractRoot, target.dirName);
      extractArchive(archivePath, extractDir, target.ext);

      const extractedBin = path.join(extractDir, target.binName);
      if (!fs.existsSync(extractedBin)) {
        throw new Error(`Expected binary '${target.binName}' inside ${archiveName}`);
      }

      const pkgDir = path.join(out, target.dirName);
      const binDir = path.join(pkgDir, "bin");
      fs.mkdirSync(binDir, { recursive: true });

      const destBin = path.join(binDir, target.binName);
      fs.copyFileSync(extractedBin, destBin);
      if (process.platform !== "win32" && !target.binName.endsWith(".exe")) {
        fs.chmodSync(destBin, 0o755);
      }

      fs.copyFileSync(licensePath, path.join(pkgDir, "LICENSE"));

      const pkgJson = {
        name: target.pkgName,
        version,
        description: target.description,
        license: "AGPL-3.0-or-later",
        author: "Rafael Dias Garcia",
        repository: {
          type: "git",
          url: "git+https://github.com/diasgarcia/thoth.git",
        },
        homepage: "https://diasgarcia.github.io/thoth/",
        os: target.os,
        cpu: target.cpu,
        files: ["bin/", "LICENSE"],
        publishConfig: {
          access: "public",
        },
      };

      fs.writeFileSync(
        path.join(pkgDir, "package.json"),
        `${JSON.stringify(pkgJson, null, 2)}\n`,
        "utf8"
      );
      console.log(`Staged ${target.pkgName}@${version} -> ${pkgDir}`);
    }

    // Stage main wrapper package (@diasgarcia/thoth)
    const mainSrcDir = path.join(REPO_ROOT, "npm", "thoth");
    const mainOutDir = path.join(out, "thoth");
    fs.mkdirSync(path.join(mainOutDir, "bin"), { recursive: true });

    const wrapperSrc = path.join(mainSrcDir, "bin", "thoth.js");
    const wrapperDest = path.join(mainOutDir, "bin", "thoth.js");
    fs.copyFileSync(wrapperSrc, wrapperDest);
    if (process.platform !== "win32") {
      fs.chmodSync(wrapperDest, 0o755);
    }

    fs.copyFileSync(
      path.join(mainSrcDir, "README.md"),
      path.join(mainOutDir, "README.md")
    );
    fs.copyFileSync(licensePath, path.join(mainOutDir, "LICENSE"));

    const mainPkg = JSON.parse(
      fs.readFileSync(path.join(mainSrcDir, "package.json"), "utf8")
    );
    mainPkg.version = version;
    mainPkg.optionalDependencies = Object.fromEntries(
      TARGETS.map((t) => [t.pkgName, version])
    );

    fs.writeFileSync(
      path.join(mainOutDir, "package.json"),
      `${JSON.stringify(mainPkg, null, 2)}\n`,
      "utf8"
    );
    console.log(`Staged ${mainPkg.name}@${version} -> ${mainOutDir}`);
  } finally {
    fs.rmSync(tmpExtractRoot, { recursive: true, force: true });
  }
}

main();
