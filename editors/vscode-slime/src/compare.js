"use strict";

const { execFile } = require("node:child_process");

// Keep VS Code and the headless parity runner on the same transport.
exports.compare = (command, base, candidate, fixture) =>
  new Promise((resolve, reject) => {
    execFile(
      command,
      ["diff", base, candidate, "--case", fixture, "--json"],
      { timeout: 60000, maxBuffer: 16 * 1024 * 1024 },
      (err, stdout, stderr) => {
        try {
          const report = JSON.parse(stdout);
          if (
            !report.impact ||
            !report.verdict ||
            (err && ![1, 4].includes(err.code))
          ) {
            throw new Error("No complete Slime change report returned.");
          }
          resolve(report);
        } catch (e) {
          reject(new Error(stderr.trim() || err?.message || e.message));
        }
      },
    );
  });
