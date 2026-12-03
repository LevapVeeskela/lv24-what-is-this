// Staging belongs exclusively to the NSIS bundler, never a Cargo build.
// The ordinary Tauri config must not copy resources into target/debug:
// Tauri would overwrite Cargo's identically named executable targets.
import { copyFileSync, mkdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const desktopDir = join(dirname(fileURLToPath(import.meta.url)), "..");
const releaseDir = join(desktopDir, "..", "..", "target", "release");
const destDir = join(desktopDir, "src-tauri", "resources");
const FILES = [
  ["what-is-this.exe", "what-is-this.exe"],
  ["what-is-this-mcp.exe", "what-is-this-mcp.exe"],
  ["wit-update-helper.exe", "wit-update-helper.exe"],
  ["wit-menu-open.exe", "wit-menu-open.exe"],
  ["wit_menu.dll", "WhatIsThis.Menu.dll"],
];

function readConfig(name) {
  return JSON.parse(readFileSync(join(desktopDir, "src-tauri", name), "utf8"));
}

function checkConfig() {
  const base = readConfig("tauri.conf.json");
  const overlay = readConfig("tauri.bundle.conf.json");
  const payload = Object.fromEntries(FILES.map(([, dest]) => ["resources/" + dest, dest]));
  const resources = overlay.bundle?.resources ?? {};
  if (base.bundle?.active !== false || overlay.bundle?.active !== true ||
      overlay.build?.beforeBundleCommand !== "pnpm bundle:resources") {
    throw Error("Bundle must be explicit and run strict staging");
  }
  if (Object.entries(base.bundle?.resources ?? {}).some(([from, to]) =>
      from.startsWith("resources/") || /\.(exe|dll)$/i.test(to))) {
    throw Error("Cargo resource map must not include executable payloads");
  }
  if (Object.keys(resources).length !== FILES.length ||
      Object.entries(payload).some(([from, to]) => resources[from] !== to)) {
    throw Error("NSIS payload mapping differs from staged release files");
  }
  console.log("resource config check passed (Cargo/NSIS payloads isolated)");
}

function readPe(path) {
  const data = readFileSync(path);
  if (data.length < 64 || data.readUInt16LE(0) !== 0x5a4d) throw Error("Not a PE: " + path);
  const offset = data.readUInt32LE(0x3c);
  if (offset < 64 || offset + 6 > data.length || data.readUInt32LE(offset) !== 0x00004550 ||
      data.readUInt16LE(offset + 4) !== 0x8664) throw Error("Not a Windows x64 PE: " + path);
  return data;
}

function stage() {
  // Validate the entire source set before touching staging.
  for (const [src] of FILES) readPe(join(releaseDir, src));
  mkdirSync(destDir, { recursive: true });
  for (const [src, dest] of FILES) {
    copyFileSync(join(releaseDir, src), join(destDir, dest));
    console.log("staged " + dest);
  }
}

checkConfig();
if (!process.argv.includes("--check-config")) stage();
