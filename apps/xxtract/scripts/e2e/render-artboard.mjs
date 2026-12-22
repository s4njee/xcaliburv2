#!/usr/bin/env node
// Flatten a checked-in design canvas into offline, static HTML for screenshot checks.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const [input, output, option] = process.argv.slice(2);
if (!input || !output || (option && option !== "--native-main-frame")) {
  console.error("Usage: node scripts/e2e/render-artboard.mjs input.dc.html output.html [--native-main-frame]");
  process.exit(2);
}

const design = dirname(resolve(input));
const root = fileURLToPath(new URL("../../", import.meta.url));
const read = (file) => readFileSync(resolve(design, file), "utf8");
const fonts = [
  ["IBM Plex Sans", 400, "IBMPlexSans-Regular.ttf"],
  ["IBM Plex Sans", 500, "IBMPlexSans-Medium.ttf"],
  ["IBM Plex Sans", 600, "IBMPlexSans-SemiBold.ttf"],
  ["IBM Plex Mono", 400, "IBMPlexMono-Regular.ttf"],
  ["IBM Plex Mono", 500, "IBMPlexMono-Medium.ttf"],
].map(([family, weight, filename]) =>
  '@font-face {font-family:"' + family + '";font-weight:' + weight +
  ';src:url(data:font/ttf;base64,' + readFileSync(resolve(root, "../../crates/gui/blackbird/assets/fonts", filename)).toString("base64") +
  ') format("truetype");}'
).join("\n");

const host = readFileSync(new URL("./static-canvas.js", import.meta.url), "utf8");
const normalize = option === "--native-main-frame";
const html = readFileSync(input, "utf8")
  .replace(/<script\s+src="[^"]*"><\/script>/g, "")
  .replace(/<link\s+[^>]*https:\/\/fonts\.googleapis\.com[^>]*>/g, "")
  .replace(/<link rel="stylesheet" href="(theme\/[^"]+)">/g, (_, file) => "<style>" + read(file) + "</style>")
  .replace("<html lang=\"en\">", '<html lang="en" data-native-main-frame="' + normalize + '">')
  .replace("</head>", "<style>" + fonts + "</style></head>")
  .replace("</body>", "<script>" + host + "\n" + read("theme/bundle.js") + "\nmountStaticCanvas();\n</script></body>");
writeFileSync(output, html);
