#!/usr/bin/env node
// Runs the Lifeboat binary that ships in this package. Standard input and output
// pass straight through, so `npx -y lifeboat-cli mcp` works as an MCP server.
"use strict";

const { spawn } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const arches = { x64: "x64", arm64: "arm64" };

if (process.platform !== "linux" || !arches[process.arch]) {
  process.stderr.write(
    `lifeboat: only Linux on x86-64 or ARM64 is supported (this is ${process.platform} ${process.arch})\n`,
  );
  process.exit(64);
}

const binary = path.join(__dirname, "..", "native", arches[process.arch], "lifeboat");
try {
  fs.accessSync(binary, fs.constants.X_OK);
} catch {
  // Some package managers drop the executable bit; restore it where allowed.
  try {
    fs.chmodSync(binary, 0o755);
  } catch (error) {
    process.stderr.write(`lifeboat: cannot run ${binary}: ${error.message}\n`);
    process.exit(70);
  }
}

const child = spawn(binary, process.argv.slice(2), { stdio: "inherit" });

// Pass interruptions on, so that a cancelled rehearsal cleans up after itself.
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => {
    if (child.exitCode === null) child.kill(signal);
  });
}

child.on("error", (error) => {
  process.stderr.write(`lifeboat: cannot start ${binary}: ${error.message}\n`);
  process.exit(70);
});

child.on("exit", (code, signal) => {
  if (signal) {
    process.removeAllListeners(signal);
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 70 : code);
});
