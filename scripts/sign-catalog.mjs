import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const file = process.argv[2];
if (!file) {
  console.error("usage: CATALOG_SIGNING_KEY=<base64-seed> node scripts/sign-catalog.mjs <catalog.json>");
  process.exit(1);
}

const seedB64 = (process.env.CATALOG_SIGNING_KEY || "").trim();
if (!seedB64) {
  console.error("CATALOG_SIGNING_KEY is required");
  process.exit(1);
}

const seed = Buffer.from(seedB64, "base64");
if (seed.length !== 32) {
  console.error(`CATALOG_SIGNING_KEY must decode to 32 bytes, got ${seed.length}`);
  process.exit(1);
}

const pkcs8Prefix = Buffer.from("302e020100300506032b657004220420", "hex");
const key = crypto.createPrivateKey({
  key: Buffer.concat([pkcs8Prefix, seed]),
  format: "der",
  type: "pkcs8",
});

const data = fs.readFileSync(file);
const signature = crypto.sign(null, data, key);
const sigFile = `${file}.sig`;
fs.writeFileSync(sigFile, `${signature.toString("base64")}\n`);

const publicKeyRaw = crypto
  .createPublicKey(key)
  .export({ format: "der", type: "spki" })
  .subarray(-32)
  .toString("base64");
console.log(`signed ${path.basename(file)} -> ${path.basename(sigFile)}`);
console.log(`public key: ${publicKeyRaw}`);
