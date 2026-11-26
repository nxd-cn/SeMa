import fs from "node:fs";

const file = process.argv[2];
if (!file) {
  console.error("usage: node scripts/validate-catalog.mjs <catalog.json>");
  process.exit(1);
}

const raw = fs.readFileSync(file, "utf8");
if (Buffer.byteLength(raw) > 512 * 1024) {
  console.error("catalog is too large (max 512 KB)");
  process.exit(1);
}

const catalog = JSON.parse(raw);
if (!Number.isInteger(catalog.version) || catalog.version <= 0) {
  console.error("version must be a positive integer");
  process.exit(1);
}
if (!Array.isArray(catalog.clis) || catalog.clis.length === 0) {
  console.error("clis must be a non-empty array");
  process.exit(1);
}
if (catalog.clis.length > 200) {
  console.error("too many clis (max 200)");
  process.exit(1);
}

const ids = new Set();
const safeId = /^[A-Za-z0-9._-]{1,64}$/;
const unsafe = /[;|&$`<>"'\n\r]/;

for (const cli of catalog.clis) {
  if (!safeId.test(cli.id || "")) {
    console.error(`invalid id: ${cli.id}`);
    process.exit(1);
  }
  if (ids.has(cli.id)) {
    console.error(`duplicate id: ${cli.id}`);
    process.exit(1);
  }
  ids.add(cli.id);
  if (!cli.label || !String(cli.label).trim()) {
    console.error(`empty label for ${cli.id}`);
    process.exit(1);
  }
  const commands = [
    ...(cli.bin?.command ? [cli.bin.command] : []),
    ...(Array.isArray(cli.bin?.candidates) ? cli.bin.candidates : []),
  ];
  if (!commands.length) {
    console.error(`no bin candidates for ${cli.id}`);
    process.exit(1);
  }
  for (const command of commands) {
    if (unsafe.test(command) || /\s/.test(command)) {
      console.error(`unsafe command for ${cli.id}: ${command}`);
      process.exit(1);
    }
  }
  const args = [
    ...(cli.bin?.args || []),
    ...(cli.trustArgs || []),
    ...(cli.resume?.continueArgs || []),
    ...(cli.resume?.idArgs || []),
  ];
  for (const arg of args) {
    if (unsafe.test(arg)) {
      console.error(`unsafe arg for ${cli.id}: ${arg}`);
      process.exit(1);
    }
  }
  if (cli.sessions?.root) {
    if (cli.sessions.root.includes("..")) {
      console.error(`unsafe sessions.root for ${cli.id}`);
      process.exit(1);
    }
    if (!cli.sessions.root.startsWith("{home}")) {
      console.error(`remote sessions.root must start with {home} for ${cli.id}`);
      process.exit(1);
    }
  }
}

console.log(`catalog ok: ${catalog.clis.length} CLIs, version ${catalog.version}`);
