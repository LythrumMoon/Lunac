"use strict";

/**
 * electron-builder afterPack hook: apply the Lunac icon + VERSIONINFO to the
 * packaged Windows executable without code signing or online tool downloads.
 */

const path = require("node:path");
const { patchWindowsExecutable } = require("./win-resources");

exports.default = async function afterPack(context) {
  if (context.electronPlatformName !== "win32") {
    return;
  }
  const exeName = `${context.packager.appInfo.productFilename}.exe`;
  const executable = path.join(context.appOutDir, exeName);
  const icon = path.join(context.packager.projectDir, "build", "icon.ico");
  const result = patchWindowsExecutable(executable, icon, {
    version: context.packager.appInfo.version,
    FileDescription: "Lunac",
    ProductName: "Lunac",
    OriginalFilename: "Lunac.exe",
  });
  console.log(
    `  patched ${exeName}: icon group (${result.iconCount} sizes) + VERSIONINFO ${result.version}`,
  );
};
