// A stand-in for AWS Lambda MicroVMs, which `cargo xtask dev --microvms`
// runs and points a host of the `lambda` driver at (`[lambda] endpoint` in
// its host.toml, docs/development.md): the microVMs API, and each
// microVM's endpoint, with `fctl-agent microvm-serve` on this machine as
// the microVM. Its account has one image, fctl-sandbox, which the dev
// runner's settings name.
//
//   node standin.mjs --agent PATH [--claude PATH] [--port 8792] [--state DIR]
//                    [--lifetime SECONDS]
//
// --agent is the fctl-agent the image has (target/debug/fctl-agent), and
// --claude its Claude Code (fake-claude, in the dev stack);
// --state keeps the microVMs' homes and a log; --lifetime ends microVMs
// sooner than Lambda's 8 hours, to see what the host does then.

import { createStandin, IMAGE_ARN } from "./lib/server.mjs";

const args = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};
const port = Number(opt("--port", "8792"));
const agent = opt("--agent");
if (!agent) {
  console.error("[lambda] --agent is missing: the stand-in's microVMs run fctl-agent microvm-serve");
  process.exit(2);
}
const lifetime = opt("--lifetime") ? Number(opt("--lifetime")) : undefined;
const { server, close } = createStandin({
  agent,
  claude: opt("--claude"),
  state: opt("--state", ".fctl-dev/lambda"),
  lifetime,
});
server.listen(port, "127.0.0.1", () => {
  console.log(`[lambda] Lambda MicroVMs stand-in at http://127.0.0.1:${port}: one image, ${IMAGE_ARN}`);
});
for (const signal of ["SIGINT", "SIGTERM"]) {
  process.on(signal, () => {
    close();
    process.exit(0);
  });
}
