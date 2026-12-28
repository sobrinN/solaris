import { memo, useCallback, useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";
import { Activity } from "lucide-react";
import type { ColorGrade } from "@solaris/engine-client";
import type { LiveAudioLevels } from "../../lib/audioEngine";
import type { PlayheadStore } from "../../lib/playheadStore";
import {
  formatLoudnessMeterText,
  formatVectorscopeAriaLabel,
  formatWaveformAriaLabel,
} from "../../lib/studioAccessibility";
import { FluidBar } from "../ui/FluidBar";
import {
  WAVEFORM_PAD_L,
  WAVEFORM_PAD_R,
  WAVEFORM_PAD_Y,
  rasterizeSyntheticVectorscope,
  rasterizeSyntheticWaveform,
  rasterizeVectorscopeFrame,
  rasterizeWaveformFrame,
  type SampledPixelFrame,
} from "../../lib/scopeRasterizer";
import {
  ScopeRasterizerWorkerClient,
  type ScopeWorkerRenderedFrame,
} from "../../lib/scopeRasterizerWorkerCore";
import { SolarPane, SolarSection } from "../ui/SolarPane";

export type { SampledPixelFrame };

interface ScopeRenderCache {
  width: number;
  height: number;
  graticuleCanvas: HTMLCanvasElement;
  basePixels32: Uint32Array;
  imageData: ImageData;
  frame32: Uint32Array;
}

function buildWaveformCache(w: number, h: number): ScopeRenderCache | null {
  if (typeof document === "undefined" || w <= 0 || h <= 0) return null;
  const graticuleCanvas = document.createElement("canvas");
  graticuleCanvas.width = w;
  graticuleCanvas.height = h;
  const gCtx = graticuleCanvas.getContext("2d", { willReadFrequently: true });
  if (!gCtx) return null;

  const plotH = h - WAVEFORM_PAD_Y * 2;
  gCtx.clearRect(0, 0, w, h);

  // Broadcast IRE graticule (100, 75, 50, 25, 0)
  gCtx.font = '600 9px "Sora Variable", "Sora", sans-serif';
  gCtx.textAlign = "right";
  gCtx.textBaseline = "middle";
  for (const [ire, frac] of [
    ["100", 0],
    ["75", 0.25],
    ["50", 0.5],
    ["25", 0.75],
    ["0", 1],
  ] as const) {
    const y = WAVEFORM_PAD_Y + plotH * frac;
    gCtx.strokeStyle =
      ire === "50" ? "rgba(247,245,239,0.16)" : "rgba(247,245,239,0.065)";
    gCtx.lineWidth = 1;
    if (ire === "50") gCtx.setLineDash([3, 3]);
    gCtx.beginPath();
    gCtx.moveTo(WAVEFORM_PAD_L, y);
    gCtx.lineTo(w - WAVEFORM_PAD_R, y);
    gCtx.stroke();
    if (ire === "50") gCtx.setLineDash([]);
    gCtx.fillStyle = "#968f86";
    gCtx.fillText(ire, WAVEFORM_PAD_L - 5, y);
  }

  const baseImage = gCtx.getImageData(0, 0, w, h);
  const basePixels32 = new Uint32Array(baseImage.data.buffer);
  const imageData = gCtx.createImageData(w, h);
  const frame32 = new Uint32Array(imageData.data.buffer);

  return { width: w, height: h, graticuleCanvas, basePixels32, imageData, frame32 };
}

function buildVectorscopeCache(size: number): ScopeRenderCache | null {
  if (typeof document === "undefined" || size <= 0) return null;
  const graticuleCanvas = document.createElement("canvas");
  graticuleCanvas.width = size;
  graticuleCanvas.height = size;
  const gCtx = graticuleCanvas.getContext("2d", { willReadFrequently: true });
  if (!gCtx) return null;

  const cx = size / 2;
  const cy = size / 2;
  const r = size * 0.42;

  gCtx.clearRect(0, 0, size, size);

  // Concentric 100%, 75%, 50%, 25% saturation rings
  for (const [frac, alpha] of [
    [1, 0.16],
    [0.75, 0.06],
    [0.5, 0.09],
    [0.25, 0.05],
  ] as const) {
    gCtx.strokeStyle = `rgba(247,245,239,${alpha})`;
    gCtx.lineWidth = 1;
    gCtx.beginPath();
    gCtx.arc(cx, cy, r * frac, 0, Math.PI * 2);
    gCtx.stroke();
  }

  // Outer 30-degree degree ticks
  gCtx.strokeStyle = "rgba(247,245,239,0.16)";
  for (let deg = 0; deg < 360; deg += 30) {
    const rad = (deg * Math.PI) / 180;
    gCtx.beginPath();
    gCtx.moveTo(cx + Math.cos(rad) * (r * 0.96), cy - Math.sin(rad) * (r * 0.96));
    gCtx.lineTo(cx + Math.cos(rad) * r, cy - Math.sin(rad) * r);
    gCtx.stroke();
  }

  // Crosshair axes
  gCtx.strokeStyle = "rgba(247,245,239,0.08)";
  gCtx.beginPath();
  gCtx.moveTo(cx - r, cy);
  gCtx.lineTo(cx + r, cy);
  gCtx.moveTo(cx, cy - r);
  gCtx.lineTo(cx, cy + r);
  gCtx.stroke();

  // Rec.709 color target reticles & micro-labels around perimeter
  const targets: Array<[string, number, string]> = [
    ["R", 103, "rgba(251,113,133,0.75)"],
    ["Y", 167, "rgba(247,183,51,0.8)"],
    ["G", 241, "rgba(52,211,153,0.75)"],
    ["C", 283, "rgba(56,189,248,0.75)"],
    ["B", 347, "rgba(96,165,250,0.75)"],
    ["M", 61, "rgba(167,139,250,0.75)"],
  ];
  gCtx.font = '600 9px "Sora Variable", "Sora", sans-serif';
  gCtx.textAlign = "center";
  gCtx.textBaseline = "middle";
  for (const [label, deg, col] of targets) {
    const rad = (deg * Math.PI) / 180;
    const tx = cx + Math.cos(rad) * (r * 0.86);
    const ty = cy - Math.sin(rad) * (r * 0.86);
    gCtx.strokeStyle = col;
    gCtx.strokeRect(tx - 6, ty - 6, 12, 12);
    gCtx.fillStyle = col;
    gCtx.fillText(label, tx, ty);
  }

  // Authentic SMPTE I-line / Skin-tone vector (~123 deg CCW from +Cb)
  const skinAngle = (123 * Math.PI) / 180;
  gCtx.strokeStyle = "rgba(247,183,51,0.48)";
  gCtx.beginPath();
  gCtx.moveTo(cx, cy);
  gCtx.lineTo(cx + Math.cos(skinAngle) * r, cy - Math.sin(skinAngle) * r);
  gCtx.stroke();

  const baseImage = gCtx.getImageData(0, 0, size, size);
  const basePixels32 = new Uint32Array(baseImage.data.buffer);
  const imageData = gCtx.createImageData(size, size);
  const frame32 = new Uint32Array(imageData.data.buffer);

  return { width: size, height: size, graticuleCanvas, basePixels32, imageData, frame32 };
}

function paintScopePixels(
  canvas: HTMLCanvasElement | null,
  pixels: Uint8ClampedArray,
  width: number,
  height: number,
): void {
  if (!canvas || canvas.width !== width || canvas.height !== height) return;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  let imageData: ImageData;
  if (typeof ImageData === "function") {
    imageData = new ImageData(
      pixels as Uint8ClampedArray<ArrayBuffer>,
      width,
      height,
    );
  } else {
    imageData = ctx.createImageData(width, height);
    imageData.data.set(pixels);
  }
  ctx.putImageData(imageData, 0, 0);
}

export interface BroadcastScopesHandle {
  drawPixelFrame: (frame: SampledPixelFrame | null) => void;
  setLiveMeters: (levels: LiveAudioLevels | null) => void;
}

interface BroadcastScopesProps {
  scopesRef?: Ref<BroadcastScopesHandle>;
  grade: ColorGrade;
  playheadStore: PlayheadStore;
  integratedLufs?: number | null;
  voiceLevelPct?: number;
  musicLevelPct?: number;
  /** When true, omits the outer SolarPane header/border for embedding inside SolarDialogBody. */
  embedded?: boolean;
  /** Optional callback fired once after mount so lazy-loaded scopes can flush a pending frame. */
  onReady?: () => void;
}

export const BroadcastScopes = memo(function BroadcastScopes({
  scopesRef,
  grade,
  playheadStore,
  integratedLufs,
  voiceLevelPct = 0,
  musicLevelPct = 0,
  embedded = false,
  onReady,
}: BroadcastScopesProps) {
  const waveContainerRef = useRef<HTMLDivElement | null>(null);
  const vecContainerRef = useRef<HTMLDivElement | null>(null);
  const waveRef = useRef<HTMLCanvasElement | null>(null);
  const vecRef = useRef<HTMLCanvasElement | null>(null);
  const waveCacheRef = useRef<ScopeRenderCache | null>(null);
  const vecCacheRef = useRef<ScopeRenderCache | null>(null);
  const hasLiveFrameRef = useRef<boolean>(false);
  const lastLiveFrameRef = useRef<SampledPixelFrame | null>(null);
  const workerClientRef = useRef<ScopeRasterizerWorkerClient | null>(null);
  const gradeRef = useRef<ColorGrade>(grade);
  gradeRef.current = grade;
  const [hasLiveFrame, setHasLiveFrame] = useState(false);
  const [liveMeters, setLiveMeters] = useState<LiveAudioLevels | null>(null);

  const getOrCreateWorkerClient = useCallback(() => {
    if (workerClientRef.current) return workerClientRef.current;
    const client = new ScopeRasterizerWorkerClient({
      createWorker: () => {
        if (typeof Worker === "undefined") return null;
        return new Worker(
          new URL("../../lib/scopeRasterizer.worker.ts", import.meta.url),
          { type: "module" },
        );
      },
      onRendered: (rendered: ScopeWorkerRenderedFrame) => {
        paintScopePixels(
          waveRef.current,
          rendered.waveformPixels,
          rendered.waveformWidth,
          rendered.waveformHeight,
        );
        paintScopePixels(
          vecRef.current,
          rendered.vectorscopePixels,
          rendered.vectorscopeSize,
          rendered.vectorscopeSize,
        );
      },
    });
    workerClientRef.current = client;
    return client;
  }, []);

  useEffect(() => {
    return () => {
      workerClientRef.current?.dispose();
      workerClientRef.current = null;
    };
  }, []);

  const drawWaveform = useCallback((frame: SampledPixelFrame | null) => {
    const canvas = waveRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const w = canvas.width;
    const h = canvas.height;
    let cache = waveCacheRef.current;
    if (!cache || cache.width !== w || cache.height !== h) {
      cache = buildWaveformCache(w, h);
      waveCacheRef.current = cache;
    }
    if (!cache) return;

    cache.frame32.set(cache.basePixels32);
    if (frame && frame.data.length > 0) {
      rasterizeWaveformFrame(cache.imageData.data, w, h, frame);
    } else {
      rasterizeSyntheticWaveform(
        cache.imageData.data,
        w,
        h,
        gradeRef.current,
        playheadStore.getTime(),
      );
    }
    ctx.putImageData(cache.imageData, 0, 0);
  }, [playheadStore]);

  const drawVectorscope = useCallback((frame: SampledPixelFrame | null) => {
    const canvas = vecRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const size = canvas.width;
    let cache = vecCacheRef.current;
    if (!cache || cache.width !== size || cache.height !== size) {
      cache = buildVectorscopeCache(size);
      vecCacheRef.current = cache;
    }
    if (!cache) return;

    cache.frame32.set(cache.basePixels32);
    if (frame && frame.data.length > 0) {
      rasterizeVectorscopeFrame(cache.imageData.data, size, frame);
    } else {
      rasterizeSyntheticVectorscope(
        cache.imageData.data,
        size,
        gradeRef.current,
        playheadStore.getTime(),
      );
    }
    ctx.putImageData(cache.imageData, 0, 0);
  }, [playheadStore]);

  useImperativeHandle(
    scopesRef,
    () => ({
      drawPixelFrame: (frame: SampledPixelFrame | null) => {
        const live = Boolean(frame && frame.data.length > 0);
        hasLiveFrameRef.current = live;
        // Clone pixels before worker transfer detaches frame.data.buffer so ResizeObserver redraws stay live.
        lastLiveFrameRef.current =
          live && frame ? { ...frame, data: frame.data.slice() } : null;
        setHasLiveFrame((prev) => (prev === live ? prev : live));

        if (!live || !frame) {
          workerClientRef.current?.invalidatePending();
          drawWaveform(null);
          drawVectorscope(null);
          return;
        }

        const waveCanvas = waveRef.current;
        const vecCanvas = vecRef.current;
        if (waveCanvas && vecCanvas) {
          const w = waveCanvas.width;
          const h = waveCanvas.height;
          let waveCache = waveCacheRef.current;
          if (!waveCache || waveCache.width !== w || waveCache.height !== h) {
            waveCache = buildWaveformCache(w, h);
            waveCacheRef.current = waveCache;
          }
          const size = vecCanvas.width;
          let vecCache = vecCacheRef.current;
          if (!vecCache || vecCache.width !== size || vecCache.height !== size) {
            vecCache = buildVectorscopeCache(size);
            vecCacheRef.current = vecCache;
          }
          if (waveCache && vecCache) {
            const workerClient = getOrCreateWorkerClient();
            if (
              workerClient.isAvailable() &&
              workerClient.configureGraticules(
                w,
                h,
                waveCache.basePixels32,
                size,
                vecCache.basePixels32,
              )
            ) {
              const status = workerClient.submitFrame(frame);
              if (status === "queued" || status === "dropped") {
                return;
              }
            }
          }
        }

        drawWaveform(frame);
        drawVectorscope(frame);
      },
      setLiveMeters: (levels: LiveAudioLevels | null) => {
        setLiveMeters((prev) => {
          if (prev === levels) return prev;
          if (!prev || !levels) return levels;
          if (
            prev.voicePct === levels.voicePct &&
            prev.musicPct === levels.musicPct &&
            prev.momentaryLufs === levels.momentaryLufs
          ) {
            return prev;
          }
          return levels;
        });
      },
    }),
    [drawWaveform, drawVectorscope, getOrCreateWorkerClient],
  );

  useEffect(() => {
    if (hasLiveFrameRef.current) return;
    drawWaveform(null);
    drawVectorscope(null);
  }, [grade, drawWaveform, drawVectorscope]);

  useEffect(() => {
    onReady?.();
  }, [onReady]);

  // Keep canvas backing dimensions synchronized with layout size (including when mounted inside SolarDialogBody)
  useEffect(() => {
    const syncCanvasSizes = () => {
      let resized = false;
      const waveContainer = waveContainerRef.current;
      const waveCanvas = waveRef.current;
      if (waveContainer && waveCanvas) {
        const rect = waveContainer.getBoundingClientRect();
        const nextW = Math.max(180, Math.round(rect.width));
        const nextH = Math.max(100, Math.round(rect.height));
        if (rect.width > 0 && rect.height > 0 && (waveCanvas.width !== nextW || waveCanvas.height !== nextH)) {
          waveCanvas.width = nextW;
          waveCanvas.height = nextH;
          resized = true;
        }
      }

      const vecContainer = vecContainerRef.current;
      const vecCanvas = vecRef.current;
      if (vecContainer && vecCanvas) {
        const rect = vecContainer.getBoundingClientRect();
        const available = Math.min(rect.width, rect.height, 220);
        const nextSize = Math.max(140, Math.round(available));
        if (rect.width > 0 && rect.height > 0 && (vecCanvas.width !== nextSize || vecCanvas.height !== nextSize)) {
          vecCanvas.width = nextSize;
          vecCanvas.height = nextSize;
          resized = true;
        }
      }

      if (resized) {
        drawWaveform(lastLiveFrameRef.current);
        drawVectorscope(lastLiveFrameRef.current);
      }
    };

    const rafId = typeof requestAnimationFrame === "function"
      ? requestAnimationFrame(syncCanvasSizes)
      : 0;

    if (typeof ResizeObserver === "undefined") {
      return () => {
        if (rafId && typeof cancelAnimationFrame === "function") {
          cancelAnimationFrame(rafId);
        }
      };
    }

    const ro = new ResizeObserver(syncCanvasSizes);
    if (waveContainerRef.current) ro.observe(waveContainerRef.current);
    if (vecContainerRef.current) ro.observe(vecContainerRef.current);

    return () => {
      if (rafId && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(rafId);
      }
      ro.disconnect();
    };
  }, [drawWaveform, drawVectorscope]);

  const hasLiveMeters = liveMeters !== null;
  const displayLufs = hasLiveMeters
    ? (liveMeters?.momentaryLufs ?? integratedLufs)
    : integratedLufs;
  const displayVoice = hasLiveMeters ? (liveMeters?.voicePct ?? 0) : voiceLevelPct;
  const displayMusic = hasLiveMeters ? (liveMeters?.musicPct ?? 0) : musicLevelPct;

  const lufsText =
    typeof displayLufs === "number" ? `${displayLufs.toFixed(1)} LUFS` : "-- LUFS";
  const clampedVoice = Math.max(0, Math.min(100, Math.round(displayVoice)));
  const clampedMusic = Math.max(0, Math.min(100, Math.round(displayMusic)));

  const scopesBody = (
      <div className={embedded ? "flex min-h-0 flex-1 flex-col gap-3" : "solaris-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-2"}>
        <SolarSection
          title="Waveform · Luma"
          titleClassName="break-words"
          headerClassName="flex shrink-0 flex-wrap items-center justify-between gap-x-1.5 gap-y-0.5 px-0.5 text-3xs leading-tight font-semibold uppercase tracking-[0.1em] text-areia/55"
          actions={<span className="tabular-nums text-text-muted">IRE</span>}
          className="flex min-h-[6rem] flex-1 flex-col gap-1"
        >
          <div
            ref={waveContainerRef}
            className="min-h-[3.5rem] flex-1 overflow-hidden rounded-lg border border-areia/[0.08] bg-void/95"
          >
            <canvas
              ref={waveRef}
              width={320}
              height={150}
              role="img"
              aria-label={formatWaveformAriaLabel(hasLiveFrame)}
              className="h-full w-full"
            />
          </div>
        </SolarSection>

        <SolarSection
          title="Vectorscope"
          titleClassName="break-words"
          headerClassName="flex shrink-0 flex-wrap items-center justify-between gap-x-1.5 gap-y-0.5 px-0.5 text-3xs leading-tight font-semibold uppercase tracking-[0.08em] text-areia/55"
          actions={
            <span
              className="text-amarelo-ideias/80"
              title="Rec.709 Cb/Cr with 123° Skin-Tone I-Line"
            >
              123° Skin
            </span>
          }
          className="flex min-h-[6.5rem] flex-1 flex-col gap-1"
        >
          <div
            ref={vecContainerRef}
            className="flex min-h-[4rem] flex-1 items-center justify-center overflow-hidden rounded-lg border border-areia/[0.08] bg-void/95 p-1"
          >
            <canvas
              ref={vecRef}
              width={200}
              height={200}
              role="img"
              aria-label={formatVectorscopeAriaLabel(hasLiveFrame)}
              className="aspect-square h-full max-h-[152px] w-auto max-w-full"
            />
          </div>
        </SolarSection>

        <SolarSection
          data-cursor-anchor="audio.mixer"
          title="Loudness"
          headerClassName="flex flex-wrap items-center justify-between gap-1 text-3xs leading-tight font-semibold uppercase tracking-[0.14em] text-areia/60"
          actions={
            <span className="tabular-nums rounded-full border border-amarelo-ideias/30 bg-amarelo-ideias/10 px-1.5 py-0.5 text-3xs leading-tight font-semibold text-amarelo-ideias">
              {lufsText}
            </span>
          }
          className="shrink-0 space-y-1.5 rounded-lg border border-areia/[0.08] bg-void/85 p-2"
        >
          <div className="space-y-1.5 text-3xs text-areia/70">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <span className="shrink-0 font-medium tracking-wider text-areia/55 @[11rem]:w-9">
                VOICE
              </span>
              <div
                role="meter"
                aria-label="Voice loudness level"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={clampedVoice}
                aria-valuetext={formatLoudnessMeterText(clampedVoice, lufsText)}
                className="relative h-2 min-w-[4rem] flex-1 overflow-hidden rounded-full bg-grafite"
              >
                <div
                  className="h-full origin-left rounded-full bg-track-a1 transition-transform duration-150 motion-reduce:transition-none"
                  style={{ transform: `scaleX(${clampedVoice / 100})` }}
                />
                <span
                  aria-hidden="true"
                  className="pointer-events-none absolute top-0 bottom-0 left-[61.1%] w-[1.5px] bg-amarelo-ideias/75 shadow-[0_0_6px_rgba(247,183,51,0.75)]"
                  title="-14 LUFS target"
                />
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <span className="shrink-0 font-medium tracking-wider text-areia/55 @[11rem]:w-9">
                MUSIC
              </span>
              <div
                role="meter"
                aria-label="Music loudness level"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={clampedMusic}
                aria-valuetext={formatLoudnessMeterText(clampedMusic, lufsText)}
                className="relative h-2 min-w-[4rem] flex-1 overflow-hidden rounded-full bg-grafite"
              >
                <div
                  className="h-full origin-left rounded-full bg-track-a2 transition-transform duration-150 motion-reduce:transition-none"
                  style={{ transform: `scaleX(${clampedMusic / 100})` }}
                />
                <span
                  aria-hidden="true"
                  className="pointer-events-none absolute top-0 bottom-0 left-[61.1%] w-[1.5px] bg-amarelo-ideias/75 shadow-[0_0_6px_rgba(247,183,51,0.75)]"
                  title="-14 LUFS target"
                />
              </div>
            </div>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-x-1 gap-y-0.5 tabular-nums text-4xs leading-tight text-text-muted @[11rem]:pl-11">
            <span>-36</span>
            <span>-24</span>
            <span className="font-semibold text-amarelo-ideias/85">-14</span>
            <span>-6</span>
            <span>0dB</span>
          </div>
        </SolarSection>
      </div>
  );

  if (embedded) {
    return (
      <div
        data-cursor-anchor="scopes.panel"
        className="@container flex h-full min-h-0 flex-col"
      >
        {scopesBody}
      </div>
    );
  }

  return (
    <SolarPane
      as="aside"
      data-cursor-anchor="scopes.panel"
      className="@container solaris-panel flex h-full min-h-0 flex-col overflow-hidden rounded-xl"
    >
      {({ headingId }) => (
        <>
      {/* Fluid Panel Header */}
      <FluidBar size="panel" className="border-b border-areia/[0.08]">
        <div className="flex min-w-0 items-center gap-1.5 text-2xs font-semibold uppercase tracking-[0.14em] text-areia/75">
          <Activity className="h-3 w-3 shrink-0 text-amarelo-ideias" aria-hidden="true" />
          <h2 id={headingId}>Scopes</h2>
        </div>
        <span
          className={`tabular-nums rounded-full border px-2 py-0.5 text-3xs leading-tight font-semibold uppercase tracking-wider ${
            hasLiveFrame
              ? "border-amarelo-ideias/45 bg-amarelo-ideias/12 text-amarelo-ideias"
              : "border-areia/12 bg-void/70 text-areia/55"
          }`}
          title={hasLiveFrame ? "Live WebGL2 graded pixel feed" : "Rec.709 / 0–100 IRE reference"}
        >
          {hasLiveFrame ? "LIVE" : "REC.709"}
        </span>
      </FluidBar>
      {scopesBody}
        </>
      )}
    </SolarPane>
  );
});
