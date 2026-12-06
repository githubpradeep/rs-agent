import { readFile } from "node:fs/promises";
import { basename } from "node:path";
import { createInterface } from "node:readline";
import { createKernel } from "unkernel";

const [distro, pythonArchive, ...wheelPaths] = process.argv.slice(2);
const wheels = Object.fromEntries(await Promise.all(
  wheelPaths.map(async path => [basename(path), await readFile(path)]),
));
const vm = await createKernel({
  distro,
  memoryMiB: 768,
  // Do not mount a host directory or configure guest networking.
  mounts: {
    "/inputs": { fs: {
      "python.tar": await readFile(pythonArchive),
      "worker.py": await readFile(new URL("./worker.py", import.meta.url)),
      ...wheels,
    }, readOnly: true },
  },
});
const python = "/opt/python/bin/python3";
const env = {
  PATH: "/opt/python/bin:/usr/bin:/bin",
  PYTHONDONTWRITEBYTECODE: "1",
  PYTHONNOUSERSITE: "1",
  ...(wheelPaths.length ? { PYTHONPATH: "/opt/project-packages" } : {}),
};

async function collect(stream, cap) {
  const chunks = [];
  let size = 0;
  let truncated = false;
  for await (const chunk of stream) {
    const remaining = cap - size;
    if (chunk.length > remaining) truncated = true;
    if (remaining > 0) {
      chunks.push(Buffer.from(chunk.subarray(0, remaining)));
      size += Math.min(remaining, chunk.length);
    }
  }
  return { text: Buffer.concat(chunks).toString("utf8"), truncated };
}

async function run(file, args, { input = "", cwd = "/work", cap = 16000 } = {}) {
  const proc = await vm.spawn(file, args, { pty: false, cwd, env, user: "root" });
  const [stdout, stderr, ended] = await Promise.all([
    collect(proc.stdout, cap),
    collect(proc.stderr, cap),
    proc.ended,
    new Response(input).body.pipeTo(proc.stdin),
  ]);
  return { stdout, stderr, code: ended.type === "exit" ? ended.code : null };
}

async function call({ name, args }) {
  if (name === "bash")
    return { value: await run("/bin/bash", ["-c", args.command]) };
  if (name === "check")
    return { value: await run("/bin/bash", ["-s"], { input: args.script }) };
  const result = await run(python, ["/inputs/worker.py"], {
    input: JSON.stringify({ name, args }),
    cap: 4 * 1024 * 1024,
  });
  if (result.code !== 0 || result.stdout.truncated)
    throw new Error(`guest worker failed (${result.code}): ${result.stderr.text}`);
  return JSON.parse(result.stdout.text);
}

try {
  const setup = await run("/bin/bash", [
    "-ec", "mkdir -p /work /opt; tar -xf /inputs/python.tar -C /opt; /opt/python/bin/python3 --version",
  ], { cwd: "/" });
  if (setup.code !== 0) throw new Error(`guest setup failed: ${setup.stderr.text}`);
  if (wheelPaths.length) {
    const install = await run(python, [
      "-m", "pip", "--isolated", "--disable-pip-version-check", "install",
      "--no-index", "--only-binary=:all:", "--no-cache-dir", "--no-compile",
      "--find-links", "/inputs", "--target", "/opt/project-packages",
      ...Object.keys(wheels).map(name => `/inputs/${name}`),
    ], { cwd: "/opt" });
    if (install.code !== 0) throw new Error(`offline wheel installation failed: ${install.stderr.text}`);
  }
  const files = createInterface({ input: process.stdin, crlfDelay: Infinity });
  process.stdout.write('{"value":null}\n');
  for await (const line of files) {
    try {
      process.stdout.write(JSON.stringify(await call(JSON.parse(line))) + "\n");
    } catch (error) {
      process.stdout.write(JSON.stringify({ error: String(error) }) + "\n");
    }
  }
} catch (error) {
  process.stdout.write(JSON.stringify({ error: String(error) }) + "\n");
} finally {
  vm.stop();
  await vm.exited;
}
