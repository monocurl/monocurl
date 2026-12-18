// bundles the server and its tests with esbuild, stamping the package version into the code
import { readFileSync } from "node:fs";
import { build } from "esbuild";

const { version } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

const common = {
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node20",
  loader: { ".md": "text", ".mcs": "text", ".mcl": "text" },
  define: { __PACKAGE_VERSION__: JSON.stringify(version) },
  // the sdk bundles cjs helpers that call require
  banner: { js: "import { createRequire } from 'node:module'; const require = createRequire(import.meta.url);" },
};

await build({ ...common, entryPoints: ["src/index.ts"], outfile: "dist/index.js" });
for (const test of ["resources", "server", "tools"]) {
  await build({ ...common, entryPoints: [`src/${test}.test.ts`], outfile: `dist/${test}.test.js` });
}
