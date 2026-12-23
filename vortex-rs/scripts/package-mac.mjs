// Builds "Vortex RS.app" for this Mac: target/package/Vortex RS.app. The website's
// "Mod manager download" buttons (nxm:// links) can only open an app, not a
// program started with cargo.
//
//   node scripts/package-mac.mjs [--profile <cargo profile>]
//
// The profile is "release" when left out. The app is signed ad hoc: it runs on
// the Mac it was built on, and is not meant to be given to others.

import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

if (process.platform !== "darwin") {
  console.error("The Mac app can only be built on a Mac.");
  process.exit(1);
}

const { values: options } = parseArgs({ options: { profile: { type: "string", default: "release" } } });
const root = dirname(dirname(fileURLToPath(import.meta.url)));
const run = (program, args, stdio = "inherit") =>
  execFileSync(program, args, { cwd: root, stdio, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });

run("cargo", ["build", "--locked", "--profile", options.profile, "-p", "vortex-app"]);
const metadata = JSON.parse(
  run("cargo", ["metadata", "--no-deps", "--format-version", "1", "--locked"], ["ignore", "pipe", "inherit"]),
);
const version = metadata.packages.find((p) => p.name === "vortex-app").version;
// Cargo puts the "dev" profile into "debug".
const built = join(metadata.target_directory, options.profile === "dev" ? "debug" : options.profile, "vortex-rs");

const out = join(metadata.target_directory, "package");
mkdirSync(out, { recursive: true });
const work = mkdtempSync(join(out, "tmp-"));
try {
  const bundle = join(work, "Vortex RS.app");
  const contents = join(bundle, "Contents");
  mkdirSync(join(contents, "MacOS"), { recursive: true });
  mkdirSync(join(contents, "Resources"));
  copyFileSync(built, join(contents, "MacOS", "vortex-rs"));
  run("sips", [
    "-s", "format", "icns",
    join(root, "assets", "vortex-rs-256.png"),
    "--out", join(contents, "Resources", "vortex-rs.icns"),
  ], "ignore");
  writeFileSync(
    join(contents, "Info.plist"),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>vortex-rs</string>
  <key>CFBundleName</key><string>Vortex RS</string>
  <key>CFBundleDisplayName</key><string>Vortex RS</string>
  <key>CFBundleExecutable</key><string>vortex-rs</string>
  <key>CFBundleIconFile</key><string>vortex-rs</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>Nexus Mods links</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>CFBundleURLSchemes</key><array><string>nxm</string></array>
    </dict>
  </array>
</dict>
</plist>
`,
  );
  run("plutil", ["-lint", join(contents, "Info.plist")]);
  run("codesign", ["--force", "--sign", "-", bundle]);
  run("codesign", ["--verify", "--strict", bundle]);

  const target = join(out, "Vortex RS.app");
  rmSync(target, { recursive: true, force: true });
  renameSync(bundle, target);
  console.log(target);
} finally {
  rmSync(work, { recursive: true, force: true });
}
