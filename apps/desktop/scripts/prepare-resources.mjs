// Stages release binaries for `tauri build` (NSIS bundle resources).
//
// Copies `target/release/{what-is-this.exe,what-is-this-mcp.exe,
// wit-update-helper.exe,wit-menu-open.exe,wit_menu.dll}` into
// `src-tauri/resources/` (renaming the DLL to `WhatIsThis.Menu.dll`). The
// detached `wit-update-helper.exe` is the Windows locked-file retry helper the
// updater spawns from the install dir. The windowed `wit-menu-open.exe`
// launcher is the registry-fallback command target, so the shipped layout
// never flashes a console. Fails loudly when a binary is missing so a bundle
// can never silently ship the empty placeholders that `build.rs` leaves for
// clean-clone `cargo test`/`cargo build` runs.
//
// `--check-config` (for CI, no binaries needed): verifies every
// `resources/*` entry in `tauri.conf.json` maps to a file this script
// stages, and every staged file is referenced by the bundle, so
// config/script drift fails fast.

import { copyFileSync, existsSync, mkdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const desktopDir = join(here, "..");
const releaseDir = join(desktopDir, "..", "..", "target", "release");
const destDir = join(desktopDir, "src-tauri", "resources");

/** [release file, staged file] */
const FILES = [
  ["what-is-this.exe", "what-is-this.exe"],
  ["what-is-this-mcp.exe", "what-is-this-mcp.exe"],
  ["wit-update-helper.exe", "wit-update-helper.exe"],
  ["wit-menu-open.exe", "wit-menu-open.exe"],
  ["wit_menu.dll", "WhatIsThis.Menu.dll"],
];

function stagedNames() {
  return new Map(FILES.map(([src, dest]) => [`resources/${dest}`, src]));
}

function checkConfig() {
  const conf = JSON.parse(
    readFileSync(join(desktopDir, "src-tauri", "tauri.conf.json"), "utf8"),
  );
  const resources = conf?.bundle?.resources ?? {};
  const known = stagedNames();
  let bad = 0;
  for (const from of Object.keys(resources)) {
    if (!from.startsWith("resources/")) {
      continue;
    }
    if (!known.has(from)) {
      console.error(`resource not staged by prepare-resources.mjs: ${from}`);
      bad += 1;
    } else if (!existsSync(join(releaseDir, known.get(from)))) {
      console.log(`ok (config): ${from} — release binary absent, placeholder applies`);
    } else {
      console.log(`ok (config): ${from}`);
    }
  }
  // Reverse drift: a staged payload that is not bundled would build fine but
  // silently stay out of the installer (e.g. the windowed menu launcher).
  for (const [src, dest] of FILES) {
    const key = `resources/${dest}`;
    if (!Object.hasOwn(resources, key)) {
      console.error(`staged file is not in tauri.conf.json bundle.resources: ${key} (${src})`);
      bad += 1;
    }
  }
  if (bad > 0) {
    process.exit(1);
  }
  console.log("resource config check passed");
}

function stage() {
  const missing = [];
  for (const [src] of FILES) {
    if (!existsSync(join(releaseDir, src))) {
      missing.push(src);
    }
  }
  if (missing.length > 0) {
    console.error("missing release binaries for the bundle:");
    for (const name of missing) {
      console.error(`  target/release/${name}`);
    }
    console.error("build them first: cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update");
    process.exit(1);
  }
  mkdirSync(destDir, { recursive: true });
  for (const [src, dest] of FILES) {
    copyFileSync(join(releaseDir, src), join(destDir, dest));
    console.log(`staged ${dest}`);
  }
}

if (process.argv.includes("--check-config")) {
  checkConfig();
} else {
  stage();
}
