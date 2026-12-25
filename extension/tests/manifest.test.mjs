import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import test from "node:test";

const EXPECTED_ICON_SIZES = ["16", "32", "48", "128"];
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

function readJson(relPath) {
  return JSON.parse(readFileSync(new URL(relPath, import.meta.url), "utf8"));
}

function readPngDimensions(fileUrl) {
  const bytes = readFileSync(fileUrl);
  assert.ok(bytes.length >= 24, `PNG file too small: ${fileUrl.pathname}`);
  assert.deepEqual(
    bytes.subarray(0, 8),
    PNG_SIGNATURE,
    `Invalid PNG signature in ${fileUrl.pathname}`,
  );
  assert.equal(
    bytes.subarray(12, 16).toString("ascii"),
    "IHDR",
    `Missing PNG IHDR chunk in ${fileUrl.pathname}`,
  );
  return {
    width: bytes.readUInt32BE(16),
    height: bytes.readUInt32BE(20),
  };
}

function assertValidIconMap(iconMap, label) {
  assert.ok(iconMap && typeof iconMap === "object", `${label} must be an object`);
  assert.deepEqual(
    Object.keys(iconMap).sort((a, b) => Number(a) - Number(b)),
    EXPECTED_ICON_SIZES,
    `${label} must declare 16, 32, 48, and 128 px icons`,
  );

  for (const [size, relPath] of Object.entries(iconMap)) {
    assert.match(relPath, /\.png$/, `${label}[${size}] must reference a PNG file`);
    const fileUrl = new URL(`../${relPath}`, import.meta.url);
    assert.ok(existsSync(fileUrl), `${label}[${size}] file is missing: ${relPath}`);
    const dims = readPngDimensions(fileUrl);
    const expected = Number(size);
    assert.deepEqual(
      dims,
      { width: expected, height: expected },
      `${label}[${size}] (${relPath}) must be ${expected}x${expected}`,
    );
  }
}

test("Chromium and Firefox manifests declare valid on-disk PNG icons", () => {
  for (const manifestFile of ["../manifest.json", "../manifest.firefox.json"]) {
    const manifest = readJson(manifestFile);
    assertValidIconMap(manifest.icons, `${manifestFile} icons`);
    assertValidIconMap(manifest.action?.default_icon, `${manifestFile} action.default_icon`);
  }
});

test("icon.svg remains available for popup DOM usage and Firefox web_accessible_resources", () => {
  const svgUrl = new URL("../icons/icon.svg", import.meta.url);
  assert.ok(existsSync(svgUrl), "extension/icons/icon.svg must exist");

  const popupHtml = readFileSync(new URL("../popup.html", import.meta.url), "utf8");
  assert.ok(popupHtml.includes("icons/icon.svg"), "popup.html should keep using icons/icon.svg");

  const firefoxManifest = readJson("../manifest.firefox.json");
  const webAccessible = firefoxManifest.web_accessible_resources ?? [];
  assert.ok(
    webAccessible.some((entry) => entry.resources?.includes("icons/icon.svg")),
    "manifest.firefox.json must keep icons/icon.svg in web_accessible_resources",
  );
});

test("extension UI scripts route runtime messaging through the shared helper without browser callbacks", () => {
  for (const scriptFile of ["../popup.js", "../block.js"]) {
    const source = readFileSync(new URL(scriptFile, import.meta.url), "utf8");
    assert.match(
      source,
      /from\s+["']\.\/src\/messaging\.js["']/,
      `${scriptFile} must import the shared messaging helper`,
    );
    assert.doesNotMatch(
      source,
      /\.runtime\.sendMessage\s*\(/,
      `${scriptFile} must not call runtime.sendMessage directly`,
    );
  }
});

test("the packages contain every file of the extension's pages", () => {
  const read = (relPath) => readFileSync(new URL(relPath, import.meta.url), "utf8");
  const used = ["popup.html", "block.html"].flatMap((page) => [
    page,
    ...[...read(`../${page}`).matchAll(/(?:href|src)="([^"#:]+)"/g)].map((m) => m[1]),
  ]);
  assert.ok(used.includes("tokens.css") && used.includes("block.js"));

  for (const script of ["package-windows.ps1", "package-extension.ps1"]) {
    const line = read(`../../.github/scripts/${script}`)
      .split("\n")
      .find((l) => /^\s*Copy-Item .*extension\/icons/.test(l));
    const copied = [...line.matchAll(/extension\/([\w.*-]+)/g)].map((m) => m[1]);
    for (const file of used) {
      assert.ok(existsSync(new URL(`../${file}`, import.meta.url)), `${file} is missing`);
      const packed = copied.some((pattern) =>
        pattern.startsWith("*")
          ? !file.includes("/") && file.endsWith(pattern.slice(1))
          : file === pattern || file.startsWith(`${pattern}/`),
      );
      assert.ok(packed, `${script} leaves out ${file}`);
    }
  }
});

test("the Firefox manifest declares the site names that go to the app", () => {
  const { gecko } = readJson("../manifest.firefox.json").browser_specific_settings;
  assert.deepEqual(gecko.data_collection_permissions, { required: ["browsingActivity"] });
  // Firefox asks the user about it from 140 on, and from 142 on Android.
  assert.ok(Number.parseInt(gecko.strict_min_version, 10) >= 142);
});
