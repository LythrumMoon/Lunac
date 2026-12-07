"use strict";

/**
 * Offline Windows PE resource patcher for the packaged Lunac executable.
 *
 * electron-builder is configured with signAndEditExecutable: false so a build
 * never tries to download winCodeSign / rcedit. This module embeds the real
 * build/icon.ico and the VERSIONINFO strings Task Manager reads (process name
 * and icon) with resedit, which ships in app-electron/node_modules.
 */

const fs = require("node:fs");
const path = require("node:path");
const PELib = require("pe-library");
const ResEdit = require("resedit");

const ICON_GROUP_ID = 1;
const ICON_LANGUAGE = 1033;
const VERSION_LANGUAGE = { lang: 1033, codepage: 1200 };

const DEFAULT_INFO = {
  FileDescription: "Lunac",
  ProductName: "Lunac",
  OriginalFilename: "Lunac.exe",
  InternalName: "Lunac",
  CompanyName: "Lunac",
  LegalCopyright: "Copyright (C) Lunac",
};

function normalizeVersion(version) {
  const parts = String(version || "0.0.0")
    .split(/[^0-9]+/)
    .filter(Boolean)
    .slice(0, 4)
    .map((part) => Math.max(0, Math.min(65535, Number(part) || 0)));
  while (parts.length < 4) {
    parts.push(0);
  }
  return parts;
}

/**
 * Embed the icon and VERSIONINFO into a Windows executable.
 *
 * @param {string} executablePath
 * @param {string} iconPath
 * @param {{version?: string} & Record<string, string>} [options]
 * @returns {{ iconCount: number; version: string; info: Record<string, string> }}
 */
function patchWindowsExecutable(executablePath, iconPath, options = {}) {
  const source = path.resolve(executablePath);
  const icon = path.resolve(iconPath);
  if (!fs.existsSync(source)) {
    throw new Error(`executable not found: ${source}`);
  }
  if (!fs.existsSync(icon)) {
    throw new Error(`icon not found: ${icon}`);
  }

  const version = String(options.version || "0.0.0");
  const [major, minor, micro, revision] = normalizeVersion(version);
  const info = { ...DEFAULT_INFO, ...options };
  delete info.version;

  const exe = PELib.NtExecutable.from(fs.readFileSync(source), { ignoreCert: true });
  const resources = PELib.NtExecutableResource.from(exe);

  const iconFile = ResEdit.Data.IconFile.from(fs.readFileSync(icon));
  ResEdit.Resource.IconGroupEntry.replaceIconsForResource(
    resources.entries,
    ICON_GROUP_ID,
    ICON_LANGUAGE,
    iconFile.icons.map((item) => item.data),
  );

  const versions = ResEdit.Resource.VersionInfo.fromEntries(resources.entries);
  if (versions.length === 0) {
    throw new Error(`${source}: no VERSIONINFO resource to update`);
  }
  const versionInfo = versions[0];
  versionInfo.setFileVersion(major, minor, micro, revision, VERSION_LANGUAGE.lang);
  versionInfo.setProductVersion(major, minor, micro, revision, VERSION_LANGUAGE.lang);
  versionInfo.setStringValues(VERSION_LANGUAGE, info);
  versionInfo.outputToResourceEntries(resources.entries);

  resources.outputResource(exe);
  fs.writeFileSync(source, Buffer.from(exe.generate()));

  return { iconCount: iconFile.icons.length, version, info };
}

module.exports = { DEFAULT_INFO, patchWindowsExecutable };
