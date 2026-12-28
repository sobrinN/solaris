import { brandTokensToCss, type GfxBrandTokens } from "./tokens.js";
import {
  GFX_HARNESS_CSP,
  GFX_HARNESS_PRE_BODY_JS,
  GFX_HARNESS_RESET_CSS,
  GFX_HARNESS_SEEK_RUNTIME_JS,
} from "./generatedHarnessAssets.js";

export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function resolvePropValue(props: Record<string, unknown>, key: string): unknown {
  if (Object.hasOwn(props, key)) {
    return props[key];
  }
  if (!key.includes(".")) return undefined;
  let cur: unknown = props;
  for (const part of key.split(".")) {
    if (cur && typeof cur === "object" && Object.hasOwn(cur, part)) {
      cur = (cur as Record<string, unknown>)[part];
    } else {
      return undefined;
    }
  }
  return cur;
}

export function interpolateProps(
  htmlSource: string,
  props: Record<string, unknown>,
): string {
  return htmlSource.replace(/\{\{\s*([a-zA-Z0-9_.-]+)\s*\}\}/g, (_, key: string) => {
    const raw = resolvePropValue(props, key);
    if (raw === undefined || raw === null) return "";
    return escapeHtml(String(raw));
  });
}

export type BundledFontId =
  | "sora"
  | "instrument-serif-normal"
  | "instrument-serif-italic"
  | "inter"
  | "jetbrains-mono";

export interface BundledFontSpec {
  id: BundledFontId;
  family: string;
  style: "normal" | "italic";
  weight: string;
}

export const BUNDLED_FONT_SPECS: Record<BundledFontId, BundledFontSpec> = {
  sora: {
    id: "sora",
    family: "Sora",
    style: "normal",
    weight: "100 800",
  },
  "instrument-serif-normal": {
    id: "instrument-serif-normal",
    family: "Instrument Serif",
    style: "normal",
    weight: "400",
  },
  "instrument-serif-italic": {
    id: "instrument-serif-italic",
    family: "Instrument Serif",
    style: "italic",
    weight: "400",
  },
  inter: {
    id: "inter",
    family: "Inter",
    style: "normal",
    weight: "100 900",
  },
  "jetbrains-mono": {
    id: "jetbrains-mono",
    family: "JetBrains Mono",
    style: "normal",
    weight: "100 800",
  },
};

interface BundledFontFlags {
  instrumentSerif: boolean;
  inter: boolean;
  jetbrainsMono: boolean;
}

const MAX_VAR_UNWRAP_DEPTH = 8;

const CSS_FONT_SIZE_KEYWORDS = new Set([
  "xx-small",
  "x-small",
  "small",
  "medium",
  "large",
  "x-large",
  "xx-large",
  "xxx-large",
  "smaller",
  "larger",
]);

function isAsciiWhitespace(code: number): boolean {
  return code === 32 || code === 9 || code === 10 || code === 13 || code === 12;
}

function isAsciiAlpha(code: number): boolean {
  return (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

function isAsciiDigit(code: number): boolean {
  return code >= 48 && code <= 57;
}

function isCssIdentChar(code: number): boolean {
  return isAsciiAlpha(code) || isAsciiDigit(code) || code === 45 || code === 95;
}

function isHtmlNameChar(code: number): boolean {
  return isCssIdentChar(code) || code === 58;
}

function isJsIdentStart(code: number): boolean {
  return isAsciiAlpha(code) || code === 95 || code === 36;
}

function isJsIdentChar(code: number): boolean {
  return isJsIdentStart(code) || isAsciiDigit(code);
}

function startsWithIgnoreCase(str: string, pos: number, needleLower: string): boolean {
  const nLen = needleLower.length;
  if (pos + nLen > str.length) return false;
  for (let k = 0; k < nLen; k++) {
    let c = str.charCodeAt(pos + k);
    if (c >= 65 && c <= 90) c += 32;
    if (c !== needleLower.charCodeAt(k)) return false;
  }
  return true;
}

function skipCssWsAndComments(css: string, pos: number): number {
  const len = css.length;
  let i = pos;
  while (i < len) {
    if (isAsciiWhitespace(css.charCodeAt(i))) {
      i++;
    } else if (css.charCodeAt(i) === 47 && i + 1 < len && css.charCodeAt(i + 1) === 42) {
      const end = css.indexOf("*/", i + 2);
      i = end === -1 ? len : end + 2;
    } else {
      break;
    }
  }
  return i;
}

function stripCssComments(raw: string): string {
  if (!raw.includes("/*")) return raw;
  const len = raw.length;
  let out = "";
  let i = 0;
  let segStart = 0;
  let quote = 0;
  while (i < len) {
    const c = raw.charCodeAt(i);
    if (quote !== 0) {
      if (c === 92 && i + 1 < len) {
        i += 2;
        continue;
      }
      if (c === quote) quote = 0;
      i++;
    } else if (c === 34 || c === 39) {
      quote = c;
      i++;
    } else if (c === 47 && i + 1 < len && raw.charCodeAt(i + 1) === 42) {
      out += raw.slice(segStart, i) + " ";
      const end = raw.indexOf("*/", i + 2);
      i = end === -1 ? len : end + 2;
      segStart = i;
    } else {
      i++;
    }
  }
  if (segStart < len) out += raw.slice(segStart);
  return out;
}

function stripImportant(value: string): string {
  const trimmed = value.trim();
  const lower = trimmed.toLowerCase();
  if (!lower.endsWith("important")) return trimmed;
  let idx = trimmed.length - "important".length;
  while (idx > 0 && isAsciiWhitespace(trimmed.charCodeAt(idx - 1))) {
    idx--;
  }
  if (idx > 0 && trimmed.charCodeAt(idx - 1) === 33) {
    return trimmed.slice(0, idx - 1).trim();
  }
  return trimmed;
}

function normalizeFontFamilyToken(raw: string): string {
  let s = raw.trim();
  if (s.length >= 2) {
    const first = s.charCodeAt(0);
    const last = s.charCodeAt(s.length - 1);
    if ((first === 34 && last === 34) || (first === 39 && last === 39)) {
      s = s.slice(1, -1).trim();
    }
  }
  if (s.length === 0) return "";
  let out = "";
  let inSpace = false;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (isAsciiWhitespace(c)) {
      if (!inSpace && out.length > 0) {
        out += " ";
        inSpace = true;
      }
    } else {
      inSpace = false;
      out += c >= 65 && c <= 90 ? String.fromCharCode(c + 32) : s[i];
    }
  }
  return out;
}

function matchNormalizedFamily(normalized: string, flags: BundledFontFlags): void {
  if (normalized === "instrument serif" || normalized === "serif") {
    flags.instrumentSerif = true;
  } else if (normalized === "inter") {
    flags.inter = true;
  } else if (
    normalized === "jetbrains mono" ||
    normalized === "jetbrains" ||
    normalized === "monospace"
  ) {
    flags.jetbrainsMono = true;
  }
}

function findTopLevelComma(s: string): number {
  let depth = 0;
  let quote = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (quote !== 0) {
      if (c === 92 && i + 1 < s.length) {
        i++;
        continue;
      }
      if (c === quote) quote = 0;
    } else if (c === 34 || c === 39) {
      quote = c;
    } else if (c === 40) {
      depth++;
    } else if (c === 41) {
      if (depth > 0) depth--;
    } else if (c === 44 && depth === 0) {
      return i;
    }
  }
  return -1;
}

function extractFontFamiliesFromList(
  rawList: string,
  flags: BundledFontFlags,
  depth = 0,
): void {
  if (depth > MAX_VAR_UNWRAP_DEPTH) return;
  const cleaned = stripImportant(stripCssComments(rawList));
  if (cleaned.length === 0) return;

  let parenDepth = 0;
  let quote = 0;
  let itemStart = 0;

  const processItem = (rawItem: string): void => {
    const item = rawItem.trim();
    if (item.length === 0) return;
    if (startsWithIgnoreCase(item, 0, "var(") && item.charCodeAt(item.length - 1) === 41) {
      const inner = item.slice(4, -1);
      const commaIdx = findTopLevelComma(inner);
      if (commaIdx !== -1) {
        extractFontFamiliesFromList(inner.slice(commaIdx + 1), flags, depth + 1);
      }
      return;
    }
    const normalized = normalizeFontFamilyToken(item);
    if (normalized.length > 0) {
      matchNormalizedFamily(normalized, flags);
    }
  };

  for (let i = 0; i < cleaned.length; i++) {
    const c = cleaned.charCodeAt(i);
    if (quote !== 0) {
      if (c === 92 && i + 1 < cleaned.length) {
        i++;
        continue;
      }
      if (c === quote) quote = 0;
    } else if (c === 34 || c === 39) {
      quote = c;
    } else if (c === 40) {
      parenDepth++;
    } else if (c === 41) {
      if (parenDepth > 0) parenDepth--;
    } else if (c === 44 && parenDepth === 0) {
      processItem(cleaned.slice(itemStart, i));
      itemStart = i + 1;
    }
  }
  processItem(cleaned.slice(itemStart));
}

function findTopLevelSlash(token: string): number {
  let depth = 0;
  let quote = 0;
  for (let i = 0; i < token.length; i++) {
    const c = token.charCodeAt(i);
    if (quote !== 0) {
      if (c === 92 && i + 1 < token.length) {
        i++;
        continue;
      }
      if (c === quote) quote = 0;
    } else if (c === 34 || c === 39) {
      quote = c;
    } else if (c === 40) {
      depth++;
    } else if (c === 41) {
      if (depth > 0) depth--;
    } else if (c === 47 && depth === 0) {
      return i;
    }
  }
  return -1;
}

function isCssFontSizeToken(token: string, hasFollowingToken: boolean): boolean {
  const slashIdx = findTopLevelSlash(token);
  const sizePart = (slashIdx === -1 ? token : token.slice(0, slashIdx)).trim();
  if (sizePart.length === 0) return false;
  const lower = sizePart.toLowerCase();

  if (CSS_FONT_SIZE_KEYWORDS.has(lower)) return true;
  if (
    lower.startsWith("calc(") ||
    lower.startsWith("clamp(") ||
    lower.startsWith("min(") ||
    lower.startsWith("max(")
  ) {
    return true;
  }
  if (lower.startsWith("var(") && (slashIdx !== -1 || hasFollowingToken)) {
    return true;
  }

  let i = 0;
  let hasDigit = false;
  while (i < lower.length && isAsciiDigit(lower.charCodeAt(i))) {
    hasDigit = true;
    i++;
  }
  if (i < lower.length && lower.charCodeAt(i) === 46) {
    i++;
    while (i < lower.length && isAsciiDigit(lower.charCodeAt(i))) {
      hasDigit = true;
      i++;
    }
  }
  if (!hasDigit) return false;
  if (i < lower.length) {
    const unitFirst = lower.charCodeAt(i);
    if (unitFirst === 37 || isAsciiAlpha(unitFirst)) {
      return true;
    }
  }
  return slashIdx !== -1;
}

function extractFontFamiliesFromShorthand(rawValue: string, flags: BundledFontFlags): void {
  const cleaned = stripImportant(stripCssComments(rawValue));
  if (cleaned.length === 0) return;

  const tokens: Array<{ start: number; end: number; text: string }> = [];
  const len = cleaned.length;
  let i = 0;
  while (i < len) {
    while (i < len && isAsciiWhitespace(cleaned.charCodeAt(i))) i++;
    if (i >= len) break;
    const start = i;
    let depth = 0;
    let quote = 0;
    while (i < len) {
      const c = cleaned.charCodeAt(i);
      if (quote !== 0) {
        if (c === 92 && i + 1 < len) {
          i += 2;
          continue;
        }
        if (c === quote) quote = 0;
        i++;
      } else if (c === 34 || c === 39) {
        quote = c;
        i++;
      } else if (c === 40) {
        depth++;
        i++;
      } else if (c === 41) {
        if (depth > 0) depth--;
        i++;
      } else if (depth === 0 && isAsciiWhitespace(c)) {
        break;
      } else {
        i++;
      }
    }
    tokens.push({ start, end: i, text: cleaned.slice(start, i) });
  }

    for (let idx = 0; idx < tokens.length; idx++) {
      const tok = tokens[idx];
      if (
        tok.text.toLowerCase().startsWith("var(") &&
        findTopLevelSlash(tok.text) === -1 &&
        idx + 1 < tokens.length &&
        isCssFontSizeToken(tokens[idx + 1].text, idx + 2 < tokens.length)
      ) {
        continue;
      }
      if (!isCssFontSizeToken(tok.text, idx + 1 < tokens.length)) continue;

    let familyTokIdx = idx + 1;
    const slashIdx = findTopLevelSlash(tok.text);
    if (slashIdx !== -1) {
      if (slashIdx === tok.text.length - 1) {
        // e.g. "24px/ 1.2 Inter"
        familyTokIdx = idx + 2;
      }
    } else if (familyTokIdx < tokens.length) {
      const nextText = tokens[familyTokIdx].text;
      if (nextText === "/") {
        familyTokIdx += 2;
      } else if (nextText.startsWith("/")) {
        familyTokIdx += 1;
      }
    }

    if (familyTokIdx < tokens.length) {
      extractFontFamiliesFromList(cleaned.slice(tokens[familyTokIdx].start), flags);
    }
    return;
  }
}

function scanCssDeclarations(css: string, flags: BundledFontFlags): void {
  const len = css.length;
  let i = 0;
  let atDeclStart = true;

  while (i < len) {
    i = skipCssWsAndComments(css, i);
    if (i >= len) break;

    const c = css.charCodeAt(i);
    if (c === 59 || c === 123 || c === 125) {
      // ';', '{', '}'
      i++;
      atDeclStart = true;
      continue;
    }

    if (atDeclStart && isCssIdentChar(c)) {
      const propStart = i;
      while (i < len && isCssIdentChar(css.charCodeAt(i))) i++;
      const propEnd = i;
      i = skipCssWsAndComments(css, i);
      if (i < len && css.charCodeAt(i) === 58) {
        // ':'
        i++;
        const propName = css.slice(propStart, propEnd).toLowerCase();
        const valStart = i;
        let quote = 0;
        let parenDepth = 0;
        let stoppedAtOpenBrace = false;

        while (i < len) {
          const ch = css.charCodeAt(i);
          if (quote !== 0) {
            if (ch === 92 && i + 1 < len) {
              i += 2;
              continue;
            }
            if (ch === quote) quote = 0;
            i++;
          } else if (ch === 34 || ch === 39) {
            quote = ch;
            i++;
          } else if (ch === 47 && i + 1 < len && css.charCodeAt(i + 1) === 42) {
            const end = css.indexOf("*/", i + 2);
            i = end === -1 ? len : end + 2;
          } else if (ch === 40) {
            parenDepth++;
            i++;
          } else if (ch === 41) {
            if (parenDepth > 0) parenDepth--;
            i++;
          } else if (parenDepth === 0 && (ch === 59 || ch === 125 || ch === 123)) {
            if (ch === 123) stoppedAtOpenBrace = true;
            break;
          } else {
            i++;
          }
        }

        if (!stoppedAtOpenBrace) {
          if (propName === "font-family") {
            extractFontFamiliesFromList(css.slice(valStart, i), flags);
          } else if (propName === "font") {
            extractFontFamiliesFromShorthand(css.slice(valStart, i), flags);
          }
        }

        if (i < len) {
          i++;
        }
        atDeclStart = true;
        continue;
      }
      atDeclStart = false;
      continue;
    }

    if (c === 34 || c === 39) {
      const quote = c;
      i++;
      while (i < len) {
        const ch = css.charCodeAt(i);
        if (ch === 92 && i + 1 < len) {
          i += 2;
          continue;
        }
        i++;
        if (ch === quote) break;
      }
    } else {
      i++;
    }
    atDeclStart = false;
  }
}

function unescapeHtmlQuotes(raw: string): string {
  if (!raw.includes("&")) return raw;
  return raw
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'");
}

function skipJsWsAndComments(js: string, pos: number): number {
  const len = js.length;
  let i = pos;
  while (i < len) {
    const c = js.charCodeAt(i);
    if (isAsciiWhitespace(c)) {
      i++;
    } else if (c === 47 && i + 1 < len && js.charCodeAt(i + 1) === 47) {
      const nl = js.indexOf("\n", i + 2);
      i = nl === -1 ? len : nl + 1;
    } else if (c === 47 && i + 1 < len && js.charCodeAt(i + 1) === 42) {
      const end = js.indexOf("*/", i + 2);
      i = end === -1 ? len : end + 2;
    } else {
      break;
    }
  }
  return i;
}

function readJsStringLiteral(js: string, pos: number): { value: string; next: number } | null {
  const len = js.length;
  if (pos >= len) return null;
  const quote = js.charCodeAt(pos);
  if (quote !== 34 && quote !== 39 && quote !== 96) return null;

  let i = pos + 1;
  let out = "";
  let segStart = i;
  while (i < len) {
    const c = js.charCodeAt(i);
    if (c === 92 && i + 1 < len) {
      out += js.slice(segStart, i);
      const esc = js.charCodeAt(i + 1);
      if (esc === 34 || esc === 39 || esc === 96 || esc === 92) {
        out += js[i + 1];
      } else {
        out += js.slice(i, i + 2);
      }
      i += 2;
      segStart = i;
      continue;
    }
    if (c === quote) {
      out += js.slice(segStart, i);
      return { value: out, next: i + 1 };
    }
    i++;
  }
  out += js.slice(segStart, len);
  return { value: out, next: len };
}

function scanScriptFontAssignments(js: string, flags: BundledFontFlags): void {
  const len = js.length;
  let i = 0;

  while (i < len) {
    i = skipJsWsAndComments(js, i);
    if (i >= len) break;

    const c = js.charCodeAt(i);
    if (c === 34 || c === 39 || c === 96) {
      const lit = readJsStringLiteral(js, i);
      if (!lit) {
        i++;
        continue;
      }
      i = lit.next;
      if (lit.value === "fontFamily") {
        let j = skipJsWsAndComments(js, i);
        let expectAssign = false;
        if (j < len && js.charCodeAt(j) === 93) {
          // ']' in style["fontFamily"] = ...
          j = skipJsWsAndComments(js, j + 1);
          expectAssign = true;
        }
        if (
          j < len &&
          ((js.charCodeAt(j) === 61 && (j + 1 >= len || js.charCodeAt(j + 1) !== 61)) ||
            (!expectAssign && js.charCodeAt(j) === 58))
        ) {
          j = skipJsWsAndComments(js, j + 1);
          const rhs = readJsStringLiteral(js, j);
          if (rhs) {
            extractFontFamiliesFromList(rhs.value, flags);
            i = rhs.next;
          }
        }
      }
      continue;
    }

    if (isJsIdentStart(c)) {
      const start = i;
      i++;
      while (i < len && isJsIdentChar(js.charCodeAt(i))) i++;
      if (js.slice(start, i) === "fontFamily") {
        let j = skipJsWsAndComments(js, i);
        let prev = start;
        while (prev > 0 && isAsciiWhitespace(js.charCodeAt(prev - 1))) prev--;
        const isTernaryBranch = prev > 0 && js.charCodeAt(prev - 1) === 63; // '?'
        if (
          j < len &&
          ((js.charCodeAt(j) === 61 && (j + 1 >= len || js.charCodeAt(j + 1) !== 61)) ||
            (!isTernaryBranch && js.charCodeAt(j) === 58))
        ) {
          j = skipJsWsAndComments(js, j + 1);
          const rhs = readJsStringLiteral(js, j);
          if (rhs) {
            extractFontFamiliesFromList(rhs.value, flags);
            i = rhs.next;
          }
        }
      }
      continue;
    }

    i++;
  }
}

function findClosingTag(html: string, pos: number, tagLower: string): { contentEnd: number; afterTag: number } {
  const len = html.length;
  const closePrefix = `</${tagLower}`;
  let i = pos;
  while (i < len) {
    const lt = html.indexOf("<", i);
    if (lt === -1) return { contentEnd: len, afterTag: len };
    if (startsWithIgnoreCase(html, lt, closePrefix)) {
      const afterName = lt + closePrefix.length;
      if (
        afterName >= len ||
        html.charCodeAt(afterName) === 62 ||
        isAsciiWhitespace(html.charCodeAt(afterName))
      ) {
        const gt = html.indexOf(">", afterName);
        return { contentEnd: lt, afterTag: gt === -1 ? len : gt + 1 };
      }
    }
    i = lt + 1;
  }
  return { contentEnd: len, afterTag: len };
}

function scanHtmlForFontDeclarations(html: string, flags: BundledFontFlags): void {
  const len = html.length;
  let i = 0;

  while (i < len) {
    const lt = html.indexOf("<", i);
    if (lt === -1) break;
    i = lt + 1;
    if (i >= len) break;

    if (html.startsWith("!--", i)) {
      const end = html.indexOf("-->", i + 3);
      i = end === -1 ? len : end + 3;
      continue;
    }

    if (html.charCodeAt(i) === 47 || html.charCodeAt(i) === 33) {
      // Closing tag or declaration (</...>, <!DOCTYPE ...>)
      const gt = html.indexOf(">", i + 1);
      i = gt === -1 ? len : gt + 1;
      continue;
    }

    if (!isAsciiAlpha(html.charCodeAt(i))) {
      continue;
    }

    const tagStart = i;
    while (i < len && isHtmlNameChar(html.charCodeAt(i))) i++;
    const tagName = html.slice(tagStart, i).toLowerCase();

    // Parse attributes of this opening tag
    while (i < len) {
      while (i < len && isAsciiWhitespace(html.charCodeAt(i))) i++;
      if (i >= len) break;
      const c = html.charCodeAt(i);
      if (c === 62) {
        i++;
        break;
      }
      if (c === 47) {
        i++;
        continue;
      }

      if (!isHtmlNameChar(c)) {
        i++;
        continue;
      }

      const attrStart = i;
      while (i < len && isHtmlNameChar(html.charCodeAt(i))) i++;
      const attrName = html.slice(attrStart, i).toLowerCase();

      while (i < len && isAsciiWhitespace(html.charCodeAt(i))) i++;
      let attrValue: string | null = null;
      if (i < len && html.charCodeAt(i) === 61) {
        i++;
        while (i < len && isAsciiWhitespace(html.charCodeAt(i))) i++;
        if (i < len) {
          const q = html.charCodeAt(i);
          if (q === 34 || q === 39) {
            i++;
            const valStart = i;
            const endQ = html.indexOf(q === 34 ? '"' : "'", i);
            if (endQ === -1) {
              attrValue = html.slice(valStart);
              i = len;
            } else {
              attrValue = html.slice(valStart, endQ);
              i = endQ + 1;
            }
          } else {
            const valStart = i;
            while (
              i < len &&
              !isAsciiWhitespace(html.charCodeAt(i)) &&
              html.charCodeAt(i) !== 62
            ) {
              i++;
            }
            attrValue = html.slice(valStart, i);
          }
        }
      }

      if (attrName === "style" && attrValue !== null && attrValue.length > 0) {
        scanCssDeclarations(unescapeHtmlQuotes(attrValue), flags);
      }
    }

    if (tagName === "style") {
      const { contentEnd, afterTag } = findClosingTag(html, i, "style");
      scanCssDeclarations(html.slice(i, contentEnd), flags);
      i = afterTag;
    } else if (tagName === "script") {
      const { contentEnd, afterTag } = findClosingTag(html, i, "script");
      scanScriptFontAssignments(html.slice(i, contentEnd), flags);
      i = afterTag;
    }
  }
}

export function selectBundledFontIds(
  htmlSource: string,
  brandTokens: GfxBrandTokens,
): BundledFontId[] {
  const flags: BundledFontFlags = {
    instrumentSerif: false,
    inter: false,
    jetbrainsMono: false,
  };

  scanHtmlForFontDeclarations(htmlSource, flags);
  extractFontFamiliesFromList(brandTokens.font_display, flags);
  extractFontFamiliesFromList(brandTokens.font_body, flags);

  const ids: BundledFontId[] = ["sora"];
  if (flags.instrumentSerif) {
    ids.push("instrument-serif-normal", "instrument-serif-italic");
  }
  if (flags.inter) {
    ids.push("inter");
  }
  if (flags.jetbrainsMono) {
    ids.push("jetbrains-mono");
  }
  return ids;
}

export function buildBundledFontsCss(
  fontIds: readonly BundledFontId[],
  base64ByFontId: Partial<Record<BundledFontId, string>>,
): string {
  const blocks: string[] = [];
  for (const id of fontIds) {
    const base64 = base64ByFontId[id];
    if (!base64) continue;
    const spec = BUNDLED_FONT_SPECS[id];
    blocks.push(`@font-face {
  font-family: "${spec.family}";
  font-style: ${spec.style};
  font-weight: ${spec.weight};
  font-display: block;
  src: url("data:font/woff2;base64,${base64}") format("woff2");
}`);
  }
  return blocks.join("\n");
}

function stripClosingStyleTags(css: string): string {
  let safe = css;
  let prev: string;
  do {
    prev = safe;
    safe = safe.replace(/<\s*\/\s*style/gi, "");
  } while (safe !== prev);
  return safe;
}

function escapeClosingScriptTags(raw: string): string {
  return raw.replace(/<\/script/gi, "<\\/script");
}

interface GfxHarnessConfig {
  duration: number;
  initialTime: number;
  enablePostMessageBridge: boolean;
  preserveLastSeekOnReload: boolean;
  fallbackToInitialOnNonFinite: boolean;
}

export interface BuildGfxDocOptions {
  htmlSource: string;
  props: Record<string, unknown>;
  brandTokens: GfxBrandTokens;
  durationSec: number;
  initialTimeSec?: number;
  fontCss?: string;
}

export interface BuildGfxDocCoreOptions extends BuildGfxDocOptions {
  bundledFontsCss?: string;
  gsapSource: string;
}

export function buildSandboxedGfxDocCore({
  htmlSource,
  props,
  brandTokens,
  durationSec,
  initialTimeSec = 0,
  fontCss = "",
  bundledFontsCss = "",
  gsapSource,
}: BuildGfxDocCoreOptions): string {
  const bodyContent = interpolateProps(htmlSource, props);
  const cssTokens = brandTokensToCss(brandTokens);
  const finiteDuration = Number.isFinite(durationSec) && durationSec > 0 ? durationSec : 3;
  const safeDuration = Math.max(0.1, finiteDuration);
  const finiteInitial = Number.isFinite(initialTimeSec) && initialTimeSec >= 0 ? initialTimeSec : 0;
  const safeInitial = Math.max(0, Math.min(safeDuration, finiteInitial));
  const safeBundledFontsCss = stripClosingStyleTags(bundledFontsCss);
  const safeFontCss = stripClosingStyleTags(fontCss);
  const safeGsapSource = escapeClosingScriptTags(gsapSource);
  const safePreBodyScript = escapeClosingScriptTags(GFX_HARNESS_PRE_BODY_JS);
  const safeSeekRuntimeScript = escapeClosingScriptTags(GFX_HARNESS_SEEK_RUNTIME_JS);
  const harnessConfig: GfxHarnessConfig = {
    duration: safeDuration,
    initialTime: safeInitial,
    enablePostMessageBridge: true,
    preserveLastSeekOnReload: true,
    fallbackToInitialOnNonFinite: false,
  };
  const safeHarnessConfigJson = escapeClosingScriptTags(JSON.stringify(harnessConfig));

  return `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<meta name="color-scheme" content="dark" />
<meta http-equiv="Content-Security-Policy" content="${GFX_HARNESS_CSP}" />
<style>
${safeBundledFontsCss}
${safeFontCss}
${cssTokens}
${GFX_HARNESS_RESET_CSS}
</style>
<script>${safeGsapSource}</script>
<script>
${safePreBodyScript}
</script>
</head>
<body>
${bodyContent}
<script>
window.__solarisHarnessConfig = ${safeHarnessConfigJson};
${safeSeekRuntimeScript}
</script>
</body>
</html>`;
}
