// The Lambda MicroVMs stand-in: the API a host of the `lambda` driver calls
// (`/2025-09-09/…`, as crates/fctl-host/src/driver/lambda/api.rs sends it),
// and each microVM's endpoint, which takes the host's WebSockets with the
// tokens the API made and carries them to the microVM.
//
// A microVM here is `fctl-agent microvm-serve` on two ports of this
// machine, in a process group of its own and with a home directory of its
// own: run starts it from the image (a directory with fctl-agent in
// `.fctl/bin`) and calls its `/run` hook with the run payload, suspend
// calls `/suspend` and stops the group (SIGSTOP), resume continues it
// (SIGCONT) and calls `/resume`, terminate calls `/terminate` and kills it.
// Lambda's idle policy (`suspendedDurationSeconds`) and lifetime
// (`maximumDurationInSeconds`, or `--lifetime` to make it shorter) end
// microVMs as Lambda would. Requests aren't checked for their signature,
// but must carry one.

import { spawn } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { appendFileSync, cpSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

const VERSION = "2025-09-09";
const HOOKS = "/aws/lambda-microvms/runtime/v1";
const SERVE_PORT = 8080;

/** The account's microVM image, as the dev stack names it in its runner's settings. */
export const ACCOUNT = "123456789012";
export const REGION = "us-east-1";
export const IMAGE = "fctl-sandbox";
export const IMAGE_ARN = `arn:aws:lambda:${REGION}:${ACCOUNT}:microvm-image:${IMAGE}`;

/** A free port on this machine. */
function freePort() {
  return new Promise((resolve, reject) => {
    const s = createServer();
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
    s.on("error", reject);
  });
}

/** POSTs `body` to a microVM's hook, and resolves with its status (0 when it didn't answer). */
function callHook(port, name, body = {}) {
  return new Promise((resolve) => {
    const data = JSON.stringify(body);
    const req = httpRequest(
      {
        host: "127.0.0.1",
        port,
        method: "POST",
        path: `${HOOKS}/${name}`,
        headers: { "content-type": "application/json", "content-length": Buffer.byteLength(data) },
        timeout: 10_000,
      },
      (res) => {
        res.resume();
        res.on("end", () => resolve(res.statusCode));
      },
    );
    req.on("error", () => resolve(0));
    req.on("timeout", () => {
      req.destroy();
      resolve(0);
    });
    req.end(data);
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Every process of a microVM: those of the session `microvm-serve` leads, and what descends from
 * it, as a real microVM's suspend and terminate take all of them.
 */
function processesOf(leader) {
  const procs = [];
  for (const name of readdirSync("/proc")) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const stat = readFileSync(`/proc/${name}/stat`, "utf8");
      const [, ppid, pgrp, session] = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
      procs.push({ pid: Number(name), ppid: Number(ppid), pgrp: Number(pgrp), session: Number(session) });
    } catch {}
  }
  const mine = new Set([leader]);
  for (const p of procs) if (p.session === leader || p.pgrp === leader) mine.add(p.pid);
  for (let grew = true; grew; ) {
    grew = false;
    for (const p of procs)
      if (mine.has(p.ppid) && !mine.has(p.pid)) {
        mine.add(p.pid);
        grew = true;
      }
  }
  return [...mine];
}

/** Sends `signal` to every process of the microVM `microvm-serve` (`leader`) runs. */
function signalAll(leader, signal) {
  for (const pid of processesOf(leader)) {
    try {
      process.kill(pid, signal);
    } catch {}
  }
}

/**
 * The stand-in: `{ server, vms, close }`. `agent` is the fctl-agent the
 * image has; `state` where microVMs keep their homes and the log;
 * `lifetime` how long a microVM lives at most, in seconds.
 */
export function createStandin({ agent, claude, state, lifetime }) {
  const vms = new Map();
  const tokens = new Map();
  const byClientToken = new Map();
  const image = {
    imageArn: IMAGE_ARN,
    name: IMAGE,
    state: "CREATED",
    latestActiveImageVersion: "1.0",
    createdAt: Date.now() / 1000,
  };
  const version = {
    imageArn: IMAGE_ARN,
    imageVersion: "1.0",
    state: "SUCCESSFUL",
    status: "ACTIVE",
    description: "fctl's dev stack: fctl-agent microvm-serve on this machine",
    resources: [{ minimumMemoryInMiB: 2048 }],
    cpuConfigurations: [{ architecture: process.arch === "arm64" ? "ARM_64" : "X86_64" }],
    createdAt: Date.now() / 1000,
  };
  mkdirSync(state, { recursive: true });
  const log = (line) => {
    console.log(`[lambda] ${line}`);
    try {
      appendFileSync(join(state, "standin.log"), `${new Date().toISOString()} ${line}\n`);
    } catch {}
  };

  const describe = (vm) => ({
    microvmId: vm.id,
    state: vm.state,
    endpoint: `127.0.0.1:${vm.endpointPort}`,
    imageArn: IMAGE_ARN,
    imageVersion: "1.0",
    executionRoleArn: vm.request.executionRoleArn,
    idlePolicy: vm.request.idlePolicy,
    ingressNetworkConnectors: vm.request.ingressNetworkConnectors,
    egressNetworkConnectors: vm.request.egressNetworkConnectors,
    maximumDurationInSeconds: vm.maxSecs,
    startedAt: vm.startedAt / 1000,
    ...(vm.terminatedAt ? { terminatedAt: vm.terminatedAt / 1000 } : {}),
    ...(vm.reason ? { stateReason: vm.reason } : {}),
  });

  async function run(body) {
    if (body.clientToken && byClientToken.has(body.clientToken)) {
      return vms.get(byClientToken.get(body.clientToken));
    }
    const id = `mvm-${randomUUID()}`;
    const [servePort, hooksPort, endpointPort] = await Promise.all([freePort(), freePort(), freePort()]);
    // Short, as /home/agent is: a unix socket's path is about 100 bytes at most.
    const home = join(tmpdir(), `fctl-mvm-${id.slice(4, 12)}`, "home");
    mkdirSync(join(home, ".fctl", "bin"), { recursive: true });
    // The image's fctl-agent, where a host that runs nothing as root
    // starts it from, and its Claude Code, where the sandbox image has it.
    const place = (from, to) => {
      try {
        symlinkSync(from, to);
      } catch {
        cpSync(from, to);
      }
    };
    place(agent, join(home, ".fctl", "bin", "fctl-agent"));
    if (claude) {
      mkdirSync(join(home, ".local", "bin"), { recursive: true });
      place(claude, join(home, ".local", "bin", "claude"));
    }
    const maxSecs = Math.min(body.maximumDurationInSeconds ?? 28_800, lifetime ?? 28_800);
    const vm = {
      id,
      state: "PENDING",
      request: body,
      servePort,
      hooksPort,
      endpointPort,
      home,
      startedAt: Date.now(),
      maxSecs,
      suspendedAt: null,
      child: null,
    };
    vms.set(id, vm);
    if (body.clientToken) byClientToken.set(body.clientToken, id);
    vm.child = spawn(
      agent,
      [
        "microvm-serve",
        "--listen",
        `127.0.0.1:${servePort}`,
        "--hooks",
        `127.0.0.1:${hooksPort}`,
        "--user",
        process.env.USER || "agent",
      ],
      {
        detached: true,
        stdio: ["ignore", "inherit", "inherit"],
        env: {
          ...process.env,
          HOME: home,
          PATH: `${join(home, ".local", "bin")}:${process.env.PATH}`,
          FCTL_LOG: "info",
        },
      },
    );
    vm.child.on("exit", (code, signal) => {
      if (vm.state !== "TERMINATED") {
        vm.state = "TERMINATED";
        vm.reason = `microvm-serve exited (${signal ?? code})`;
        vm.terminatedAt = Date.now();
        log(`${id} ended: ${vm.reason}`);
      }
    });
    vm.endpoint = createEndpoint(vm);
    vm.endpoint.listen(endpointPort, "127.0.0.1");
    // As Lambda does: up, then `/run` with the payload, then RUNNING.
    (async () => {
      for (let i = 0; i < 200 && vm.state === "PENDING"; i++) {
        const status = await callHook(hooksPort, "run", {
          microvmId: id,
          runHookPayload: body.runHookPayload ?? "",
        });
        if (status === 200) {
          vm.state = "RUNNING";
          log(`${id} runs`);
          return;
        }
        await sleep(100);
      }
      if (vm.state === "PENDING") terminate(vm, "its /run hook never answered");
    })();
    vm.lifetimer = setTimeout(() => terminate(vm, "it reached its maximum duration"), maxSecs * 1000);
    return vm;
  }

  async function suspend(vm) {
    if (vm.state === "SUSPENDED" || vm.state === "SUSPENDING") return;
    if (vm.state !== "RUNNING") throw conflict(`${vm.id} is ${vm.state}`);
    vm.state = "SUSPENDING";
    await callHook(vm.hooksPort, "suspend");
    signalAll(vm.child.pid, "SIGSTOP");
    vm.state = "SUSPENDED";
    vm.suspendedAt = Date.now();
    const after = vm.request.idlePolicy?.suspendedDurationSeconds;
    if (after !== undefined) {
      vm.suspendTimer = setTimeout(
        () => terminate(vm, "it stayed suspended for its idle policy's while"),
        after * 1000,
      );
    }
    log(`${vm.id} suspended`);
  }

  async function resume(vm) {
    if (vm.state === "RUNNING") return;
    if (vm.state !== "SUSPENDED") throw conflict(`${vm.id} is ${vm.state}`);
    clearTimeout(vm.suspendTimer);
    signalAll(vm.child.pid, "SIGCONT");
    await callHook(vm.hooksPort, "resume");
    vm.state = "RUNNING";
    vm.suspendedAt = null;
    log(`${vm.id} resumed`);
  }

  function terminate(vm, reason) {
    if (vm.state === "TERMINATED") return;
    vm.state = "TERMINATING";
    clearTimeout(vm.suspendTimer);
    clearTimeout(vm.lifetimer);
    const pid = vm.child?.pid;
    const kill = () => {
      if (!pid) return;
      signalAll(pid, "SIGKILL");
    };
    // A suspended one doesn't answer its hook.
    (vm.suspendedAt ? Promise.resolve() : callHook(vm.hooksPort, "terminate")).then(() => {
      kill();
      vm.endpoint?.close();
      vm.state = "TERMINATED";
      vm.reason = reason;
      vm.terminatedAt = Date.now();
      rmSync(join(vm.home, ".."), { recursive: true, force: true });
      log(`${vm.id} terminated: ${reason}`);
    });
  }

  /** A microVM's endpoint: what a token allows, to its serving port, while it runs. */
  function createEndpoint(vm) {
    const allowed = (req) => {
      const token = req.headers["x-aws-proxy-auth"];
      const t = token && tokens.get(token);
      if (!t || t.vm !== vm.id || t.until < Date.now())
        return [403, "Forbidden: a missing, expired or invalid token"];
      const port = Number(req.headers["x-aws-proxy-port"] ?? SERVE_PORT);
      if (!t.ports.includes(port)) return [403, `Forbidden: the token doesn't allow port ${port}`];
      if (vm.state !== "RUNNING") return [502, `Bad Gateway: the microVM is ${vm.state.toLowerCase()}`];
      return null;
    };
    const head = (req) => {
      const lines = [`${req.method} ${req.url} HTTP/1.1`];
      for (let i = 0; i < req.rawHeaders.length; i += 2) {
        const name = req.rawHeaders[i];
        // Lambda removes its own.
        if (!name.toLowerCase().startsWith("x-aws-proxy-")) lines.push(`${name}: ${req.rawHeaders[i + 1]}`);
      }
      return `${lines.join("\r\n")}\r\n\r\n`;
    };
    const server = createServer((req, res) => {
      const refused = allowed(req);
      if (refused) {
        res.writeHead(refused[0], { "content-type": "text/plain" });
        res.end(refused[1]);
        return;
      }
      const up = httpRequest(
        { host: "127.0.0.1", port: vm.servePort, method: req.method, path: req.url, headers: req.headers },
        (r) => {
          res.writeHead(r.statusCode, r.headers);
          r.pipe(res);
        },
      );
      up.on("error", () => {
        res.writeHead(502);
        res.end("Bad Gateway: the application isn't answering");
      });
      req.pipe(up);
    });
    server.on("upgrade", (req, socket, rest) => {
      const refused = allowed(req);
      if (refused) {
        socket.end(`HTTP/1.1 ${refused[0]} ${refused[1]}\r\ncontent-length: 0\r\n\r\n`);
        return;
      }
      const inner = connect(vm.servePort, "127.0.0.1", () => {
        inner.write(head(req));
        if (rest?.length) inner.write(rest);
        socket.pipe(inner);
        inner.pipe(socket);
      });
      const close = () => {
        socket.destroy();
        inner.destroy();
      };
      inner.on("error", close);
      socket.on("error", close);
      inner.on("close", close);
      socket.on("close", close);
    });
    return server;
  }

  const conflict = (message) => Object.assign(new Error(message), { status: 409, type: "ConflictException" });
  const notFound = (what) =>
    Object.assign(new Error(`${what} not found`), { status: 404, type: "ResourceNotFoundException" });
  const vmOf = (id) => {
    const vm = vms.get(id);
    if (!vm) throw notFound(`MicroVM ${id}`);
    return vm;
  };

  async function route(method, path, query, body) {
    const p = path.replace(`/${VERSION}`, "");
    const one = p.match(/^\/microvms\/([^/]+)$/);
    const act = p.match(/^\/microvms\/([^/]+)\/(suspend|resume|auth-token)$/);
    const named = p.match(/^\/microvm-images\/([^/]+)$/);
    const versioned = p.match(/^\/microvm-images\/([^/]+)\/versions\/([^/]+)$/);
    if (method === "GET" && p === "/microvms") {
      const items = [...vms.values()]
        .filter((v) => v.state !== "TERMINATED" || Date.now() - v.terminatedAt < 10 * 60_000)
        .map((v) => ({
          microvmId: v.id,
          state: v.state,
          imageArn: IMAGE_ARN,
          imageVersion: "1.0",
          startedAt: v.startedAt / 1000,
        }));
      const max = Number(query.get("maxResults") ?? 50);
      return [200, { items: items.slice(0, max) }];
    }
    if (method === "POST" && p === "/microvms") {
      if (!body.imageIdentifier) {
        throw Object.assign(new Error("imageIdentifier is required"), {
          status: 400,
          type: "ValidationException",
        });
      }
      if (![IMAGE, IMAGE_ARN].includes(body.imageIdentifier)) throw notFound(`Image ${body.imageIdentifier}`);
      if (body.idlePolicy && body.idlePolicy.maxIdleDurationSeconds < 60) {
        throw Object.assign(new Error("maxIdleDurationSeconds must be at least 60"), {
          status: 400,
          type: "ValidationException",
        });
      }
      const vm = await run(body);
      log(`${vm.id} running from ${IMAGE} for ${JSON.parse(body.runHookPayload || "{}").name ?? "?"}`);
      return [200, describe(vm)];
    }
    if (one && method === "GET") return [200, describe(vmOf(one[1]))];
    if (one && method === "DELETE") {
      terminate(vmOf(one[1]), "the host terminated it");
      return [200, {}];
    }
    if (act && method === "POST") {
      const vm = vmOf(act[1]);
      if (act[2] === "suspend") {
        await suspend(vm);
        return [200, {}];
      }
      if (act[2] === "resume") {
        await resume(vm);
        return [200, {}];
      }
      const minutes = Math.min(body.expirationInMinutes ?? 60, 60);
      const ports = (body.allowedPorts ?? []).map((a) => a.port ?? SERVE_PORT);
      const token = `standin-${randomBytes(24).toString("hex")}`;
      tokens.set(token, { vm: vm.id, ports, until: Date.now() + minutes * 60_000 });
      return [200, { authToken: { "X-aws-proxy-auth": token } }];
    }
    if (named && method === "GET") {
      if (![IMAGE, IMAGE_ARN].includes(decodeURIComponent(named[1]))) throw notFound(`Image ${named[1]}`);
      return [200, image];
    }
    if (versioned && method === "GET") {
      if (decodeURIComponent(versioned[2]) !== "1.0") throw notFound(`Version ${versioned[2]}`);
      return [200, version];
    }
    throw Object.assign(new Error(`${method} ${path} isn't something the stand-in does`), {
      status: 404,
      type: "UnknownOperationException",
    });
  }

  const server = createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", async () => {
      const url = new URL(req.url, "http://127.0.0.1");
      const reply = (status, value, type) => {
        const headers = { "content-type": "application/json" };
        if (type) headers["x-amzn-errortype"] = type;
        res.writeHead(status, headers);
        res.end(JSON.stringify(value));
      };
      if (!req.headers.authorization?.startsWith("AWS4-HMAC-SHA256")) {
        return reply(403, { message: "Missing Authentication Token" }, "UnrecognizedClientException");
      }
      try {
        const body = raw ? JSON.parse(raw) : {};
        const [status, value] = await route(req.method, url.pathname, url.searchParams, body);
        reply(status, value);
      } catch (e) {
        if (!e.status) log(`failed: ${e.stack}`);
        reply(e.status ?? 500, { message: e.message }, e.type ?? "InternalServerException");
      }
    });
  });

  const close = () => {
    for (const vm of vms.values()) {
      if (vm.child?.pid) signalAll(vm.child.pid, "SIGKILL");
      rmSync(join(vm.home, ".."), { recursive: true, force: true });
      vm.endpoint?.closeAllConnections();
      vm.endpoint?.close();
    }
    server.closeAllConnections();
    server.close();
  };
  return { server, vms, close };
}
