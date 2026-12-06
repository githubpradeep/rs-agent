import { createHash } from "node:crypto";
import { mkdir, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { gunzipSync } from "node:zlib";
import { fetchDistro } from "unkernel";

if (process.argv.length !== 3) {
  console.error("Usage: node swarm/prepare.mjs NEW_RUNTIME_DIRECTORY");
  process.exit(2);
}
const runtime = resolve(process.argv[2]);
await mkdir(runtime);
const distro = await fetchDistro("debian", { cacheDir: runtime });
const url = "https://github.com/astral-sh/python-build-standalone/releases/download/20251120/cpython-3.12.12%2B20251120-aarch64-unknown-linux-gnu-install_only_stripped.tar.gz";
const digest = "4c4594cb38ddf6769f11f86818a4c6617652f4994e5a962eb4f8cf0ec977a1be";
const response = await fetch(url, { signal: AbortSignal.timeout(120_000) });
if (!response.ok) throw new Error(`Python download failed: HTTP ${response.status}`);
const compressed = Buffer.from(await response.arrayBuffer());
if (createHash("sha256").update(compressed).digest("hex") !== digest)
  throw new Error("Python archive checksum mismatch");
const python = resolve(runtime, "python.tar");
// Decompress on the host so each guest only has to unpack a plain tar.
await writeFile(python, gunzipSync(compressed, { maxOutputLength: 256 * 1024 * 1024 }), { flag: "wx" });
console.log(`Debian image: ${distro}\nPython tar: ${python}`);
