// Regenerates `lucide/*.svg` from an installed `lucide` npm package.
//
//   node generate.mjs /path/to/node_modules/lucide
//
// The icon list is the set of files already in `lucide/` — the names in the
// `include_bytes!` table in `src/library/shell_icons.rs`. Adding an icon means
// adding its file here once (copy it from the package, or add the name below and
// run this); upgrading Lucide means re-running this against the new package.
//
// The output is Lucide's own geometry with Lucide's standard root attributes, so
// the only thing this script decides is the wrapper, not the drawing.

import { readFileSync, readdirSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, "lucide");
const pkg = process.argv[2];
if (!pkg) {
  console.error("usage: node generate.mjs /path/to/node_modules/lucide");
  process.exit(2);
}

const root =
  '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" ' +
  'viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" ' +
  'stroke-linecap="round" stroke-linejoin="round">';

mkdirSync(out, { recursive: true });
for (const file of readdirSync(out).filter((name) => name.endsWith(".svg"))) {
  const name = file.replace(/\.svg$/, "");
  const source = readFileSync(join(pkg, "dist/esm/icons", `${name}.mjs`), "utf8");
  const array = source.match(/const \w+ = ([\s\S]*?);\n\nexport/);
  if (!array) throw new Error(`no icon array in ${name}.mjs`);
  // The package ships an array literal, not JSON: its attribute keys are bare.
  const elements = new Function(`return ${array[1]}`)();
  const body = elements
    .map(([tag, attrs]) => {
      const a = Object.entries(attrs).map(([k, v]) => `${k}="${v}"`).join(" ");
      return `  <${tag} ${a} />`;
    })
    .join("\n");
  writeFileSync(join(out, file), `${root}\n${body}\n</svg>\n`);
  console.log(name);
}
