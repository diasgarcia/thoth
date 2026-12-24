#!/usr/bin/env node
"use strict";

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");

const PLATFORMS = {
  "win32-x64": {
    pkg: "@diasgarcia/thoth-win32-x64",
    bin: "bin/thoth.exe",
  },
  "linux-x64": {
    pkg: "@diasgarcia/thoth-linux-x64",
    bin: "bin/thoth",
  },
  "darwin-arm64": {
    pkg: "@diasgarcia/thoth-darwin-arm64",
    bin: "bin/thoth",
  },
};

const key = `${process.platform}-${process.arch}`;
const target = PLATFORMS[key];

if (!target) {
  console.error(
    `thoth: unsupported platform "${key}". Supported targets: ${Object.keys(PLATFORMS).join(", ")}.\n` +
      `Build from source with Cargo: https://github.com/diasgarcia/thoth`
  );
  process.exit(1);
}

let binaryPath;
try {
  binaryPath = require.resolve(`${target.pkg}/${target.bin}`);
} catch {
  console.error(
    `thoth: could not find platform binary package "${target.pkg}".\n` +
      `Make sure optional dependencies were not skipped (avoid --no-optional), ` +
      `or reinstall with: npm install -g @diasgarcia/thoth`
  );
  process.exit(1);
}

if (process.platform !== "win32") {
  try {
    fs.accessSync(binaryPath, fs.constants.X_OK);
  } catch {
    try {
      fs.chmodSync(binaryPath, 0o755);
    } catch {
      // Ignore chmod errors on read-only stores (e.g. Nix); spawnSync will report any real failure.
    }
  }
}

const result = spawnSync(binaryPath, process.argv.slice(2), {
  stdio: "inherit",
  windowsHide: false,
});

if (result.error) {
  console.error(
    `thoth: failed to launch binary at ${binaryPath}: ${result.error.message}`
  );
  process.exit(1);
}

if (result.signal) {
  process.kill(process.pid, result.signal);
}

process.exit(result.status ?? 1);
