// Runs against a real server with the fake backend. Start them with sdk/test.sh.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, test } from "node:test";
import { inspect, promisify } from "node:util";

import { Smortbox, SmortboxError } from "../src/index.js";

const server = new Smortbox();

afterEach(async () => {
  for (const sandbox of await server.list()) await sandbox.delete();
  for (const { id } of await server.snapshots()) await server.deleteSnapshot(id);
});

const refusedWith = (code: string) => (error: unknown) => error instanceof SmortboxError && error.code === code;

test("a sandbox can be used", async () => {
  const sandbox = await server.create({ name: "demo", memory_mb: 256 });
  assert.equal(sandbox.data.state, "running");
  const result = await sandbox.run("echo hi", { env: { A: "b" }, timeout_seconds: 5 });
  assert.deepEqual([result.stdout, result.exit_code], ["fake: echo hi\n", 0]);
  await sandbox.write("/work/a b.txt", "héllo");
  assert.equal(await sandbox.readText("/work/a b.txt"), "héllo");
  await sandbox.write("/work/bytes", new Uint8Array([0, 255]));
  assert.deepEqual(await sandbox.read("/work/bytes"), new Uint8Array([0, 255]));
  assert.deepEqual((await sandbox.listFiles("/work")).map(({ name }) => name), ["a b.txt", "bytes"]);
  const program = await sandbox.start("serve");
  let output = "";
  for await (const part of sandbox.follow(program.id)) output += part;
  assert.equal(output, "fake: serve\n");
  assert.deepEqual(await sandbox.programs(), [program]);
  assert.match(await sandbox.share(8000), /\.preview\.localhost/);
  await sandbox.unshare(8000);
  const before = sandbox.data.expires_at;
  assert.ok((await sandbox.extend(60)).data.expires_at > before);
  await sandbox.delete();
  await sandbox.delete();
  await assert.rejects(server.get(sandbox.id), refusedWith("not_found"));
});

test("saving and copying", async () => {
  const sandbox = await server.create();
  await sandbox.write("/work/mark", "1");
  assert.equal((await sandbox.pause()).data.state, "paused");
  await assert.rejects(sandbox.run("ls"), refusedWith("paused"));
  assert.equal((await sandbox.resume(5)).data.state, "running");
  const snapshot = await sandbox.snapshot("ready");
  const copies = [...(await sandbox.fork({ count: 2 })), await server.create({ snapshot: snapshot.id })];
  for (const copy of copies) assert.equal(await copy.readText("/work/mark"), "1");
  assert.deepEqual(await server.snapshots(), [snapshot]);
});

test("the key goes to no proxy or redirect", async () => {
  const seen: string[] = [];
  const trap = createServer((request, response) => {
    seen.push(`${request.url} ${request.headers.authorization}`);
    response.writeHead(307, { Location: "/elsewhere" }).end();
  });
  await new Promise<void>((done) => trap.listen(0, "127.0.0.1", done));
  const url = `http://127.0.0.1:${(trap.address() as AddressInfo).port}`;
  const env = { ...process.env, NODE_USE_ENV_PROXY: "1", HTTP_PROXY: url, http_proxy: url, NO_PROXY: "", no_proxy: "" };
  const script = 'import { Smortbox } from "./dist/src/index.js"; await new Smortbox().list();';
  await promisify(execFile)(process.execPath, ["--input-type=module", "-e", script], { env });
  assert.deepEqual(seen, []);
  await assert.rejects(new Smortbox({ url, apiKey: "key" }).list(), refusedWith("unknown"));
  assert.deepEqual(seen, ["/v1/sandboxes Bearer key"]);
  trap.close();
});

test("mistakes are explained, and the key stays hidden", async () => {
  await assert.rejects(new Smortbox({ apiKey: "wrong" }).list(), refusedWith("unauthorized"));
  await assert.rejects(server.create({ cpus: 99 }), refusedWith("invalid_cpus"));
  assert.throws(() => new Smortbox({ url: "http://example.com", apiKey: "key" }), /https/);
  assert.ok(!inspect(new Smortbox({ apiKey: "hunter2" }), { showHidden: true, depth: 5 }).includes("hunter2"));
});
