import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { after, before, describe, it } from "node:test";

import {
  assertHttpError,
  assertJsonRpcError,
  assertMcpToolError,
  assertMcpToolOk,
  assertMediaProbe,
  assertProjectHasCanonicalTracks,
  assertValidPng,
} from "../lib/assertions.mjs";
import {
  createGfxHtmlFixture,
  createLegacyProjectJson,
  createLegacyQaReport,
  createSyntheticAudio,
  createSyntheticImage,
  createSyntheticVideo,
  createTinyCubeLut,
} from "../lib/fixtures.mjs";
import {
  buildGfxAssetPayload,
  compileTestGfxDoc,
} from "../lib/gfx.mjs";
import { createMcpHttpClient, startMcpStdioClient } from "../lib/mcp.mjs";
import {
  hasAlphaStream,
  measureLoudness,
  probeMedia,
  readPngDimensions,
} from "../lib/media.mjs";
import { startSolarisServer } from "../lib/server.mjs";
import { connectWs } from "../lib/ws.mjs";

describe("E2E Harness Smoke Suite", () => {
  let tmpDir;
  let server;
  let videoFixture;
  let audioFixture;
  let imageFixture;
  let lutPath;

  before(async () => {
    tmpDir = await mkdtemp(path.join(os.tmpdir(), "solaris-e2e-smoke-"));
    server = await startSolarisServer({ allowExternalReads: true });
    videoFixture = await createSyntheticVideo(tmpDir, {
      filename: "smoke_video.mp4",
      durationSec: 1.5,
      width: 320,
      height: 180,
      fps: 30,
      withAudio: true,
      toneHz: 440,
    });
    audioFixture = await createSyntheticAudio(tmpDir, {
      filename: "smoke_click.wav",
      durationSec: 2.0,
      bpm: 120,
    });
    imageFixture = await createSyntheticImage(tmpDir, {
      filename: "smoke_frame.png",
      width: 320,
      height: 180,
    });
    lutPath = await createTinyCubeLut(tmpDir, "smoke_warm.cube", { size: 2 });
  });

  after(async () => {
    if (server) {
      await server.stop();
    }
    if (tmpDir && process.env.SOLARIS_E2E_KEEP_TMP !== "1") {
      await rm(tmpDir, { recursive: true, force: true });
    }
  });

  it("validates @solaris/gfx-runtime ESM bridge, server GFX linter API, compiler, and asset builder", async () => {
    const validStatic = createGfxHtmlFixture("valid_static", { headline: "Smoke Title" });
    const validAnim = createGfxHtmlFixture("valid_animated", { headline: "Animated Title" });
    const brokenFetch = createGfxHtmlFixture("broken_fetch");
    const brokenScript = createGfxHtmlFixture("broken_external_script");

    const lintHtml = async (html) => {
      const res = await server.fetch("/api/v1/gfx/lint", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ html }),
      });
      assert.equal(res.status, 200);
      return await res.json();
    };

    const validStaticReport = await lintHtml(validStatic);
    assert.equal(validStaticReport.valid, true);
    assert.equal(validStaticReport.errors.length, 0);
    assert.equal(validStaticReport.warnings.length, 0);

    const validAnimReport = await lintHtml(validAnim);
    assert.equal(validAnimReport.valid, true);
    assert.equal(validAnimReport.errors.length, 0);

    const fetchReport = await lintHtml(brokenFetch);
    assert.equal(fetchReport.valid, false);
    assert.ok(
      (fetchReport.findings ?? []).some((i) => i.code === "no-fetch" && i.severity === "error"),
      `Expected no-fetch error, got: ${JSON.stringify(fetchReport)}`
    );
    const scriptReport = await lintHtml(brokenScript);
    assert.equal(scriptReport.valid, false);
    assert.ok(
      (scriptReport.findings ?? []).some(
        (i) => i.code === "no-external-script" && i.severity === "error"
      )
    );

    const compiled = compileTestGfxDoc({
      htmlSource: validAnim,
      props: { headline: "Injected" },
      durationSec: 2.0,
    });
    assert.ok(compiled.includes("--brand-accent"));
    assert.ok(compiled.includes("window.__solarisSeek"));

    const asset = buildGfxAssetPayload({ id: "smoke-asset-1" });
    assert.equal(asset.id, "smoke-asset-1");
    const assetReport = await lintHtml(asset.html_source);
    assert.equal(assetReport.valid, true);
    assert.equal(assetReport.errors.length, 0);
  });

  it("inspects synthetic FFmpeg media, LUT, PNG pixels, and legacy JSON fixtures", async () => {
    const vProbe = await probeMedia(videoFixture.path);
    await assertMediaProbe(vProbe, {
      hasVideo: true,
      hasAudio: true,
      width: 320,
      height: 180,
      minDurationSec: 1.4,
      maxDurationSec: 1.7,
    });

    const aProbe = await probeMedia(audioFixture.path);
    await assertMediaProbe(aProbe, {
      hasVideo: false,
      hasAudio: true,
      minDurationSec: 1.9,
    });

    const loudness = await measureLoudness(videoFixture.path);
    assert.ok(
      Number.isFinite(loudness.integratedLufs),
      `Expected finite LUFS, got ${loudness.integratedLufs}`
    );

    const dims = await readPngDimensions(imageFixture.path);
    assert.equal(dims.width, 320);
    assert.equal(dims.height, 180);
    await assertValidPng(imageFixture.path, { width: 320, height: 180 });
    assert.equal(await hasAlphaStream(videoFixture.path), false);

    // Verify log-footage metadata (`setparams`), RGBA PNG unfiltering, and silent LUFS measurement.
    const logVideo = await createSyntheticVideo(tmpDir, {
      filename: "smoke_log.mp4",
      durationSec: 1.0,
      width: 160,
      height: 90,
      withAudio: false,
      isLog: true,
    });
    const logProbe = await probeMedia(logVideo.path);
    assert.equal(logProbe.colorTransfer, "arib-std-b67");

    const alphaImg = await createSyntheticImage(tmpDir, {
      filename: "smoke_alpha.png",
      width: 64,
      height: 64,
      color: "red@0.5",
      alpha: true,
    });
    await assertValidPng(alphaImg.path, { width: 64, height: 64 }, { allowUniform: true });

    const silentAudio = await createSyntheticAudio(tmpDir, {
      filename: "smoke_silent.wav",
      durationSec: 0.5,
      silent: true,
    });
    const silentLufs = await measureLoudness(silentAudio.path);
    assert.ok(
      silentLufs.integratedLufs === null || silentLufs.integratedLufs <= -69,
      `Expected silent LUFS null or <= -69, got ${silentLufs.integratedLufs}`
    );

    const lutText = await readFile(lutPath, "utf8");
    assert.ok(lutText.includes("LUT_3D_SIZE 2"));

    const legacyProject = createLegacyProjectJson();
    assertProjectHasCanonicalTracks(legacyProject);
    assert.equal(legacyProject.prompt, undefined);
    assert.equal(legacyProject.active_grade.brightness, undefined);

    const legacyQa = createLegacyQaReport();
    assert.equal(legacyQa.passed, true);
    assert.equal(legacyQa.checks[0].code, undefined);
  });

  it("boots ephemeral solaris-server with healthy /api/v1/health, auth/ticket WS, and clean temp-dir teardown", async () => {
    assert.equal(server.health.status, "ok");
    assert.equal(server.health.toolchain?.ffmpeg_available, true);
    assert.ok(server.port > 0);
    assert.ok(existsSync(server.dataDir));

    const tempServer = await startSolarisServer({
      keepTmp: false,
      authToken: "e2e-smoke-token",
    });
    const tempDirPath = tempServer.dataDir;
    assert.ok(existsSync(tempDirPath));

    try {
      const unauth = await tempServer.request("/api/v1/projects", { auth: false });
      await assertHttpError(unauth, 401);

      const session = await tempServer.createSession();
      assert.ok(session.mediaTicket);
      assert.ok(session.sessionCookie);

      const authedWs = await connectWs(tempServer.url, {
        ticket: session.mediaTicket,
      });
      assert.equal(authedWs.protocol, "solaris.v1");
      await authedWs.close();

      const revokeRes = await tempServer.deleteSession(session.cookieHeader);
      assert.equal(revokeRes.status, 204);
    } finally {
      await tempServer.stop();
    }

    assert.equal(
      existsSync(tempDirPath),
      false,
      `Expected temp dataDir ${tempDirPath} to be removed after stop()`
    );

    // Verify 7-track legacy project JSON without T2 is automatically backfilled on startup.
    const legacy7 = createLegacyProjectJson({ includeT2: false });
    assert.equal(legacy7.tracks.length, 7);
    const legacyDataDir = path.join(tmpDir, "legacy-t2-backfill");
    await mkdir(path.join(legacyDataDir, "projects"), { recursive: true });
    await writeFile(
      path.join(legacyDataDir, "projects", `${legacy7.id}.json`),
      JSON.stringify(legacy7),
      "utf8"
    );
    const legacyServer = await startSolarisServer({ dataDir: legacyDataDir });
    try {
      const backfilled = await legacyServer.getProject(legacy7.id);
      assertProjectHasCanonicalTracks(backfilled);
    } finally {
      await legacyServer.stop();
    }
  });

  it("drives project CRUD, media import, TimelineCommands, undo/redo, WS events, QA, and draft MP4 export", async () => {
    const project = await server.createProject({
      name: "Smoke Workflow",
      aspect_preset: "vertical9x16",
    });
    assertProjectHasCanonicalTracks(project);

    const listed = await server.listProjects();
    assert.ok(listed.some((p) => p.id === project.id));

    const patched = await server.updateProject(project.id, {
      name: "Smoke Workflow Updated",
    });
    assert.equal(patched.name, "Smoke Workflow Updated");

    const ws = await connectWs(server.url, { projectId: project.id });
    assert.equal(ws.protocol, "solaris.v1");

    try {
      const imported = await server.importMediaPaths(project.id, [
        { path: videoFixture.path, role_hint: "a_roll" },
      ]);
      assert.equal(imported.length, 1);
      const mediaId = imported[0].id;

      // Also verify multipart upload with `role_hint` sent before the file part.
      const audioBytes = await readFile(audioFixture.path);
      const multipartImported = await server.importMediaMultipart(
        project.id,
        [
          {
            bytes: audioBytes,
            filename: "smoke_click.wav",
            mimeType: "audio/wav",
          },
        ],
        "music"
      );
      assert.equal(multipartImported.length, 1);
      assert.equal(multipartImported[0].role_hint, "music");

      const analyzedEv = await ws.waitForEvent(
        "op_committed",
        (p) =>
          p.project_id === project.id &&
          p.command_kind === "update_media_intelligence" &&
          p.delta?.upserted_media?.some(
            (m) => m.id === mediaId && m.intelligence?.analyzed === true
          ),
        15000
      );
      const analyzedMedia = analyzedEv.payload.delta.upserted_media.find(
        (m) => m.id === mediaId
      );
      assert.ok(analyzedMedia);
      assert.equal(analyzedMedia.intelligence.analyzed, true);
      assert.equal(analyzedMedia.intelligence.width, 320);
      assert.equal(analyzedMedia.intelligence.height, 180);
      assert.equal(
        ws.events.filter((e) => e.payload?.event === "media_analyzed").length,
        0,
        "media analysis should not emit duplicate media_analyzed events"
      );

      const beforeClipIdx = ws.events.length;
      await server.applyOp(project.id, {
        type: "place_clip",
        track_id: "v1",
        clip: {
          id: "smoke-v1-clip",
          label: "Smoke A-Roll",
          start_sec: 0,
          duration_sec: 1.5,
          source_in_sec: 0,
          transform: {
            x: 0,
            y: 0,
            scale: 1,
            rotation_deg: 0,
            opacity: 1,
          },
          audio: {
            gain_db: 0,
            ducking_enabled: false,
            duck_target_db: -18,
            fade_in_sec: 0,
            fade_out_sec: 0,
          },
          payload: {
            kind: "media",
            media_id: mediaId,
            ken_burns: false,
          },
        },
      });
      await ws.waitForEvent(
        "op_committed",
        (p) => p.project_id === project.id && p.command_kind === "place_clip",
        5000,
        { fromIndex: beforeClipIdx }
      );

      // Invalid inline HTML must be rejected with HTTP 400.
      const badGfxRes = await server.request(
        `/api/v1/projects/${project.id}/ops`,
        {
          method: "POST",
          json: {
            command: {
              type: "place_gfx",
              track_id: "g1",
              clip_id: "bad-gfx",
              label: "Bad GFX",
              start_sec: 0,
              duration_sec: 1.5,
              gfx: {
                asset_id: null,
                props: {},
                inline_html: createGfxHtmlFixture("broken_fetch"),
              },
            },
          },
        }
      );
      await assertHttpError(badGfxRes, 400, "lint");

      // Valid static GFX placement on g1.
      const beforeGfxIdx = ws.events.length;
      await server.applyOp(project.id, {
        type: "place_gfx",
        track_id: "g1",
        clip_id: "smoke-g1-clip",
        label: "Smoke Title",
        start_sec: 0,
        duration_sec: 1.5,
        gfx: {
          asset_id: null,
          props: { headline: "Solaris Smoke" },
          inline_html: createGfxHtmlFixture("valid_static", {
            headline: "{{headline}}",
            durationSec: 1.5,
          }),
        },
      });
      await ws.waitForEvent(
        "op_committed",
        (p) => p.project_id === project.id && p.command_kind === "place_gfx",
        5000,
        { fromIndex: beforeGfxIdx }
      );

      // Undo and Redo must emit `project_reset` on WebSocket and restore timeline state.
      const beforeUndoIdx = ws.events.length;
      const undone = await server.undo(project.id);
      const undoG1 = undone.tracks.find((t) => t.id === "g1");
      assert.equal(undoG1.clips.length, 0);
      await ws.waitForEvent(
        "project_reset",
        (p) => p.project_id === project.id,
        5000,
        { fromIndex: beforeUndoIdx }
      );

      const beforeRedoIdx = ws.events.length;
      const redone = await server.redo(project.id);
      const redoG1 = redone.tracks.find((t) => t.id === "g1");
      assert.equal(redoG1.clips.length, 1);
      await ws.waitForEvent(
        "project_reset",
        (p) => p.project_id === project.id,
        5000,
        { fromIndex: beforeRedoIdx }
      );

      // QA pass.
      const qaReport = await server.runQa(project.id, { auto_fix: true });
      assert.equal(typeof qaReport.score, "number");
      assert.ok(Array.isArray(qaReport.checks));

      // Draft MP4 export + download + ffprobe/loudness verify.
      const job = await server.startExport(project.id, {
        format: "mp4",
        quality: "draft",
        target_lufs: -14,
      });
      assert.ok(job.id);
      const completed = await server.waitForExport(job.id, { timeoutMs: 60000 });
      assert.equal(completed.state, "completed");

      const downloaded = await server.downloadExport(job.id);
      assert.equal(downloaded.status, 200);
      assert.ok(downloaded.buffer.length > 1024);

      const exportPath = path.join(tmpDir, "smoke_export.mp4");
      await writeFile(exportPath, downloaded.buffer);

      const exportProbe = await probeMedia(exportPath);
      await assertMediaProbe(exportProbe, {
        hasVideo: true,
        hasAudio: true,
        width: 1080,
        height: 1920,
        minDurationSec: 1.0,
      });
      const exportLufs = await measureLoudness(exportPath);
      assert.ok(Number.isFinite(exportLufs.integratedLufs));
    } finally {
      await ws.close();
      await server.deleteProject(project.id);
    }

    const getDeleted = await server.request(`/api/v1/projects/${project.id}`);
    await assertHttpError(getDeleted, 404);
  });

  it("exercises /mcp Streamable HTTP and solaris-mcp stdio JSON-RPC bridges", async () => {
    const httpMcp = createMcpHttpClient(server.url);
    try {
      const init = await httpMcp.initialize();
      assert.ok(init.protocolVersion);
      assert.ok(httpMcp.getSessionId(), "Expected Mcp-Session-Id header");

      const tools = await httpMcp.listTools();
      assert.ok(
        tools.length >= 37,
        `Expected >= 37 MCP tools, got ${tools.length}`
      );

      // Dotted and underscore tool names must both succeed.
      const dottedRes = await httpMcp.callToolRaw("project.list", {});
      assertMcpToolOk(dottedRes);

      const underscoreRes = await httpMcp.callToolRaw("project_list", {});
      assertMcpToolOk(underscoreRes);

      const lintRes = await httpMcp.callToolRaw("gfx.lint_html", {
        html: createGfxHtmlFixture("broken_fetch"),
      });
      const lintOk = assertMcpToolOk(lintRes);
      assert.equal(lintOk.structuredContent?.valid, false);

      // Missing project yields tool-level `isError: true`.
      const missingRes = await httpMcp.callToolRaw("project.get", {
        project_id: "nonexistent-e2e-project",
      });
      assertMcpToolError(missingRes, "not found");

      // Unknown tool yields JSON-RPC `-32602`.
      const unknownToolRes = await httpMcp.callToolRaw("no.such.tool", {});
      assertJsonRpcError(unknownToolRes, -32602);

      const notifyRes = await httpMcp.notify("notifications/cancelled", {
        requestId: 999,
      });
      assert.equal(notifyRes.status, 202);

      const delStatus = await httpMcp.deleteSession();
      assert.equal(delStatus, 204);
    } finally {
      await httpMcp.close();
    }

    const stdioMcp = await startMcpStdioClient(server.url);
    try {
      const init = await stdioMcp.initialize();
      assert.ok(init.protocolVersion);

      const tools = await stdioMcp.listTools();
      assert.ok(tools.length >= 37);

      const res = await stdioMcp.callToolRaw("project.list", {});
      assertMcpToolOk(res);

      const underscoreStdioRes = await stdioMcp.callToolRaw("project_list", {});
      assertMcpToolOk(underscoreStdioRes);

      const errRes = await stdioMcp.callToolRaw("nonexistent.tool", {});
      assertJsonRpcError(errRes, -32602);
    } finally {
      await stdioMcp.close();
    }
  });
});
