#!/usr/bin/env node
// Runtime call-pair tracer for TypeScript/JavaScript using Node 24's registerHooks + V8 CallSites.
// Usage: node scripts/ts-trace.mjs <repo_root> <entry.ts|mjs|js>
// Prints JSON array of sorted unique [caller, callee] pairs (repo-local files) to stdout.

import fs from "node:fs";
import module from "node:module";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

if (process.argv.length < 4) {
  process.stderr.write("Usage: node scripts/ts-trace.mjs <repo_root> <entry.ts|mjs|js>\n");
  process.exit(2);
}

const root = fs.realpathSync(process.argv[2]);
const entry = fs.realpathSync(process.argv[3]);
const pairs = new Set();
const spansByFile = new Map();

function relModule(filePath) {
  const rel = path.relative(root, filePath).replaceAll("\\", "/");
  return rel.replace(/\.(tsx?|mts|cts|jsx?|mjs|cjs)$/, "");
}

function lineAt(src, offset) {
  let line = 1;
  for (let i = 0; i < offset; i++) {
    if (src.charCodeAt(i) === 10) line++;
  }
  return line;
}

// Minimal JS lexer-aware function-body instrumenter (operates on TS-stripped JS).
function instrument(code, modId, filePath) {
  const tokens = [];
  const n = code.length;
  let i = 0;
  while (i < n) {
    const ch = code[i];
    if (/\s/.test(ch)) {
      i++;
      continue;
    }
    if (ch === "/" && code[i + 1] === "/") {
      i += 2;
      while (i < n && code[i] !== "\n") i++;
      continue;
    }
    if (ch === "/" && code[i + 1] === "*") {
      i += 2;
      while (i < n && !(code[i] === "*" && code[i + 1] === "/")) i++;
      i += 2;
      continue;
    }
    if (ch === "/") {
      const prev = tokens[tokens.length - 1];
      const regexAllowed =
        !prev ||
        prev.t === "arrow" ||
        (prev.t === "p" && !")]}+-".includes(prev.v)) ||
        (prev.t === "id" && ["return", "case", "throw", "in", "of", "typeof", "void", "delete", "new", "await", "yield", "else"].includes(prev.v));
      if (regexAllowed) {
        let j = i + 1;
        let inClass = false;
        let closed = false;
        while (j < n && code[j] !== "\n") {
          if (code[j] === "\\") { j += 2; continue; }
          if (code[j] === "[") inClass = true;
          else if (code[j] === "]") inClass = false;
          else if (code[j] === "/" && !inClass) { closed = true; j++; break; }
          j++;
        }
        if (closed) {
          while (j < n && /[a-z]/i.test(code[j])) j++;
          tokens.push({ t: "str", v: "", s: i, e: j });
          i = j;
          continue;
        }
      }
    }
    if (ch === "'" || ch === '"' || ch === "`") {
      const q = ch;
      i++;
      while (i < n && code[i] !== q) {
        if (code[i] === "\\") i += 2;
        else i++;
      }
      i++;
      tokens.push({ t: "str", v: "", s: i, e: i });
      continue;
    }
    if (/[A-Za-z_$]/.test(ch)) {
      const s = i;
      while (i < n && /[A-Za-z0-9_$]/.test(code[i])) i++;
      tokens.push({ t: "id", v: code.slice(s, i), s, e: i });
      continue;
    }
    if (ch === "=" && code[i + 1] === ">") {
      tokens.push({ t: "arrow", v: "=>", s: i, e: i + 2 });
      i += 2;
      continue;
    }
    tokens.push({ t: "p", v: ch, s: i, e: i + 1 });
    i++;
  }

  // Match parens and braces.
  const matchEnd = new Map();
  const stack = [];
  for (let k = 0; k < tokens.length; k++) {
    const v = tokens[k].v;
    if (v === "(" || v === "{") stack.push(k);
    else if (v === ")" || v === "}") {
      const open = stack.pop();
      if (open !== undefined) matchEnd.set(open, k);
    }
  }

  const KEYWORDS = new Set([
    "if", "for", "while", "switch", "catch", "with", "else", "do", "try", "finally", "return", "throw", "new",
  ]);
  const inserts = [];
  const spans = [];

  function walkRange(startIdx, endIdx, scopePrefix, className) {
    let k = startIdx;
    while (k < endIdx) {
      const tok = tokens[k];
      // class Foo { ... }
      if (tok.t === "id" && tok.v === "class") {
        let cname = "";
        let j = k + 1;
        if (j < endIdx && tokens[j].t === "id" && tokens[j].v !== "extends" && tokens[j].v !== "implements") {
          cname = tokens[j].v;
          j++;
        }
        while (j < endIdx && tokens[j].v !== "{") j++;
        const close = matchEnd.get(j);
        if (close !== undefined && cname) {
          walkRange(j + 1, close, scopePrefix, cname);
          k = close + 1;
          continue;
        }
      }
      // function foo(...) { ... }
      if (tok.t === "id" && tok.v === "function") {
        let j = k + 1;
        if (j < endIdx && tokens[j].v === "*") j++;
        let fname = null;
        if (j < endIdx && tokens[j].t === "id") {
          fname = tokens[j].v;
          j++;
        }
        if (j < endIdx && tokens[j].v === "(") {
          const pClose = matchEnd.get(j);
          if (pClose !== undefined && pClose + 1 < endIdx && tokens[pClose + 1].v === "{") {
            const bOpen = pClose + 1;
            const bClose = matchEnd.get(bOpen);
            if (bClose !== undefined) {
              const name = fname || (k > 0 && tokens[k - 1].v === "default" ? "default" : null);
              if (name) {
                const qual = scopePrefix ? `${scopePrefix}.<locals>.${name}` : name;
                const id = `${modId}::${qual}`;
                inserts.push({ pos: tokens[bOpen].e, text: ` globalThis.__atlasHit(${JSON.stringify(id)});` });
                spans.push({ s: tokens[bOpen].s, e: tokens[bClose].e, id });
                walkRange(bOpen + 1, bClose, qual, null);
                k = bClose + 1;
                continue;
              }
            }
          }
        }
      }
      // const/let/var foo = [async] (...) => { ... } or = [async] function(...) { ... }
      if (tok.t === "id" && (tok.v === "const" || tok.v === "let" || tok.v === "var" || className)) {
        const nameIdx = className ? k : k + 1;
        if (nameIdx + 2 < endIdx && tokens[nameIdx].t === "id" && tokens[nameIdx + 1].v === "=") {
          const fname = tokens[nameIdx].v;
          let j = nameIdx + 2;
          if (j < endIdx && tokens[j].t === "id" && tokens[j].v === "async") j++;
          let bOpen = -1;
          if (j < endIdx && tokens[j].t === "id" && tokens[j].v === "function") {
            j++;
            if (j < endIdx && tokens[j].v === "*") j++;
            if (j < endIdx && tokens[j].t === "id") j++;
            if (j < endIdx && tokens[j].v === "(") {
              const pc = matchEnd.get(j);
              if (pc !== undefined && tokens[pc + 1]?.v === "{") bOpen = pc + 1;
            }
          } else if (j < endIdx && tokens[j].v === "(") {
            const pc = matchEnd.get(j);
            if (pc !== undefined && tokens[pc + 1]?.t === "arrow" && tokens[pc + 2]?.v === "{") bOpen = pc + 2;
          } else if (j < endIdx && tokens[j].t === "id" && tokens[j + 1]?.t === "arrow" && tokens[j + 2]?.v === "{") {
            bOpen = j + 2;
          }
          if (bOpen >= 0) {
            const bClose = matchEnd.get(bOpen);
            if (bClose !== undefined) {
              const qual = className
                ? `${className}.${fname}`
                : scopePrefix
                  ? `${scopePrefix}.<locals>.${fname}`
                  : fname;
              const id = `${modId}::${qual}`;
              inserts.push({ pos: tokens[bOpen].e, text: ` globalThis.__atlasHit(${JSON.stringify(id)});` });
              spans.push({ s: tokens[bOpen].s, e: tokens[bClose].e, id });
              walkRange(bOpen + 1, bClose, qual, null);
              k = bClose + 1;
              continue;
            }
          }
        }
      }
      // Class method: [static] [async] [get|set] name(...) { ... }
      if (className && tok.t === "id" && !KEYWORDS.has(tok.v)) {
        let j = k;
        while (j < endIdx && tokens[j].t === "id" && ["static", "async", "get", "set"].includes(tokens[j].v)) j++;
        if (j < endIdx && tokens[j].v === "*") j++;
        if (j + 1 < endIdx && tokens[j].t === "id" && tokens[j + 1].v === "(") {
          const mname = tokens[j].v;
          const pc = matchEnd.get(j + 1);
          if (pc !== undefined && pc + 1 < endIdx && tokens[pc + 1].v === "{") {
            const bOpen = pc + 1;
            const bClose = matchEnd.get(bOpen);
            if (bClose !== undefined) {
              const qual = `${className}.${mname}`;
              const id = `${modId}::${qual}`;
              inserts.push({ pos: tokens[bOpen].e, text: ` globalThis.__atlasHit(${JSON.stringify(id)});` });
              spans.push({ s: tokens[bOpen].s, e: tokens[bClose].e, id });
              walkRange(bOpen + 1, bClose, qual, null);
              k = bClose + 1;
              continue;
            }
          }
        }
      }
      k++;
    }
  }

  walkRange(0, tokens.length, "", null);
  inserts.sort((a, b) => b.pos - a.pos);
  let out = code;
  for (const ins of inserts) {
    out = out.slice(0, ins.pos) + ins.text + out.slice(ins.pos);
  }
  const lineSpans = spans.map((sp) => ({
    s: lineAt(code, sp.s),
    e: lineAt(code, sp.e),
    id: sp.id,
  }));
  spansByFile.set(filePath, { modId, lineSpans });
  return out;
}

function resolveCaller(frame) {
  if (!frame) return "<top>";
  const raw = frame.getFileName();
  if (!raw) return "<top>";
  let fp = raw.startsWith("file://") ? fileURLToPath(raw) : raw;
  try {
    fp = fs.realpathSync(fp);
  } catch {
    return "<top>";
  }
  const info = spansByFile.get(fp);
  if (!info) return "<top>";
  const line = frame.getLineNumber() || 0;
  let best = null;
  for (const sp of info.lineSpans) {
    if (line >= sp.s && line <= sp.e) {
      if (!best || sp.e - sp.s < best.e - best.s) best = sp;
    }
  }
  return best ? best.id : `${info.modId}::<module>`;
}

globalThis.__atlasHit = function __atlasHit(callee) {
  const prev = Error.prepareStackTrace;
  Error.prepareStackTrace = (_, s) => s;
  const frames = new Error().stack;
  Error.prepareStackTrace = prev;
  if (!Array.isArray(frames) || frames.length < 3) return;
  const caller = resolveCaller(frames[2]);
  if (caller && caller !== "<top>" && caller !== callee) {
    pairs.add(`${caller}\0${callee}`);
  }
};

module.registerHooks({
  resolve(specifier, context, nextResolve) {
    if ((specifier.startsWith("./") || specifier.startsWith("../")) && context.parentURL?.startsWith("file://")) {
      const parentDir = path.dirname(fileURLToPath(context.parentURL));
      const base = path.resolve(parentDir, specifier);
      const candidates = [
        base,
        `${base}.ts`,
        `${base}.mts`,
        `${base}.js`,
        `${base}.mjs`,
        path.join(base, "index.ts"),
        path.join(base, "index.js"),
      ];
      if (base.endsWith(".js")) candidates.unshift(base.slice(0, -3) + ".ts");
      for (const c of candidates) {
        if (fs.existsSync(c) && fs.statSync(c).isFile()) {
          return { url: pathToFileURL(c).href, shortCircuit: true };
        }
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (!url.startsWith("file://")) return nextLoad(url, context);
    let fp;
    try {
      fp = fs.realpathSync(fileURLToPath(url));
    } catch {
      return nextLoad(url, context);
    }
    if (!fp.startsWith(root + path.sep) || fp.includes(`${path.sep}node_modules${path.sep}`)) {
      return nextLoad(url, context);
    }
    const ext = path.extname(fp).toLowerCase();
    if (![".ts", ".mts", ".cts", ".js", ".mjs", ".cjs"].includes(ext)) {
      return nextLoad(url, context);
    }
    let src = fs.readFileSync(fp, "utf8");
    if ([".ts", ".mts", ".cts"].includes(ext)) {
      src = module.stripTypeScriptTypes(src, { mode: "strip" });
    }
    const instrumented = instrument(src, relModule(fp), fp);
    return {
      format: ext === ".cjs" || ext === ".cts" ? "commonjs" : "module",
      shortCircuit: true,
      source: instrumented,
    };
  },
});

await import(pathToFileURL(entry).href);

const sorted = Array.from(pairs)
  .map((k) => k.split("\0"))
  .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0));
process.stdout.write(JSON.stringify(sorted) + "\n");
