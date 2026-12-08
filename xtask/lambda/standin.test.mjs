// The stand-in's API, as a host of the lambda driver calls it, without
// running a microVM.

import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { createStandin, IMAGE, IMAGE_ARN } from "./lib/server.mjs";

async function standin() {
  const { server, close } = createStandin({
    agent: "/bin/false",
    state: mkdtempSync(join(tmpdir(), "lambda-standin-")),
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const base = `http://127.0.0.1:${server.address().port}/2025-09-09`;
  const call = async (method, path, body, signed = true) => {
    const res = await fetch(`${base}${path}`, {
      method,
      headers: {
        "content-type": "application/json",
        ...(signed
          ? { authorization: "AWS4-HMAC-SHA256 Credential=AKID/20261201/us-east-1/lambda/aws4_request" }
          : {}),
      },
      body: body ? JSON.stringify(body) : undefined,
    });
    return { status: res.status, type: res.headers.get("x-amzn-errortype"), body: await res.json() };
  };
  return { call, close };
}

test("it answers only signed requests", async () => {
  const { call, close } = await standin();
  const r = await call("GET", "/microvms", undefined, false);
  assert.equal(r.status, 403);
  assert.equal(r.type, "UnrecognizedClientException");
  close();
});

test("its one image has a version to run, at Lambda's default size", async () => {
  const { call, close } = await standin();
  const image = await call("GET", `/microvm-images/${IMAGE}`);
  assert.equal(image.status, 200);
  assert.equal(image.body.imageArn, IMAGE_ARN);
  assert.equal(image.body.latestActiveImageVersion, "1.0");
  const version = await call("GET", `/microvm-images/${IMAGE}/versions/1.0`);
  assert.equal(version.body.state, "SUCCESSFUL");
  assert.equal(version.body.status, "ACTIVE");
  assert.equal(version.body.resources[0].minimumMemoryInMiB, 2048);
  assert.equal((await call("GET", "/microvm-images/other")).status, 404);
  // As the host names it: by its ARN, escaped once in the path.
  const byArn = await call("GET", `/microvm-images/${encodeURIComponent(IMAGE_ARN)}/versions/1.0`);
  assert.equal(byArn.body.state, "SUCCESSFUL");
  assert.equal((await call("GET", `/microvm-images/${encodeURIComponent(IMAGE_ARN)}`)).status, 200);
  close();
});

test("it refuses what Lambda refuses, as Lambda says it", async () => {
  const { call, close } = await standin();
  assert.deepEqual((await call("GET", "/microvms")).body, { items: [] });
  const missing = await call("GET", "/microvms/mvm-nope");
  assert.equal(missing.status, 404);
  assert.equal(missing.type, "ResourceNotFoundException");
  const other = await call("POST", "/microvms", { imageIdentifier: "elsewhere" });
  assert.equal(other.status, 404);
  const idle = await call("POST", "/microvms", {
    imageIdentifier: IMAGE_ARN,
    idlePolicy: { autoResumeEnabled: false, maxIdleDurationSeconds: 5, suspendedDurationSeconds: 0 },
  });
  assert.equal(idle.status, 400);
  assert.equal(idle.type, "ValidationException");
  close();
});
