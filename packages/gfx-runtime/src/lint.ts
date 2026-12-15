export interface GfxLintIssue {
  code: string;
  severity: "error" | "warning";
  message: string;
  fixHint?: string;
  selector?: string;
  line?: number;
}

interface ParsedTag {
  name: string;
  attrs: Array<[string, string]>;
  line: number;
}

interface ScannedHtml {
  tags: ParsedTag[];
  scriptBlocks: Array<[string, number]>;
  styleBlocks: Array<[string, number]>;
  inlineStyles: Array<[string, number]>;
  inlineScripts: Array<[string, number]>;
}

const BRAND_CSS_VARS = [
  "--brand-bg",
  "--brand-surface",
  "--brand-ink",
  "--brand-accent",
  "--brand-accent-secondary",
  "--brand-font-display",
  "--brand-font-body",
];

const LAYOUT_REFLOW_PROPS = new Set([
  "left",
  "right",
  "top",
  "bottom",
  "margin",
  "margintop",
  "marginright",
  "marginbottom",
  "marginleft",
  "margin-top",
  "margin-right",
  "margin-bottom",
  "margin-left",
  "width",
  "height",
  "letterspacing",
  "letter-spacing",
  "wordspacing",
  "word-spacing",
  "fontsize",
  "font-size",
  "roundprops",
]);

const GSAP_CONFIG_KEYS = new Set([
  "duration",
  "delay",
  "ease",
  "stagger",
  "repeat",
  "repeatDelay",
  "yoyo",
  "yoyoEase",
  "immediateRender",
  "overwrite",
  "paused",
  "id",
  "onStart",
  "onUpdate",
  "onComplete",
  "onRepeat",
  "onReverseComplete",
  "callbackScope",
  "data",
  "inherit",
  "lazy",
  "runBackwards",
  "startAt",
  "keyframes",
  "repeatRefresh",
  "reversed",
  "svgOrigin",
  "transformOrigin",
  "smoothOrigin",
  "clearProps",
]);

class LineIndex {
  private readonly newlines: number[];
  private readonly len: number;

  constructor(src: string) {
    this.len = src.length;
    const newlines: number[] = [];
    let pos = src.indexOf("\n");
    while (pos !== -1) {
      newlines.push(pos);
      pos = src.indexOf("\n", pos + 1);
    }
    this.newlines = newlines;
  }

  lineAt(offset: number): number {
    const clamped = Math.min(Math.max(0, offset), this.len);
    const nl = this.newlines;
    let lo = 0;
    let hi = nl.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (nl[mid] < clamped) lo = mid + 1;
      else hi = mid;
    }
    return lo + 1;
  }
}

function isWordChar(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95;
}

function isJsIdentChar(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (
    (c >= 48 && c <= 57) ||
    (c >= 65 && c <= 90) ||
    (c >= 97 && c <= 122) ||
    c === 95 ||
    c === 36
  );
}

function isAsciiWs(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return c === 32 || c === 9 || c === 10 || c === 13 || c === 12 || c === 11;
}

function isExternalUrl(raw: string): boolean {
  const trimmed = raw.trim().toLowerCase();
  return trimmed.length > 0 && !trimmed.startsWith("data:") && !trimmed.startsWith("#");
}

function hasFileUriInAttr(attrName: string, rawVal: string): boolean {
  const lower = rawVal.trim().toLowerCase();
  if (lower.startsWith("file:") || lower.includes("file:/")) {
    return true;
  }
  return attrName === "content" && lower.includes("file:");
}

function hasFileUriInJs(source: string): boolean {
  const lower = source.toLowerCase();
  if (lower.includes("file:/")) {
    return true;
  }
  return /["'`]\s*file:/.test(lower);
}

function hasExternalSrcsetUrl(raw: string): boolean {
  const len = raw.length;
  let i = 0;

  while (i < len) {
    while (i < len && (raw[i] === "," || /\s/.test(raw[i]))) i += 1;
    if (i >= len) break;

    const start = i;
    const isDataUri = raw.slice(i, i + 5).toLowerCase() === "data:";
    let seenDataComma = false;

    while (i < len && !/\s/.test(raw[i])) {
      if (raw[i] === ",") {
        if (isDataUri && !seenDataComma) {
          seenDataComma = true;
          i += 1;
          continue;
        }
        break;
      }
      i += 1;
    }

    const urlToken = raw.slice(start, i);
    if (isExternalUrl(urlToken)) {
      return true;
    }

    while (i < len && raw[i] !== ",") i += 1;
    if (i < len && raw[i] === ",") i += 1;
  }

  return false;
}

function stripCssComments(css: string): string {
  if (!css.includes("/*")) return css;
  return css.replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));
}

function extractCssUrls(css: string): string[] {
  const urls: string[] = [];
  const re = /(?:^|[^A-Za-z0-9_-])url\s*\(/gi;
  let match: RegExpExecArray | null;

  while ((match = re.exec(css)) !== null) {
    let i = match.index + match[0].length;
    while (i < css.length && /\s/.test(css[i])) i += 1;
    let raw = "";

    if (i < css.length && (css[i] === '"' || css[i] === "'")) {
      const quote = css[i];
      i += 1;
      const start = i;
      while (i < css.length && css[i] !== quote) {
        if (css[i] === "\\" && i + 1 < css.length) {
          i += 2;
        } else {
          i += 1;
        }
      }
      raw = css.slice(start, i);
      if (i < css.length) i += 1;
    } else {
      const start = i;
      while (i < css.length && css[i] !== ")") i += 1;
      raw = css.slice(start, i);
    }

    urls.push(raw.trim());
    re.lastIndex = i;
  }

  return urls;
}

function findMatchingBrace(s: string, openBrace: number): number {
  let depth = 0;
  for (let i = openBrace; i < s.length; i += 1) {
    if (s[i] === "{") depth += 1;
    else if (s[i] === "}") {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function stripImportant(val: string): string {
  const trimmed = val.trim();
  if (trimmed.endsWith("!important")) {
    return trimmed.slice(0, -"!important".length).trimEnd();
  }
  return trimmed;
}

function splitCssDecls(body: string): Array<[string, string]> {
  const out: Array<[string, string]> = [];
  const len = body.length;
  let start = 0;
  let i = 0;
  let parenDepth = 0;
  let quote: string | null = null;

  while (i <= len) {
    const atEnd = i === len;
    const ch = atEnd ? ";" : body[i];
    if (quote !== null) {
      if (ch === "\\" && i + 1 < len) {
        i += 2;
        continue;
      }
      if (ch === quote) {
        quote = null;
      }
      i += 1;
      continue;
    }
    if (!atEnd && (ch === '"' || ch === "'")) {
      quote = ch;
      i += 1;
      continue;
    }
    if (!atEnd && ch === "(") {
      parenDepth += 1;
      i += 1;
      continue;
    }
    if (!atEnd && ch === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
      i += 1;
      continue;
    }
    if (atEnd || (ch === ";" && parenDepth === 0)) {
      const chunk = body.slice(start, i);
      const colon = chunk.indexOf(":");
      if (colon !== -1) {
        const prop = chunk.slice(0, colon).trim();
        const val = stripImportant(chunk.slice(colon + 1));
        if (prop.length > 0) {
          out.push([prop, val]);
        }
      }
      start = i + 1;
    }
    i += 1;
  }

  return out;
}

function scanHtml(html: string): ScannedHtml {
  const tags: ParsedTag[] = [];
  const scriptBlocks: Array<[string, number]> = [];
  const styleBlocks: Array<[string, number]> = [];
  const inlineStyles: Array<[string, number]> = [];
  const inlineScripts: Array<[string, number]> = [];
  const htmlLines = new LineIndex(html);
  const len = html.length;
  let i = 0;

  while (i < len) {
    if (html[i] !== "<") {
      i += 1;
      continue;
    }
    if (html.startsWith("<!--", i)) {
      const end = html.indexOf("-->", i + 4);
      if (end === -1) break;
      i = end + 3;
      continue;
    }
    const tagStartOffset = i;
    i += 1;
    if (i >= len || html[i] === "/" || html[i] === "!" || html[i] === "?") {
      continue;
    }
    const nameStart = i;
    while (i < len && /[a-zA-Z0-9-]/.test(html[i])) {
      i += 1;
    }
    if (i === nameStart) continue;
    const tagName = html.slice(nameStart, i).toLowerCase();
    const tagLine = htmlLines.lineAt(tagStartOffset);
    const attrs: Array<[string, string]> = [];
    let selfClosing = false;

    while (i < len) {
      while (i < len && /\s/.test(html[i])) i += 1;
      if (i >= len || html[i] === ">") {
        i = Math.min(i + 1, len);
        break;
      }
      if (html[i] === "/") {
        i += 1;
        if (i < len && html[i] === ">") {
          selfClosing = true;
          i += 1;
          break;
        }
        continue;
      }
      const attrStart = i;
      while (i < len && !/[\s=>/]/.test(html[i])) i += 1;
      const attrName = html.slice(attrStart, i).toLowerCase();
      while (i < len && /\s/.test(html[i])) i += 1;
      let attrVal = "";
      if (i < len && html[i] === "=") {
        i += 1;
        while (i < len && /\s/.test(html[i])) i += 1;
        if (i < len && (html[i] === '"' || html[i] === "'")) {
          const quote = html[i];
          i += 1;
          const valStart = i;
          while (i < len && html[i] !== quote) i += 1;
          attrVal = html.slice(valStart, i);
          if (i < len) i += 1;
        } else {
          const valStart = i;
          while (i < len && !/[\s>]/.test(html[i])) i += 1;
          attrVal = html.slice(valStart, i);
        }
      }
      if (attrName) {
        attrs.push([attrName, attrVal]);
        if (attrName === "style" && attrVal.trim().length > 0) {
          inlineStyles.push([attrVal, tagLine]);
        } else if (attrName.length > 2 && /^on[a-z]/.test(attrName) && attrVal.trim().length > 0) {
          inlineScripts.push([attrVal, tagLine]);
        }
      }
    }

    tags.push({ name: tagName, attrs, line: tagLine });

    if (!selfClosing && (tagName === "script" || tagName === "style")) {
      const bodyStart = i;
      const bodyLine = htmlLines.lineAt(bodyStart);
      const closeRe =
        tagName === "script" ? /<\/script(?=[\s/>]|$)/gi : /<\/style(?=[\s/>]|$)/gi;
      closeRe.lastIndex = i;
      const match = closeRe.exec(html);
      if (match) {
        const inner = html.slice(i, match.index);
        if (tagName === "script") {
          scriptBlocks.push([inner, bodyLine]);
        } else {
          styleBlocks.push([inner, bodyLine]);
        }
        const gt = html.indexOf(">", match.index + match[0].length);
        i = gt === -1 ? len : gt + 1;
      } else {
        const inner = html.slice(i);
        if (tagName === "script") {
          scriptBlocks.push([inner, bodyLine]);
        } else {
          styleBlocks.push([inner, bodyLine]);
        }
        i = len;
      }
    }
  }

  return { tags, scriptBlocks, styleBlocks, inlineStyles, inlineScripts };
}

const CSS_IMPORT_RE = /(?:^|[^A-Za-z0-9_-])@import(?=$|[^A-Za-z0-9_-])/i;

function hasDescendantSvgAbsoluteTrap(css: string): boolean {
  const lower = css.toLowerCase();
  let cursor = 0;
  while (cursor < lower.length) {
    const open = lower.indexOf("{", cursor);
    if (open === -1) break;
    const preludeSegment = lower.slice(cursor, open);
    const semi = preludeSegment.indexOf(";");
    if (semi !== -1 && preludeSegment.slice(0, semi).trimStart().startsWith("@")) {
      cursor = cursor + semi + 1;
      continue;
    }
    const close = findMatchingBrace(lower, open);
    if (close === -1) break;
    const selectorBlock = preludeSegment.trim();
    const body = lower.slice(open + 1, close);
    cursor = close + 1;

    if (selectorBlock.startsWith("@")) {
      if (
        selectorBlock.startsWith("@media") ||
        selectorBlock.startsWith("@supports") ||
        selectorBlock.startsWith("@layer") ||
        selectorBlock.startsWith("@container") ||
        selectorBlock.startsWith("@scope")
      ) {
        if (hasDescendantSvgAbsoluteTrap(body)) return true;
      }
      continue;
    }

    let positionsAbsolutely = false;
    let hasInset = false;
    let hasFullDim = false;
    let hasTop = false;
    let hasLeft = false;
    for (const [prop, val] of splitCssDecls(body)) {
      if (prop === "position" && (val === "absolute" || val === "fixed")) {
        positionsAbsolutely = true;
      } else if (prop === "inset") {
        hasInset = true;
      } else if (
        (prop === "width" || prop === "height") &&
        (val === "100%" || val === "100vw" || val === "100vh" || val === "100dvh")
      ) {
        hasFullDim = true;
      } else if (prop === "top") {
        hasTop = true;
      } else if (prop === "left") {
        hasLeft = true;
      }
    }
    if (!positionsAbsolutely) continue;
    const isBackdropSized = hasInset || hasFullDim || (hasTop && hasLeft);

    for (const rawSel of selectorBlock.split(",")) {
      const sel = rawSel.trim();
      if (sel === "svg") return true;
      if (isBackdropSized && sel.length >= 4 && sel.endsWith("svg")) {
        const beforeSvg = sel.slice(0, -3);
        if (/\s$/.test(beforeSvg)) {
          const trimmedParent = beforeSvg.trimEnd();
          if (
            trimmedParent.length > 0 &&
            !trimmedParent.endsWith(">") &&
            !trimmedParent.endsWith("+") &&
            !trimmedParent.endsWith("~")
          ) {
            return true;
          }
        }
      }
    }
  }
  return false;
}

interface CssRule {
  selector: string;
  subjectTokens: string[];
  decls: Array<[string, string]>;
  line: number;
}

interface TagStyle {
  tagIdx: number;
  decls: Array<[string, string]>;
  line: number;
}

function extractSubjectTokens(rawSel: string): string[] | null {
  const trimmed = rawSel.trim();
  if (!trimmed) return null;
  let lastSep = -1;
  let bracketDepth = 0;
  let parenDepth = 0;
  for (let i = 0; i < trimmed.length; i += 1) {
    const ch = trimmed[i];
    if (ch === "[") bracketDepth += 1;
    else if (ch === "]") bracketDepth = Math.max(0, bracketDepth - 1);
    else if (ch === "(") parenDepth += 1;
    else if (ch === ")") parenDepth = Math.max(0, parenDepth - 1);
    else if (
      bracketDepth === 0 &&
      parenDepth === 0 &&
      (/\s/.test(ch) || ch === ">" || ch === "+" || ch === "~")
    ) {
      lastSep = i;
    }
  }
  const subject = (lastSep === -1 ? trimmed : trimmed.slice(lastSep + 1)).trim();
  if (!subject || subject.includes(":")) return null;

  const tokens: string[] = [];
  let i = 0;
  while (i < subject.length) {
    const ch = subject[i];
    if (ch === "#" || ch === ".") {
      const start = i;
      i += 1;
      while (i < subject.length && /[A-Za-z0-9_-]/.test(subject[i])) i += 1;
      if (i > start + 1) tokens.push(subject.slice(start, i));
    } else if (ch === "[") {
      while (i < subject.length && subject[i] !== "]") i += 1;
      if (i < subject.length) i += 1;
    } else if (/[A-Za-z0-9_-]/.test(ch)) {
      const start = i;
      while (i < subject.length && /[A-Za-z0-9_-]/.test(subject[i])) i += 1;
      tokens.push(subject.slice(start, i).toLowerCase());
    } else {
      i += 1;
    }
  }
  return tokens.length > 0 ? tokens : null;
}

function tagTokens(tag: ParsedTag): string[] {
  const tokens = [tag.name];
  for (const [k, v] of tag.attrs) {
    if (k === "id") {
      const id = v.trim();
      if (id) tokens.push(`#${id}`);
    } else if (k === "class") {
      for (const cls of v.split(/\s+/)) {
        if (cls) tokens.push(`.${cls}`);
      }
    }
  }
  return tokens;
}

function subjectTokensMatchTag(subjectTokens: string[], tTokens: string[]): boolean {
  return (
    subjectTokens.length > 0 && subjectTokens.every((tok) => tTokens.includes(tok))
  );
}

function isNonTagOnlyTokens(tokens: string[]): boolean {
  return tokens.some((t) => t.startsWith("#") || t.startsWith("."));
}

function collectCssRulesRecursive(
  css: string,
  baseLine: number,
  rules: CssRule[],
  definedVars: Set<string>,
  lineIndex?: LineIndex,
): void {
  const cssLines = lineIndex ?? new LineIndex(css);
  let cursor = 0;
  while (cursor < css.length) {
    const open = css.indexOf("{", cursor);
    if (open === -1) break;
    const preludeSegment = css.slice(cursor, open);
    const semi = preludeSegment.indexOf(";");
    if (semi !== -1 && preludeSegment.slice(0, semi).trimStart().startsWith("@")) {
      cursor = cursor + semi + 1;
      continue;
    }
    const close = findMatchingBrace(css, open);
    if (close === -1) break;
    const selectorBlock = preludeSegment.trim();
    const selectorLine = baseLine + cssLines.lineAt(cursor) - 1;
    const body = css.slice(open + 1, close);
    const bodyLine = baseLine + cssLines.lineAt(open + 1) - 1;
    cursor = close + 1;

    if (selectorBlock.startsWith("@")) {
      const lowerSel = selectorBlock.toLowerCase();
      if (lowerSel.startsWith("@property")) {
        const varName = selectorBlock.split(/\s+/).find((w) => w.startsWith("--"));
        if (varName) definedVars.add(varName);
        continue;
      }
      if (
        lowerSel.startsWith("@media") ||
        lowerSel.startsWith("@supports") ||
        lowerSel.startsWith("@layer") ||
        lowerSel.startsWith("@container") ||
        lowerSel.startsWith("@scope")
      ) {
        collectCssRulesRecursive(body, bodyLine, rules, definedVars);
      }
      continue;
    }

    const decls: Array<[string, string]> = [];
    for (const [prop, val] of splitCssDecls(body)) {
      const propL = prop.startsWith("--") ? prop : prop.toLowerCase();
      if (propL.startsWith("--")) definedVars.add(propL);
      decls.push([propL, val]);
    }
    if (decls.length === 0) continue;

    for (const rawSel of selectorBlock.split(",")) {
      const sel = rawSel.trim();
      const tokens = extractSubjectTokens(sel);
      if (tokens) {
        rules.push({
          selector: sel,
          subjectTokens: tokens,
          decls,
          line: selectorLine,
        });
      }
    }
  }
}

function prevNonWsAllowsRegex(out: string): boolean {
  const trimmed = out.trimEnd();
  if (!trimmed) return true;
  const last = trimmed[trimmed.length - 1];
  if ("(=,:[!?;{}&|".includes(last)) return true;
  for (const kw of ["return", "typeof", "void", "delete", "throw", "case"]) {
    if (trimmed.endsWith(kw)) {
      const idx = trimmed.length - kw.length;
      if (idx === 0 || !isJsIdentChar(trimmed[idx - 1])) return true;
    }
  }
  return false;
}

function stripJsCommentsPreservingLines(js: string): string {
  if (!js.includes("//") && !js.includes("/*")) return js;
  const len = js.length;
  let out = "";
  let i = 0;

  while (i < len) {
    const ch = js[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      out += ch;
      i += 1;
      while (i < len) {
        const c = js[i];
        out += c;
        i += 1;
        if (c === "\\" && i < len) {
          out += js[i];
          i += 1;
          continue;
        }
        if (c === q) break;
      }
      continue;
    }
    if (ch === "/" && i + 1 < len) {
      if (js[i + 1] === "/") {
        out += "  ";
        i += 2;
        while (i < len && js[i] !== "\n") {
          out += " ";
          i += 1;
        }
        continue;
      }
      if (js[i + 1] === "*") {
        out += "  ";
        i += 2;
        while (i + 1 < len && !(js[i] === "*" && js[i + 1] === "/")) {
          out += js[i] === "\n" ? "\n" : " ";
          i += 1;
        }
        if (i + 1 < len) {
          out += "  ";
          i += 2;
        } else {
          i = len;
        }
        continue;
      }
      if (prevNonWsAllowsRegex(out)) {
        out += "/";
        i += 1;
        let inClass = false;
        while (i < len && js[i] !== "\n") {
          const c = js[i];
          out += c;
          i += 1;
          if (c === "\\" && i < len) {
            out += js[i];
            i += 1;
            continue;
          }
          if (c === "[") inClass = true;
          else if (c === "]") inClass = false;
          else if (c === "/" && !inClass) break;
        }
        continue;
      }
    }
    out += ch;
    i += 1;
  }
  return out;
}

function maskJsStringsPreservingLines(jsNoComments: string): string {
  if (
    !jsNoComments.includes("'") &&
    !jsNoComments.includes('"') &&
    !jsNoComments.includes("`")
  ) {
    return jsNoComments;
  }
  const len = jsNoComments.length;
  let out = "";
  let i = 0;
  while (i < len) {
    const ch = jsNoComments[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      out += ch;
      i += 1;
      while (i < len) {
        const c = jsNoComments[i];
        if (c === "\n") {
          out += "\n";
        } else if (c === q) {
          out += c;
          i += 1;
          break;
        } else {
          out += " ";
        }
        i += 1;
        if (c === "\\" && i < len) {
          out += jsNoComments[i] === "\n" ? "\n" : " ";
          i += 1;
        }
      }
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

function unquoteJsStr(raw: string): string | null {
  const t = raw.trim();
  if (t.length >= 2) {
    const f = t[0];
    const l = t[t.length - 1];
    if ((f === '"' || f === "'" || f === "`") && f === l) {
      return t.slice(1, -1);
    }
  }
  return null;
}

function parseJsNumber(raw: string): number | null {
  const t = raw.trim();
  if (!t || !/^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(t)) return null;
  const n = Number(t);
  return Number.isFinite(n) ? n : null;
}

function isZeroNumeric(raw: string): boolean {
  const n = parseJsNumber(raw);
  return n !== null && n === 0;
}

function isPositiveNumeric(raw: string): boolean {
  const n = parseJsNumber(raw);
  return n !== null && n > 0;
}

function findMatchingDelim(s: string, openIdx: number, openCh: string, closeCh: string): number {
  let depth = 0;
  let i = openIdx;
  while (i < s.length) {
    const ch = s[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      i += 1;
      while (i < s.length) {
        if (s[i] === "\\" && i + 1 < s.length) {
          i += 2;
          continue;
        }
        if (s[i] === q) {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }
    if (ch === openCh) depth += 1;
    else if (ch === closeCh) {
      depth -= 1;
      if (depth === 0) return i;
    }
    i += 1;
  }
  return -1;
}

function splitTopLevelComma(s: string): string[] {
  const out: string[] = [];
  let start = 0;
  let i = 0;
  let paren = 0;
  let brace = 0;
  let bracket = 0;

  while (i < s.length) {
    const ch = s[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      i += 1;
      while (i < s.length) {
        if (s[i] === "\\" && i + 1 < s.length) {
          i += 2;
          continue;
        }
        if (s[i] === q) {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }
    if (ch === "(") paren += 1;
    else if (ch === ")") paren = Math.max(0, paren - 1);
    else if (ch === "{") brace += 1;
    else if (ch === "}") brace = Math.max(0, brace - 1);
    else if (ch === "[") bracket += 1;
    else if (ch === "]") bracket = Math.max(0, bracket - 1);
    else if (ch === "," && paren === 0 && brace === 0 && bracket === 0) {
      out.push(s.slice(start, i).trim());
      start = i + 1;
    }
    i += 1;
  }
  const tail = s.slice(start).trim();
  if (tail) out.push(tail);
  return out;
}

function findTopLevelColon(entry: string): number {
  let i = 0;
  let paren = 0;
  let brace = 0;
  let bracket = 0;
  while (i < entry.length) {
    const ch = entry[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      i += 1;
      while (i < entry.length) {
        if (entry[i] === "\\" && i + 1 < entry.length) {
          i += 2;
          continue;
        }
        if (entry[i] === q) {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }
    if (ch === "(") paren += 1;
    else if (ch === ")") paren = Math.max(0, paren - 1);
    else if (ch === "{") brace += 1;
    else if (ch === "}") brace = Math.max(0, brace - 1);
    else if (ch === "[") bracket += 1;
    else if (ch === "]") bracket = Math.max(0, bracket - 1);
    else if (ch === ":" && paren === 0 && brace === 0 && bracket === 0) return i;
    i += 1;
  }
  return -1;
}

interface ParsedVars {
  props: Array<[string, string]>;
  animProps: string[];
  duration: number | null;
  hasDurationKey: boolean;
  delay: number;
  immediateRender: boolean | null;
  overwriteAuto: boolean;
  ease: string | null;
  filter: string | null;
  repeat: string | null;
  repeatRefresh: boolean;
  attrRaw: string | null;
}

function emptyVars(): ParsedVars {
  return {
    props: [],
    animProps: [],
    duration: null,
    hasDurationKey: false,
    delay: 0,
    immediateRender: null,
    overwriteAuto: false,
    ease: null,
    filter: null,
    repeat: null,
    repeatRefresh: false,
    attrRaw: null,
  };
}

function parseVarsObject(raw: string): ParsedVars | null {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{") || !trimmed.endsWith("}")) return null;
  const inner = trimmed.slice(1, -1);
  const vars = emptyVars();

  for (const entry of splitTopLevelComma(inner)) {
    const colon = findTopLevelColon(entry);
    if (colon === -1) continue;
    const rawKey = entry.slice(0, colon).trim();
    const key = unquoteJsStr(rawKey) ?? rawKey;
    const val = entry.slice(colon + 1).trim();
    if (!key) continue;

    if (key === "duration") {
      vars.hasDurationKey = true;
      vars.duration = parseJsNumber(val);
    } else if (key === "delay") {
      vars.delay = parseJsNumber(val) ?? 0;
    } else if (key === "immediateRender") {
      if (val === "true") vars.immediateRender = true;
      else if (val === "false") vars.immediateRender = false;
    } else if (key === "overwrite") {
      const unq = unquoteJsStr(val) ?? val;
      if (unq === "auto" || unq === "true") vars.overwriteAuto = true;
    } else if (key === "ease") {
      vars.ease = unquoteJsStr(val) ?? val;
    } else if (key === "filter") {
      vars.filter = unquoteJsStr(val) ?? val;
    } else if (key === "repeat") {
      vars.repeat = val;
    } else if (key === "repeatRefresh") {
      vars.repeatRefresh = val === "true";
    } else if (key === "attr") {
      vars.attrRaw = val;
    }

    if (!GSAP_CONFIG_KEYS.has(key)) {
      vars.animProps.push(key);
    }
    vars.props.push([key, val]);
  }

  return vars;
}

type GsapMethod = "to" | "from" | "fromTo" | "set";
type ScopeKind = "normal" | "loop" | "callback" | "iife";

interface GsapCall {
  timelineVar: string | null;
  method: GsapMethod;
  targetRaw: string;
  resolvedTargets: string[] | null;
  fromVars: ParsedVars | null;
  toVars: ParsedVars;
  startSec: number | null;
  endSec: number | null;
  inLoop: boolean;
  inCallback: boolean;
  line: number;
}

interface TimelineCursor {
  cursor: number | null;
  prevStart: number | null;
  prevEnd: number | null;
}

function isDynamicTargetStr(s: string): boolean {
  return s.includes("dwell") || s.includes("hold") || s.includes("proxy");
}

function resolveTargetSelectors(
  targetRaw: string,
  aliases: Map<string, string>,
): string[] | null {
  const trimmed = targetRaw.trim();
  const strVal = unquoteJsStr(trimmed) ?? aliases.get(trimmed) ?? null;
  if (strVal === null || isDynamicTargetStr(strVal)) return null;
  const parts = strVal
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
  return parts.length > 0 ? parts : null;
}

function collectJsAliasesAndTimelines(js: string): {
  aliases: Map<string, string>;
  tlVars: Set<string>;
} {
  const aliases = new Map<string, string>();
  const tlVars = new Set<string>();
  const len = js.length;
  let i = 0;

  while (i < len) {
    const ch = js[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      i += 1;
      while (i < len) {
        if (js[i] === "\\" && i + 1 < len) {
          i += 2;
          continue;
        }
        if (js[i] === q) {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }

    let kwLen = 0;
    if (i === 0 || !isJsIdentChar(js[i - 1])) {
      if (ch === "c" && js.startsWith("const", i) && i + 5 < len && isAsciiWs(js[i + 5])) {
        kwLen = 5;
      } else if (ch === "l" && js.startsWith("let", i) && i + 3 < len && isAsciiWs(js[i + 3])) {
        kwLen = 3;
      } else if (ch === "v" && js.startsWith("var", i) && i + 3 < len && isAsciiWs(js[i + 3])) {
        kwLen = 3;
      }
    }
    if (kwLen > 0) {
      let cursor = i + kwLen;
      while (cursor < len && isAsciiWs(js[cursor])) cursor += 1;
      const varStart = cursor;
      while (cursor < len && isJsIdentChar(js[cursor])) cursor += 1;
      const varName = js.slice(varStart, cursor);
      while (cursor < len && isAsciiWs(js[cursor])) cursor += 1;
      if (varName && cursor < len && js[cursor] === "=") {
        cursor += 1;
        while (cursor < len && isAsciiWs(js[cursor])) cursor += 1;
        const rhs = js.slice(cursor);
        const gsapPrefix = rhs.startsWith("window.gsap")
          ? rhs.slice("window.gsap".length)
          : rhs.startsWith("gsap")
            ? rhs.slice("gsap".length)
            : null;
        if (gsapPrefix !== null) {
          const r = gsapPrefix.trimStart();
          if (r.startsWith(".") && r.slice(1).trimStart().startsWith("timeline")) {
            tlVars.add(varName);
          }
        } else if (
          rhs.startsWith("document.querySelector(") ||
          rhs.startsWith("document.getElementById(")
        ) {
          const isId = rhs.startsWith("document.getElementById(");
          const openP = rhs.indexOf("(");
          const closeP = rhs.indexOf(")", openP + 1);
          if (openP !== -1 && closeP !== -1) {
            const inner = rhs.slice(openP + 1, closeP).trim();
            const sel = unquoteJsStr(inner);
            if (sel !== null) {
              aliases.set(varName, isId && !sel.startsWith("#") ? `#${sel}` : sel);
            }
          }
        }
      }
      i = cursor;
      continue;
    }
    i += 1;
  }

  return { aliases, tlVars };
}

function parseTimelinePos(
  posRaw: string | undefined,
  state: TimelineCursor,
  delay: number,
): number | null {
  if (posRaw === undefined) {
    return state.cursor !== null ? state.cursor + delay : null;
  }
  const trimmed = posRaw.trim();
  const num = parseJsNumber(trimmed);
  if (num !== null) return num + delay;
  const unq = unquoteJsStr(trimmed);
  if (unq === null) return null;
  const u = unq.trim();
  if (u.startsWith("+=") || u.startsWith("-=")) {
    const sign = u.startsWith("-=") ? -1 : 1;
    const delta = parseJsNumber(u.slice(2));
    if (delta === null || state.cursor === null) return null;
    return state.cursor + sign * delta + delay;
  }
  if (u.startsWith("<")) {
    const rest = u.slice(1);
    const delta = rest === "" ? 0 : parseJsNumber(rest);
    if (delta === null || state.prevStart === null) return null;
    return state.prevStart + delta + delay;
  }
  if (u.startsWith(">")) {
    const rest = u.slice(1);
    const delta = rest === "" ? 0 : parseJsNumber(rest);
    if (delta === null || state.prevEnd === null) return null;
    return state.prevEnd + delta + delay;
  }
  return null;
}

function scanGsapScript(
  js: string,
  masked: string,
  baseLine: number,
  jsLines: LineIndex,
  definedVars: Set<string>,
): {
  calls: GsapCall[];
  hasStyleStrokeDashoffset: boolean;
  hasInfiniteRepeat: boolean;
  infiniteRepeatLine: number | null;
} {
  const { aliases, tlVars } = collectJsAliasesAndTimelines(js);
  const calls: GsapCall[] = [];
  const tlCursors = new Map<string, TimelineCursor>();
  let hasStyleStrokeDashoffset = false;
  let hasInfiniteRepeat = false;
  let infiniteRepeatLine: number | null = null;

  if (masked.includes("strokeDashoffset")) {
    let pos = 0;
    while (true) {
      const idx = masked.indexOf("strokeDashoffset", pos);
      if (idx === -1) break;
      const before = masked.slice(0, idx).trimEnd();
      const after = masked.slice(idx + "strokeDashoffset".length).trimStart();
      if (
        (before.endsWith(".style.") || before.endsWith("style.")) &&
        after.startsWith("=") &&
        !after.startsWith("==")
      ) {
        hasStyleStrokeDashoffset = true;
        break;
      }
      pos = idx + "strokeDashoffset".length;
    }
  }

  // repeat: -1 check across executable JS
  {
    const repeatRe = /(?:^|[^A-Za-z0-9_$])repeat\s*:\s*-1(?![0-9.])/g;
    const m = repeatRe.exec(masked);
    if (m) {
      const kwIdx = masked.indexOf("repeat", m.index);
      hasInfiniteRepeat = true;
      infiniteRepeatLine = baseLine + jsLines.lineAt(kwIdx) - 1;
    }
  }

  // setProperty("--foo", ...)
  {
    let pos = 0;
    while (true) {
      const idx = js.indexOf("setProperty", pos);
      if (idx === -1) break;
      const after = js.slice(idx + "setProperty".length).trimStart();
      if (after.startsWith("(")) {
        const openP = js.indexOf("(", idx + "setProperty".length);
        const closeP = openP !== -1 ? findMatchingDelim(js, openP, "(", ")") : -1;
        if (closeP !== -1) {
          const args = splitTopLevelComma(js.slice(openP + 1, closeP));
          if (args.length > 0) {
            const prop = unquoteJsStr(args[0]);
            if (prop !== null) {
              if (prop.startsWith("--")) definedVars.add(prop);
              else if (prop.toLowerCase() === "stroke-dashoffset") {
                hasStyleStrokeDashoffset = true;
              }
            }
          }
        }
      }
      pos = idx + "setProperty".length;
    }
  }

  const len = js.length;
  let i = 0;
  const scopeStack: ScopeKind[] = [];
  let pendingScope: ScopeKind | null = null;
  let chainedTl: string | null = null;

  while (i < len) {
    const ch = js[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      i += 1;
      while (i < len) {
        if (js[i] === "\\" && i + 1 < len) {
          i += 2;
          continue;
        }
        if (js[i] === q) {
          i += 1;
          break;
        }
        i += 1;
      }
      chainedTl = null;
      continue;
    }
    if (ch === "{") {
      scopeStack.push(pendingScope ?? "normal");
      pendingScope = null;
      i += 1;
      chainedTl = null;
      continue;
    }
    if (ch === "}") {
      scopeStack.pop();
      i += 1;
      continue;
    }
    if (ch === ";") {
      chainedTl = null;
      i += 1;
      continue;
    }

    if (
      js.startsWith("forEach", i) &&
      (i === 0 || !isJsIdentChar(js[i - 1])) &&
      i + 7 < len &&
      !isJsIdentChar(js[i + 7])
    ) {
      pendingScope = "loop";
      i += 7;
      continue;
    }
    if (
      ((js.startsWith("for", i) && (i + 3 === len || !isJsIdentChar(js[i + 3]))) ||
        (js.startsWith("while", i) && (i + 5 === len || !isJsIdentChar(js[i + 5])))) &&
      (i === 0 || !isJsIdentChar(js[i - 1]))
    ) {
      const kwLen = js.startsWith("while", i) ? 5 : 3;
      let k = i + kwLen;
      while (k < len && /\s/.test(js[k])) k += 1;
      if (k < len && js[k] === "(") {
        pendingScope = "loop";
        i = k;
        continue;
      }
    }
    if (
      js.startsWith("function", i) &&
      (i === 0 || !isJsIdentChar(js[i - 1])) &&
      (i + 8 === len || !isJsIdentChar(js[i + 8]))
    ) {
      const before = js.slice(0, i).trimEnd();
      pendingScope = before.endsWith("(") ? "iife" : "callback";
      i += 8;
      continue;
    }
    if (ch === "=" && i + 1 < len && js[i + 1] === ">") {
      if (pendingScope === null) pendingScope = "callback";
      i += 2;
      continue;
    }

    if (isJsIdentChar(ch) || (ch === "." && chainedTl !== null)) {
      const callStart = i;
      let receiverName: string | null = null;
      let dotPos = -1;

      if (ch === ".") {
        receiverName = chainedTl;
        dotPos = i;
      } else {
        let k = i;
        while (k < len && isJsIdentChar(js[k])) k += 1;
        const ident = js.slice(i, k);
        let afterIdent = k;
        while (afterIdent < len && /\s/.test(js[afterIdent])) afterIdent += 1;

        let recv = ident;
        let dotCandidate = afterIdent;
        if (ident === "window" && afterIdent < len && js[afterIdent] === ".") {
          let m = afterIdent + 1;
          while (m < len && /\s/.test(js[m])) m += 1;
          const subStart = m;
          while (m < len && isJsIdentChar(js[m])) m += 1;
          recv = js.slice(subStart, m);
          while (m < len && /\s/.test(js[m])) m += 1;
          dotCandidate = m;
        }

        if (dotCandidate < len && js[dotCandidate] === "." && (recv === "gsap" || tlVars.has(recv))) {
          receiverName = recv;
          dotPos = dotCandidate;
        } else {
          i = Math.max(k, i + 1);
          if (i < len && !/\s/.test(js[i]) && js[i] !== ".") chainedTl = null;
          continue;
        }
      }

      if (receiverName !== null && dotPos !== -1) {
        let m = dotPos + 1;
        while (m < len && /\s/.test(js[m])) m += 1;
        const mStart = m;
        while (m < len && isJsIdentChar(js[m])) m += 1;
        const methodStr = js.slice(mStart, m);
        let p = m;
        while (p < len && /\s/.test(js[p])) p += 1;

        const method: GsapMethod | null =
          methodStr === "to" ||
          methodStr === "from" ||
          methodStr === "fromTo" ||
          methodStr === "set"
            ? methodStr
            : null;

        if (method !== null && p < len && js[p] === "(") {
          const closeP = findMatchingDelim(js, p, "(", ")");
          if (closeP !== -1) {
            const args = splitTopLevelComma(js.slice(p + 1, closeP));
            const inLoop = scopeStack.includes("loop");
            const inCallback = scopeStack.includes("callback");
            const isTl = receiverName !== "gsap";
            const line = baseLine + jsLines.lineAt(callStart) - 1;

            let parsedCall: {
              targetRaw: string;
              fromVars: ParsedVars | null;
              toVars: ParsedVars;
              posRaw: string | undefined;
            } | null = null;

            if (method === "fromTo" && args.length >= 3) {
              parsedCall = {
                targetRaw: args[0],
                fromVars: parseVarsObject(args[1]) ?? emptyVars(),
                toVars: parseVarsObject(args[2]) ?? emptyVars(),
                posRaw: args[3],
              };
            } else if (method !== "fromTo" && args.length >= 2) {
              parsedCall = {
                targetRaw: args[0],
                fromVars: null,
                toVars: parseVarsObject(args[1]) ?? emptyVars(),
                posRaw: args[2],
              };
            }

            if (parsedCall) {
              const resolvedTargets = resolveTargetSelectors(parsedCall.targetRaw, aliases);
              for (const vr of [parsedCall.fromVars, parsedCall.toVars]) {
                if (vr) {
                  for (const [k] of vr.props) {
                    if (k.startsWith("--")) definedVars.add(k);
                  }
                }
              }

              let startSec: number | null = null;
              let endSec: number | null = null;
              if (isTl) {
                let entry = tlCursors.get(receiverName);
                if (!entry) {
                  entry = { cursor: 0, prevStart: null, prevEnd: null };
                  tlCursors.set(receiverName, entry);
                }
                startSec = parseTimelinePos(parsedCall.posRaw, entry, parsedCall.toVars.delay);
                const dur =
                  method === "set"
                    ? 0
                    : parsedCall.toVars.hasDurationKey
                      ? parsedCall.toVars.duration
                      : 0.5;
                endSec = startSec !== null && dur !== null ? startSec + dur : null;
                entry.prevStart = startSec;
                entry.prevEnd = endSec;
                entry.cursor =
                  endSec !== null ? Math.max(entry.cursor ?? 0, endSec) : null;
              }

              calls.push({
                timelineVar: isTl ? receiverName : null,
                method,
                targetRaw: parsedCall.targetRaw,
                resolvedTargets,
                fromVars: parsedCall.fromVars,
                toVars: parsedCall.toVars,
                startSec,
                endSec,
                inLoop,
                inCallback,
                line,
              });
            }

            let afterP = closeP + 1;
            while (afterP < len && /\s/.test(js[afterP])) afterP += 1;
            if (isTl && afterP < len && js[afterP] === ".") {
              chainedTl = receiverName;
              i = afterP;
            } else {
              chainedTl = null;
              i = closeP + 1;
            }
            continue;
          }
        }
      }

      chainedTl = null;
      i += 1;
      continue;
    }

    if (!/\s/.test(ch)) chainedTl = null;
    i += 1;
  }

  return { calls, hasStyleStrokeDashoffset, hasInfiniteRepeat, infiniteRepeatLine };
}

interface SelectorInfo {
  tokens: string[];
  nonTagKey: string | null;
  tagBits: Uint32Array;
}

function bitsetsIntersect(a: Uint32Array, b: Uint32Array): boolean {
  for (let i = 0; i < a.length; i += 1) {
    if ((a[i] & b[i]) !== 0) return true;
  }
  return false;
}

function bitsetOrInto(dst: Uint32Array, src: Uint32Array): void {
  for (let i = 0; i < dst.length; i += 1) {
    dst[i] |= src[i];
  }
}

class SelectorIndex {
  readonly wordCount: number;
  private readonly emptyBits: Uint32Array;
  private readonly tokenToTags = new Map<string, Uint32Array>();
  private readonly selectorCache = new Map<string, SelectorInfo | null>();

  constructor(tags: ParsedTag[]) {
    this.wordCount = (tags.length + 31) >>> 5;
    this.emptyBits = new Uint32Array(this.wordCount);
    for (let tagIdx = 0; tagIdx < tags.length; tagIdx += 1) {
      const wordIdx = tagIdx >>> 5;
      const mask = 1 << (tagIdx & 31);
      for (const tok of tagTokens(tags[tagIdx])) {
        let bits = this.tokenToTags.get(tok);
        if (!bits) {
          bits = new Uint32Array(this.wordCount);
          this.tokenToTags.set(tok, bits);
        }
        bits[wordIdx] |= mask;
      }
    }
  }

  getSelectorInfo(selector: string): SelectorInfo | null {
    const cached = this.selectorCache.get(selector);
    if (cached !== undefined) return cached;
    const tokens = extractSubjectTokens(selector);
    if (!tokens) {
      this.selectorCache.set(selector, null);
      return null;
    }
    const info = this.buildInfoFromTokens(tokens);
    this.selectorCache.set(selector, info);
    return info;
  }

  buildInfoFromTokens(tokens: string[]): SelectorInfo {
    const nonTagKey = isNonTagOnlyTokens(tokens) ? tokens.join("\0") : null;
    if (this.wordCount === 0 || tokens.length === 0) {
      return { tokens, nonTagKey, tagBits: this.emptyBits };
    }
    const first = this.tokenToTags.get(tokens[0]);
    if (!first) {
      return { tokens, nonTagKey, tagBits: this.emptyBits };
    }
    if (tokens.length === 1) {
      return { tokens, nonTagKey, tagBits: first };
    }
    const bits = new Uint32Array(first);
    for (let i = 1; i < tokens.length; i += 1) {
      const next = this.tokenToTags.get(tokens[i]);
      if (!next) {
        return { tokens, nonTagKey, tagBits: this.emptyBits };
      }
      let any = 0;
      for (let w = 0; w < this.wordCount; w += 1) {
        bits[w] &= next[w];
        any |= bits[w];
      }
      if (any === 0) {
        return { tokens, nonTagKey, tagBits: this.emptyBits };
      }
    }
    return { tokens, nonTagKey, tagBits: bits };
  }

  selectorsOverlap(a: string, b: string): boolean {
    if (a === b) return true;
    const infoA = this.getSelectorInfo(a);
    const infoB = this.getSelectorInfo(b);
    if (!infoA || !infoB) return false;
    if (infoA.nonTagKey !== null && infoA.nonTagKey === infoB.nonTagKey) return true;
    return bitsetsIntersect(infoA.tagBits, infoB.tagBits);
  }
}

class TargetMatcher {
  private exactSelectors: Set<string> | null = null;
  private nonTagKeys: Set<string> | null = null;
  private matchedTagBits: Uint32Array | null = null;
  private readonly wordCount: number;

  constructor(wordCount: number) {
    this.wordCount = wordCount;
  }

  addSelector(selector: string, index: SelectorIndex): void {
    if (this.exactSelectors === null) this.exactSelectors = new Set();
    this.exactSelectors.add(selector);
    const info = index.getSelectorInfo(selector);
    if (!info) return;
    if (info.nonTagKey !== null) {
      if (this.nonTagKeys === null) this.nonTagKeys = new Set();
      this.nonTagKeys.add(info.nonTagKey);
    }
    if (this.wordCount > 0) {
      if (this.matchedTagBits === null) this.matchedTagBits = new Uint32Array(this.wordCount);
      bitsetOrInto(this.matchedTagBits, info.tagBits);
    }
  }

  addTagIdx(tagIdx: number): void {
    if (this.matchedTagBits === null) this.matchedTagBits = new Uint32Array(this.wordCount);
    this.matchedTagBits[tagIdx >>> 5] |= 1 << (tagIdx & 31);
  }

  matches(target: string, index: SelectorIndex): boolean {
    if (this.exactSelectors === null && this.matchedTagBits === null) return false;
    if (this.exactSelectors !== null && this.exactSelectors.has(target)) return true;
    const info = index.getSelectorInfo(target);
    if (!info) return false;
    if (
      info.nonTagKey !== null &&
      this.nonTagKeys !== null &&
      this.nonTagKeys.has(info.nonTagKey)
    ) {
      return true;
    }
    return this.matchedTagBits !== null && bitsetsIntersect(info.tagBits, this.matchedTagBits);
  }
}

class HiddenTargetMatcher {
  private readonly base: TargetMatcher;
  private readonly bareTagNames = new Set<string>();
  private readonly multiTokenRules: string[][] = [];

  constructor(wordCount: number) {
    this.base = new TargetMatcher(wordCount);
  }

  addCssRule(rule: CssRule, index: SelectorIndex): void {
    this.base.addSelector(rule.selector, index);
    if (rule.subjectTokens.length === 1) {
      const tok = rule.subjectTokens[0];
      if (!tok.startsWith("#") && !tok.startsWith(".")) {
        this.bareTagNames.add(tok);
      }
    } else if (rule.subjectTokens.length >= 2) {
      this.multiTokenRules.push(rule.subjectTokens);
    }
  }

  addTagIdx(tagIdx: number): void {
    this.base.addTagIdx(tagIdx);
  }

  addSelector(selector: string, index: SelectorIndex): void {
    this.base.addSelector(selector, index);
  }

  matches(target: string, index: SelectorIndex): boolean {
    if (this.base.matches(target, index)) return true;
    if (this.bareTagNames.size === 0 && this.multiTokenRules.length === 0) return false;
    const info = index.getSelectorInfo(target);
    if (!info) return false;
    if (info.tokens.length === 1 && this.bareTagNames.has(info.tokens[0])) return true;
    for (const ruleToks of this.multiTokenRules) {
      if (subjectTokensMatchTag(info.tokens, ruleToks)) return true;
    }
    return false;
  }
}

class WriterMinStartTracker {
  private readonly minByExact = new Map<string, number>();
  private readonly minByNonTagKey = new Map<string, number>();
  private readonly minByTagIdx = new Map<number, number>();
  private readonly writtenTagBits: Uint32Array;

  constructor(wordCount: number) {
    this.writtenTagBits = new Uint32Array(wordCount);
  }

  add(selector: string, startSec: number, index: SelectorIndex): void {
    const prevExact = this.minByExact.get(selector);
    if (prevExact === undefined || startSec < prevExact) {
      this.minByExact.set(selector, startSec);
    }
    const info = index.getSelectorInfo(selector);
    if (!info) return;
    if (info.nonTagKey !== null) {
      const prevKey = this.minByNonTagKey.get(info.nonTagKey);
      if (prevKey === undefined || startSec < prevKey) {
        this.minByNonTagKey.set(info.nonTagKey, startSec);
      }
    }
    const bits = info.tagBits;
    for (let w = 0; w < bits.length; w += 1) {
      let word = bits[w];
      if (word === 0) continue;
      this.writtenTagBits[w] |= word;
      const base = w << 5;
      while (word !== 0) {
        const lsb = word & -word;
        const bit = 31 - Math.clz32(lsb);
        const tagIdx = base + bit;
        const prevTag = this.minByTagIdx.get(tagIdx);
        if (prevTag === undefined || startSec < prevTag) {
          this.minByTagIdx.set(tagIdx, startSec);
        }
        word ^= lsb;
      }
    }
  }

  hasEarlierWriter(selector: string, callStartSec: number, index: SelectorIndex): boolean {
    const exact = this.minByExact.get(selector);
    if (exact !== undefined && callStartSec > exact + 0.001) return true;
    const info = index.getSelectorInfo(selector);
    if (!info) return false;
    if (info.nonTagKey !== null) {
      const byKey = this.minByNonTagKey.get(info.nonTagKey);
      if (byKey !== undefined && callStartSec > byKey + 0.001) return true;
    }
    const bits = info.tagBits;
    const written = this.writtenTagBits;
    for (let w = 0; w < bits.length; w += 1) {
      let word = bits[w] & written[w];
      if (word === 0) continue;
      const base = w << 5;
      while (word !== 0) {
        const lsb = word & -word;
        const bit = 31 - Math.clz32(lsb);
        const minStart = this.minByTagIdx.get(base + bit);
        if (minStart !== undefined && callStartSec > minStart + 0.001) return true;
        word ^= lsb;
      }
    }
    return false;
  }
}

function cssTransformHasTranslateOrScale(val: string): boolean {
  const lower = val.toLowerCase();
  return lower.includes("translate") || lower.includes("scale");
}

function classifyZeroScaleHide(cssTransform: string): "scalex0" | "scaley0" | "scale0" | "always" {
  const lower = cssTransform.toLowerCase();
  if (lower.includes("translate")) return "always";
  const compact = lower.replace(/\s+/g, "");
  if (compact === "scalex(0)") return "scalex0";
  if (compact === "scaley(0)") return "scaley0";
  if (compact === "scale(0)") return "scale0";
  return "always";
}

function cssDasharrayIsMultiComponent(val: string): boolean {
  const trimmed = val.trim();
  const lower = trimmed.toLowerCase();
  if (!trimmed || lower === "none" || lower === "inherit" || lower === "initial") {
    return false;
  }
  const tokens = trimmed.split(/[\s,]+/).filter((t) => t.length > 0);
  return tokens.length >= 2;
}

function gsapDasharrayIsSingleComponent(raw: string): boolean {
  const unq = unquoteJsStr(raw.trim());
  if (unq !== null) {
    const tokens = unq.split(/[\s,]+/).filter((t) => t.length > 0);
    return tokens.length <= 1;
  }
  return true;
}

function easeIsBackOrElastic(ease: string): boolean {
  return /\b(?:back|elastic)\b/i.test(ease);
}

function gsapAttrHasStrokeDashoffset(attrRaw: string): boolean {
  const parsed = parseVarsObject(attrRaw);
  if (!parsed) {
    return attrRaw.includes("stroke-dashoffset") || attrRaw.includes("strokeDashoffset");
  }
  return parsed.props.some(([k]) => k === "stroke-dashoffset" || k === "strokeDashoffset");
}

function checkUndefinedCssVarsInStr(
  text: string,
  baseLine: number,
  definedVars: Set<string>,
  seenUndefined: Set<string>,
  out: Array<[string, number]>,
  lineIndex?: LineIndex,
): void {
  const lower = text.toLowerCase();
  let lines: LineIndex | null = lineIndex ?? null;
  let pos = 0;

  while (true) {
    const idx = lower.indexOf("var(", pos);
    if (idx === -1) break;
    const prevOk = idx === 0 || (!isWordChar(lower[idx - 1]) && lower[idx - 1] !== "-");
    if (!prevOk) {
      pos = idx + 4;
      continue;
    }
    const openP = idx + 3;
    const closeP = findMatchingDelim(text, openP, "(", ")");
    if (closeP === -1) {
      pos = idx + 4;
      continue;
    }
    const inner = text.slice(openP + 1, closeP);
    let depth = 0;
    let hasFallback = false;
    for (let i = 0; i < inner.length; i += 1) {
      if (inner[i] === "(") depth += 1;
      else if (inner[i] === ")") depth = Math.max(0, depth - 1);
      else if (inner[i] === "," && depth === 0) {
        hasFallback = true;
        break;
      }
    }
    if (!hasFallback) {
      const varName = inner.trim();
      if (
        /^--[A-Za-z0-9_-]+$/.test(varName) &&
        !definedVars.has(varName) &&
        !seenUndefined.has(varName)
      ) {
        seenUndefined.add(varName);
        if (lines === null) lines = new LineIndex(text);
        out.push([varName, baseLine + lines.lineAt(idx) - 1]);
      }
    }
    pos = idx + 4;
  }
}

function extractJsStringLiterals(jsNoComments: string, jsLines: LineIndex): Array<[string, number]> {
  const out: Array<[string, number]> = [];
  let i = 0;
  while (i < jsNoComments.length) {
    const ch = jsNoComments[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      const startOffset = i;
      i += 1;
      const start = i;
      while (i < jsNoComments.length) {
        if (jsNoComments[i] === "\\" && i + 1 < jsNoComments.length) {
          i += 2;
          continue;
        }
        if (jsNoComments[i] === q) break;
        i += 1;
      }
      const val = jsNoComments.slice(start, i);
      if (val.includes("var(")) out.push([val, jsLines.lineAt(startOffset)]);
      if (i < jsNoComments.length) i += 1;
      continue;
    }
    i += 1;
  }
  return out;
}

function hasWebglGetContext(jsNoComments: string, masked: string): boolean {
  let pos = 0;
  while (true) {
    const idx = jsNoComments.indexOf("getContext", pos);
    if (idx === -1) break;
    const inCode = masked.slice(idx, idx + "getContext".length) === "getContext";
    const prevOk = idx === 0 || !isWordChar(jsNoComments[idx - 1]);
    let cursor = idx + "getContext".length;
    while (cursor < jsNoComments.length && /\s/.test(jsNoComments[cursor])) cursor += 1;
    if (inCode && prevOk && cursor < jsNoComments.length && jsNoComments[cursor] === "(") {
      const closeP = findMatchingDelim(jsNoComments, cursor, "(", ")");
      if (closeP !== -1) {
        const args = splitTopLevelComma(jsNoComments.slice(cursor + 1, closeP));
        if (args.length > 0) {
          const ctx = unquoteJsStr(args[0]);
          if (ctx !== null) {
            const lower = ctx.trim().toLowerCase();
            if (lower === "webgl" || lower === "webgl2" || lower === "experimental-webgl") {
              return true;
            }
          }
        }
      }
    }
    pos = idx + "getContext".length;
  }
  return false;
}

function hasWebglOrThreejs(jsNoComments: string, masked: string): boolean {
  if (hasWebglGetContext(jsNoComments, masked)) return true;
  if (
    /(?:^|[^A-Za-z0-9_])WebGL2?RenderingContext(?=$|[^A-Za-z0-9_])/.test(masked) ||
    /(?:^|[^A-Za-z0-9_])THREE\s*\./.test(masked)
  ) {
    return true;
  }
  return false;
}

function isRelativeGsapVal(raw: string): boolean {
  const unq = unquoteJsStr(raw);
  if (unq === null) return false;
  const t = unq.trimStart();
  return t.startsWith("+=") || t.startsWith("-=");
}

const FORBIDDEN_MEDIA_TAGS = new Set(["video", "audio", "source", "object", "embed"]);

const API_RULES: Array<{
  code: string;
  pattern: RegExp;
  message: string;
  fixHint: string;
}> = [
  {
    code: "no-date-now",
    pattern: /(?:^|[^A-Za-z0-9_])Date\.now\s*\(/,
    message:
      "Non-deterministic API 'Date.now()' is forbidden in Solaris GFX; bind animations to timeline time.",
    fixHint:
      "Remove Date.now() and drive motion from a paused GSAP timeline or window.__solarisOnSeek(t).",
  },
  {
    code: "no-performance-now",
    pattern: /(?:^|[^A-Za-z0-9_])performance\.now\s*\(/,
    message:
      "Non-deterministic API 'performance.now()' is forbidden in Solaris GFX; bind animations to timeline time.",
    fixHint:
      "Remove performance.now() and drive motion from a paused GSAP timeline or window.__solarisOnSeek(t).",
  },
  {
    code: "no-new-date",
    pattern: /(?:^|[^A-Za-z0-9_])new\s+Date\s*\(/,
    message:
      "Non-deterministic API 'new Date()' is forbidden in Solaris GFX; bind animations to timeline time.",
    fixHint:
      "Remove new Date() and bind timing to GSAP timeline seconds or window.__solarisOnSeek(t).",
  },
  {
    code: "no-unseeded-random",
    pattern: /(?:^|[^A-Za-z0-9_])Math\.random\s*\(/,
    message:
      "Non-deterministic API 'Math.random()' is forbidden in Solaris GFX; use a seeded PRNG.",
    fixHint: "Replace Math.random() with a deterministic seeded PRNG (e.g. mulberry32).",
  },
  {
    code: "no-set-interval",
    pattern: /(?:^|[^A-Za-z0-9_])setInterval\s*\(/,
    message:
      "Non-deterministic API 'setInterval()' is forbidden in Solaris GFX; drive motion via __solarisOnSeek or GSAP timelines.",
    fixHint: "Replace setInterval() with a deterministic GSAP timeline or window.__solarisOnSeek(t).",
  },
  {
    code: "no-set-timeout",
    pattern: /(?:^|[^A-Za-z0-9_])setTimeout\s*\(/,
    message:
      "Non-deterministic API 'setTimeout()' is forbidden in Solaris GFX; drive motion via __solarisOnSeek or GSAP timelines.",
    fixHint: "Replace setTimeout() with positioned GSAP timeline steps (e.g. tl.to(..., atSec)).",
  },
  {
    code: "no-request-animation-frame",
    pattern: /(?:^|[^A-Za-z0-9_])requestAnimationFrame\s*\(/,
    message:
      "Non-deterministic API 'requestAnimationFrame()' is forbidden in Solaris GFX; drive motion via __solarisOnSeek.",
    fixHint:
      "Remove requestAnimationFrame() and drive frame updates via GSAP or window.__solarisOnSeek(t).",
  },
  {
    code: "no-fetch",
    pattern: /(?:^|[^A-Za-z0-9_])fetch\s*\(/,
    message:
      "Network API 'fetch()' is forbidden in Solaris GFX; overlays must render offline deterministically.",
    fixHint: "Remove fetch() and embed static or prop-interpolated data directly in the HTML.",
  },
  {
    code: "no-xhr",
    pattern: /(?:^|[^A-Za-z0-9_])XMLHttpRequest(?=$|[^A-Za-z0-9_])/,
    message:
      "Network API 'XMLHttpRequest' is forbidden in Solaris GFX; overlays must render offline deterministically.",
    fixHint:
      "Remove XMLHttpRequest and embed static or prop-driven data directly in the HTML.",
  },
  {
    code: "no-dynamic-import",
    pattern: /(?:^|[^A-Za-z0-9_])import\s*\(/,
    message:
      "Dynamic 'import()' is forbidden in Solaris GFX; inline deterministic code only.",
    fixHint: "Remove dynamic import() and use inline code with the bundled window.gsap global.",
  },
  {
    code: "no-websocket",
    pattern: /(?:^|[^A-Za-z0-9_])WebSocket(?=$|[^A-Za-z0-9_])/,
    message:
      "Network API 'WebSocket' is forbidden in Solaris GFX; overlays must render offline deterministically.",
    fixHint: "Remove WebSocket usage and supply deterministic data via props.",
  },
  {
    code: "no-event-source",
    pattern: /(?:^|[^A-Za-z0-9_])EventSource(?=$|[^A-Za-z0-9_])/,
    message:
      "Network API 'EventSource' is forbidden in Solaris GFX; overlays must render offline deterministically.",
    fixHint: "Remove EventSource usage and supply deterministic data via props.",
  },
  {
    code: "no-send-beacon",
    pattern: /(?:^|[^A-Za-z0-9_])navigator\s*\.\s*sendBeacon(?=$|[^A-Za-z0-9_])/,
    message:
      "Network API 'navigator.sendBeacon' is forbidden in Solaris GFX; overlays must render offline deterministically.",
    fixHint: "Remove navigator.sendBeacon() calls from GFX scripts.",
  },
  {
    code: "no-window-location",
    pattern:
      /(?:^|[^A-Za-z0-9_])(?:location|frames)(?=$|[^A-Za-z0-9_])|(?:^|[^A-Za-z0-9_])document\s*\.\s*(?:URL|documentURI)(?=$|[^A-Za-z0-9_])|\[\s*["'`]location["'`]\s*\]/,
    message:
      "Navigation and URL APIs ('location', 'frames', 'document.URL', 'document.documentURI') are forbidden in Solaris GFX; overlays must render offline deterministically.",
    fixHint:
      "Remove all location, frames, document.URL, and document.documentURI navigation or reads from GFX scripts.",
  },
];

function pushIssue(
  issues: GfxLintIssue[],
  code: string,
  severity: "error" | "warning",
  baseMessage: string,
  fixHint: string,
  selector?: string,
  line?: number,
): void {
  const issue: GfxLintIssue = {
    code,
    severity,
    message: `${baseMessage} Fix: ${fixHint}`,
    fixHint,
  };
  if (selector !== undefined) issue.selector = selector;
  if (line !== undefined) issue.line = line;
  issues.push(issue);
}

export function lintGfxHtml(html: string): GfxLintIssue[] {
  const issues: GfxLintIssue[] = [];
  const { tags, scriptBlocks, styleBlocks, inlineScripts } = scanHtml(html);
  const selectorIndex = new SelectorIndex(tags);

  let hasExtScript = false;
  let hasExtResource = false;
  let hasEmbeddedMedia = false;
  let hasMetaRefresh = false;
  let hasFileUri = false;
  let hasFiniteDataDuration = false;

  const definedCssVars = new Set<string>(BRAND_CSS_VARS);
  const tagStyles: TagStyle[] = [];
  const cleanInlineStyles: Array<[string, number]> = [];

  for (let tagIdx = 0; tagIdx < tags.length; tagIdx += 1) {
    const tag = tags[tagIdx];
    for (const [k, v] of tag.attrs) {
      if (!hasFileUri && hasFileUriInAttr(k, v)) {
        hasFileUri = true;
      }
      if (k === "data-duration") {
        const dur = Number(v.trim());
        if (Number.isFinite(dur) && dur > 0) hasFiniteDataDuration = true;
      } else if (k === "style" && v.trim().length > 0) {
        const cleanInline = stripCssComments(v);
        cleanInlineStyles.push([cleanInline, tag.line]);
        const decls: Array<[string, string]> = [];
        for (const [prop, val] of splitCssDecls(cleanInline)) {
          const propL = prop.startsWith("--") ? prop : prop.toLowerCase();
          if (propL.startsWith("--")) definedCssVars.add(propL);
          decls.push([propL, val]);
        }
        if (decls.length > 0) {
          tagStyles.push({ tagIdx, decls, line: tag.line });
        }
      }
    }

    if (tag.name === "script" && tag.attrs.some(([k]) => k === "src")) {
      hasExtScript = true;
    } else if (
      tag.name === "img" &&
      tag.attrs.some(
        ([k, v]) =>
          (k === "src" && isExternalUrl(v)) || (k === "srcset" && hasExternalSrcsetUrl(v)),
      )
    ) {
      hasExtResource = true;
    } else if (
      tag.name === "link" &&
      tag.attrs.some(([k, v]) => k === "href" && isExternalUrl(v))
    ) {
      hasExtResource = true;
    } else if (
      tag.name === "iframe" &&
      tag.attrs.some(([k, v]) => k === "src" && isExternalUrl(v))
    ) {
      hasExtResource = true;
    } else if (
      tag.name === "image" &&
      tag.attrs.some(([k, v]) => (k === "href" || k === "xlink:href") && isExternalUrl(v))
    ) {
      hasExtResource = true;
    } else if (FORBIDDEN_MEDIA_TAGS.has(tag.name)) {
      hasEmbeddedMedia = true;
    } else if (
      tag.name === "meta" &&
      tag.attrs.some(([k, v]) => k === "http-equiv" && v.trim().toLowerCase() === "refresh")
    ) {
      hasMetaRefresh = true;
    }
  }

  let hasCssImport = false;
  let hasExtCssUrl = false;
  let hasDescendantSvgAbs = false;
  const cssRules: CssRule[] = [];
  const cleanStyleBlocks: Array<[string, number, LineIndex]> = [];

  const scanCleanCss = (css: string): void => {
    if (!hasCssImport && CSS_IMPORT_RE.test(css)) {
      hasCssImport = true;
    }
    if (!hasExtCssUrl) {
      for (const url of extractCssUrls(css)) {
        if (isExternalUrl(url)) {
          hasExtCssUrl = true;
          break;
        }
      }
    }
    if (!hasDescendantSvgAbs && hasDescendantSvgAbsoluteTrap(css)) {
      hasDescendantSvgAbs = true;
    }
  };

  for (const [rawCss, cssLine] of styleBlocks) {
    const clean = stripCssComments(rawCss);
    const cssLines = new LineIndex(clean);
    collectCssRulesRecursive(clean, cssLine, cssRules, definedCssVars, cssLines);
    cleanStyleBlocks.push([clean, cssLine, cssLines]);
    scanCleanCss(clean);
  }

  for (const [cleanInline] of cleanInlineStyles) {
    scanCleanCss(cleanInline);
  }

  if (hasExtScript) {
    pushIssue(
      issues,
      "no-external-script",
      "error",
      "External <script src=...> tags are forbidden in Solaris GFX; use inline deterministic CSS or runtime bindings.",
      "Remove <script src=...> and inline deterministic logic using global window.gsap.",
    );
  }
  if (hasExtResource) {
    pushIssue(
      issues,
      "no-external-resource",
      "error",
      "External URLs in <img>, <image>, <link>, or <iframe> tags are forbidden in Solaris GFX; inline data: URIs or CSS tokens instead.",
      "Replace external URLs with inline data: URIs, inline <svg>, or --brand-* CSS tokens.",
    );
  }
  if (hasEmbeddedMedia) {
    pushIssue(
      issues,
      "no-embedded-media",
      "error",
      "Embedded media/plugin tags (<video>, <audio>, <source>, <object>, <embed>) are forbidden in Solaris GFX; use deterministic HTML/CSS/SVG.",
      "Remove embedded media tags from G1 HTML and place video/audio assets on V1/V2/A1/A2 timeline tracks.",
    );
  }
  if (hasMetaRefresh) {
    pushIssue(
      issues,
      "no-meta-refresh",
      "error",
      "<meta http-equiv=\"refresh\"> is forbidden in Solaris GFX; overlays must render offline deterministically.",
      "Remove the <meta http-equiv=\"refresh\"> tag so the scene renders offline deterministically.",
    );
  }
  if (hasCssImport) {
    pushIssue(
      issues,
      "no-css-import",
      "error",
      "CSS '@import' is forbidden in Solaris GFX; inline styles and brand tokens only.",
      "Remove @import and inline styles directly inside <style> using bundled Sora and --brand-* tokens.",
    );
  }
  if (hasExtCssUrl) {
    pushIssue(
      issues,
      "no-external-css-url",
      "error",
      "External URLs in CSS url(...) are forbidden in Solaris GFX; use data: URIs or fragment (#) references instead.",
      "Replace external url(...) references with inline data: URIs or local SVG #id fragment refs.",
    );
  }

  const allJsSources = [...scriptBlocks, ...inlineScripts];
  const preparedJsSnippets = allJsSources.map(([raw, line]) => {
    const clean = stripJsCommentsPreservingLines(raw);
    const masked = maskJsStringsPreservingLines(clean);
    const lineIndex = new LineIndex(clean);
    return { clean, masked, line, lineIndex };
  });

  if (preparedJsSnippets.length > 0) {
    const combinedScripts = preparedJsSnippets.map((s) => s.clean).join("\n");
    for (const rule of API_RULES) {
      if (rule.pattern.test(combinedScripts)) {
        pushIssue(issues, rule.code, "error", rule.message, rule.fixHint);
      }
    }
    if (!hasFileUri && preparedJsSnippets.some((s) => hasFileUriInJs(s.clean))) {
      hasFileUri = true;
    }
    if (preparedJsSnippets.some((s) => hasWebglOrThreejs(s.clean, s.masked))) {
      pushIssue(
        issues,
        "no-webgl-threejs",
        "error",
        "WebGL and Three.js contexts are forbidden in Solaris GFX.",
        "WebGL and Three.js are disabled under headless Chromium --disable-gpu export. Use CSS 3D (perspective / preserve-3d), inline <svg>, or Canvas 2D (getContext('2d')).",
      );
    }
  }
  if (hasFileUri) {
    pushIssue(
      issues,
      "no-file-uri",
      "error",
      "Local 'file:' URI literals are forbidden in Solaris GFX; overlays must render offline without host filesystem access.",
      "Remove all file: URIs from HTML attributes and scripts; use inline data: URIs or inline SVG instead.",
    );
  }

  // Scan GSAP calls & script-level state
  const allGsapCalls: GsapCall[] = [];
  let anyStyleStrokeDashoffset = false;
  let anyInfiniteRepeatLine: number | null = null;
  for (const snippet of preparedJsSnippets) {
    const res = scanGsapScript(
      snippet.clean,
      snippet.masked,
      snippet.line,
      snippet.lineIndex,
      definedCssVars,
    );
    allGsapCalls.push(...res.calls);
    if (res.hasStyleStrokeDashoffset) anyStyleStrokeDashoffset = true;
    if (res.hasInfiniteRepeat && anyInfiniteRepeatLine === null) {
      anyInfiniteRepeatLine = res.infiniteRepeatLine;
    }
  }

  const anyCssStrokeDashoffset =
    cssRules.some((r) => r.decls.some(([p]) => p === "stroke-dashoffset")) ||
    tagStyles.some((s) => s.decls.some(([p]) => p === "stroke-dashoffset"));

  if (anyStyleStrokeDashoffset || anyCssStrokeDashoffset) {
    const attrCall = allGsapCalls.find(
      (c) =>
        (c.toVars.attrRaw !== null && gsapAttrHasStrokeDashoffset(c.toVars.attrRaw)) ||
        (c.fromVars?.attrRaw !== null &&
          c.fromVars?.attrRaw !== undefined &&
          gsapAttrHasStrokeDashoffset(c.fromVars.attrRaw)),
    );
    if (attrCall) {
      pushIssue(
        issues,
        "svg-stroke-dashoffset-attr-conflict",
        "error",
        "Mixed SVG draw-on state: inline style.strokeDashoffset/CSS collides with GSAP attr: { 'stroke-dashoffset' }.",
        "Do not mix style.strokeDashoffset with GSAP attr: { 'stroke-dashoffset': ... }. Use style.strokeDashoffset + GSAP CSS { strokeDashoffset: 0 } exclusively.",
        attrCall.targetRaw,
        attrCall.line,
      );
    }
  }

  if (anyInfiniteRepeatLine !== null) {
    pushIssue(
      issues,
      "gsap-infinite-repeat",
      hasFiniteDataDuration ? "warning" : "error",
      "Infinite GSAP repeat (-1) creates an unbounded timeline.",
      "Replace 'repeat: -1' with a finite count (e.g. repeat: Math.max(0, Math.floor(totalDuration / cycleDuration) - 1)) so timeline duration stays bounded.",
      undefined,
      anyInfiniteRepeatLine,
    );
  }

  // Rule: css-tight-letter-spacing
  let emittedTightLs = false;
  for (const rule of cssRules) {
    for (const [prop, val] of rule.decls) {
      if (prop === "letter-spacing" && !emittedTightLs) {
        const m = /^([+-]?(?:\d+\.?\d*|\.\d+))\s*r?em$/i.exec(val.trim());
        if (m && Number(m[1]) < -0.025 - 1e-9) {
          emittedTightLs = true;
          pushIssue(
            issues,
            "css-tight-letter-spacing",
            "warning",
            `Tight CSS letter-spacing '${val}' on '${rule.selector}' is below -0.025em.`,
            "Keep letter-spacing >= -0.025em (e.g. letter-spacing: -0.025em) to prevent glyph overlap and hairline seams.",
            rule.selector,
            rule.line,
          );
        }
      }
    }
  }
  if (!emittedTightLs) {
    for (const ts of tagStyles) {
      for (const [prop, val] of ts.decls) {
        if (prop === "letter-spacing" && !emittedTightLs) {
          const m = /^([+-]?(?:\d+\.?\d*|\.\d+))\s*r?em$/i.exec(val.trim());
          if (m && Number(m[1]) < -0.025 - 1e-9) {
            emittedTightLs = true;
            pushIssue(
              issues,
              "css-tight-letter-spacing",
              "warning",
              `Tight inline CSS letter-spacing '${val}' is below -0.025em.`,
              "Keep letter-spacing >= -0.025em (e.g. letter-spacing: -0.025em) to prevent glyph overlap and hairline seams.",
              undefined,
              ts.line,
            );
          }
        }
      }
    }
  }

  // Rule: undefined-css-var
  const seenUndefinedVars = new Set<string>();
  const undefinedVars: Array<[string, number]> = [];
  for (const [cleanCss, cssLine, cssLines] of cleanStyleBlocks) {
    checkUndefinedCssVarsInStr(
      cleanCss,
      cssLine,
      definedCssVars,
      seenUndefinedVars,
      undefinedVars,
      cssLines,
    );
  }
  for (const [cleanInline, tagLine] of cleanInlineStyles) {
    if (cleanInline.includes("var(")) {
      checkUndefinedCssVarsInStr(
        cleanInline,
        tagLine,
        definedCssVars,
        seenUndefinedVars,
        undefinedVars,
      );
    }
  }
  for (const snippet of preparedJsSnippets) {
    for (const [lit, litLine] of extractJsStringLiterals(snippet.clean, snippet.lineIndex)) {
      checkUndefinedCssVarsInStr(
        lit,
        snippet.line + litLine - 1,
        definedCssVars,
        seenUndefinedVars,
        undefinedVars,
      );
    }
  }
  for (const [varName, varLine] of undefinedVars) {
    pushIssue(
      issues,
      "undefined-css-var",
      "warning",
      `CSS variable '${varName}' is used without a definition or fallback.`,
      `Define '${varName}' in :root / inline styles (or use a Solaris token like var(--brand-accent)), or add a fallback such as var(${varName}, #F7F5EF).`,
      varName,
      varLine,
    );
  }

  // Indexed hidden targets and CSS property conflict matchers
  const wordCount = selectorIndex.wordCount;
  const hiddenOpZeroTargets = new HiddenTargetMatcher(wordCount);
  const hiddenAnyTargets = new HiddenTargetMatcher(wordCount);
  const alwaysConflictTransforms = new TargetMatcher(wordCount);
  const scaleX0Transforms = new TargetMatcher(wordCount);
  const scaleY0Transforms = new TargetMatcher(wordCount);
  const scale0Transforms = new TargetMatcher(wordCount);
  const multiDasharrayTargets = new TargetMatcher(wordCount);

  for (const rule of cssRules) {
    for (const [prop, val] of rule.decls) {
      if (prop === "opacity" && isZeroNumeric(val)) {
        hiddenOpZeroTargets.addCssRule(rule, selectorIndex);
        hiddenAnyTargets.addCssRule(rule, selectorIndex);
      } else if (
        (prop === "visibility" && val.toLowerCase() === "hidden") ||
        (prop === "display" && val.toLowerCase() === "none")
      ) {
        hiddenAnyTargets.addCssRule(rule, selectorIndex);
      } else if (prop === "transform" && cssTransformHasTranslateOrScale(val)) {
        const kind = classifyZeroScaleHide(val);
        if (kind === "always") alwaysConflictTransforms.addSelector(rule.selector, selectorIndex);
        else if (kind === "scalex0") scaleX0Transforms.addSelector(rule.selector, selectorIndex);
        else if (kind === "scaley0") scaleY0Transforms.addSelector(rule.selector, selectorIndex);
        else scale0Transforms.addSelector(rule.selector, selectorIndex);
      } else if (prop === "stroke-dasharray" && cssDasharrayIsMultiComponent(val)) {
        multiDasharrayTargets.addSelector(rule.selector, selectorIndex);
      }
    }
  }
  for (const ts of tagStyles) {
    for (const [prop, val] of ts.decls) {
      if (prop === "opacity" && isZeroNumeric(val)) {
        hiddenOpZeroTargets.addTagIdx(ts.tagIdx);
        hiddenAnyTargets.addTagIdx(ts.tagIdx);
      } else if (
        (prop === "visibility" && val.toLowerCase() === "hidden") ||
        (prop === "display" && val.toLowerCase() === "none")
      ) {
        hiddenAnyTargets.addTagIdx(ts.tagIdx);
      } else if (prop === "transform" && cssTransformHasTranslateOrScale(val)) {
        const kind = classifyZeroScaleHide(val);
        if (kind === "always") alwaysConflictTransforms.addTagIdx(ts.tagIdx);
        else if (kind === "scalex0") scaleX0Transforms.addTagIdx(ts.tagIdx);
        else if (kind === "scaley0") scaleY0Transforms.addTagIdx(ts.tagIdx);
        else scale0Transforms.addTagIdx(ts.tagIdx);
      } else if (prop === "stroke-dasharray" && cssDasharrayIsMultiComponent(val)) {
        multiDasharrayTargets.addTagIdx(ts.tagIdx);
      }
    }
  }
  for (const call of allGsapCalls) {
    if (call.timelineVar === null && call.method === "set" && !call.inCallback && call.resolvedTargets) {
      const setsOpZero = call.toVars.props.some(
        ([k, v]) => (k === "opacity" || k === "autoAlpha") && isZeroNumeric(v),
      );
      const setsVisNone = call.toVars.props.some(
        ([k, v]) =>
          (k === "visibility" && unquoteJsStr(v)?.toLowerCase() === "hidden") ||
          (k === "display" && unquoteJsStr(v)?.toLowerCase() === "none"),
      );
      for (const t of call.resolvedTargets) {
        if (setsOpZero) {
          hiddenOpZeroTargets.addSelector(t, selectorIndex);
          hiddenAnyTargets.addSelector(t, selectorIndex);
        } else if (setsVisNone) {
          hiddenAnyTargets.addSelector(t, selectorIndex);
        }
      }
    }
  }

  const seenCssTransformConflicts = new Set<string>();
  const seenDrawonConflicts = new Set<string>();

  for (const call of allGsapCalls) {
    const targetLabel = call.resolvedTargets?.[0] ?? call.targetRaw;

    if (call.method !== "set") {
      const reportedProps = new Set<string>();
      for (const vars of [call.fromVars, call.toVars]) {
        if (!vars) continue;
        for (const [k] of vars.props) {
          const lowerK = k.toLowerCase();
          if (LAYOUT_REFLOW_PROPS.has(lowerK) && !reportedProps.has(k)) {
            reportedProps.add(k);
            pushIssue(
              issues,
              "gsap-layout-reflow-tween",
              "error",
              `GSAP tween animates layout-reflow property '${k}' on '${targetLabel}'.`,
              `Replace layout-reflow property '${k}' on '${targetLabel}' with transforms (x/y for left/top, scaleX/scaleY/scale for width/height/fontSize, or static letter-spacing).`,
              targetLabel,
              call.line,
            );
          }
        }
      }

      const hasBlurOvershoot = [call.fromVars, call.toVars].some(
        (v) =>
          v !== null &&
          v.filter !== null &&
          v.filter.toLowerCase().includes("blur(") &&
          v.ease !== null &&
          easeIsBackOrElastic(v.ease),
      );
      if (hasBlurOvershoot) {
        pushIssue(
          issues,
          "gsap-blur-overshoot-ease",
          "error",
          `GSAP tween on '${targetLabel}' combines filter: blur(...) with a 'back' or 'elastic' ease.`,
          "Never tween filter: blur(...) with a 'back' or 'elastic' ease. Put 'back'/'elastic' on transforms only and tween filter/opacity with 'power2.out' or 'expo.out'.",
          targetLabel,
          call.line,
        );
      }
    }

    if (call.method === "from") {
      const fromOpZero = call.toVars.props.some(
        ([k, v]) => (k === "opacity" || k === "autoAlpha") && isZeroNumeric(v),
      );
      if (
        fromOpZero &&
        call.resolvedTargets?.some((t) => hiddenOpZeroTargets.matches(t, selectorIndex))
      ) {
        pushIssue(
          issues,
          "gsap-from-opacity-noop",
          "error",
          `gsap.from(..., { opacity: 0 }) on '${targetLabel}' is a no-op because the target already starts at opacity: 0.`,
          `Remove 'opacity: 0' from CSS/standalone gsap.set on '${targetLabel}', or use tl.fromTo('${targetLabel}', { opacity: 0 }, { opacity: 1, ... }).`,
          targetLabel,
          call.line,
        );
      }
    }

    if (call.method === "fromTo" && call.fromVars) {
      const fromVisible = call.fromVars.props.some(
        ([k, v]) => (k === "opacity" || k === "autoAlpha") && isPositiveNumeric(v),
      );
      const toHasVisibility = call.toVars.props.some(
        ([k]) => k === "opacity" || k === "autoAlpha",
      );
      if (
        fromVisible &&
        !toHasVisibility &&
        call.resolvedTargets?.some((t) => hiddenAnyTargets.matches(t, selectorIndex))
      ) {
        pushIssue(
          issues,
          "gsap-cold-seek-hidden-fromto",
          "error",
          `Hidden target '${targetLabel}' uses fromTo() with visible start opacity but omits opacity/autoAlpha in destination vars.`,
          `Add 'opacity: 1' (or 'autoAlpha: 1') to the destination vars of tl.fromTo('${targetLabel}', ...) so every seek path establishes the visible end state.`,
          targetLabel,
          call.line,
        );
      }
    }

    if ((call.method === "to" || call.method === "set") && call.resolvedTargets) {
      let hasX = false;
      let hasY = false;
      let hasS = false;
      let hasXyMove = false;
      for (const p of call.toVars.animProps) {
        if (p === "scaleX") hasX = true;
        else if (p === "scaleY") hasY = true;
        else if (p === "scale") hasS = true;
        else if (p === "x" || p === "y" || p === "xPercent" || p === "yPercent") hasXyMove = true;
      }
      if (hasX || hasY || hasS || hasXyMove) {
        const exemptScaleX0 = !hasXyMove && hasX && !hasY && !hasS;
        const exemptScaleY0 = !hasXyMove && hasY && !hasX && !hasS;
        const exemptScale0 = !hasXyMove && hasS && !hasX && !hasY;
        for (const t of call.resolvedTargets) {
          const cssConflict =
            alwaysConflictTransforms.matches(t, selectorIndex) ||
            (!exemptScaleX0 && scaleX0Transforms.matches(t, selectorIndex)) ||
            (!exemptScaleY0 && scaleY0Transforms.matches(t, selectorIndex)) ||
            (!exemptScale0 && scale0Transforms.matches(t, selectorIndex));
          const key = `${t}:${call.line}`;
          if (cssConflict && !seenCssTransformConflicts.has(key)) {
            seenCssTransformConflicts.add(key);
            pushIssue(
              issues,
              "gsap-css-transform-conflict",
              "error",
              `CSS 'transform' on '${t}' conflicts with GSAP ${call.method}() transform tween.`,
              `Remove CSS 'transform' from '${t}' and set initial transform values in tl.fromTo('${t}', { ... }, { ... }) so GSAP owns the full transform state.`,
              t,
              call.line,
            );
          }
        }
      }
    }

    const writesSingleDasharray = [call.fromVars, call.toVars].some(
      (v) =>
        v !== null &&
        v.props.some(
          ([k, val]) =>
            (k === "strokeDasharray" || k === "stroke-dasharray") &&
            gsapDasharrayIsSingleComponent(val),
        ),
    );
    if (writesSingleDasharray && call.resolvedTargets) {
      for (const t of call.resolvedTargets) {
        const hasMultiCss = multiDasharrayTargets.matches(t, selectorIndex);
        const key = `${t}:${call.line}`;
        if (hasMultiCss && !seenDrawonConflicts.has(key)) {
          seenDrawonConflicts.add(key);
          pushIssue(
            issues,
            "svg-drawon-css-dasharray-conflict",
            "error",
            `Multi-component CSS 'stroke-dasharray' on '${t}' conflicts with GSAP single-value strokeDasharray.`,
            `Remove multi-component CSS 'stroke-dasharray' from '${t}' when animating draw-on, or set a two-component value in GSAP (e.g. strokeDasharray: \`\${len} \${len}\`).`,
            t,
            call.line,
          );
        }
      }
    }

    if (call.toVars.repeatRefresh) {
      const relProps = call.toVars.props
        .filter(([k, v]) => !GSAP_CONFIG_KEYS.has(k) && isRelativeGsapVal(v))
        .map(([k]) => k);
      if (relProps.length > 0) {
        const propsStr = relProps.join(", ");
        pushIssue(
          issues,
          "gsap-relative-second-writer",
          "error",
          `repeatRefresh: true with relative property (${propsStr}) on '${targetLabel}' drifts across repeats/seeks.`,
          `Use explicit absolute endpoints (e.g. tl.fromTo()) or separate tweens sequentially on '${targetLabel}' (${propsStr}) so cold-seek workers resolve identically.`,
          targetLabel,
          call.line,
        );
      }
    }
  }

  // Timeline-wide checks
  const tlGroups = new Map<string, GsapCall[]>();
  for (const call of allGsapCalls) {
    if (call.timelineVar !== null) {
      const arr = tlGroups.get(call.timelineVar) ?? [];
      arr.push(call);
      tlGroups.set(call.timelineVar, arr);
    }
  }

  for (const tlCalls of tlGroups.values()) {
    // 1) gsap-missing-immediate-render (single forward pass with per-property trackers)
    const flaggedImm = new Set<string>();
    const earlierSetByProp = new Map<string, TargetMatcher>();
    const earlierFromByProp = new Map<string, TargetMatcher>();
    const earlierWritersByProp = new Map<string, WriterMinStartTracker>();

    for (let idx = 0; idx < tlCalls.length; idx += 1) {
      const call = tlCalls[idx];
      if (
        (call.method === "from" || call.method === "fromTo") &&
        call.toVars.immediateRender !== false &&
        call.resolvedTargets
      ) {
        if (call.inLoop) {
          const firstT = call.resolvedTargets[0];
          const key = `${call.line}:${firstT}`;
          if (!flaggedImm.has(key)) {
            flaggedImm.add(key);
            pushIssue(
              issues,
              "gsap-missing-immediate-render",
              "warning",
              `Loop from()/fromTo() on '${firstT}' omits immediateRender: false and will pre-apply its start state at t=0.`,
              "Add immediateRender: false to exit, repeated, or post-entrance from()/fromTo() tweens (or use tl.to() for exits) so GSAP does not apply their start state at t=0.",
              firstT,
              call.line,
            );
          }
        } else {
          const callProps = call.fromVars?.animProps ?? call.toVars.animProps;
          for (const t of call.resolvedTargets) {
            let hasEarlierSetBaseline = false;
            let sameFromGroupEarlier = false;
            let postEntranceAfterWriter = false;

            for (const p of callProps) {
              if (!hasEarlierSetBaseline && earlierSetByProp.get(p)?.matches(t, selectorIndex)) {
                hasEarlierSetBaseline = true;
              }
              if (!sameFromGroupEarlier && earlierFromByProp.get(p)?.matches(t, selectorIndex)) {
                sameFromGroupEarlier = true;
              }
              if (
                !postEntranceAfterWriter &&
                call.startSec !== null &&
                earlierWritersByProp.get(p)?.hasEarlierWriter(t, call.startSec, selectorIndex)
              ) {
                postEntranceAfterWriter = true;
              }
            }

            if ((sameFromGroupEarlier && !hasEarlierSetBaseline) || postEntranceAfterWriter) {
              const key = `${call.line}:${t}`;
              if (!flaggedImm.has(key)) {
                flaggedImm.add(key);
                pushIssue(
                  issues,
                  "gsap-missing-immediate-render",
                  "warning",
                  `Repeated or post-entrance from()/fromTo() on '${t}' omits immediateRender: false and overwrites initial state at t=0.`,
                  "Add immediateRender: false to exit, repeated, or post-entrance from()/fromTo() tweens (or use tl.to() for exits) so GSAP does not apply their start state at t=0.",
                  t,
                  call.line,
                );
              }
              break;
            }
          }
        }
      }

      // Record call into forward-pass trackers for subsequent calls
      if (call.resolvedTargets) {
        if (call.method === "set") {
          for (const p of call.toVars.animProps) {
            let matcher = earlierSetByProp.get(p);
            if (!matcher) {
              matcher = new TargetMatcher(wordCount);
              earlierSetByProp.set(p, matcher);
            }
            for (const pt of call.resolvedTargets) {
              matcher.addSelector(pt, selectorIndex);
            }
          }
        } else {
          if (call.method === "from" || call.method === "fromTo") {
            const fromProps = call.fromVars?.animProps ?? call.toVars.animProps;
            for (const p of fromProps) {
              let matcher = earlierFromByProp.get(p);
              if (!matcher) {
                matcher = new TargetMatcher(wordCount);
                earlierFromByProp.set(p, matcher);
              }
              for (const pt of call.resolvedTargets) {
                matcher.addSelector(pt, selectorIndex);
              }
            }
          }
          if (call.startSec !== null) {
            for (const p of call.toVars.animProps) {
              let tracker = earlierWritersByProp.get(p);
              if (!tracker) {
                tracker = new WriterMinStartTracker(wordCount);
                earlierWritersByProp.set(p, tracker);
              }
              for (const pt of call.resolvedTargets) {
                tracker.add(pt, call.startSec, selectorIndex);
              }
            }
          }
        }
      }
    }

    // 2) gsap-overlapping-tweens (property-bucketed startSec sweep)
    const overlapBuckets = new Map<string, number[]>();
    for (let i = 0; i < tlCalls.length; i += 1) {
      const c = tlCalls[i];
      if (c.toVars.overwriteAuto || c.startSec === null || c.endSec === null || !c.resolvedTargets) {
        continue;
      }
      const seenProps = new Set<string>();
      for (const p of c.toVars.animProps) {
        if (seenProps.has(p)) continue;
        seenProps.add(p);
        let bucket = overlapBuckets.get(p);
        if (!bucket) {
          bucket = [];
          overlapBuckets.set(p, bucket);
        }
        bucket.push(i);
      }
    }

    const candidatePairKeys = new Set<number>();
    const candidatePairs: Array<[number, number]> = [];
    const stride = tlCalls.length;
    for (const bucket of overlapBuckets.values()) {
      if (bucket.length < 2) continue;
      bucket.sort((ia, ib) => {
        const diff = (tlCalls[ia].startSec as number) - (tlCalls[ib].startSec as number);
        return diff !== 0 ? diff : ia - ib;
      });
      for (let p = 0; p < bucket.length; p += 1) {
        const idxX = bucket[p];
        const x = tlCalls[idxX];
        const xStart = x.startSec as number;
        const xEnd = x.endSec as number;
        const maxStart = Math.max(xStart, xEnd) + 0.001;
        for (let q = p + 1; q < bucket.length; q += 1) {
          const idxY = bucket[q];
          const y = tlCalls[idxY];
          const yStart = y.startSec as number;
          if (yStart > maxStart) break;
          const yEnd = y.endSec as number;
          let overlaps = false;
          if (x.method !== "set" && y.method !== "set") {
            overlaps = Math.min(xEnd, yEnd) - Math.max(xStart, yStart) > 0.001;
          } else if (x.method === "set" && y.method !== "set") {
            overlaps = xStart > yStart + 0.001 && xStart < yEnd - 0.001;
          } else if (x.method !== "set" && y.method === "set") {
            overlaps = yStart > xStart + 0.001 && yStart < xEnd - 0.001;
          } else {
            overlaps = Math.abs(xStart - yStart) <= 0.001;
          }
          if (!overlaps) continue;
          const i = idxX < idxY ? idxX : idxY;
          const j = idxX < idxY ? idxY : idxX;
          const pairKey = i * stride + j;
          if (!candidatePairKeys.has(pairKey)) {
            candidatePairKeys.add(pairKey);
            candidatePairs.push([i, j]);
          }
        }
      }
    }

    candidatePairs.sort((p1, p2) => (p1[0] !== p2[0] ? p1[0] - p2[0] : p1[1] - p2[1]));
    const seenOverlaps = new Set<string>();
    for (const [i, j] of candidatePairs) {
      const a = tlCalls[i];
      const b = tlCalls[j];
      const sharedProps = a.toVars.animProps.filter((p) => b.toVars.animProps.includes(p));
      if (sharedProps.length === 0) continue;
      for (const ta of a.resolvedTargets!) {
        if (b.resolvedTargets!.some((tb) => selectorIndex.selectorsOverlap(ta, tb))) {
          const key = `${a.line}:${b.line}:${ta}`;
          if (!seenOverlaps.has(key)) {
            seenOverlaps.add(key);
            const propsStr = sharedProps.join(", ");
            pushIssue(
              issues,
              "gsap-overlapping-tweens",
              "warning",
              `Overlapping GSAP tweens on '${ta}' both animate '${propsStr}'.`,
              `Separate overlapping tweens on '${ta}' (${propsStr}) sequentially, shorten the earlier tween, or add overwrite: "auto".`,
              ta,
              b.line,
            );
            break;
          }
        }
      }
    }

    // 3) gsap-relative-second-writer (lazy property-bucketed startSec lookup)
    let relPropBuckets: Map<string, { indices: number[]; prefixMaxEnd: number[] }> | null = null;
    const ensureRelBuckets = (): Map<string, { indices: number[]; prefixMaxEnd: number[] }> => {
      if (relPropBuckets !== null) return relPropBuckets;
      relPropBuckets = new Map();
      for (let oi = 0; oi < tlCalls.length; oi += 1) {
        const other = tlCalls[oi];
        if (other.startSec === null || other.endSec === null || !other.resolvedTargets) continue;
        const seenProps = new Set<string>();
        for (const p of other.toVars.animProps) {
          if (seenProps.has(p)) continue;
          seenProps.add(p);
          let entry = relPropBuckets.get(p);
          if (!entry) {
            entry = { indices: [], prefixMaxEnd: [] };
            relPropBuckets.set(p, entry);
          }
          entry.indices.push(oi);
        }
      }
      for (const entry of relPropBuckets.values()) {
        entry.indices.sort((ia, ib) => {
          const diff = (tlCalls[ia].startSec as number) - (tlCalls[ib].startSec as number);
          return diff !== 0 ? diff : ia - ib;
        });
        let maxEnd = -Infinity;
        for (const oi of entry.indices) {
          const e = tlCalls[oi].endSec as number;
          if (e > maxEnd) maxEnd = e;
          entry.prefixMaxEnd.push(maxEnd);
        }
      }
      return relPropBuckets;
    };

    for (let idx = 0; idx < tlCalls.length; idx += 1) {
      const call = tlCalls[idx];
      if ((call.method !== "to" && call.method !== "set") || call.toVars.overwriteAuto) continue;
      if (call.startSec === null || !call.resolvedTargets) continue;
      const ws = call.startSec;
      const relProps = call.toVars.props
        .filter(([k, v]) => !GSAP_CONFIG_KEYS.has(k) && isRelativeGsapVal(v))
        .map(([k]) => k);
      if (relProps.length === 0) continue;

      const buckets = ensureRelBuckets();
      for (const t of call.resolvedTargets) {
        if (/[>+~\s]/.test(t)) continue;
        const activeShared = relProps.filter((prop) => {
          const entry = buckets.get(prop);
          if (!entry) return false;
          const { indices, prefixMaxEnd } = entry;
          // Upper bound for startSec <= ws + 1e-6
          let lo = 0;
          let hi = indices.length;
          while (lo < hi) {
            const mid = (lo + hi) >>> 1;
            if ((tlCalls[indices[mid]].startSec as number) <= ws + 1e-6) lo = mid + 1;
            else hi = mid;
          }
          for (let k = lo - 1; k >= 0; k -= 1) {
            if (prefixMaxEnd[k] <= ws + 1e-6) break;
            const oi = indices[k];
            if (oi === idx) continue;
            const other = tlCalls[oi];
            if (
              (other.endSec as number) > ws + 1e-6 &&
              other.resolvedTargets!.some((ot) => selectorIndex.selectorsOverlap(ot, t))
            ) {
              return true;
            }
          }
          return false;
        });
        if (activeShared.length > 0) {
          const propsStr = activeShared.join(", ");
          pushIssue(
            issues,
            "gsap-relative-second-writer",
            "error",
            `Relative GSAP writer (${propsStr}) on '${t}' overlaps an active tween in the same timeline.`,
            `Use explicit absolute endpoints (e.g. tl.fromTo()) or separate tweens sequentially on '${t}' (${propsStr}) so cold-seek workers resolve identically.`,
            t,
            call.line,
          );
          break;
        }
      }
    }
  }

  if (!html.includes("data-start") || !html.includes("data-duration")) {
    pushIssue(
      issues,
      "missing-timing-attrs",
      "warning",
      "Root element should include data-start and data-duration attributes for deterministic seeking.",
      'Add data-start="0" and data-duration="<seconds>" to the root .clip element.',
    );
  }

  if (!html.includes("--brand-")) {
    pushIssue(
      issues,
      "missing-brand-tokens",
      "warning",
      "Consider using Brand Playbook CSS variables (e.g. var(--brand-accent), var(--brand-ink)).",
      "Reference Brand Playbook CSS variables such as var(--brand-ink), var(--brand-accent), and var(--brand-font-display).",
    );
  }

  const svgTagCount = tags.filter((t) => t.name === "svg").length;
  const hasSvgTag = svgTagCount > 0;
  if (svgTagCount >= 2 && hasDescendantSvgAbs) {
    pushIssue(
      issues,
      "descendant-svg-absolute",
      "warning",
      "Descendant CSS selector targeting 'svg' with position:absolute/fixed can capture nested icon <svg> elements; use a direct-child selector (e.g. '.funnel > svg') or an explicit class on the background <svg>.",
      "Replace the descendant selector (e.g. '.parent svg') with a direct-child selector ('.parent > svg') or an explicit class on the background <svg>.",
    );
  }
  if (
    hasSvgTag &&
    preparedJsSnippets.some(({ masked }) => {
      return (
        /(?:^|[^A-Za-z0-9_])rotation(?=$|[^A-Za-z0-9_])/.test(masked) &&
        !masked.includes("svgOrigin") &&
        !masked.includes("transformOrigin")
      );
    })
  ) {
    pushIssue(
      issues,
      "svg-rotation-origin",
      "warning",
      'SVG rotation animation without svgOrigin or transformOrigin may orbit off-center; set svgOrigin: "<cx> <cy>" matching the viewBox center.',
      'Add svgOrigin: "<cx> <cy>" (matching half the SVG viewBox width and height) or transformOrigin: "center" to the rotation tween.',
    );
  }

  return issues;
}
