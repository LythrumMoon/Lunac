"use strict";

/**
 * CLI wrapper used by scripts/build-release-v3.ps1 to patch win-unpacked.
 *
 * Usage:
 *   node scripts/patch-win-exe.js --exe <path> --icon <path> [--version 2.0.0]
 *       [--file-description Lunac] [--product-name Lunac]
 *       [--original-filename Lunac.exe]
 */

const { patchWindowsExecutable } = require("./win-resources");

function readArg(name, fallback) {
  const index = process.argv.indexOf(`--${name}`);
  if (index === -1 || index + 1 >= process.argv.length) {
    return fallback;
  }
  return process.argv[index + 1];
}

const executable = readArg("exe");
const icon = readArg("icon");
if (!executable || !icon) {
  console.error("usage: node scripts/patch-win-exe.js --exe <path> --icon <path> [--version x.y.z]");
  process.exit(2);
}

const result = patchWindowsExecutable(executable, icon, {
  version: readArg("version", "0.0.0"),
  FileDescription: readArg("file-description", "Lunac"),
  ProductName: readArg("product-name", "Lunac"),
  OriginalFilename: readArg("original-filename", "Lunac.exe"),
});
console.log(
  `patched ${executable}: ${result.iconCount} icon sizes, ${result.version}, ` +
    `${result.info.FileDescription} / ${result.info.ProductName}`,
);
