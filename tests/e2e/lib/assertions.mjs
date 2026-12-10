import assert from "node:assert/strict";
import { hasAlphaStream, inspectPngPixels } from "./media.mjs";

const CANONICAL_TRACK_IDS = ["t2", "t1", "g1", "v2", "v1", "fx", "a1", "a2"];

/**
 * Asserts an HTTP response failed with the expected status (or one of allowed statuses)
 * and optionally checks that the response body contains `substr` (case-insensitive).
 * Supports both Fetch `Response` objects and `server.request()` result objects.
 */
export async function assertHttpError(res, expectedStatus, substr) {
  assert.ok(res && typeof res.status === "number", "Expected HTTP response object");
  const allowed = Array.isArray(expectedStatus)
    ? expectedStatus
    : [expectedStatus];
  assert.ok(
    allowed.includes(res.status),
    `Expected HTTP status ${allowed.join(" | ")}, got ${res.status}`
  );

  let bodyText = "";
  if (typeof res.rawText === "string") {
    bodyText = res.rawText;
  } else if (typeof res.text === "function") {
    bodyText = await res.text();
  }

  if (substr !== undefined && substr !== null) {
    assert.ok(
      bodyText.toLowerCase().includes(String(substr).toLowerCase()),
      `Expected HTTP ${res.status} body to include ${JSON.stringify(substr)}, got: ${JSON.stringify(bodyText)}`
    );
  }

  return bodyText;
}

/**
 * Asserts a JSON-RPC MCP `tools/call` response succeeded (`!error`, `result.isError !== true`).
 */
export function assertMcpToolOk(rpcRes) {
  assert.ok(rpcRes && typeof rpcRes === "object", "Expected JSON-RPC response");
  assert.equal(
    rpcRes.error,
    undefined,
    `Unexpected JSON-RPC error: ${JSON.stringify(rpcRes.error)}`
  );
  assert.ok(rpcRes.result && typeof rpcRes.result === "object", "Missing MCP result");
  assert.notEqual(
    rpcRes.result.isError,
    true,
    `Expected MCP tool success, got isError=true: ${JSON.stringify(rpcRes.result.content)}`
  );
  assert.ok(
    Array.isArray(rpcRes.result.content) && rpcRes.result.content.length >= 1,
    `Expected non-empty MCP content array, got: ${JSON.stringify(rpcRes.result)}`
  );
  return rpcRes.result;
}

/**
 * Asserts an MCP `tools/call` response returned a tool execution error (`result.isError === true`).
 */
export function assertMcpToolError(rpcRes, substr) {
  assert.ok(rpcRes && typeof rpcRes === "object", "Expected JSON-RPC response");
  assert.equal(
    rpcRes.error,
    undefined,
    `Expected tool-level isError=true, got protocol error: ${JSON.stringify(rpcRes.error)}`
  );
  assert.ok(rpcRes.result && typeof rpcRes.result === "object", "Missing MCP result");
  assert.equal(
    rpcRes.result.isError,
    true,
    `Expected MCP tool isError=true, got: ${JSON.stringify(rpcRes.result)}`
  );
  assert.ok(
    Array.isArray(rpcRes.result.content),
    "Expected MCP error result.content array"
  );
  const joined = rpcRes.result.content
    .map((c) => (typeof c?.text === "string" ? c.text : JSON.stringify(c)))
    .join("\n");
  if (substr !== undefined && substr !== null) {
    assert.ok(
      joined.toLowerCase().includes(String(substr).toLowerCase()),
      `Expected MCP tool error to include ${JSON.stringify(substr)}, got: ${JSON.stringify(joined)}`
    );
  }
  return joined;
}

/**
 * Asserts a JSON-RPC protocol-level error (`rpcRes.error` with integer `code` and string `message`).
 */
export function assertJsonRpcError(rpcRes, expectedCode, substr) {
  assert.ok(rpcRes && typeof rpcRes === "object", "Expected JSON-RPC response");
  assert.ok(
    rpcRes.error && typeof rpcRes.error === "object",
    `Expected JSON-RPC error object, got: ${JSON.stringify(rpcRes)}`
  );
  assert.equal(typeof rpcRes.error.code, "number", "JSON-RPC error.code must be numeric");
  assert.equal(
    typeof rpcRes.error.message,
    "string",
    "JSON-RPC error.message must be a string"
  );
  if (expectedCode !== undefined && expectedCode !== null) {
    assert.equal(
      rpcRes.error.code,
      expectedCode,
      `Expected JSON-RPC error code ${expectedCode}, got ${rpcRes.error.code} (${rpcRes.error.message})`
    );
  }
  if (substr !== undefined && substr !== null) {
    assert.ok(
      rpcRes.error.message.toLowerCase().includes(String(substr).toLowerCase()),
      `Expected JSON-RPC error message to include ${JSON.stringify(substr)}, got: ${JSON.stringify(rpcRes.error.message)}`
    );
  }
  return rpcRes.error;
}

/**
 * Asserts a PNG buffer or file path is valid, non-empty, and optionally matches exact dimensions.
 */
export async function assertValidPng(bufOrPath, expectedDims, opts = {}) {
  const info = await inspectPngPixels(bufOrPath);
  assert.ok(info.width > 0 && info.height > 0, "PNG dimensions must be positive");
  if (!opts.allowEmpty) {
    assert.ok(
      info.nonZeroPixels > 0,
      "Expected PNG to contain non-zero pixel data"
    );
  }
  if (!opts.allowUniform) {
    assert.equal(
      info.isUniform,
      false,
      "Expected PNG pixels to be non-uniform"
    );
  }
  if (expectedDims) {
    if (expectedDims.width !== undefined) {
      assert.equal(
        info.width,
        expectedDims.width,
        `Expected PNG width ${expectedDims.width}, got ${info.width}`
      );
    }
    if (expectedDims.height !== undefined) {
      assert.equal(
        info.height,
        expectedDims.height,
        `Expected PNG height ${expectedDims.height}, got ${info.height}`
      );
    }
  }
  return info;
}

/**
 * Validates a `probeMedia()` result (or file path if `alpha` check is requested) against expectations.
 */
export async function assertMediaProbe(probeOrPath, expectations = {}) {
  const probe =
    typeof probeOrPath === "string"
      ? await (await import("./media.mjs")).probeMedia(probeOrPath)
      : probeOrPath;

  if (expectations.hasVideo !== undefined) {
    assert.equal(
      Boolean(probe.videoStream),
      expectations.hasVideo,
      `Expected hasVideo=${expectations.hasVideo}`
    );
  }
  if (expectations.hasAudio !== undefined) {
    assert.equal(
      probe.hasAudio,
      expectations.hasAudio,
      `Expected hasAudio=${expectations.hasAudio}`
    );
  }
  if (expectations.width !== undefined) {
    assert.equal(
      probe.width,
      expectations.width,
      `Expected width=${expectations.width}, got ${probe.width}`
    );
  }
  if (expectations.height !== undefined) {
    assert.equal(
      probe.height,
      expectations.height,
      `Expected height=${expectations.height}, got ${probe.height}`
    );
  }
  if (expectations.minDurationSec !== undefined) {
    assert.ok(
      probe.durationSec >= expectations.minDurationSec,
      `Expected durationSec >= ${expectations.minDurationSec}, got ${probe.durationSec}`
    );
  }
  if (expectations.maxDurationSec !== undefined) {
    assert.ok(
      probe.durationSec <= expectations.maxDurationSec,
      `Expected durationSec <= ${expectations.maxDurationSec}, got ${probe.durationSec}`
    );
  }
  if (expectations.codec !== undefined) {
    assert.equal(
      probe.codec,
      expectations.codec,
      `Expected codec=${expectations.codec}, got ${probe.codec}`
    );
  }
  if (expectations.alpha !== undefined) {
    const filePath =
      typeof probeOrPath === "string" ? probeOrPath : probe.format?.filename;
    assert.ok(filePath, "alpha check requires a filePath or probe.format.filename");
    const hasAlpha = await hasAlphaStream(filePath);
    assert.equal(
      hasAlpha,
      expectations.alpha,
      `Expected alpha=${expectations.alpha}, got ${hasAlpha}`
    );
  }

  return probe;
}

/**
 * Asserts a Project contains Solaris's 8 canonical timeline tracks in exact order (`t2..a2`).
 */
export function assertProjectHasCanonicalTracks(project) {
  assert.ok(project && typeof project === "object", "Expected Project object");
  assert.ok(Array.isArray(project.tracks), "Expected project.tracks array");
  const ids = project.tracks.map((t) => t.id);
  assert.deepEqual(
    ids,
    CANONICAL_TRACK_IDS,
    `Expected canonical tracks ${JSON.stringify(CANONICAL_TRACK_IDS)}, got ${JSON.stringify(ids)}`
  );
  return project.tracks;
}
