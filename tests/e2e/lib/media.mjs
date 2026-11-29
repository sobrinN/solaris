import { execFile } from "node:child_process";
import { readFile } from "node:fs/promises";
import { promisify } from "node:util";
import { inflateSync } from "node:zlib";

const execFileAsync = promisify(execFile);

const PNG_SIGNATURE = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

function resolveFfprobeBin() {
  return process.env.SOLARIS_FFPROBE_PATH || "ffprobe";
}

function resolveFfmpegBin() {
  return process.env.SOLARIS_FFMPEG_PATH || "ffmpeg";
}

function parseFrameRate(raw) {
  if (!raw || typeof raw !== "string") return null;
  if (raw.includes("/")) {
    const [numStr, denStr] = raw.split("/");
    const num = Number(numStr);
    const den = Number(denStr);
    if (Number.isFinite(num) && Number.isFinite(den) && den > 0) {
      return num / den;
    }
    return null;
  }
  const n = Number(raw);
  return Number.isFinite(n) && n > 0 ? n : null;
}

/**
 * Probes a media file using `ffprobe` JSON output.
 */
export async function probeMedia(filePath) {
  const { stdout } = await execFileAsync(
    resolveFfprobeBin(),
    [
      "-v",
      "quiet",
      "-print_format",
      "json",
      "-show_format",
      "-show_streams",
      filePath,
    ],
    { maxBuffer: 16 * 1024 * 1024 }
  );

  const raw = JSON.parse(stdout);
  const format = raw.format ?? {};
  const streams = Array.isArray(raw.streams) ? raw.streams : [];

  const videoStream =
    streams.find(
      (s) =>
        s.codec_type === "video" &&
        Number(s.disposition?.attached_pic ?? 0) !== 1
    ) ?? null;
  const audioStream = streams.find((s) => s.codec_type === "audio") ?? null;

  const formatDuration = Number(format.duration);
  const videoDuration = Number(videoStream?.duration);
  const audioDuration = Number(audioStream?.duration);
  const durationSec = Number.isFinite(formatDuration)
    ? formatDuration
    : Number.isFinite(videoDuration)
      ? videoDuration
      : Number.isFinite(audioDuration)
        ? audioDuration
        : 0;

  const width = videoStream ? Number(videoStream.width) || 0 : 0;
  const height = videoStream ? Number(videoStream.height) || 0 : 0;
  const fps = videoStream
    ? parseFrameRate(videoStream.avg_frame_rate) ??
      parseFrameRate(videoStream.r_frame_rate)
    : null;

  return {
    raw,
    format,
    streams,
    videoStream,
    audioStream,
    durationSec,
    width,
    height,
    fps,
    codec: videoStream?.codec_name ?? audioStream?.codec_name ?? null,
    pixFmt: videoStream?.pix_fmt ?? null,
    colorTransfer: videoStream?.color_transfer ?? null,
    colorSpace: videoStream?.color_space ?? null,
    hasAudio: Boolean(audioStream),
  };
}

/**
 * Measures integrated loudness (LUFS) via FFmpeg `ebur128=framelog=verbose`.
 */
export async function measureLoudness(filePath) {
  const { stderr } = await execFileAsync(
    resolveFfmpegBin(),
    [
      "-hide_banner",
      "-vn",
      "-i",
      filePath,
      "-af",
      "ebur128=framelog=verbose",
      "-f",
      "null",
      "-",
    ],
    { maxBuffer: 16 * 1024 * 1024 }
  );

  let integratedLufs = null;
  for (const line of stderr.split(/\r?\n/)) {
    const match = line.match(/^\s*I:\s*([^\s]+)\s*LUFS/i);
    if (match) {
      const val = Number(match[1]);
      integratedLufs = Number.isFinite(val) ? val : null;
    }
  }

  return {
    integratedLufs,
    stderr,
  };
}

/**
 * Returns true if the media's primary video stream carries an alpha channel.
 * Checks both `pix_fmt` (e.g. `yuva444p12le`, `rgba`) and container/stream `tags.alpha_mode === "1"` (e.g. VP9 `webm_alpha`).
 */
export async function hasAlphaStream(filePath) {
  const probe = await probeMedia(filePath);
  const vs = probe.videoStream;
  if (!vs) return false;
  const pixFmt = vs.pix_fmt ?? "";
  if (/^(yuva|rgba|bgra|argb|abgr|ya8|ya16|gbrap|pal8)/i.test(pixFmt)) {
    return true;
  }
  const alphaMode = vs.tags?.alpha_mode ?? vs.tags?.ALPHA_MODE;
  return String(alphaMode) === "1";
}

function parsePngBuffer(buf) {
  if (!Buffer.isBuffer(buf)) {
    throw new TypeError("Expected PNG Buffer");
  }
  if (buf.length < 33 || !buf.subarray(0, 8).equals(PNG_SIGNATURE)) {
    throw new Error("Invalid PNG signature");
  }

  let offset = 8;
  let ihdr = null;
  const idatChunks = [];

  while (offset + 12 <= buf.length) {
    const length = buf.readUInt32BE(offset);
    const type = buf.subarray(offset + 4, offset + 8).toString("ascii");
    const dataStart = offset + 8;
    const dataEnd = dataStart + length;
    if (dataEnd + 4 > buf.length) {
      throw new Error(`Truncated PNG chunk '${type}'`);
    }
    const data = buf.subarray(dataStart, dataEnd);
    if (type === "IHDR") {
      if (length < 13) {
        throw new Error(`Invalid IHDR length ${length}`);
      }
      ihdr = {
        width: data.readUInt32BE(0),
        height: data.readUInt32BE(4),
        bitDepth: data[8],
        colorType: data[9],
        compression: data[10],
        filter: data[11],
        interlace: data[12],
      };
    } else if (type === "IDAT") {
      idatChunks.push(data);
    } else if (type === "IEND") {
      break;
    }
    offset = dataEnd + 4;
  }

  if (!ihdr) {
    throw new Error("PNG missing IHDR chunk");
  }

  return { ihdr, idatChunks };
}

/**
 * Reads PNG dimensions and color metadata from the IHDR chunk without external dependencies.
 */
export async function readPngDimensions(filePathOrBuf) {
  const buf = Buffer.isBuffer(filePathOrBuf)
    ? filePathOrBuf
    : await readFile(filePathOrBuf);
  const { ihdr } = parsePngBuffer(buf);
  return {
    width: ihdr.width,
    height: ihdr.height,
    bitDepth: ihdr.bitDepth,
    colorType: ihdr.colorType,
    interlace: ihdr.interlace,
  };
}

function paethPredictor(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

/**
 * Inflates and unfilters 8-bit non-interlaced PNG IDAT scanlines to verify pixels are non-empty / non-uniform.
 */
export async function inspectPngPixels(filePathOrBuf) {
  const buf = Buffer.isBuffer(filePathOrBuf)
    ? filePathOrBuf
    : await readFile(filePathOrBuf);
  const { ihdr, idatChunks } = parsePngBuffer(buf);
  const { width, height, bitDepth, colorType, interlace } = ihdr;

  if (width === 0 || height === 0) {
    throw new Error(`Invalid PNG dimensions ${width}x${height}`);
  }
  if (interlace !== 0) {
    throw new Error(`Unsupported interlaced PNG (interlace=${interlace})`);
  }
  if (bitDepth !== 8) {
    throw new Error(`Unsupported PNG bit depth ${bitDepth} (expected 8)`);
  }

  const channelsMap = {
    0: 1, // Grayscale
    2: 3, // RGB
    4: 2, // Grayscale + Alpha
    6: 4, // RGBA
  };
  const channels = channelsMap[colorType];
  if (!channels) {
    throw new Error(`Unsupported PNG colorType ${colorType}`);
  }

  const raw = inflateSync(Buffer.concat(idatChunks));
  const rowBytes = width * channels;
  const stride = rowBytes + 1;
  if (raw.length < height * stride) {
    throw new Error(
      `Inflated PNG payload too short: got ${raw.length}, expected at least ${height * stride}`
    );
  }

  const pixels = Buffer.alloc(height * rowBytes);
  for (let y = 0; y < height; y++) {
    const srcRowStart = y * stride;
    const filterType = raw[srcRowStart];
    const dstRowStart = y * rowBytes;
    const prevRowStart = (y - 1) * rowBytes;

    for (let x = 0; x < rowBytes; x++) {
      const rawByte = raw[srcRowStart + 1 + x];
      const left = x >= channels ? pixels[dstRowStart + x - channels] : 0;
      const up = y > 0 ? pixels[prevRowStart + x] : 0;
      const upLeft =
        y > 0 && x >= channels ? pixels[prevRowStart + x - channels] : 0;

      let val;
      switch (filterType) {
        case 0:
          val = rawByte;
          break;
        case 1:
          val = (rawByte + left) & 0xff;
          break;
        case 2:
          val = (rawByte + up) & 0xff;
          break;
        case 3:
          val = (rawByte + ((left + up) >> 1)) & 0xff;
          break;
        case 4:
          val = (rawByte + paethPredictor(left, up, upLeft)) & 0xff;
          break;
        default:
          throw new Error(`Unsupported PNG scanline filter type ${filterType}`);
      }
      pixels[dstRowStart + x] = val;
    }
  }

  const totalPixels = width * height;
  let nonZeroPixels = 0;
  let nonTransparentPixels = 0;
  let isUniform = true;

  const firstPixelOffset = 0;
  for (let p = 0; p < totalPixels; p++) {
    const off = p * channels;
    let hasNonZero = false;
    for (let c = 0; c < channels; c++) {
      if (pixels[off + c] !== 0) {
        hasNonZero = true;
      }
      if (isUniform && pixels[off + c] !== pixels[firstPixelOffset + c]) {
        isUniform = false;
      }
    }
    if (hasNonZero) nonZeroPixels += 1;
    if (channels === 2 || channels === 4) {
      if (pixels[off + channels - 1] !== 0) {
        nonTransparentPixels += 1;
      }
    } else if (hasNonZero) {
      nonTransparentPixels += 1;
    }
  }

  return {
    width,
    height,
    colorType,
    bitDepth,
    channels,
    totalPixels,
    nonZeroPixels,
    nonTransparentPixels,
    isUniform,
  };
}
