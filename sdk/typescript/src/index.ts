/**
 * TypeScript client for smortbox, self-hosted sandboxes for AI agents.
 *
 *     import { Smortbox } from "smortbox";
 *
 *     const sandbox = await new Smortbox().create({ name: "demo" });
 *     console.log((await sandbox.run("python3 -c 'print(6 * 7)'")).stdout);
 *     await sandbox.delete();
 *
 * It has no dependencies. Settings come from SMORTBOX_URL and SMORTBOX_API_KEY. Don't use it in a browser,
 * because the key gives access to everything.
 */

import http, { type IncomingMessage } from "node:http";
import https from "node:https";

import { SmortboxError } from "./errors.js";
export { SmortboxError };

/** Longer than any command can take. */
const TIMEOUT_MS = 660_000;

export interface SandboxData {
  id: string;
  name: string;
  state: "starting" | "running" | "pausing" | "paused" | "stopping" | "failed";
  /** Why it failed. */
  reason: string;
  created_at: string;
  /** When its time is up. Empty means never. */
  expires_at: string;
  image: string;
  cpus: number;
  memory_mb: number;
  internet: boolean;
  allow_hosts: string[];
  secrets: { host: string; header: string }[];
  /** Whether it's paused instead of deleted when its time is up. */
  pause_on_timeout: boolean;
}

/** Everything that is left out gets the server's default. A snapshot decides the image, size and internet access. */
export interface CreateOptions {
  name?: string;
  image?: string;
  cpus?: number;
  memory_mb?: number;
  timeout_minutes?: number;
  /** Pauses it instead of deleting it when its time is up. */
  pause_on_timeout?: boolean;
  internet?: boolean;
  snapshot?: string;
  /** Turns internet access off, except for these hosts. */
  allow_hosts?: string[];
  /** Headers that are added to requests for a host, outside the sandbox. */
  secrets?: { host: string; header: string; value: string }[];
}

export interface CommandOptions {
  env?: Record<string, string>;
  cwd?: string;
}

export interface Result {
  stdout: string;
  stderr: string;
  /** `null` if the command was killed. */
  exit_code: number | null;
  timed_out: boolean;
  truncated: boolean;
}

export interface Program {
  id: number;
  command: string;
  running: boolean;
  exit_code: number | null;
}

/** Part of a program's output. Ask for `next_offset` next. */
export interface Output extends Program {
  output: string;
  offset: number;
  next_offset: number;
}

export interface FileEntry {
  name: string;
  is_dir: boolean;
  bytes: number;
}

export interface GuestTelemetry {
  reachable: boolean;
  load_1m?: number | undefined;
  load_5m?: number | undefined;
  load_15m?: number | undefined;
  mem_total_mb?: number | undefined;
  mem_available_mb?: number | undefined;
}

export interface SandboxStats {
  id: string;
  name: string;
  state: SandboxData["state"] | string;
  image: string;
  cpus: number;
  memory_mb: number;
  disk_mb: number;
  internet: boolean;
  uptime_seconds: number;
  expires_in_seconds: number | null;
  auto_suspend_seconds: number;
  ports_count: number;
  allow_hosts_count: number;
  secrets_count: number;
  created_at: string;
  expires_at: string;
  processes_count?: number | undefined;
  guest?: GuestTelemetry | undefined;
  [key: string]: unknown;
}

export interface ArchiveUploadFile {
  path: string;
  content_base64?: string | undefined;
  content?: string | Uint8Array | undefined;
}

export type ArchiveUploadInput =
  | Uint8Array
  | ArchiveUploadFile[]
  | { files: ArchiveUploadFile[] }
  | Record<string, string | Uint8Array>;

export interface ArchiveUploadOptions {
  path?: string | undefined;
}

export interface ArchiveUploadResult {
  path: string;
  files_written: number;
  bytes_written: number;
  paths: string[];
}

export type ArchiveFormat = "tar" | "json";

export interface ArchiveDownloadOptions {
  path?: string | undefined;
  format?: ArchiveFormat | undefined;
}

export interface ArchiveFileEntry {
  path: string;
  size: number;
  content_base64: string;
}

export interface ArchiveDownloadJson {
  path: string;
  files: ArchiveFileEntry[];
}

export interface Snapshot {
  id: string;
  name: string;
  created_at: string;
  image: string;
  cpus: number;
  memory_mb: number;
  internet: boolean;
  allow_hosts: string[];
}

export interface ServerInfo {
  images: string[];
  limits: { max_sandboxes: number; cpus: number; memory_mb: number; min_free_memory_mb: number; max_saved: number };
  used: { sandboxes: number; cpus: number; memory_mb: number; saved: number };
  can_save: boolean;
  can_filter: boolean;
}

export interface Connection {
  url?: string;
  apiKey?: string;
}

export type BrowserOutputKind = "screenshot" | "markdown" | "html" | "text" | "data";
export type BrowserWaitUntil =
  | "settled"
  | "settled-virtual"
  | "load"
  | "domcontentloaded"
  | "networkidle"
  | "networkidle0"
  | "networkidle2";
export type BrowserFormat = "png" | "jpeg" | "jpg" | "json" | "csv";
export type BrowserAction = Record<string, unknown>;

export interface BrowserJobOptions {
  url?: string | undefined;
  html?: string | undefined;
  sandbox_id?: string | undefined;
  session?: string | undefined;
  width?: number | undefined;
  height?: number | undefined;
  full_page?: boolean | undefined;
  selector?: string | undefined;
  script?: string | undefined;
  spec?: unknown;
  actions?: BrowserAction[] | undefined;
  outputs?: string[] | undefined;
  wait_until?: BrowserWaitUntil | string | undefined;
  wait_for?: string | undefined;
  timeout_ms?: number | undefined;
  format?: BrowserFormat | string | undefined;
  dark?: boolean | undefined;
  paper?: string | undefined;
  landscape?: boolean | undefined;
  main_only?: boolean | undefined;
  json?: boolean | undefined;
  json_envelope?: boolean | undefined;
  extra?: Record<string, unknown> | undefined;
}

export interface BrowserStartOptions {
  modes?: string[] | undefined;
}

export interface BrowserStatus {
  running?: boolean | undefined;
  healthy?: boolean | undefined;
  modes?: string[] | undefined;
  cdp_port?: number | undefined;
  api_port?: number | undefined;
  version?: string | undefined;
  [key: string]: unknown;
}

const BINARY_BROWSER_OPS = new Set(["screenshot", "pdf"]);
const BROWSER_JOB_KEYS = new Set([
  "url",
  "html",
  "sandbox_id",
  "session",
  "width",
  "height",
  "full_page",
  "selector",
  "script",
  "spec",
  "actions",
  "outputs",
  "wait_until",
  "wait_for",
  "timeout_ms",
  "format",
  "dark",
  "paper",
  "landscape",
  "main_only",
  "json",
  "json_envelope",
  "extra",
]);

function normalizeBrowserJob(
  options: BrowserJobOptions = {},
): { payload: Record<string, unknown>; wantJson: boolean } {
  const { extra, json_envelope, json, ...rest } = options;
  const payload: Record<string, unknown> = extra ? { ...extra } : {};
  for (const [key, value] of Object.entries(rest)) {
    if (value !== undefined) payload[key] = value;
  }
  const effectiveJson = json_envelope ?? json;
  if (effectiveJson !== undefined) {
    payload["json"] = effectiveJson;
  }
  const wantJson = Boolean(effectiveJson || payload["json"]);
  return { payload, wantJson };
}

function decodeBrowserPayload(
  op: string,
  raw: Uint8Array,
  contentType: string,
  wantJson: boolean,
): unknown {
  if (BINARY_BROWSER_OPS.has(op) && !wantJson) {
    return raw;
  }
  if (raw.byteLength === 0) return {};
  const mediaType = (contentType.split(";", 1)[0] ?? "").trim().toLowerCase();
  const text = new TextDecoder().decode(raw);
  if (mediaType === "application/json" || mediaType.endsWith("+json")) {
    return JSON.parse(text) as unknown;
  }
  if (mediaType.startsWith("text/")) {
    return text;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

function isBrowserOptionsEnvelope(obj: Record<string, unknown>): boolean {
  if (!("spec" in obj)) return false;
  if ("url" in obj || "html" in obj || "sandbox_id" in obj || "session" in obj) return true;
  const keys = Object.keys(obj);
  return keys.length > 0 && keys.every((k) => BROWSER_JOB_KEYS.has(k));
}

function encodeArchiveUpload(
  input: ArchiveUploadInput,
): { body: Uint8Array | string; contentType: string } {
  if (input instanceof Uint8Array) {
    return { body: input, contentType: "application/x-tar" };
  }
  let entries: ArchiveUploadFile[];
  if (Array.isArray(input)) {
    entries = input;
  } else if (
    typeof input === "object" &&
    input !== null &&
    "files" in input &&
    Array.isArray((input as { files: unknown }).files) &&
    Object.keys(input).length === 1
  ) {
    entries = (input as { files: ArchiveUploadFile[] }).files;
  } else if (typeof input === "object" && input !== null) {
    const files = Object.entries(input as Record<string, string | Uint8Array>).map(([filePath, val]) => ({
      path: filePath,
      content_base64:
        typeof val === "string" ? Buffer.from(val, "utf8").toString("base64") : Buffer.from(val).toString("base64"),
    }));
    return { body: JSON.stringify({ files }), contentType: "application/json" };
  } else {
    throw new TypeError("tarOrFiles must be a Uint8Array, array of file entries, or record");
  }
  const normalized = entries.map((entry) => {
    if (typeof entry.content_base64 === "string") {
      return { path: entry.path, content_base64: entry.content_base64 };
    }
    if (entry.content !== undefined) {
      const b64 =
        typeof entry.content === "string"
          ? Buffer.from(entry.content, "utf8").toString("base64")
          : Buffer.from(entry.content).toString("base64");
      return { path: entry.path, content_base64: b64 };
    }
    throw new Error(`archive file entry for "${entry.path}" must provide content_base64 or content`);
  });
  return { body: JSON.stringify({ files: normalized }), contentType: "application/json" };
}

/** A connection to a smortbox server. */
export class Smortbox {
  readonly #url: string;
  readonly #key: string;

  constructor({ url, apiKey }: Connection = {}) {
    this.#url = (url ?? process.env["SMORTBOX_URL"] ?? "http://127.0.0.1:8080").replace(/\/+$/, "");
    const key = apiKey ?? process.env["SMORTBOX_API_KEY"];
    if (!key) throw new Error("pass apiKey or set SMORTBOX_API_KEY");
    const { protocol, hostname } = new URL(this.#url);
    const local = protocol === "http:" && ["127.0.0.1", "localhost", "[::1]"].includes(hostname);
    if (protocol !== "https:" && !local) {
      throw new Error("the URL must start with https://, or the key could be read on the way");
    }
    this.#key = key;
  }

  /** Sends one request to the API and returns both response bytes and Content-Type. */
  async requestWithMeta(
    method: string,
    path: string,
    body?: string | Uint8Array,
    options: { contentType?: string | undefined; accept?: string | undefined } = {},
  ): Promise<{ content: Uint8Array; contentType: string }> {
    const { status, content, contentType } = await this.#send(method, path, body, options);
    if (status >= 200 && status < 300) return { content, contentType };
    let problem: { code?: string; message?: string; error?: { code?: string; message?: string } } = {};
    try {
      problem = JSON.parse(new TextDecoder().decode(content)) ?? {};
    } catch {
      // Something in between answered, such as a proxy.
    }
    const code = problem.error?.code ?? problem.code ?? "unknown";
    const message = problem.error?.message ?? problem.message ?? `the server answered ${status}`;
    throw new SmortboxError(status, code, message);
  }

  /** Sends one request to the API. `path` starts after `/v1`. */
  async request(method: string, path: string, body?: string | Uint8Array): Promise<Uint8Array> {
    return (await this.requestWithMeta(method, path, body)).content;
  }

  /**
   * `fetch` gives up after five minutes without an answer, but commands can take ten. This also never follows
   * redirects, which could send files or commands somewhere else.
   */
  #send(
    method: string,
    path: string,
    body?: string | Uint8Array,
    reqOptions: { contentType?: string | undefined; accept?: string | undefined } = {},
  ): Promise<{ status: number; content: Uint8Array; contentType: string }> {
    const url = new URL(`${this.#url}/v1${path}`);
    const headers: Record<string, string | number> = { Authorization: `Bearer ${this.#key}` };
    if (reqOptions.accept) headers["Accept"] = reqOptions.accept;
    if (body !== undefined) {
      if (reqOptions.contentType) headers["Content-Type"] = reqOptions.contentType;
      headers["Content-Length"] = Buffer.byteLength(body);
    }
    return new Promise((resolve, reject) => {
      const answered = (response: IncomingMessage) => {
        const parts: Buffer[] = [];
        response.on("data", (part: Buffer) => parts.push(part));
        response.on("error", reject);
        response.on("end", () => {
          const rawCt = response.headers["content-type"];
          const contentType = Array.isArray(rawCt) ? (rawCt[0] ?? "") : (rawCt ?? "");
          resolve({
            status: response.statusCode ?? 0,
            content: new Uint8Array(Buffer.concat(parts)),
            contentType,
          });
        });
      };
      const options = { method, headers, timeout: TIMEOUT_MS };
      const request =
        url.protocol === "https:"
          ? https.request(url, options, answered)
          : // Its own agent, because the default one can use a proxy, which would get the key.
            http.request(url, { ...options, agent: new http.Agent() }, answered);
      request.on("timeout", () => request.destroy(new Error("the server did not answer in time")));
      request.on("error", reject);
      request.end(body);
    });
  }

  /** Like {@link request}, but with JSON both ways. */
  async json<T>(method: string, path: string, body?: object): Promise<T> {
    const content = await this.request(method, path, body && JSON.stringify(body));
    return JSON.parse(new TextDecoder().decode(content)) as T;
  }

  /** The server's images, limits and use. */
  info(): Promise<ServerInfo> {
    return this.json("GET", "/server");
  }

  async create(options: CreateOptions = {}): Promise<Sandbox> {
    return new Sandbox(this, await this.json("POST", "/sandboxes", options));
  }

  async get(id: string): Promise<Sandbox> {
    return new Sandbox(this, await this.json("GET", `/sandboxes/${encodeURIComponent(id)}`));
  }

  /** All sandboxes, oldest first. */
  async list(): Promise<Sandbox[]> {
    return (await this.json<SandboxData[]>("GET", "/sandboxes")).map((found) => new Sandbox(this, found));
  }

  /** All snapshots, oldest first. */
  snapshots(): Promise<Snapshot[]> {
    return this.json("GET", "/snapshots");
  }

  /** Sandboxes that were made from it aren't affected. */
  async deleteSnapshot(id: string): Promise<void> {
    await this.request("DELETE", `/snapshots/${encodeURIComponent(id)}`);
  }

  /** Stores an encrypted org secret and returns its opaque `sbsec_...` placeholder. */
  setSecret(options: { name: string; host: string; value: string; header?: string }): Promise<{ name: string; host: string; header: string; placeholder: string; created_at: string }> {
    return this.json("POST", "/secrets", options);
  }

  secrets(): Promise<{ name: string; host: string; header: string; placeholder: string; created_at: string }[]> {
    return this.json("GET", "/secrets");
  }

  async deleteSecret(name: string): Promise<void> {
    await this.request("DELETE", `/secrets/${encodeURIComponent(name)}`);
  }

  createWebhook(url: string, events: string[]): Promise<{ id: string; url: string; events: string[]; created_at: string; secret?: string }> {
    return this.json("POST", "/webhooks", { url, events });
  }

  webhooks(): Promise<{ id: string; url: string; events: string[]; created_at: string }[]> {
    return this.json("GET", "/webhooks");
  }

  async deleteWebhook(id: string): Promise<void> {
    await this.request("DELETE", `/webhooks/${encodeURIComponent(id)}`);
  }
}

export class Sandbox {
  readonly #server: Smortbox;
  readonly #path: string;

  constructor(
    server: Smortbox,
    /** What the server last said about it. */
    public data: SandboxData,
  ) {
    this.#server = server;
    this.#path = `/sandboxes/${encodeURIComponent(data.id)}`;
  }

  get id(): string {
    return this.data.id;
  }

  async #update(method: string, action: string, body?: object): Promise<this> {
    this.data = await this.#server.json(method, this.#path + action, body);
    return this;
  }

  /** Reads its state again. */
  refresh(): Promise<this> {
    return this.#update("GET", "");
  }

  /** Runs a shell command and waits until it ends. A failing command isn't an error here. */
  run(command: string, options: CommandOptions & { timeout_seconds?: number; auto_wake?: boolean } = {}): Promise<Result> {
    return this.#server.json("POST", `${this.#path}/exec`, { command, ...options });
  }

  /** Executes a program directly with argv (no shell). */
  runArgv(argv: string[], options: CommandOptions & { timeout_seconds?: number; auto_wake?: boolean } = {}): Promise<Result> {
    return this.#server.json("POST", `${this.#path}/exec`, { argv, ...options });
  }

  read(path: string): Promise<Uint8Array> {
    return this.#server.request("GET", `${this.#path}/files?path=${encodeURIComponent(path)}`);
  }

  /** Streams files up to 64 MiB via `/files/content`. */
  readLarge(path: string): Promise<Uint8Array> {
    return this.#server.request("GET", `${this.#path}/files/content?path=${encodeURIComponent(path)}`);
  }

  async readText(path: string): Promise<string> {
    return new TextDecoder().decode(await this.read(path));
  }

  /** Creates missing folders, and replaces an existing file. */
  async write(path: string, content: string | Uint8Array): Promise<void> {
    await this.#server.request("PUT", `${this.#path}/files?path=${encodeURIComponent(path)}`, content);
  }

  /** Streams files up to 64 MiB via `/files/content`. */
  async writeLarge(path: string, content: string | Uint8Array): Promise<void> {
    await this.#server.request("PUT", `${this.#path}/files/content?path=${encodeURIComponent(path)}`, content);
  }

  listFiles(path: string): Promise<FileEntry[]> {
    return this.#server.json("GET", `${this.#path}/files/list?path=${encodeURIComponent(path)}`);
  }

  /** Returns live resource allocation, lifecycle timing, process count, and guest telemetry. */
  stats(): Promise<SandboxStats> {
    return this.#server.json("GET", `${this.#path}/stats`);
  }

  /** Uploads a POSIX tar archive (`Uint8Array`) or JSON file batch (`Array` / object) into the sandbox. */
  async archiveUpload(
    tarOrFiles: ArchiveUploadInput,
    options: ArchiveUploadOptions = {},
  ): Promise<ArchiveUploadResult> {
    const targetPath = options.path ?? "/workspace";
    const { body, contentType } = encodeArchiveUpload(tarOrFiles);
    const query = new URLSearchParams({ path: targetPath }).toString();
    const { content } = await this.#server.requestWithMeta("POST", `${this.#path}/archive?${query}`, body, {
      contentType,
      accept: "application/json",
    });
    if (content.byteLength === 0) return {} as ArchiveUploadResult;
    return JSON.parse(new TextDecoder().decode(content)) as ArchiveUploadResult;
  }

  /** Downloads a directory archive as raw POSIX tar bytes (`format: "tar"`) or structured JSON (`format: "json"`). */
  archiveDownload(options: ArchiveDownloadOptions & { format: "json" }): Promise<ArchiveDownloadJson>;
  archiveDownload(options?: ArchiveDownloadOptions & { format?: "tar" | undefined }): Promise<Uint8Array>;
  archiveDownload(options?: ArchiveDownloadOptions): Promise<Uint8Array | ArchiveDownloadJson>;
  async archiveDownload(
    options: ArchiveDownloadOptions = {},
  ): Promise<Uint8Array | ArchiveDownloadJson> {
    const targetPath = options.path ?? "/workspace";
    const format = (options.format ?? "tar").trim().toLowerCase();
    if (format !== "tar" && format !== "json") {
      throw new Error(`format must be 'tar' or 'json', got "${options.format}"`);
    }
    const query = new URLSearchParams({ path: targetPath, format }).toString();
    const accept = format === "json" ? "application/json" : "application/x-tar";
    const { content } = await this.#server.requestWithMeta("GET", `${this.#path}/archive?${query}`, undefined, {
      accept,
    });
    if (format === "json") {
      return (content.byteLength === 0 ? {} : JSON.parse(new TextDecoder().decode(content))) as ArchiveDownloadJson;
    }
    return content;
  }

  /** Starts a program that keeps running in the background. */
  start(command: string, options: CommandOptions = {}): Promise<Program> {
    return this.#server.json("POST", `${this.#path}/processes`, { command, ...options });
  }

  programs(): Promise<Program[]> {
    return this.#server.json("GET", `${this.#path}/processes`);
  }

  /** Reads a program's output from `offset` on. If there is none yet, waits for it. */
  output(program: number, { offset = 0, waitSeconds = 0 } = {}): Promise<Output> {
    const query = `offset=${offset}&wait_seconds=${waitSeconds}`;
    return this.#server.json("GET", `${this.#path}/processes/${program}?${query}`);
  }

  /** Yields a program's output until it ends. */
  async *follow(program: number): AsyncGenerator<string> {
    for (let offset = 0; ; ) {
      const part = await this.output(program, { offset, waitSeconds: 20 });
      if (part.output) yield part.output;
      else if (!part.running) return;
      offset = part.next_offset;
    }
  }

  /** Kills a program and everything it started. */
  stop(program: number): Promise<Program> {
    return this.#server.json("DELETE", `${this.#path}/processes/${program}`);
  }

  ports(): Promise<{ port: number; url: string }[]> {
    return this.#server.json("GET", `${this.#path}/ports`);
  }

  /** Returns a secret link to a web server in the sandbox. Anyone with the link can open it. */
  async share(port: number): Promise<string> {
    return (await this.#server.json<{ url: string }>("POST", `${this.#path}/ports`, { port })).url;
  }

  async unshare(port: number): Promise<void> {
    await this.#server.request("DELETE", `${this.#path}/ports/${port}`);
  }

  /** Resizes CPU and/or memory of a paused sandbox (or with `restart: true`). */
  resize(options: { cpus?: number; memory_mb?: number; restart?: boolean }): Promise<this> {
    return this.#update("POST", "/resize", options);
  }

  /** Restores this sandbox in place from a snapshot, keeping the same ID and ports. */
  restore(snapshot: string): Promise<this> {
    return this.#update("POST", "/restore", { snapshot });
  }

  desktopStart(options: { width?: number; height?: number } = {}): Promise<{ ok: boolean; details: string }> {
    return this.#server.json("POST", `${this.#path}/desktop/start`, options);
  }

  desktopStop(): Promise<{ ok: boolean; details: string }> {
    return this.#server.json("POST", `${this.#path}/desktop/stop`);
  }

  desktopAction(action: Record<string, unknown>): Promise<{ ok: boolean; details: string }> {
    return this.#server.json("POST", `${this.#path}/desktop/action`, action);
  }

  desktopScreenshot(): Promise<Uint8Array> {
    return this.#server.request("GET", `${this.#path}/desktop/screenshot`);
  }

  /** Starts the isolated Blood Browser daemon inside this sandbox. */
  browserStart(options: BrowserStartOptions = {}): Promise<BrowserStatus> {
    const body = options.modes !== undefined ? { modes: options.modes } : {};
    return this.#server.json("POST", `${this.#path}/browser/start`, body);
  }

  /** Stops the Blood Browser daemon inside this sandbox. */
  browserStop(): Promise<BrowserStatus> {
    return this.#server.json("POST", `${this.#path}/browser/stop`);
  }

  /** Returns health and active protocol modes for this sandbox's Blood Browser. */
  browserStatus(): Promise<BrowserStatus> {
    return this.#server.json("GET", `${this.#path}/browser/status`);
  }

  /** Runs a Blood Browser operation inside this sandbox. */
  async browserOp<T = unknown>(op: string, options: BrowserJobOptions = {}): Promise<T> {
    const cleanOp = op.trim().replace(/^\/+/, "");
    if (!cleanOp) throw new Error("browser op must be a non-empty operation name");
    const { payload, wantJson } = normalizeBrowserJob(options);
    const { content, contentType } = await this.#server.requestWithMeta(
      "POST",
      `${this.#path}/browser/${encodeURIComponent(cleanOp)}`,
      JSON.stringify(payload),
      { contentType: "application/json", accept: "*/*" },
    );
    return decodeBrowserPayload(cleanOp, content, contentType, wantJson) as T;
  }

  /** Renders a page inside this sandbox and returns clean LLM-ready Markdown. */
  browserMarkdown(
    urlOrOptions?: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<string | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : (urlOrOptions ?? options);
    return this.browserOp("markdown", job);
  }

  /** Captures a PNG/JPEG screenshot via this sandbox's Blood Browser. */
  browserScreenshot(
    url: string,
    options?: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserScreenshot(
    options?: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserScreenshot(
    urlOrOptions?: string | BrowserJobOptions,
    options?: BrowserJobOptions,
  ): Promise<Uint8Array | Record<string, unknown>>;
  browserScreenshot(
    urlOrOptions?: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Uint8Array | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : (urlOrOptions ?? options);
    return this.browserOp("screenshot", job);
  }

  /** Extracts structured JSON fields using CSS selectors via this sandbox's Blood Browser. */
  browserExtract(
    specOrOptions: Record<string, unknown> | BrowserJobOptions,
    options?: BrowserJobOptions,
  ): Promise<Record<string, unknown>> {
    const job: BrowserJobOptions =
      options !== undefined
        ? { ...options, spec: specOrOptions }
        : isBrowserOptionsEnvelope(specOrOptions as Record<string, unknown>)
          ? (specOrOptions as BrowserJobOptions)
          : { spec: specOrOptions };
    return this.browserOp("extract", job);
  }

  /** Evaluates JavaScript (and optional actions) on a page inside this sandbox's Blood Browser. */
  browserEvaluate(
    scriptOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<unknown> {
    const job = typeof scriptOrOptions === "string" ? { ...options, script: scriptOrOptions } : scriptOrOptions;
    return this.browserOp("evaluate", job);
  }

  /** Runs a multi-output Blood Browser render inside this sandbox in one page load. */
  browserRender(
    outputsOrOptions: string[] | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Record<string, unknown>> {
    const job = Array.isArray(outputsOrOptions) ? { ...options, outputs: outputsOrOptions } : outputsOrOptions;
    return this.browserOp("render", job);
  }

  /** Prints a page to PDF via this sandbox's Blood Browser. */
  browserPdf(
    url: string,
    options?: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserPdf(
    options?: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserPdf(
    urlOrOptions?: string | BrowserJobOptions,
    options?: BrowserJobOptions,
  ): Promise<Uint8Array | Record<string, unknown>>;
  browserPdf(
    urlOrOptions?: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Uint8Array | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : (urlOrOptions ?? options);
    return this.browserOp("pdf", job);
  }

  /** Keeps it for at least this long from now. */
  extend(minutes: number): Promise<this> {
    return this.#update("POST", "/extend", { timeout_minutes: minutes });
  }

  /** Saves it with its memory, and frees its CPUs and memory. */
  pause(): Promise<this> {
    return this.#update("POST", "/pause");
  }

  /** Continues it where it stopped. */
  resume(minutes?: number): Promise<this> {
    return this.#update("POST", "/resume", minutes === undefined ? {} : { timeout_minutes: minutes });
  }

  /** Copies it, with its files and running programs. Makes all copies or none. */
  async fork(options: { count?: number; name?: string; timeout_minutes?: number } = {}): Promise<Sandbox[]> {
    const made = await this.#server.json<SandboxData[]>("POST", `${this.#path}/fork`, options);
    return made.map((copy) => new Sandbox(this.#server, copy));
  }

  /** Saves a copy. New sandboxes can start from it. */
  snapshot(name = ""): Promise<Snapshot> {
    return this.#server.json("POST", `${this.#path}/snapshot`, { name });
  }

  /** Deletes it with its files. Works even if it's already gone. */
  async delete(): Promise<void> {
    await this.#server.request("DELETE", this.#path);
  }
}

export {
  CloudClient,
  CloudError,
  RunnerClient,
  RunnerError,
  SmortboxCloud,
  SmortboxRunner,
  type AddCreditsOptions,
  type AgentClaimOptions,
  type AgentClaimPollResult,
  type ApiKeyInfo,
  type ApprovalDecision,
  type ApprovalRecord,
  type ApprovalResolveResult,
  type AuditLogEntry,
  type AuditLogsOptions,
  type AuthHeaderMode,
  type AutomationRecord,
  type AutomationRunRecord,
  type AutomationRunResponse,
  type AutomationRunStatus,
  type AutomationTrigger,
  type BrowserHealth,
  type BrowserLink,
  type CdpDiscoveryOptions,
  type CdpTargetInfo,
  type CdpToken,
  type CdpTokenOptions,
  type CdpTokenVerifyResult,
  type CdpVersionInfo,
  type CdpWsUrlOptions,
  type CheckpointKind,
  type CheckpointRecord,
  type ClaimDecision,
  type ClaimStatus,
  type CloudConnection,
  type CloudExecResult,
  type CloudOrg,
  type CloudSandbox,
  type CloudSnapshot,
  type CloudUser,
  type CommitOptions,
  type ComputerAccess,
  type CreateAutomationOptions,
  type CreateCheckpointOptions,
  type CreateCloudSandboxOptions,
  type CreatedApiKey,
  type CreatedWebhook,
  type CreateKeyOptions,
  type CreateOrgOptions,
  type CreateOrgResult,
  type CreateTemplateOptions,
  type CreateThreadOptions,
  type CredentialMeta,
  type CreditGrantResult,
  type CreditLedgerEntry,
  type DeleteTemplateResult,
  type DiffFileEntry,
  type EffortLevel,
  type EnvironmentRecord,
  type EventRecord,
  type ExecCloudSandboxOptions,
  type ExecutionMode,
  type FleetNode,
  type ForkCloudSandboxOptions,
  type ForkThreadOptions,
  type ForkThreadResponse,
  type GitVerifyResponse,
  type GuardDecision,
  type GuardVerdict,
  type HarnessDescriptor,
  type HarnessKind,
  type HeartbeatNodeOptions,
  type ImportBundleOptions,
  type ImportSnapshotOptions,
  type JsonRpcResponse,
  type ListThreadsOptions,
  type MemberRole,
  type MeterRecordResult,
  type MeterUsageOptions,
  type NodeStatus,
  type OrgMember,
  type OrgSecretMeta,
  type OrgSummary,
  type OrgUsageSummary,
  type Plan,
  type PlanLimits,
  type PromptResponse,
  type PublicKeyInfo,
  type RegisteredAgentClaim,
  type RegisterNodeOptions,
  type ResolvedAgentClaim,
  type ResolvedOrgSecret,
  type RestoreCheckpointOptions,
  type RestoreCheckpointResponse,
  type RevokedApiKey,
  type RotatedApiKey,
  type RunnerConnection,
  type SandboxTemplate,
  type ScheduledSandbox,
  type ScheduleSandboxOptions,
  type SearchThreadsOptions,
  type SendPromptOptions,
  type SideChatOptions,
  type SideChatResponse,
  type SignedCommitPayload,
  type SignupOptions,
  type SignupResult,
  type SleepPrepReport,
  type SpawnSwarmOptions,
  type SshToken,
  type SshTokenOptions,
  type SwarmResponse,
  type SwarmTarget,
  type SwarmWorkerResult,
  type TeleportBundle,
  type TeleportOptions,
  type TeleportResponse,
  type TerminalWsUrlOptions,
  type ThreadBrowseOp,
  type ThreadBrowseRequest,
  type ThreadBrowseResponse,
  type ThreadCommitResult,
  type ThreadDiff,
  type ThreadExecOptions,
  type ThreadExecResult,
  type ThreadExportFormat,
  type ThreadExportJson,
  type ThreadFileContentOptions,
  type ThreadFileContentResponse,
  type ThreadFilesOptions,
  type ThreadFilesResponse,
  type ThreadRecord,
  type ThreadSearchHit,
  type ThreadState,
  type UntrackedFile,
  type UpdateNodeOptions,
  type UpdateTemplateOptions,
  type UpdateThreadOptions,
  type UpsertEnvironmentOptions,
  type UpsertMemberOptions,
  type UsageCostBreakdown,
  type UsageEvent,
  type UsageExportEntry,
  type UsageExportFormat,
  type UsageExportJson,
  type UsageTotals,
  type VerifyCdpTokenOptions,
  type WebhookDelivery,
  type WebhookInfo,
  type WorkspaceFileEntry,
  type WorkspacePatch,
} from "./platform.js";
