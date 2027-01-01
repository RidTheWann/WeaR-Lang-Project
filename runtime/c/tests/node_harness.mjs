// Runs a wasm test program with the real loader: node node_harness.mjs file.wasm [args...]
import { instantiate } from "../../js/wasm_loader.js";
import { pathToFileURL } from "node:url";

const [file, ...args] = process.argv.slice(2);
const app = await instantiate(pathToFileURL(file), { args });
app.run();
