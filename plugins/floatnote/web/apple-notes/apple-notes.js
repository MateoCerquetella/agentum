// Apple Notes → Agentum Notes, on the Mac. apple-notes.sh downloads this file and runs it:
//
//   osascript -l JavaScript apple-notes.js import             copy every note into the notes folder
//   osascript -l JavaScript apple-notes.js plan-empty <file>  list what `empty` would delete; ids into <file>
//   osascript -l JavaScript apple-notes.js empty <file>       delete those, checking each one again first
//
// `import` writes each note as `<creation time>.md` (the hub's ids: `YYYY-MM-DD HH.MM.SS`, then ` 2`…)
// into the Agentum Notes desktop app's notes folder (device.json's `notes_dir`, else ~/Documents/Notes),
// dated with the note's modification date, and records what it did in
// ~/Library/Application Support/dev.agentum.floatnote/apple-notes-import.json. A rerun skips the notes
// imported unchanged. A note edited in Apple Notes since is written again: over its earlier file when
// that file is untouched since the import, else to a new file, so an edit made in Agentum Notes is
// never overwritten.
//
// `empty` only deletes notes that were imported intact (no locked note, no attachment left behind, no
// checklist whose ticks couldn't be read), whose modification date is still the imported one, and
// whose copy (and any saved attachment files) is still there.
//
// osascript has no DOM or zlib, so the converter is a small tokenizer, a tree and a Markdown writer
// for the HTML subset Apple Notes produces, and Notes' own gzipped protobuf store is read with a
// small inflater and protobuf reader. tests/apple-notes.test.js imports the pure functions under bun.
"use strict";

// data: images are embedded up to this many characters per note: the hub takes note bodies up to 2 MB.
const IMAGE_BUDGET = 1400000;
// What every browser shows (Firefox and Chrome can't show HEIC or TIFF).
const IMAGE_DATA = /^data:image\/(png|jpe?g|gif|webp);base64,/i;
const IMAGE_NAME = /\.(png|jpe?g|gif|webp|heic|heif|tiff?|bmp)$/i;
// "Recently Deleted" in the languages macOS ships; notes in it are never imported or deleted.
const TRASH = /^(recently deleted|(eliminad|apagad|borrad)[oa]s? rec(i)?entemente|suppressions récentes|supprimés récemment|zuletzt gelöscht|eliminati di recente|recent verwijderd|nyligen raderade|nyligt slettet|nylig slettet|äskettäin poistetut|ostatnio usunięte|son silinenler|недавно удал[её]нные|最近削除した項目|最近删除|最近刪除|최근 삭제된 항목)$/i;

// --- HTML ---------------------------------------------------------------------------------------

const ENTITIES = {
  amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: "\u00a0", ensp: "\u2002", emsp: "\u2003", thinsp: "\u2009",
  ndash: "\u2013", mdash: "\u2014", hellip: "\u2026", lsquo: "\u2018", rsquo: "\u2019", ldquo: "\u201c", rdquo: "\u201d",
  laquo: "\u00ab", raquo: "\u00bb", bull: "\u2022", middot: "\u00b7", copy: "\u00a9", reg: "\u00ae", trade: "\u2122",
  deg: "\u00b0", euro: "\u20ac", pound: "\u00a3", yen: "\u00a5", cent: "\u00a2", times: "\u00d7", divide: "\u00f7",
  iexcl: "\u00a1", iquest: "\u00bf", shy: "\u00ad", zwj: "\u200d", zwnj: "\u200c",
};
// Latin-1's letters, U+00C0 to U+00FF.
("Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde " +
  "Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde " +
  "auml aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml " +
  "divide oslash ugrave uacute ucirc uuml yacute thorn yuml").split(" ").forEach((name, k) => {
  ENTITIES[name] = String.fromCharCode(0xc0 + k);
});

function decodeEntities(text) {
  if (text.indexOf("&") === -1) return text;
  return text.replace(/&(#[xX][0-9a-fA-F]+|#\d+|[a-zA-Z][a-zA-Z0-9]*);/g, (all, name) => {
    if (name[0] === "#") {
      const code = name[1] === "x" || name[1] === "X" ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
      return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : all;
    }
    const value = ENTITIES[name] || ENTITIES[name.toLowerCase()];
    return value === undefined ? all : value;
  });
}

const TAG_NAME = /([a-zA-Z][a-zA-Z0-9:-]*)/y;
const ATTR_NAME = /[^\s=>\/]+/y;
const UNQUOTED = /[^\s>]*/y;
const SPACE = /\s/;

/** HTML as open, close and text tokens. Comments, doctypes and stray `<` are handled; nothing else is assumed. */
function tokenize(html) {
  const tokens = [];
  const n = html.length;
  let i = 0;
  while (i < n) {
    const lt = html.indexOf("<", i);
    if (lt === -1) {
      tokens.push({ type: "text", text: decodeEntities(html.slice(i)) });
      break;
    }
    if (lt > i) tokens.push({ type: "text", text: decodeEntities(html.slice(i, lt)) });
    if (html.startsWith("<!--", lt)) {
      const end = html.indexOf("-->", lt + 4);
      i = end === -1 ? n : end + 3;
      continue;
    }
    if (html[lt + 1] === "!" || html[lt + 1] === "?") {
      const end = html.indexOf(">", lt);
      i = end === -1 ? n : end + 1;
      continue;
    }
    const close = html[lt + 1] === "/";
    TAG_NAME.lastIndex = lt + (close ? 2 : 1);
    const name = TAG_NAME.exec(html);
    if (!name) {
      tokens.push({ type: "text", text: "<" });
      i = lt + 1;
      continue;
    }
    let j = TAG_NAME.lastIndex;
    const attrs = {};
    let selfClosing = false;
    while (j < n && html[j] !== ">") {
      if (SPACE.test(html[j])) { j++; continue; }
      if (html[j] === "/") { selfClosing = true; j++; continue; }
      ATTR_NAME.lastIndex = j;
      const attr = ATTR_NAME.exec(html);
      if (!attr) { j++; continue; }
      selfClosing = false;
      j = ATTR_NAME.lastIndex;
      while (j < n && SPACE.test(html[j])) j++;
      let value = "";
      if (html[j] === "=") {
        j++;
        while (j < n && SPACE.test(html[j])) j++;
        const quote = html[j];
        if (quote === '"' || quote === "'") {
          const end = html.indexOf(quote, j + 1);
          const stop = end === -1 ? n : end;
          value = html.slice(j + 1, stop);
          j = stop + 1;
        } else {
          UNQUOTED.lastIndex = j;
          value = UNQUOTED.exec(html)[0];
          j += value.length;
        }
      }
      attrs[attr[0].toLowerCase()] = decodeEntities(value);
    }
    tokens.push({ type: close ? "close" : "open", tag: name[1].toLowerCase(), attrs, selfClosing });
    i = j + 1;
  }
  return tokens;
}

const VOID = new Set(["br", "img", "hr", "input", "meta", "link", "col", "area", "base", "wbr", "source", "embed", "param", "track"]);
// Their content isn't note text.
const SKIP = new Set(["head", "style", "script", "title", "template", "noscript"]);

function closeUpTo(stack, names, stops) {
  for (let s = stack.length - 1; s > 0; s--) {
    if (stops.includes(stack[s].tag)) return;
    if (names.includes(stack[s].tag)) {
      stack.length = s;
      return;
    }
  }
}

/** The tokens as a tree of `{tag, attrs, children}` and `{text}` nodes, closing what HTML closes implicitly. */
function parseHtml(html) {
  const root = { tag: "#root", attrs: {}, children: [] };
  const stack = [root];
  const tokens = tokenize(html);
  for (let k = 0; k < tokens.length; k++) {
    const token = tokens[k];
    if (token.type === "text") {
      stack[stack.length - 1].children.push({ text: token.text });
    } else if (token.type === "open") {
      if (SKIP.has(token.tag)) {
        if (!token.selfClosing) while (k + 1 < tokens.length && !(tokens[++k].type === "close" && tokens[k].tag === token.tag));
        continue;
      }
      if (token.tag === "li") closeUpTo(stack, ["li"], ["ul", "ol"]);
      else if (token.tag === "tr") closeUpTo(stack, ["tr"], ["table", "tbody", "thead", "tfoot"]);
      else if (token.tag === "td" || token.tag === "th") closeUpTo(stack, ["td", "th"], ["tr", "table"]);
      else if (token.tag === "p" && stack[stack.length - 1].tag === "p") stack.pop();
      const node = { tag: token.tag, attrs: token.attrs, children: [] };
      stack[stack.length - 1].children.push(node);
      if (!VOID.has(token.tag) && !token.selfClosing) stack.push(node);
    } else {
      for (let s = stack.length - 1; s > 0; s--) {
        if (stack[s].tag === token.tag) {
          stack.length = s;
          break;
        }
      }
    }
  }
  return root;
}

// --- HTML → blocks ------------------------------------------------------------------------------

const MARK_TAGS = {
  b: "bold", strong: "bold", i: "italic", em: "italic", u: "underline", ins: "underline",
  s: "strike", strike: "strike", del: "strike", tt: "code", code: "code", kbd: "code", samp: "code",
};
const BLOCK_TAGS = new Set([
  "#root", "html", "body", "div", "p", "section", "article", "header", "footer", "main", "nav", "aside", "figure", "figcaption",
  "center", "address", "details", "summary", "dl", "dt", "dd", "form", "fieldset", "legend", "caption",
  "tbody", "thead", "tfoot", "tr", "td", "th",
]);
const ATTACHMENT_TAGS = new Set(["object", "embed", "iframe", "video", "audio"]);
const TEXT_BLOCKS = new Set(["para", "code", "empty"]);

const has = (object, key) => Object.prototype.hasOwnProperty.call(object, key);
const classOf = (node) => `${node.attrs.class || ""} ${node.attrs["data-type"] || ""}`;
const withMark = (marks, key, value) => Object.assign({}, marks, { [key]: value });

function styleMarks(style, marks) {
  if (!style) return marks;
  const css = style.toLowerCase();
  const out = Object.assign({}, marks);
  if (/font-weight\s*:\s*(bold|bolder|[6-9]00)/.test(css)) out.bold = true;
  if (/font-style\s*:\s*italic/.test(css)) out.italic = true;
  if (/text-decoration[^;]*underline/.test(css)) out.underline = true;
  if (/text-decoration[^;]*line-through/.test(css)) out.strike = true;
  return out;
}

const URL_ESCAPES = { " ": "%20", "(": "%28", ")": "%29", "<": "%3C", ">": "%3E" };

/** A link worth keeping: Apple's data detectors (`x-apple-data-detectors:`) mean nothing elsewhere. */
function safeHref(href) {
  const url = String(href || "").trim();
  if (!url || /^(javascript|vbscript|data|x-apple-data-detectors):/i.test(url)) return "";
  return url.replace(/[ ()<>]/g, (c) => URL_ESCAPES[c]);
}

function find(node, test) {
  for (const child of node.children || []) {
    if (child.tag === "ul" || child.tag === "ol") continue;
    if (child.tag && test(child)) return child;
    const found = child.tag ? find(child, test) : null;
    if (found) return found;
  }
  return null;
}

function rawText(node) {
  if (node.text !== undefined) return node.text.replace(/\u00a0/g, " ");
  if (node.tag === "br") return "\n";
  return node.children.map(rawText).join("");
}

function builder(ctx) {
  return { ctx, blocks: [], line: [], afterBlock: false };
}

function children(node, marks, b) {
  for (const child of node.children) walk(child, marks, b);
}

function addBlock(b, block) {
  flush(b);
  if (block) b.blocks.push(block);
  b.afterBlock = true;
}

const isBlank = (line) => !line.some((item) => item.text.replace(/\u00a0/g, " ").trim());
const visible = (item) => !!item.text && !!item.text.replace(/\u00a0/g, " ").trim();

/**
 * The inline content gathered since the last block, as lines (a `<br>` ends one). A `<div>`'s last
 * `<br>` only ends its line, and the line an image or table sits in isn't a blank line after it.
 */
function flush(b) {
  const items = b.line;
  const afterBlock = b.afterBlock;
  b.line = [];
  b.afterBlock = false;
  if (!items.length) return;
  const lines = [[]];
  let breaks = 0;
  for (const item of items) {
    if (item.br) {
      lines.push([]);
      breaks++;
    } else {
      lines[lines.length - 1].push(item);
    }
  }
  // Whitespace between tags isn't a line; a non-breaking space is.
  if (!breaks && isBlank(lines[0]) && !lines[0].some((item) => item.text.includes("\u00a0"))) return;
  if (breaks && isBlank(lines[lines.length - 1])) lines.pop();
  if (afterBlock && lines.length && isBlank(lines[0])) lines.shift();
  let para = null;
  for (const line of lines) {
    if (isBlank(line)) {
      b.blocks.push({ type: "empty" });
      para = null;
    } else if (line.filter(visible).every((item) => item.marks.code)) {
      // A line in Apple's Monostyled style: it joins the code block around it.
      b.blocks.push({ type: "code", lines: [codeText(line)], src: [line] });
      para = null;
    } else if (para) {
      para.lines.push(line);
    } else {
      para = { type: "para", lines: [line] };
      b.blocks.push(para);
    }
  }
}

function walk(node, marks, b) {
  if (node.text !== undefined) {
    if (node.text) b.line.push({ text: node.text, marks });
    return;
  }
  const tag = node.tag;
  if (tag === "br") {
    b.line.push({ br: true });
    return;
  }
  const own = styleMarks(node.attrs.style, marks);
  if (MARK_TAGS[tag]) return children(node, withMark(own, MARK_TAGS[tag], true), b);
  if (tag === "a") {
    const href = safeHref(node.attrs.href);
    return children(node, href ? withMark(own, "link", href) : own, b);
  }
  if (/^h[1-6]$/.test(tag)) return heading(node, own, b);
  if (tag === "ul" || tag === "ol") return addBlock(b, list(node, own, b.ctx));
  if (tag === "li") return addBlock(b, list({ tag: "ul", attrs: {}, children: [node] }, own, b.ctx));
  if (tag === "table") return addBlock(b, table(node, b.ctx));
  if (tag === "img") return image(node, b);
  if (ATTACHMENT_TAGS.has(tag)) {
    // Apple wraps tables (and some images) in <object>; anything else in one is an attachment.
    if (find(node, (child) => child.tag === "table" || child.tag === "img")) return children(node, own, b);
    return missing(b, node.attrs.name || node.attrs.title || "attachment");
  }
  if (tag === "pre") return addBlock(b, { type: "code", lines: rawText(node).replace(/\n$/, "").split("\n") });
  if (tag === "blockquote") return addBlock(b, quote(node, own, b.ctx));
  if (tag === "hr") return addBlock(b, { type: "hr" });
  if (tag === "input") return;
  if (BLOCK_TAGS.has(tag)) {
    flush(b);
    children(node, own, b);
    flush(b);
    return;
  }
  children(node, own, b);
}

function missing(b, name) {
  b.ctx.missing.push(name);
  addBlock(b, { type: "missing", name });
}

function image(node, b) {
  let src = String(node.attrs.src || "").trim();
  if (/^data:/i.test(src)) src = src.replace(/\s+/g, "");
  const ctx = b.ctx;
  if (IMAGE_DATA.test(src) && src.length <= ctx.budget) {
    ctx.budget -= src.length;
    ctx.images++;
    return addBlock(b, { type: "image", src });
  }
  if (/^https?:\/\//i.test(src)) return addBlock(b, { type: "image", src: safeHref(src) });
  const kind = /^data:image\/([a-z0-9.+-]+)/i.exec(src);
  missing(b, node.attrs.alt || (kind ? `${kind[1].toUpperCase()} image` : "image"));
}

/** Blocks a sub-builder gathered, as lines of inline items (list items get a bullet). */
function textLines(blocks) {
  const lines = [];
  for (const block of blocks) {
    if (block.type === "para") lines.push(...block.lines);
    else if (block.type === "code") lines.push(...(block.src || block.lines.map((text) => [{ text, marks: { code: true } }])));
  }
  return lines;
}

function sub(node, marks, ctx) {
  const b = builder(ctx);
  children(node, marks, b);
  flush(b);
  return tidy(b.blocks);
}

function heading(node, marks, b) {
  const blocks = sub(node, marks, b.ctx);
  const items = [];
  textLines(blocks).forEach((line, k) => {
    if (k) items.push({ text: " ", marks: {} });
    // A heading is bold already.
    for (const item of line) items.push({ text: item.text, marks: withMark(item.marks, "bold", false) });
  });
  addBlock(b, items.some(visible) ? { type: "heading", level: Math.min(3, Number(node.tag[1])), items } : null);
  for (const block of blocks) if (!TEXT_BLOCKS.has(block.type)) addBlock(b, block);
}

function quote(node, marks, ctx) {
  const blocks = sub(node, marks, ctx);
  return blocks.length ? { type: "quote", blocks } : null;
}

function item(li, marks, ctx) {
  const cls = classOf(li);
  let task = /check|todo|task|\bdone\b/i.test(cls) || has(li.attrs, "data-checked");
  let checked;
  if (has(li.attrs, "data-checked")) checked = li.attrs["data-checked"] !== "false";
  else if (/\bunchecked\b/i.test(cls)) checked = false;
  else if (/\b(checked|done|completed?)\b/i.test(cls)) checked = true;
  const box = find(li, (child) => child.tag === "input" && /checkbox/i.test(child.attrs.type || ""));
  if (box) {
    task = true;
    checked = has(box.attrs, "checked");
  }
  const blocks = sub(li, marks, ctx);
  return {
    task,
    checked: task ? checked : undefined,
    lines: textLines(blocks).filter((line) => line.some(visible)),
    children: blocks.filter((block) => !TEXT_BLOCKS.has(block.type)),
  };
}

function list(node, marks, ctx) {
  const out = {
    type: "list",
    ordered: node.tag === "ol",
    start: parseInt(node.attrs.start, 10) || 1,
    task: /check|todo|task/i.test(classOf(node)),
    items: [],
  };
  for (const child of node.children) {
    if (child.text !== undefined && !child.text.trim()) continue;
    if (child.tag === "ul" || child.tag === "ol") {
      // WebKit nests a list beside the item it belongs to: <ul><li>a</li><ul><li>a.1</li></ul></ul>.
      const nested = list(child, marks, ctx);
      const last = out.items[out.items.length - 1];
      if (!nested) continue;
      if (last) last.children.push(nested);
      else out.items.push({ lines: [], children: [nested] });
      continue;
    }
    out.items.push(item(child.tag === "li" ? child : { tag: "li", attrs: {}, children: [child] }, marks, ctx));
  }
  out.items = out.items.filter((it) => it.lines.length || it.children.length);
  if (!out.items.length) return null;
  if (out.task || out.items.some((it) => it.task)) {
    out.task = true;
    ctx.checklists++;
    if (out.items.some((it) => it.checked === undefined)) ctx.ticksUnknown = true;
  }
  return out;
}

function table(node, ctx) {
  const trs = [];
  (function visit(parent) {
    for (const child of parent.children || []) {
      if (child.tag === "tr") trs.push(child);
      else if (child.tag && child.tag !== "table") visit(child);
    }
  })(node);
  let rows = trs.map((tr) => {
    const cells = [];
    for (const td of tr.children) {
      if (td.tag !== "td" && td.tag !== "th") continue;
      cells.push(cellText(td, ctx));
      const span = Math.min(20, parseInt(td.attrs.colspan, 10) || 1);
      for (let k = 1; k < span; k++) cells.push("");
    }
    return cells;
  }).filter((cells) => cells.length);
  if (!rows.length) return null;
  const width = Math.max(...rows.map((cells) => cells.length));
  rows = rows.map((cells) => cells.concat(Array(width - cells.length).fill("")));
  ctx.tables++;
  return { type: "table", rows };
}

/** A table cell is one line of Markdown: its lines joined with <br>, images left behind. */
function cellText(td, ctx) {
  const parts = [];
  const add = (block) => {
    if (block.type === "para") parts.push(...block.lines.map((line) => lineMd(line, false)));
    else if (block.type === "code") parts.push(...textLines([block]).map((line) => lineMd(line, false)));
    else if (block.type === "heading") parts.push(lineMd(block.items.map((it) => ({ text: it.text, marks: withMark(it.marks, "bold", true) })), false));
    else if (block.type === "list") for (const it of block.items) {
      parts.push(lineMd([{ text: "\u2022 ", marks: {} }].concat(...it.lines.map((line, k) => (k ? [{ text: " ", marks: {} }] : []).concat(line))), false));
      it.children.forEach(add);
    }
    else if (block.type === "quote") block.blocks.forEach(add);
    else if (block.type === "missing") parts.push(placeholderMd(block.name));
    else if (block.type === "image") {
      // A table cell holds text only.
      if (IMAGE_DATA.test(block.src)) {
        ctx.images--;
        ctx.budget += block.src.length;
      }
      ctx.missing.push("image in a table");
      ctx.cellMissing.push("image in a table");
      parts.push(placeholderMd("image in a table"));
    } else if (block.type === "table") {
      for (const row of block.rows) parts.push(row.filter(Boolean).join(" "));
      ctx.tables--;
    }
  };
  sub(td, {}, ctx).forEach(add);
  return parts.filter(Boolean).join("<br>").replace(/\|/g, "\\|");
}

/** Adjacent Monostyled lines make one code block; blank lines at either end go. */
function tidy(blocks) {
  const out = [];
  for (let k = 0; k < blocks.length; k++) {
    const block = blocks[k];
    const prev = out[out.length - 1];
    if (block.type === "code" && prev && prev.type === "code") {
      prev.lines = prev.lines.concat(block.lines);
      prev.src = prev.src && block.src ? prev.src.concat(block.src) : undefined;
      continue;
    }
    if (block.type === "empty" && prev && prev.type === "code" && blocks[k + 1] && blocks[k + 1].type === "code") {
      prev.lines = prev.lines.concat([""]);
      prev.src = prev.src ? prev.src.concat([[]]) : undefined;
      continue;
    }
    out.push(Object.assign({}, block));
  }
  while (out.length && out[0].type === "empty") out.shift();
  while (out.length && out[out.length - 1].type === "empty") out.pop();
  return out;
}

// --- blocks → Markdown --------------------------------------------------------------------------

const MARK_ORDER = ["link", "bold", "italic", "strike", "underline"];
const DELIMS = { bold: ["**", "**"], italic: ["*", "*"], strike: ["~~", "~~"], underline: ["<u>", "</u>"] };

/**
 * A line's text as HTML shows it: runs of spaces collapse, leading and trailing spaces go. Leading
 * non-breaking spaces and tabs are indentation and stay (as non-breaking spaces, which Markdown
 * doesn't take for a code block); other non-breaking spaces become plain ones.
 */
function normalizeLine(items) {
  const segs = [];
  let afterSpace = true;
  for (const item of items) {
    if (!item.text) continue;
    let text = item.text.replace(/[ \r\n\f]+/g, " ");
    if (afterSpace) text = text.replace(/^ /, "");
    if (!text) continue;
    afterSpace = text.endsWith(" ");
    segs.push({ text, marks: item.marks || {} });
  }
  while (segs.length) {
    const last = segs[segs.length - 1];
    last.text = last.text.replace(/[ \t\u00a0]+$/, "");
    if (last.text) break;
    segs.pop();
  }
  let lead = true;
  for (const seg of segs) {
    let head = "";
    if (lead) {
      head = /^[\t\u00a0 ]*/.exec(seg.text)[0];
      lead = head.length === seg.text.length;
    }
    seg.text = head.replace(/\t/g, "\u00a0\u00a0\u00a0\u00a0").replace(/ /g, "\u00a0") + seg.text.slice(head.length).replace(/\u00a0/g, " ");
  }
  return segs;
}

const plainLine = (items) => normalizeLine(items).map((seg) => seg.text).join("");
const codeText = (items) => plainLine(items).replace(/\u00a0/g, " ");

function sameMarks(a, b) {
  for (const key of MARK_ORDER.concat("code")) if ((a[key] || false) !== (b[key] || false)) return false;
  return true;
}

function commonMarks(a, b) {
  const out = {};
  for (const key of MARK_ORDER.concat("code")) if (a[key] && a[key] === b[key]) out[key] = a[key];
  return out;
}

/** Markdown for text: what would read as syntax is escaped; at a line's start, block markers too. */
function escapeText(text, atStart) {
  let out = text
    .replace(/[\\`*_[\]<~]/g, "\\$&")
    .replace(/==/g, "\\=\\=")
    .replace(/&(?=#?[a-zA-Z0-9]+;)/g, "&amp;");
  if (atStart) out = out.replace(/^([#>+=-])/, "\\$1").replace(/^(\d+)([.)])(?=\s|$)/, "$1\\$2");
  return out;
}

function codeSpan(text) {
  const runs = text.match(/`+/g) || [];
  const fence = "`".repeat(Math.max(0, ...runs.map((run) => run.length)) + 1);
  const pad = /^`|`$/.test(text) ? " " : "";
  return fence + pad + text + pad + fence;
}

// The editor reads these too, and writes them itself where `*` or `~` can't open or close.
const HTML_DELIMS = { bold: ["<strong>", "</strong>"], italic: ["<em>", "</em>"], strike: ["<s>", "</s>"] };
const closer = (mark) => (mark.key === "link" ? `](${mark.value})` : (mark.html ? HTML_DELIMS : DELIMS)[mark.key][1]);
const opener = (mark) => (mark.key === "link" ? "[" : (mark.html ? HTML_DELIMS : DELIMS)[mark.key][0]);
const WORD = /[\p{L}\p{N}]/u;
const PUNCT = /[\p{P}\p{S}]/u;

/**
 * One line of inline items as Markdown. A delimiter only opens before text and closes after it
 * (`**bold **` isn't bold): a space between two runs keeps the marks both share and only closes the
 * others. Marks that run longer open first, so they rarely need closing and reopening; where `*` or
 * `~` still couldn't open or close (right after a closer, or punctuation at the run's edge against a
 * letter, as in `a**"b"**`), the mark is written as an HTML tag.
 */
function lineMd(items, atStart = true) {
  const parts = [];
  for (const seg of normalizeLine(items)) {
    const edges = /^(\s*)([\s\S]*?)(\s*)$/.exec(seg.text);
    if (edges[1]) parts.push({ text: edges[1], marks: seg.marks, space: true });
    if (edges[2]) parts.push({ text: edges[2], marks: seg.marks, space: false });
    if (edges[3]) parts.push({ text: edges[3], marks: seg.marks, space: true });
  }
  parts.forEach((part, k) => {
    if (!part.space) return;
    let before = null;
    let after = null;
    for (let j = k - 1; j >= 0 && !before; j--) if (!parts[j].space) before = parts[j];
    for (let j = k + 1; j < parts.length && !after; j++) if (!parts[j].space) after = parts[j];
    part.marks = before && after ? commonMarks(before.marks, after.marks) : {};
  });
  // Code spans hold their spaces; other runs stay apart so a space never opens a mark.
  const merged = [];
  for (const part of parts) {
    const prev = merged[merged.length - 1];
    if (prev && sameMarks(prev.marks, part.marks) && (part.marks.code || (!prev.space && !part.space))) prev.text += part.text;
    else merged.push(Object.assign({}, part));
  }
  const runLength = (from, key, value) => {
    let n = 0;
    while (from + n < merged.length && merged[from + n].marks[key] === value) n++;
    return n;
  };
  const firstChar = (part) => (part.marks.code ? "`" : part.text[0]);
  const lastChar = (part) => (part.marks.code ? "`" : part.text[part.text.length - 1]);
  let out = "";
  let open = [];
  merged.forEach((part, k) => {
    let keep = 0;
    while (keep < open.length && part.marks[open[keep].key] === open[keep].value) keep++;
    const closing = keep < open.length;
    for (let j = open.length - 1; j >= keep; j--) out += closer(open[j]);
    open = open.slice(0, keep);
    if (!part.space || part.marks.code) {
      const fresh = MARK_ORDER.filter((key) => part.marks[key] && !open.some((mark) => mark.key === key))
        .map((key) => ({ key, value: part.marks[key], run: runLength(k, key, part.marks[key]) }))
        .sort((a, b) => b.run - a.run);
      const before = out[out.length - 1] || "";
      for (const mark of fresh) {
        const after = merged[k + mark.run] ? firstChar(merged[k + mark.run]) : "";
        mark.html = mark.key !== "link" && mark.key !== "underline" && (closing ||
          (WORD.test(before) && PUNCT.test(firstChar(part))) || (WORD.test(after) && PUNCT.test(lastChar(merged[k + mark.run - 1]))));
        out += opener(mark);
      }
      open = open.concat(fresh);
    }
    out += part.marks.code ? codeSpan(part.text.replace(/\u00a0/g, " ")) : escapeText(part.text, atStart && out === "");
  });
  for (let j = open.length - 1; j >= 0; j--) out += closer(open[j]);
  return out;
}

const placeholderMd = (name) => escapeText(`[Attachment not imported: ${name}]`, true);
const indent = (text, pad) => text.split("\n").map((line, k) => (k && line ? pad + line : line)).join("\n");

function fenced(lines) {
  const runs = lines.join("\n").match(/`{3,}/g) || [];
  const fence = "`".repeat(Math.max(2, ...runs.map((run) => run.length)) + 1);
  return [fence].concat(lines, fence).join("\n");
}

function listMd(list) {
  let n = list.start;
  return list.items.map((it) => {
    const marker = list.ordered ? `${n++}. ` : "- ";
    const box = list.task ? (it.checked ? "[x] " : "[ ] ") : "";
    const pad = " ".repeat(marker.length);
    let md = marker + box + it.lines.map((line) => lineMd(line)).join("\\\n" + pad);
    for (const child of it.children) md += (child.type === "list" ? "\n" + pad : "\n\n" + pad) + indent(blockMd(child), pad);
    return md;
  }).join("\n");
}

function tableMd(table) {
  const row = (cells) => `| ${cells.join(" | ")} |`;
  return [row(table.rows[0]), row(table.rows[0].map(() => "---"))].concat(table.rows.slice(1).map(row)).join("\n");
}

function blockMd(block) {
  switch (block.type) {
    case "para": return block.lines.map((line) => lineMd(line)).join("\\\n");
    // An empty paragraph, as the editor writes it (Apple's blank line).
    case "empty": return "&nbsp;";
    case "heading": return `${"#".repeat(block.level)} ${lineMd(block.items, false).replace(/#$/, "\\#")}`;
    case "code": return fenced(block.lines);
    case "list": return listMd(block);
    case "table": return tableMd(block);
    case "image": return `![](${block.src})`;
    case "missing": return placeholderMd(block.name);
    case "raw": return block.md;
    case "hr": return "---";
    case "quote": return blocksMd(block.blocks).split("\n").map((line) => (line ? `> ${line}` : ">")).join("\n");
    default: return "";
  }
}

const blocksMd = (blocks) => blocks.map(blockMd).filter(Boolean).join("\n\n");

function firstText(blocks) {
  const block = blocks[0];
  if (!block) return null;
  if (block.type === "para") return plainLine(block.lines[0]);
  if (block.type === "heading") return plainLine(block.items);
  if (block.type === "code") return block.lines[0];
  if (block.type === "list" && block.items[0].lines.length) return plainLine(block.items[0].lines[0]);
  return null;
}

/** The body HTML's blocks, and what building them counted (`ctx`). */
function htmlBlocks(html, options) {
  const opts = options || {};
  const ctx = {
    budget: opts.imageBudget === undefined ? IMAGE_BUDGET : opts.imageBudget,
    images: 0, tables: 0, missing: [], cellMissing: [], checklists: 0, ticksUnknown: false,
  };
  const b = builder(ctx);
  walk(parseHtml(String(html || "")), {}, b);
  flush(b);
  return { blocks: tidy(b.blocks), ctx };
}

/**
 * Apple Notes' body HTML as Markdown, with what it carried: `images` embedded, `tables`, `missing`
 * (attachments left as a `[Attachment not imported: …]` line), `checklists`, `ticksUnknown` (a
 * checklist whose ticked items the HTML doesn't say), `first` (the first line's text).
 */
function convertHtml(html, options) {
  const { blocks, ctx } = htmlBlocks(html, options);
  return {
    md: blocksMd(blocks), first: firstText(blocks), images: ctx.images, tables: ctx.tables,
    missing: ctx.missing, checklists: ctx.checklists, ticksUnknown: ctx.ticksUnknown,
  };
}

function htmlToMarkdown(html, options) {
  return convertHtml(html, options).md;
}

// --- notes --------------------------------------------------------------------------------------

const squash = (text) => String(text == null ? "" : text).replace(/\s+/g, " ").trim();

/**
 * Attachments Apple listed for the note that the body didn't carry. Apple leaves most of them (PDFs,
 * scans, drawings, photos) out of the HTML altogether, so each one has to match something that came
 * across: an image file to an embedded image, a table to a table, a link card to its link, a tag to its
 * text. Whatever is left over counts as not carried, even when that's a false alarm.
 */
function unaccounted(attachments, result, md) {
  if (attachments == null) return ["attachments (Notes wouldn't list them)"];
  const left = { images: result.images, tables: result.tables, shown: result.missing.length };
  const take = (key) => (left[key] > 0 ? left[key]-- > 0 : false);
  const out = [];
  for (const a of attachments) {
    const name = String(a.name || "").trim();
    const url = String(a.url || "").trim();
    if (url && md.includes(url)) continue; // a link's preview card: the link is in the text
    if (/^[#@]\S/.test(name) && md.includes(name.slice(1))) continue; // a tag or a mention, in the text
    if (IMAGE_NAME.test(name) && take("images")) continue;
    if ((!name || /table/i.test(name)) && take("tables")) continue;
    if (take("shown")) continue; // already a placeholder line in the text
    out.push(name || "attachment");
  }
  return out;
}

/**
 * One Apple note (`name`, `html`, and `store` {paragraphs, rows, files} from Notes' own data, else
 * `attachments` [{name, url}], or null when Notes wouldn't list them) as the Markdown file's content.
 * The title is the first line: `# name`, unless the body already starts with it. `safe` says whether
 * everything came across, so `empty` may delete the original; `options.files` carries attachments
 * (see carryFromStore).
 */
function convertNote(note, options) {
  const { blocks: html, ctx } = htmlBlocks(note.html, options);
  let blocks = html;
  let missing = ctx.missing;
  let ticksUnknown = ctx.ticksUnknown;
  let carried = { embedded: 0, saved: [] };
  if (note.store) {
    carried = carryFromStore(html, ctx, note.store, (options || {}).files);
    ({ blocks, missing, ticksUnknown } = carried);
  }
  const first = firstText(blocks);
  const name = squash(note.name);
  let md = blocksMd(blocks);
  let title = "";
  if (name && squash(first) !== name) title = name;
  else if (!name && first === null) title = "New Note";
  if (title) md = `# ${lineMd([{ text: title, marks: {} }], false).replace(/#$/, "\\#")}${md ? `\n\n${md}` : ""}`;
  if (!note.store) {
    const extra = unaccounted(note.attachments, { images: ctx.images, tables: ctx.tables, missing: ctx.missing }, md);
    const shown = extra.filter((label) => !/^attachments \(/.test(label));
    if (shown.length) md += (md ? "\n\n" : "") + shown.map(placeholderMd).join("\n\n");
    missing = ctx.missing.concat(extra);
  }
  return {
    md: `${md}\n`, missing, checklist: ticksUnknown, store: !!note.store, safe: !missing.length && !ticksUnknown,
    embedded: carried.embedded, saved: carried.saved,
  };
}

/** The hub's id for a note made at `date`: its local time, `YYYY-MM-DD HH.MM.SS`. */
function noteId(date) {
  const p = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())} ${p(date.getHours())}.${p(date.getMinutes())}.${p(date.getSeconds())}`;
}

/** The first of `stamp`, `stamp 2`, `stamp 3`… that `exists` says is free, as the hub's create_in does. */
function pickId(stamp, exists) {
  for (let n = 1; n < 10000; n++) {
    const id = n === 1 ? stamp : `${stamp} ${n}`;
    if (!exists(id)) return id;
  }
  throw new Error(`No free note id for ${stamp}.`);
}

/** floatnote-core's valid_id. */
function validId(id) {
  return typeof id === "string" && id.length > 0 && id.length <= 200 && !id.startsWith(".") && /^[A-Za-z0-9._ -]+$/.test(id);
}

/** The notes folder: device.json's `notes_dir` (its text, or null), else ~/Documents/Notes. */
function notesDir(deviceJson, home) {
  let dir = "";
  if (deviceJson) {
    const device = JSON.parse(deviceJson);
    if (device && typeof device.notes_dir === "string") dir = device.notes_dir.trim();
  }
  if (!dir) return `${home}/Documents/Notes`;
  if (dir === "~" || dir.startsWith("~/")) dir = home + dir.slice(1);
  if (!dir.startsWith("/")) dir = `${home}/${dir}`;
  return dir.replace(/\/+$/, "");
}

/** Where imported Apple Notes attachments are kept: next to the notes folder, not in it. */
function attachmentsDir(notesFolder) {
  const dir = String(notesFolder || "").replace(/\/+$/, "");
  const cut = dir.lastIndexOf("/");
  return `${cut > 0 ? dir.slice(0, cut) : ""}/Apple Notes attachments`;
}

const emptyRecord = () => ({ version: 1, notes: {} });

/**
 * What `import` does with each Apple note ({id, name, modified (ms), locked}): skip the ones imported
 * unchanged, `add` new ones, `update` the ones edited since, and list the locked ones.
 */
function planImport(notes, record) {
  const plan = { add: [], update: [], skip: [], locked: [] };
  for (const note of notes) {
    const rec = record.notes[note.id];
    if (rec && rec.modified === note.modified) plan.skip.push(note);
    else if (note.locked) plan.locked.push(note);
    else (rec ? plan.update : plan.add).push(note);
  }
  return plan;
}

/** An edited note goes over its earlier file only when that file is still as the import left it. */
function reimportTarget(rec, fileMtime) {
  return rec && rec.file && fileMtime != null && Math.abs(fileMtime - rec.fileMtime) < 1 ? "replace" : "new";
}

/** iCloud and On My Mac keep deleted notes in Recently Deleted; a mail account's notes may not. */
const keepsDeleted = (account) => /^icloud$/i.test(squash(account)) || /mac/i.test(account || "");

/**
 * What `empty` may delete: notes imported intact (`safe`), unchanged since, not locked or shared, in an
 * account with Recently Deleted, whose copy `fileExists`. Everything else is kept, with the reason.
 */
function planEmpty(notes, record, fileExists, pathExists) {
  const plan = { remove: [], keep: [], notImported: [] };
  const hasPath = pathExists || (() => true);
  for (const note of notes) {
    const rec = record.notes[note.id];
    const keep = (reason) => plan.keep.push({ note, reason });
    if (note.locked) keep(rec ? "locked" : "locked, so not imported");
    else if (!rec) plan.notImported.push(note);
    else if (note.shared) keep("shared: deleting it would delete it for the people you share it with");
    else if (!keepsDeleted(note.account)) keep(`in ${note.account}, which may not keep deleted notes for 30 days`);
    else if (rec.modified !== note.modified) keep("changed in Apple Notes since the import: run import again");
    else if (rec.missing && rec.missing.length) keep(`attachments not carried over (${rec.missing.join(", ")})`);
    else if (rec.checklist) keep("has a checklist whose ticks couldn't be read from Notes' store");
    else if (rec.saved && rec.saved.some((path) => !hasPath(path))) keep("an attachment it saved isn't in the Apple Notes attachments folder any more");
    else if (rec.safe !== true) keep("not imported intact");
    else if (!fileExists(rec.file)) keep(`its copy, ${rec.file}.md, isn't in the notes folder any more`);
    else plan.remove.push({ note, file: rec.file });
  }
  return plan;
}

const titleOf = (note) => squash(note.name) || "New Note";
const plural = (n, one, many) => `${n} ${n === 1 ? one : many || `${one}s`}`;

function importSummary(s) {
  const out = [`Imported ${plural(s.added.length, "note")} into ${s.dir}.`];
  if (s.updated.length) out.push(`Updated ${plural(s.updated.length, "note")} edited in Apple Notes since the last import.`);
  out.push(`Skipped ${plural(s.skipped, "note")} already imported.`);
  out.push(`Locked: ${plural(s.locked.length, "note")} not imported.`);
  if (s.locked.length) {
    out.push("  Unlock them, or remove the lock, in Apple Notes, then run import again:");
    for (const note of s.locked) out.push(`  - ${titleOf(note)}`);
  }
  if (s.embedded || s.saved) {
    out.push(`Attachments carried over: ${plural(s.embedded || 0, "image")} embedded${s.saved ? `, ${plural(s.saved, "file")} saved in Apple Notes attachments` : ""}.`);
  }
  out.push(`Attachments not carried over: ${plural(s.attachments.length, "note")}.`);
  if (s.attachments.length) {
    out.push("  Each has a line [Attachment not imported: …] in Agentum Notes, and empty leaves it in Apple Notes:");
    for (const done of s.attachments) out.push(`  - ${titleOf(done.note)} (${done.missing.join(", ")})`);
  }
  if (s.checklists.length) {
    out.push(`Checklist ticks unknown: ${plural(s.checklists.length, "note")} (empty leaves ${s.checklists.length === 1 ? "it" : "them"} in Apple Notes):`);
    for (const note of s.checklists) out.push(`  - ${titleOf(note)}`);
  }
  if (s.storeError) {
    out.push(`Couldn't read Notes' own data (${s.storeError}); checklist ticks and attachments may not have come across.`);
  }
  if (s.failed.length) {
    out.push(`Failed: ${plural(s.failed.length, "note")} couldn't be imported (run import again to retry):`);
    for (const fail of s.failed) out.push(`  - ${titleOf(fail.note)}: ${fail.error}`);
  }
  return out.join("\n");
}

function emptySummary(plan) {
  const out = [];
  if (plan.remove.length) {
    out.push(`Ready to delete ${plural(plan.remove.length, "note")} from Apple Notes. Each was imported intact and hasn't changed since:`);
    for (const r of plan.remove) out.push(`  - ${titleOf(r.note)}  (${r.note.account} → ${r.file}.md)`);
  } else {
    out.push("Nothing to delete from Apple Notes.");
  }
  if (plan.keep.length) {
    out.push(`Kept in Apple Notes: ${plural(plan.keep.length, "note")}:`);
    for (const k of plan.keep) out.push(`  - ${titleOf(k.note)}: ${k.reason}`);
  }
  if (plan.notImported.length) out.push(`Not imported yet: ${plural(plan.notImported.length, "note")} (run import first; empty leaves them).`);
  return out.join("\n");
}

// --- Notes' own store: checklist ticks and attachments ------------------------------------------
//
// The HTML Notes gives scripts has neither, so they come from its database, NoteStore.sqlite, read
// from a copy. A note's text and styles are a gzipped protobuf in ZICNOTEDATA.ZDATA (the field
// numbers are apple_cloud_notes_parser's notestore.proto): Document (2) → Note (3) → note_text (2)
// and attribute_run (5), each run `length` UTF-16 units long, with paragraph_style (2: style_type 1,
// checklist 5 → done 2) and attachment_info (12: attachment_identifier 1, type_uti 2). osascript
// has no zlib or TextDecoder, so both are here, small.

const LENGTH_BASE = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CODE_ORDER = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/** A canonical Huffman code from code lengths, as zlib's puff.c builds it. */
function huffman(lengths) {
  const counts = new Array(16).fill(0);
  for (const length of lengths) counts[length]++;
  counts[0] = 0;
  const offsets = [0, 0];
  for (let len = 1; len < 15; len++) offsets[len + 1] = offsets[len] + counts[len];
  const symbols = [];
  lengths.forEach((length, symbol) => {
    if (length) symbols[offsets[length]++] = symbol;
  });
  return { counts, symbols };
}

/** DEFLATE (RFC 1951) from `bytes[start]`. */
function inflate(bytes, start) {
  let pos = start || 0;
  let bitBuf = 0;
  let bitCount = 0;
  let out = new Uint8Array(Math.max(1024, bytes.length * 4));
  let size = 0;
  const bits = (need) => {
    let value = bitBuf;
    while (bitCount < need) {
      if (pos >= bytes.length) throw new Error("The note data ends early.");
      value |= bytes[pos++] << bitCount;
      bitCount += 8;
    }
    bitBuf = value >>> need;
    bitCount -= need;
    return value & ((1 << need) - 1);
  };
  const decode = (code) => {
    let value = 0;
    let first = 0;
    let index = 0;
    for (let len = 1; len < 16; len++) {
      value |= bits(1);
      const count = code.counts[len];
      if (value - count < first) return code.symbols[index + (value - first)];
      index += count;
      first = (first + count) << 1;
      value <<= 1;
    }
    throw new Error("The note data isn't valid DEFLATE.");
  };
  const put = (byte) => {
    if (size === out.length) {
      const bigger = new Uint8Array(out.length * 2);
      bigger.set(out);
      out = bigger;
    }
    out[size++] = byte;
  };
  let fixed = null;
  for (let last = 0; !last;) {
    last = bits(1);
    const type = bits(2);
    if (type === 0) {
      bitBuf = 0;
      bitCount = 0;
      const len = bytes[pos] | (bytes[pos + 1] << 8);
      pos += 4;
      if (pos + len > bytes.length) throw new Error("The note data ends early.");
      for (let k = 0; k < len; k++) put(bytes[pos++]);
      continue;
    }
    let lengths;
    let dists;
    if (type === 1) {
      if (!fixed) {
        const l = [];
        for (let s = 0; s < 288; s++) l.push(s < 144 ? 8 : s < 256 ? 9 : s < 280 ? 7 : 8);
        fixed = { lengths: huffman(l), dists: huffman(new Array(30).fill(5)) };
      }
      lengths = fixed.lengths;
      dists = fixed.dists;
    } else if (type === 2) {
      const nlen = bits(5) + 257;
      const ndist = bits(5) + 1;
      const ncode = bits(4) + 4;
      const codeLengths = new Array(19).fill(0);
      for (let k = 0; k < ncode; k++) codeLengths[CODE_ORDER[k]] = bits(3);
      const codeCode = huffman(codeLengths);
      const all = [];
      while (all.length < nlen + ndist) {
        const symbol = decode(codeCode);
        if (symbol < 16) {
          all.push(symbol);
        } else {
          let repeat;
          let value = 0;
          if (symbol === 16) {
            if (!all.length) throw new Error("The note data isn't valid DEFLATE.");
            value = all[all.length - 1];
            repeat = 3 + bits(2);
          } else {
            repeat = symbol === 17 ? 3 + bits(3) : 11 + bits(7);
          }
          for (let k = 0; k < repeat; k++) all.push(value);
        }
      }
      lengths = huffman(all.slice(0, nlen));
      dists = huffman(all.slice(nlen, nlen + ndist));
    } else {
      throw new Error("The note data isn't valid DEFLATE.");
    }
    for (;;) {
      const symbol = decode(lengths);
      if (symbol < 256) {
        put(symbol);
      } else if (symbol === 256) {
        break;
      } else {
        const s = symbol - 257;
        if (s >= 29) throw new Error("The note data isn't valid DEFLATE.");
        const len = LENGTH_BASE[s] + bits(LENGTH_EXTRA[s]);
        const d = decode(dists);
        if (d >= 30) throw new Error("The note data isn't valid DEFLATE.");
        const dist = DIST_BASE[d] + bits(DIST_EXTRA[d]);
        if (dist > size) throw new Error("The note data isn't valid DEFLATE.");
        for (let k = 0; k < len; k++) put(out[size - dist]);
      }
    }
  }
  return out.subarray(0, size);
}

/** gzip (RFC 1952): its header, then DEFLATE. */
function gunzip(bytes) {
  if (bytes[0] !== 0x1f || bytes[1] !== 0x8b || bytes[2] !== 8) throw new Error("The note data isn't gzip.");
  const flags = bytes[3];
  let pos = 10;
  if (flags & 4) pos += 2 + (bytes[pos] | (bytes[pos + 1] << 8));
  if (flags & 8) while (bytes[pos++]);
  if (flags & 16) while (bytes[pos++]);
  if (flags & 2) pos += 2;
  return inflate(bytes, pos);
}

function fromHex(hex) {
  const bytes = new Uint8Array(hex.length >> 1);
  for (let k = 0; k < bytes.length; k++) bytes[k] = parseInt(hex.substr(k * 2, 2), 16);
  return bytes;
}

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function fromBase64(text) {
  const out = new Uint8Array(Math.floor(String(text || "").replace(/[^A-Za-z0-9+/]/g, "").length * 3 / 4));
  let bits = 0;
  let count = 0;
  let pos = 0;
  for (const ch of String(text || "")) {
    const value = B64.indexOf(ch);
    if (value < 0) continue;
    bits = (bits << 6) | value;
    count += 6;
    if (count >= 8) {
      count -= 8;
      out[pos++] = (bits >> count) & 255;
      bits &= (1 << count) - 1;
    }
  }
  return out.subarray(0, pos);
}

function utf8(bytes, start, end) {
  let out = "";
  for (let k = start; k < end;) {
    const b = bytes[k++];
    let cp;
    if (b < 0x80) cp = b;
    else if (b < 0xe0) cp = ((b & 0x1f) << 6) | (bytes[k++] & 0x3f);
    else if (b < 0xf0) cp = ((b & 0x0f) << 12) | ((bytes[k++] & 0x3f) << 6) | (bytes[k++] & 0x3f);
    else cp = ((b & 0x07) << 18) | ((bytes[k++] & 0x3f) << 12) | ((bytes[k++] & 0x3f) << 6) | (bytes[k++] & 0x3f);
    out += String.fromCodePoint(cp);
  }
  return out;
}

/** A protobuf message's fields, read without a schema: `int(n)`, `str(n)`, `msg(n)`, `msgs(n)`. */
function protobuf(bytes, start, end) {
  const from = start || 0;
  const to = end === undefined ? bytes.length : end;
  const fields = {};
  let pos = from;
  const varint = () => {
    let value = 0;
    let scale = 1;
    for (;;) {
      if (pos >= to) throw new Error("The note data's protobuf ends early.");
      const b = bytes[pos++];
      value += (b & 0x7f) * scale;
      if (!(b & 0x80)) return value;
      scale *= 128;
    }
  };
  while (pos < to) {
    const key = varint();
    const field = Math.floor(key / 8);
    const wire = key % 8;
    let value;
    if (wire === 0) value = varint();
    else if (wire === 1) { value = pos; pos += 8; }
    else if (wire === 2) { const len = varint(); value = [pos, pos + len]; pos += len; }
    else if (wire === 5) { value = pos; pos += 4; }
    else throw new Error(`The note data's protobuf has wire type ${wire}.`);
    if (pos > to) throw new Error("The note data's protobuf ends early.");
    (fields[field] = fields[field] || []).push({ wire, value });
  }
  const last = (n, wire) => {
    const list = (fields[n] || []).filter((f) => f.wire === wire);
    return list[list.length - 1];
  };
  return {
    has: (n) => !!fields[n],
    // int32 fields hold negative numbers as 64-bit two's complement.
    int: (n, fallback) => {
      const f = last(n, 0);
      if (!f) return fallback;
      return f.value >= 2 ** 63 ? f.value - 2 ** 64 : f.value;
    },
    str: (n) => {
      const f = last(n, 2);
      return f ? utf8(bytes, f.value[0], f.value[1]) : "";
    },
    msg: (n) => {
      const f = last(n, 2);
      return f ? protobuf(bytes, f.value[0], f.value[1]) : null;
    },
    msgs: (n) => (fields[n] || []).filter((f) => f.wire === 2).map((f) => protobuf(bytes, f.value[0], f.value[1])),
    strs: (n) => (fields[n] || []).filter((f) => f.wire === 2).map((f) => utf8(bytes, f.value[0], f.value[1])),
  };
}

const STYLE = { title: 0, heading: 1, subheading: 2, mono: 4, bullet: 100, dash: 101, numbered: 102, checklist: 103 };
const OBJECT = "\ufffc";

/**
 * A note's text from its gunzipped ZDATA, as paragraphs: `{text, style, indent, done, attachments}`
 * (`done` on checklist items; `attachments` [{id, uti}] in the order they appear).
 */
function noteParagraphs(data) {
  const note = (protobuf(data).msg(2) || { msg: () => null }).msg(3);
  if (!note) throw new Error("No note in the note data.");
  const text = note.str(2);
  const runs = note.msgs(5).map((run) => {
    const para = run.msg(2);
    const check = para && para.msg(5);
    const info = run.msg(12);
    return {
      length: run.int(1, 0),
      style: para ? para.int(1, -1) : -1,
      indent: para ? para.int(4, 0) : 0,
      done: check ? check.int(2, 0) === 1 : undefined,
      attachment: info ? { id: info.str(1), uti: info.str(2) } : null,
    };
  });
  const starts = [];
  let offset = 0;
  for (const run of runs) {
    starts.push(offset);
    offset += run.length;
  }
  const runAt = (at) => {
    let lo = 0;
    let hi = runs.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= at) lo = mid;
      else hi = mid - 1;
    }
    return runs[lo];
  };
  const paragraphs = [];
  let from = 0;
  for (const line of text.split("\n")) {
    // A paragraph's style is on all of it, its newline included.
    const run = runs.length ? runAt(from) : null;
    paragraphs.push({
      text: line,
      style: run ? run.style : -1,
      indent: run ? run.indent : 0,
      done: run && run.style === STYLE.checklist ? !!run.done : undefined,
      attachments: [],
    });
    from += line.length + 1;
  }
  runs.forEach((run, k) => {
    if (!run.attachment) return;
    const at = text.slice(0, starts[k]).split("\n").length - 1;
    if (paragraphs[at]) paragraphs[at].attachments.push(run.attachment);
  });
  return paragraphs;
}

const tickText = (text) => String(text || "").replace(/[\ufffc\u2028\u2029]/g, " ").replace(/\s+/g, " ").trim();

/**
 * Marks the HTML's list items as checklist items with the store's ticks. The store's list paragraphs
 * (bulleted, dashed, numbered, checklist) and the HTML's list items must match one to one, in order
 * and by text, and a list must be all checklist or none; otherwise nothing changes and the result says
 * so (ticks unknown).
 */
function applyTicks(blocks, paragraphs, textOf) {
  const text = textOf || ((p) => tickText(p.text));
  const wanted = paragraphs.filter((p) => p.style >= STYLE.bullet && p.style <= STYLE.checklist && text(p));
  const items = [];
  (function visit(list) {
    for (const block of list) {
      if (block.type === "list") {
        for (const it of block.items) {
          items.push({ list: block, item: it });
          visit(it.children);
        }
      } else if (block.type === "quote") {
        visit(block.blocks);
      }
    }
  })(blocks);
  if (!wanted.some((p) => p.style === STYLE.checklist)) return true;
  const shown = items.filter((entry) => tickText(entry.item.lines.map(plainLine).join(" ")));
  if (shown.length !== wanted.length) return false;
  for (let k = 0; k < shown.length; k++) {
    if (tickText(shown[k].item.lines.map(plainLine).join(" ")) !== text(wanted[k])) return false;
    shown[k].paragraph = wanted[k];
  }
  const lists = new Set(shown.map((entry) => entry.list));
  for (const list of lists) {
    const mine = shown.filter((entry) => entry.list === list);
    const checks = mine.filter((entry) => entry.paragraph.style === STYLE.checklist).length;
    if (checks && checks !== mine.length) return false;
  }
  for (const entry of shown) {
    if (entry.paragraph.style !== STYLE.checklist) continue;
    entry.list.task = true;
    entry.item.task = true;
    entry.item.checked = entry.paragraph.done;
  }
  return true;
}

// --- carrying attachments over ------------------------------------------------------------------
//
// An attachment is a row in ZICCLOUDSYNCINGOBJECT (ZIDENTIFIER is the attachment_info identifier;
// ZTYPEUTI, or ZTYPEUTI1 for inline ones), its file a media row (ZMEDIA: ZIDENTIFIER, ZFILENAME,
// ZGENERATION1) under Accounts/<account>/Media/<media id>/[<generation>/]<file name> in Notes'
// container. Drawings leave a picture in FallbackImages/<id>[/<generation>/FallbackImage].png, scans
// a PDF in FallbackPDFs/<id>[/<generation>/FallbackPDF].pdf; a gallery's pages are other rows, listed
// in its ZMERGEABLEDATA1.

/** The store's key in a note's AppleScript id, `x-coredata://<store uuid>/ICNote/p<Z_PK>`, or null. */
function storeKey(id) {
  const m = /^x-coredata:\/\/([^/]+)\/ICNote\/p(\d+)$/.exec(String(id || ""));
  return m ? { store: m[1], pk: Number(m[2]) } : null;
}

/** A gallery's (a scan's) pages' identifiers, in order, from its gunzipped ZMERGEABLEDATA1. */
function galleryChildren(data) {
  const root = protobuf(data).msg(2);
  const object = root && root.msg(3);
  if (!object) return [];
  const byOrder = new Map();
  let uuid = "";
  let order = null;
  for (const entry of object.msgs(3)) {
    const map = entry.msg(13);
    const first = map && map.msgs(3)[0];
    const value = first && first.msg(2);
    if (value && value.str(4)) uuid = value.str(4);
    const unknown = entry.msg(9);
    const position = unknown && unknown.msg(1);
    if (position) order = position.int(2, 0);
    if (uuid && order !== null) {
      byOrder.set(order, uuid);
      uuid = "";
      order = null;
    }
  }
  return [...byOrder.keys()].sort((a, b) => a - b).map((key) => byOrder.get(key));
}

const KINDS = {
  "com.apple.notes.table": "table", "public.url": "url", "com.apple.notes.gallery": "gallery",
  "com.apple.drawing": "drawing", "com.apple.drawing.2": "drawing", "com.apple.paper": "drawing",
  "com.apple.paper.doc.scan": "scan", "com.apple.paper.doc.pdf": "scan",
};

function attachmentKind(uti) {
  if (/^com\.apple\.notes\.inlinetextattachment\./.test(uti || "")) return "inline";
  return KINDS[uti] || "file";
}

/** A file's format from its first bytes. */
function sniff(bytes) {
  const b = bytes || [];
  const ascii = (from, to) => String.fromCharCode(...Array.from(b).slice(from, to));
  if (b[0] === 0x89 && ascii(1, 4) === "PNG") return "png";
  if (b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return "jpeg";
  if (ascii(0, 4) === "GIF8") return "gif";
  if (ascii(0, 4) === "RIFF" && ascii(8, 12) === "WEBP") return "webp";
  if (ascii(4, 8) === "ftyp" && /^(heic|heix|hevc|hevx|heim|heis|hevm|hevs|mif1|msf1|avif)$/.test(ascii(8, 12))) return "heic";
  if (ascii(0, 4) === "II*\x00" || ascii(0, 4) === "MM\x00*") return "tiff";
  if (ascii(0, 2) === "BM") return "bmp";
  if (ascii(0, 5) === "%PDF-") return "pdf";
  return null;
}

// What a browser shows as it is; what `sips` turns into a JPEG first.
const EMBED_TYPES = { png: "image/png", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp" };
const CONVERT = new Set(["heic", "tiff", "bmp"]);
const isImage = (format) => !!EMBED_TYPES[format] || CONVERT.has(format);

/** A file name that's safe in a folder: no slashes, colons or control characters, not hidden. */
function fileName(name, fallback) {
  let out = String(name || "").replace(/[/:\x00-\x1f\x7f]/g, "-").replace(/\s+/g, " ").trim().replace(/^\.+/, "");
  if (!out) out = fallback;
  if (out.length > 120) {
    const ext = /\.[A-Za-z0-9]{1,8}$/.exec(out);
    out = out.slice(0, 120 - (ext ? ext[0].length : 0)).trim() + (ext ? ext[0] : "");
  }
  return out;
}

const escapeRe = (text) => String(text).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/**
 * Where Notes keeps an attachment's file, relative to its container (`files` lists the container's
 * media and fallback files), or null when it isn't there, or more than one file could be it.
 */
function locate(row, files) {
  const kind = attachmentKind(row.uti);
  const pick = (exact, loose) => {
    const hits = files.filter((file) => exact.test(file));
    if (hits.length) return hits.length === 1 ? hits[0] : null;
    const any = loose ? files.filter((file) => loose.test(file)) : [];
    return any.length === 1 ? any[0] : null;
  };
  const at = "^(?:Accounts/[^/]+/)?";
  if (kind === "drawing" || kind === "scan") {
    const [dir, inner, ext] = kind === "drawing" ? ["FallbackImages", "FallbackImage", "(?:png|jpe?g)"] : ["FallbackPDFs", "FallbackPDF", "pdf"];
    const id = escapeRe(row.id);
    const generation = kind === "drawing" ? row.imageGeneration : row.pdfGeneration;
    if (generation) return pick(new RegExp(`${at}${dir}/${id}/${escapeRe(generation)}/${inner}\\.${ext}$`), null);
    return pick(new RegExp(`${at}${dir}/${id}\\.${ext}$`), new RegExp(`${at}${dir}/${id}/[^/]+/${inner}\\.${ext}$`));
  }
  if (!row.mediaId || !row.filename) return null;
  const media = `${at}Media/${escapeRe(row.mediaId)}/`;
  const name = `${escapeRe(row.filename)}$`;
  if (row.generation) return pick(new RegExp(`${media}${escapeRe(row.generation)}/${name}`), null);
  return pick(new RegExp(`${media}${name}`), new RegExp(`${media}[^/]+/${name}`));
}

const KIND_NAMES = { table: "table", inline: "tag", url: "link", drawing: "drawing", scan: "scanned document", gallery: "scanned document", file: "attachment" };

/** What a note calls an attachment: its file name, else its title, else what it is. */
function attachmentName(row, kind) {
  const r = row || {};
  const own = r.filename && r.filename !== r.mediaId ? r.filename : "";
  return squash(own || r.userTitle || r.title || (kind === "url" && r.url) || KIND_NAMES[kind] || "attachment");
}

const FORMAT_EXT = { png: "png", jpeg: "jpeg", gif: "gif", webp: "webp", heic: "heic", tiff: "tiff", bmp: "bmp", pdf: "pdf" };

/** The name an attachment's file is saved under: its own, else the note's name for it, `page` for a scan's pages. */
function saveName(row, name, format, page) {
  let base = row.filename && row.filename !== row.mediaId && !page ? row.filename : page ? `${name} ${page}` : name;
  base = fileName(base, "attachment");
  if (FORMAT_EXT[format] && !/\.[A-Za-z0-9]{1,8}$/.test(base)) base += `.${FORMAT_EXT[format]}`;
  return base;
}

const fileUrl = (path) => `file://${path.split("/").map((part) => encodeURIComponent(part).replace(/[()]/g, (c) => (c === "(" ? "%28" : "%29"))).join("/")}`;

/** A saved file's line: a link to it, then its path as text (a link to a file may not open everywhere). */
function fileMd(name, path) {
  return `${lineMd([{ text: `Attachment: ${name}`, marks: { link: fileUrl(path) } }])}\\\n${codeSpan(path)}`;
}

function uniqueAttachments(paragraphs) {
  const seen = new Set();
  const out = [];
  for (const p of paragraphs) {
    for (const a of p.attachments) {
      if (seen.has(a.id)) continue;
      seen.add(a.id);
      out.push(a);
    }
  }
  return out;
}

/** The blocks without the HTML's `[Attachment not imported]` lines: the store says what those were. */
function dropMissing(blocks) {
  return blocks.filter((block) => block.type !== "missing").map((block) => {
    if (block.type === "quote") return Object.assign({}, block, { blocks: dropMissing(block.blocks) });
    if (block.type === "list") return Object.assign({}, block, { items: block.items.map((it) => Object.assign({}, it, { children: dropMissing(it.children) })) });
    return block;
  });
}

function unknownTicks(blocks) {
  return blocks.some((block) => {
    if (block.type === "quote") return unknownTicks(block.blocks);
    if (block.type !== "list") return false;
    return block.items.some((it) => (block.task && it.checked === undefined) || unknownTicks(it.children));
  });
}

const TABLE = "\u0000table";

/** A block's lines as tickText, to find the store's paragraphs in; a table is one TABLE line. */
function blockLines(block) {
  switch (block.type) {
    case "para": return block.lines.map((line) => tickText(plainLine(line)));
    case "heading": return [tickText(plainLine(block.items))];
    case "code": return block.lines.map(tickText);
    case "quote": return [].concat(...block.blocks.map(blockLines));
    case "table": return [TABLE];
    case "list": {
      const out = [];
      for (const it of block.items) {
        out.push(tickText(it.lines.map(plainLine).join(" ")));
        for (const child of it.children) out.push(...blockLines(child));
      }
      return out;
    }
    default: return [];
  }
}

/**
 * Puts what each attachment became (`placed`: id → blocks) where the store has it: after the block
 * holding the paragraph before it. The HTML shows an attachment's own paragraph as blank lines; those
 * go, the note's own blank lines around it stay. Past a paragraph the HTML doesn't have, the rest go
 * at the end. `info(attachment)` says an attachment's kind and, for an inline one, its text.
 */
function placeAttachments(blocks, paragraphs, placed, info) {
  const lines = blocks.map(blockLines);
  let bi = -1;
  let li = -1;
  let lost = false;
  const find = (text) => {
    for (let b = Math.max(bi, 0); b < blocks.length; b++) {
      for (let l = b === bi ? li + 1 : 0; l < lines[b].length; l++) {
        if (lines[b][l] !== text) continue;
        bi = b;
        li = l;
        return true;
      }
    }
    return false;
  };
  const blank = (p) => !p.attachments.length && !tickText(p.text);
  const count = (from, step) => {
    let n = 0;
    for (let k = from; k >= 0 && k < paragraphs.length && blank(paragraphs[k]); k += step) n++;
    return from + n * step >= 0 && from + n * step < paragraphs.length ? n : 0;
  };
  const inserts = [];
  const tail = [];
  const done = new Set();
  paragraphs.forEach((p, k) => {
    let n = 0;
    const text = tickText(p.text.replace(/￼/g, () => {
      const a = p.attachments[n++];
      return (a && info(a).kind === "inline" && info(a).text) || " ";
    }));
    if (text) lost = !find(text);
    const group = [];
    for (const a of p.attachments) {
      if (info(a).kind === "table") {
        lost = !find(TABLE);
        continue;
      }
      if (!placed.has(a.id) || done.has(a.id)) continue;
      done.add(a.id);
      group.push(...placed.get(a.id));
    }
    if (!group.length) return;
    if (lost) tail.push(...group);
    else inserts.push({ at: bi + 1, blocks: group, alone: !text, before: count(k - 1, -1), after: count(k + 1, 1) });
  });
  const out = [];
  let pos = 0;
  for (const insert of inserts) {
    while (pos < insert.at) out.push(blocks[pos++]);
    if (insert.alone) {
      let h = 0;
      while (pos + h < blocks.length && blocks[pos + h].type === "empty") h++;
      const before = Math.min(insert.before, h);
      const after = Math.min(insert.after, h - before);
      for (let k = 0; k < before; k++) out.push({ type: "empty" });
      out.push(...insert.blocks);
      for (let k = 0; k < after; k++) out.push({ type: "empty" });
      pos += h;
    } else {
      out.push(...insert.blocks);
    }
  }
  while (pos < blocks.length) out.push(blocks[pos++]);
  return out.concat(tail);
}

/**
 * The note's blocks with what the store adds: checklist ticks, and every attachment in its place,
 * carried over by `files` ({inspect(path) → {path, size, format}, embed(info, budget) → data: URL or
 * null, save(info, name) → the copy's path}). Returns the blocks, what wasn't carried (`missing`),
 * `ticksUnknown`, and how many images were `embedded` and which files `saved`.
 */
function carryFromStore(blocks, ctx, store, files) {
  const rows = store.rows || {};
  const paragraphs = store.paragraphs;
  const rowOf = (a) => rows[a.id] || null;
  const kindOf = (a) => attachmentKind((rowOf(a) && rowOf(a).uti) || a.uti);
  const info = (a) => ({ kind: kindOf(a), text: (rowOf(a) && rowOf(a).alt) || "" });
  const textOf = (p) => {
    let n = 0;
    return tickText(p.text.replace(/￼/g, () => {
      const a = p.attachments[n++];
      return (a && info(a).kind === "inline" && info(a).text) || " ";
    }));
  };
  let ticksUnknown = ctx.ticksUnknown;
  if (paragraphs.some((p) => p.style === STYLE.checklist)) ticksUnknown = !applyTicks(blocks, paragraphs, textOf) || unknownTicks(blocks);
  const kept = dropMissing(blocks);
  const md = blocksMd(kept);
  const missing = ctx.cellMissing.slice();
  const placed = new Map();
  const result = { embedded: 0, saved: [] };
  let tables = ctx.tables;
  let budget = ctx.budget;
  const htmlImages = new Set();
  (function visit(list) {
    for (const block of list) {
      if (block.type === "image" && /^data:/.test(block.src)) htmlImages.add(block.src);
      if (block.type === "quote") visit(block.blocks);
      if (block.type === "list") for (const it of block.items) visit(it.children);
    }
  })(kept);
  for (const a of uniqueAttachments(paragraphs)) {
    const row = rowOf(a);
    const kind = kindOf(a);
    const name = attachmentName(row, kind);
    const lose = () => {
      missing.push(name);
      placed.set(a.id, [{ type: "missing", name }]);
    };
    if (kind === "table") {
      if (tables > 0) tables--;
      else lose();
      continue;
    }
    if (kind === "inline") {
      if (!row || !row.alt || !md.includes(row.alt)) lose();
      continue;
    }
    if (!row || !a.id) {
      lose();
      continue;
    }
    if (kind === "url") {
      const href = safeHref(row.url);
      if (href && md.includes(href)) continue;
      if (href) placed.set(a.id, [{ type: "raw", md: lineMd([{ text: squash(row.title || row.userTitle) || row.url, marks: { link: href } }]) }]);
      else lose();
      continue;
    }
    let parts = [row];
    if (kind === "gallery") {
      try {
        parts = galleryChildren(gunzip(fromHex(row.mergeable || ""))).map((id) => rows[id] || null);
      } catch (e) {
        parts = [];
      }
    }
    if (!files || !parts.length || parts.some((part) => !part)) {
      lose();
      continue;
    }
    const out = [];
    try {
      parts.forEach((part, k) => {
        const path = locate(part, store.files || []);
        if (!path) throw new Error("not found");
        const file = files.inspect(path);
        let src = null;
        if (htmlImages.size && isImage(file.format)) {
          // Older Notes put images in the HTML: one that's this very file came across already.
          const whole = files.embed(file, Infinity);
          if (whole && htmlImages.has(whole)) return;
          if (whole && whole.length <= budget) src = whole;
        } else {
          src = files.embed(file, budget);
        }
        if (src) {
          budget -= src.length;
          result.embedded++;
          out.push({ type: "image", src });
          return;
        }
        const copy = files.save(file, saveName(part, name, file.format, parts.length > 1 ? k + 1 : 0));
        result.saved.push(copy);
        out.push({ type: "raw", md: fileMd(copy.slice(copy.lastIndexOf("/") + 1), copy) });
      });
    } catch (e) {
      lose();
      continue;
    }
    placed.set(a.id, out);
  }
  return { blocks: placeAttachments(kept, paragraphs, placed, info), missing, ticksUnknown, embedded: result.embedded, saved: result.saved };
}

/**
 * The store's data for each note to import (`store.uuid`, `store.notes(pks)` → {pk: {modified (ms),
 * data (gzipped bytes)}}): `{paragraphs}`, or `{error, retry}` saying why there's none (`retry`: a
 * later import may find it).
 */
function storeData(store, notes) {
  const out = {};
  const wanted = new Map();
  for (const note of notes) {
    const key = storeKey(note.id);
    if (!key || key.store !== store.uuid) out[note.id] = { error: "it isn't in Notes' store (an older kind of account)", retry: false };
    else wanted.set(key.pk, note);
  }
  const found = wanted.size ? store.notes([...wanted.keys()]) : {};
  for (const [pk, note] of wanted) {
    const row = found[pk];
    if (!row || !row.data) {
      out[note.id] = { error: "Notes' store has no text for it", retry: true };
    } else if (typeof row.modified !== "number" || Math.abs(row.modified - note.modified) >= 1000) {
      out[note.id] = { error: "it changed while this ran", retry: true };
    } else {
      try {
        out[note.id] = { paragraphs: noteParagraphs(gunzip(row.data)) };
      } catch (e) {
        out[note.id] = { error: `its data couldn't be read (${e.message})`, retry: false };
      }
    }
  }
  return out;
}

// --- the Mac: Notes and files (osascript only) --------------------------------------------------

/**
 * Notes' own store, read from a temporary copy: its id (`uuid`), a note's text+styles by Z_PK
 * (`notes`), every attachment row by identifier (`rows`), and its media/fallback files (`files`).
 */
function readStore(io) {
  const group = io.group;
  const source = `${group}/NoteStore.sqlite`;
  if (!io.exists(source)) return null;
  const dir = `${io.work}/store-${io.uuid()}`;
  io.mkdirs(dir);
  try {
    for (const suffix of ["", "-wal", "-shm"]) {
      if (io.exists(source + suffix)) io.copy(source + suffix, `${dir}/NoteStore.sqlite${suffix}`);
    }
    const db = `${dir}/NoteStore.sqlite`;
    const query = (sql) => {
      const out = io.tool(["/usr/bin/sqlite3", "-json", db, sql]).trim();
      return out ? JSON.parse(out) : [];
    };
    const meta = query("SELECT Z_UUID AS uuid FROM Z_METADATA LIMIT 1");
    const uuid = meta.length && meta[0].uuid ? String(meta[0].uuid) : "";
    const columns = new Set(query("PRAGMA table_info('ZICCLOUDSYNCINGOBJECT')").map((column) => column.name));
    const has = (name) => columns.has(name);
    const col = (name, alias) => (has(name) ? `a.${name}` : "NULL") + ` AS ${alias}`;
    const modified = has("ZMODIFICATIONDATE1") ? "n.ZMODIFICATIONDATE1" : has("ZMODIFICATIONDATE") ? "n.ZMODIFICATIONDATE" : "NULL";
    const uti = has("ZTYPEUTI1") && has("ZTYPEUTI")
      ? "CASE WHEN a.ZTYPEUTI1 IS NOT NULL AND a.ZTYPEUTI1 <> '' THEN a.ZTYPEUTI1 ELSE a.ZTYPEUTI END"
      : has("ZTYPEUTI1") ? "a.ZTYPEUTI1" : has("ZTYPEUTI") ? "a.ZTYPEUTI" : "NULL";
    const merge = has("ZMERGEABLEDATA1") ? "ZMERGEABLEDATA1" : has("ZMERGEABLEDATA") ? "ZMERGEABLEDATA" : null;
    const generation = has("ZGENERATION1") && has("ZGENERATION")
      ? "COALESCE(NULLIF(m.ZGENERATION1, ''), m.ZGENERATION, '')"
      : has("ZGENERATION1") ? "COALESCE(m.ZGENERATION1, '')" : has("ZGENERATION") ? "COALESCE(m.ZGENERATION, '')" : "''";

    const notes = (pks) => {
      const out = {};
      if (!pks.length) return out;
      const rows = query(`SELECT d.ZNOTE AS pk, (${modified} + 978307200) * 1000.0 AS modified, hex(d.ZDATA) AS data
        FROM ZICNOTEDATA d JOIN ZICCLOUDSYNCINGOBJECT n ON n.Z_PK = d.ZNOTE
        WHERE d.ZNOTE IN (${pks.map((pk) => Number(pk)).join(",")}) AND d.ZDATA IS NOT NULL`);
      for (const row of rows) out[row.pk] = { modified: Number(row.modified), data: fromHex(row.data || "") };
      return out;
    };

    const rows = {};
    const str = (value) => (value == null ? "" : String(value));
    const attachments = query(`SELECT a.ZIDENTIFIER AS id, ${uti} AS uti, ${col("ZALTTEXT", "alt")},
        ${col("ZTITLE", "title")}, ${col("ZUSERTITLE", "userTitle")}, ${col("ZURLSTRING", "url")},
        ${col("ZFALLBACKIMAGEGENERATION", "imageGeneration")}, ${col("ZFALLBACKPDFGENERATION", "pdfGeneration")},
        ${merge ? `hex(a.${merge})` : "NULL"} AS mergeable, m.ZIDENTIFIER AS mediaId, m.ZFILENAME AS filename,
        ${generation} AS generation
      FROM ZICCLOUDSYNCINGOBJECT a LEFT JOIN ZICCLOUDSYNCINGOBJECT m ON m.Z_PK = a.ZMEDIA
      WHERE a.ZIDENTIFIER IS NOT NULL AND (${uti}) IS NOT NULL`);
    for (const row of attachments) {
      rows[str(row.id)] = {
        id: str(row.id), uti: str(row.uti), alt: str(row.alt), title: str(row.title), userTitle: str(row.userTitle),
        url: str(row.url), imageGeneration: str(row.imageGeneration), pdfGeneration: str(row.pdfGeneration),
        mergeable: str(row.mergeable), mediaId: str(row.mediaId), filename: str(row.filename), generation: str(row.generation),
      };
    }

    let listed = null;
    const listFiles = () => {
      if (listed) return listed;
      listed = [];
      const root = `${group}/Accounts`;
      if (!io.exists(root)) return listed;
      for (const account of io.entries(root)) {
        for (const kind of ["Media", "FallbackImages", "FallbackPDFs"]) {
          const base = `${root}/${account}/${kind}`;
          if (!io.exists(base) || !io.isDir(base)) continue;
          for (const rel of io.walk(base)) listed.push(`Accounts/${account}/${kind}/${rel}`);
        }
      }
      return listed;
    };

    return {
      uuid,
      rows,
      notes,
      get files() {
        return listFiles();
      },
      close: () => io.remove(dir),
    };
  } catch (e) {
    io.remove(dir);
    throw e;
  }
}

/** The file system through Foundation, and where things go. The tests pass their own. */
function mac() {
  ObjC.import("Foundation");
  const fm = $.NSFileManager.defaultManager;
  const nsError = (ref) => {
    try {
      return ObjC.unwrap(ref[0].localizedDescription);
    } catch (e) {
      return "unknown error";
    }
  };
  const home = ObjC.unwrap($.NSHomeDirectory());
  const temp = ObjC.unwrap($.NSTemporaryDirectory()).replace(/\/+$/, "");
  const work = `${temp}/agentum-apple-notes-${ObjC.unwrap($.NSUUID.UUID.UUIDString)}`;
  const group = `${home}/Library/Group Containers/group.com.apple.notes`;
  const mkdirs = (path) => {
    if (fm.fileExistsAtPath(path)) return;
    const error = Ref();
    if (!fm.createDirectoryAtPathWithIntermediateDirectoriesAttributesError(path, true, $(), error)) throw new Error(`Couldn't create ${path}: ${nsError(error)}`);
  };
  const textOf = (path) => {
    const text = $.NSString.stringWithContentsOfFileEncodingError(path, $.NSUTF8StringEncoding, null);
    return text.isNil() ? "" : ObjC.unwrap(text);
  };
  const attrsOf = (path) => {
    const attrs = fm.attributesOfItemAtPathError(path, null);
    if (attrs.isNil()) throw new Error(`Couldn't read ${path}.`);
    return attrs;
  };
  const sizeOf = (path) => Number(ObjC.unwrap(attrsOf(path).objectForKey($.NSFileSize)));
  const copy = (from, to) => {
    if (fm.fileExistsAtPath(to)) fm.removeItemAtPathError(to, null);
    mkdirs(to.replace(/\/[^/]*$/, ""));
    const error = Ref();
    if (!fm.copyItemAtPathToPathError(from, to, error)) throw new Error(`Couldn't copy ${from}: ${nsError(error)}`);
  };
  const head = (path, count) => {
    const handle = $.NSFileHandle.fileHandleForReadingAtPath(path);
    const data = handle.readDataOfLength(count);
    handle.closeFile;
    return data.isNil() ? new Uint8Array(0) : fromBase64(ObjC.unwrap(data.base64EncodedStringWithOptions(0)));
  };
  const base64 = (path) => {
    const data = $.NSData.dataWithContentsOfFile(path);
    if (data.isNil()) throw new Error(`Couldn't read ${path}.`);
    return ObjC.unwrap(data.base64EncodedStringWithOptions(0));
  };
  const tool = (argv) => {
    const dir = `${work}/tool-${ObjC.unwrap($.NSUUID.UUID.UUIDString)}`;
    mkdirs(dir);
    const outPath = `${dir}/out`;
    const errPath = `${dir}/err`;
    if (!fm.createFileAtPathContentsAttributes(outPath, $.NSData.data, $())) throw new Error("Couldn't make a temporary file.");
    if (!fm.createFileAtPathContentsAttributes(errPath, $.NSData.data, $())) throw new Error("Couldn't make a temporary file.");
    const outHandle = $.NSFileHandle.fileHandleForWritingAtPath(outPath);
    const errHandle = $.NSFileHandle.fileHandleForWritingAtPath(errPath);
    const task = $.NSTask.alloc.init;
    task.launchPath = $(argv[0]);
    task.arguments = $(argv.slice(1));
    task.standardOutput = outHandle;
    task.standardError = errHandle;
    task.launch;
    task.waitUntilExit;
    outHandle.closeFile;
    errHandle.closeFile;
    const status = task.terminationStatus;
    const out = textOf(outPath);
    const err = textOf(errPath);
    fm.removeItemAtPathError(dir, null);
    if (status !== 0) throw new Error(`${argv[0]} failed (${status}): ${(err || out).trim()}`);
    return out;
  };
  const entries = (path) => {
    const names = fm.contentsOfDirectoryAtPathError(path, null);
    if (names.isNil()) return [];
    const out = [];
    const count = Number(names.count);
    for (let k = 0; k < count; k++) out.push(ObjC.unwrap(names.objectAtIndex(k)));
    return out;
  };
  const isDir = (path) => {
    const attrs = fm.attributesOfItemAtPathError(path, null);
    return !attrs.isNil() && ObjC.unwrap(attrs.objectForKey($.NSFileType)) === "NSFileTypeDirectory";
  };
  const walk = (root) => {
    const out = [];
    const visit = (dir, rel) => {
      for (const name of entries(dir)) {
        const full = `${dir}/${name}`;
        const attrs = fm.attributesOfItemAtPathError(full, null);
        if (attrs.isNil()) continue;
        const next = rel ? `${rel}/${name}` : name;
        if (isDir(full)) visit(full, next);
        else out.push(next);
      }
    };
    visit(root, "");
    return out;
  };
  const files = (folder) => {
    const used = new Set();
    const unique = (name) => {
      const ext = /\.[A-Za-z0-9]{1,8}$/.exec(name);
      const stem = ext ? name.slice(0, -ext[0].length) : name;
      let candidate = name;
      for (let n = 2; used.has(candidate); n++) candidate = ext ? `${stem} ${n}${ext[0]}` : `${name} ${n}`;
      used.add(candidate);
      return candidate;
    };
    return {
      inspect(rel) {
        const path = `${group}/${rel}`;
        if (!fm.fileExistsAtPath(path)) throw new Error("not found");
        return { path, size: sizeOf(path), format: sniff(head(path, 16)) };
      },
      embed(file, budget) {
        if (!isImage(file.format)) return null;
        let source = file.path;
        let mime = EMBED_TYPES[file.format];
        let converted = null;
        if (CONVERT.has(file.format)) {
          converted = `${work}/image-${ObjC.unwrap($.NSUUID.UUID.UUIDString)}.jpg`;
          tool(["/usr/bin/sips", "-s", "format", "jpeg", file.path, "--out", converted]);
          source = converted;
          mime = "image/jpeg";
        }
        try {
          const prefix = `data:${mime};base64,`;
          if (Number.isFinite(budget) && prefix.length + Math.ceil(sizeOf(source) / 3) * 4 > budget) return null;
          const src = `${prefix}${base64(source)}`;
          return src.length <= budget ? src : null;
        } finally {
          if (converted) fm.removeItemAtPathError(converted, null);
        }
      },
      save(file, name) {
        mkdirs(folder);
        const dest = `${folder}/${unique(name)}`;
        copy(file.path, dest);
        return dest;
      },
    };
  };
  const io = {
    home,
    group,
    work,
    exists: (path) => fm.fileExistsAtPath(path),
    read(path) {
      const text = $.NSString.stringWithContentsOfFileEncodingError(path, $.NSUTF8StringEncoding, null);
      return text.isNil() ? null : ObjC.unwrap(text);
    },
    write(path, text) {
      const error = Ref();
      if (!$(text).writeToFileAtomicallyEncodingError(path, true, $.NSUTF8StringEncoding, error)) throw new Error(`Couldn't write ${path}: ${nsError(error)}`);
    },
    mkdirs,
    mtime(path) {
      const attrs = fm.attributesOfItemAtPathError(path, null);
      return attrs.isNil() ? null : attrs.objectForKey($.NSFileModificationDate).timeIntervalSince1970 * 1000;
    },
    setMtime(path, ms) {
      const attrs = $.NSDictionary.dictionaryWithObjectForKey($.NSDate.dateWithTimeIntervalSince1970(ms / 1000), $.NSFileModificationDate);
      const error = Ref();
      if (!fm.setAttributesOfItemAtPathError(attrs, path, error)) throw new Error(`Couldn't date ${path}: ${nsError(error)}`);
    },
    /** Moves without replacing: false when `to` exists. */
    move(from, to) {
      const error = Ref();
      if (fm.moveItemAtPathToPathError(from, to, error)) return true;
      if (fm.fileExistsAtPath(to)) return false;
      throw new Error(`Couldn't write ${to}: ${nsError(error)}`);
    },
    remove: (path) => fm.removeItemAtPathError(path, null),
    uuid: () => ObjC.unwrap($.NSUUID.UUID.UUIDString),
    copy,
    tool,
    entries,
    isDir,
    walk,
    files,
    cleanup: () => fm.removeItemAtPathError(work, null),
  };
  io.store = () => readStore(io);
  const support = `${io.home}/Library/Application Support/dev.agentum.floatnote`;
  let dir;
  try {
    dir = notesDir(io.read(`${support}/device.json`), io.home);
  } catch (e) {
    throw new Error(`Couldn't read ${support}/device.json: ${e.message}`);
  }
  return Object.assign(io, { support, dir, recordPath: `${support}/apple-notes-import.json` });
}

function loadRecord(io) {
  const text = io.read(io.recordPath);
  if (!text) return emptyRecord();
  let record;
  try {
    record = JSON.parse(text);
  } catch (e) {
    throw new Error(`${io.recordPath} isn't valid JSON (${e.message}); fix or move it, then run again.`);
  }
  if (!record.notes) record.notes = {};
  return record;
}

function saveRecord(io, record) {
  io.mkdirs(io.support);
  io.write(io.recordPath, JSON.stringify(record, null, 1));
}

const time = (date) => (date instanceof Date ? date.getTime() : date ? new Date(date).getTime() : 0);

/** Every note outside Recently Deleted, with what planning needs; `folder` finds it again. */
function readAppleNotes(Notes) {
  let accounts;
  try {
    accounts = Notes.accounts();
  } catch (e) {
    if (/-1743|not authori[sz]ed/i.test(String(e))) {
      throw new Error("macOS didn't let this script control Notes. Allow it in System Settings → Privacy & Security → Automation (your terminal app → Notes), then run again.");
    }
    throw e;
  }
  const notes = [];
  const seenNotes = new Set();
  const seenFolders = new Set();
  for (const account of accounts) {
    const accountName = account.name();
    console.log(`Reading ${accountName}…`);
    const visit = (folder) => {
      const id = folder.id();
      if (seenFolders.has(id)) return;
      seenFolders.add(id);
      if (TRASH.test(squash(folder.name()))) return;
      const ids = folder.notes.id();
      if (ids.length) {
        const names = folder.notes.name();
        const created = folder.notes.creationDate();
        const modified = folder.notes.modificationDate();
        const locked = folder.notes.passwordProtected();
        let shared = [];
        try {
          shared = folder.notes.shared();
        } catch (e) {
          // Older Notes don't have it.
        }
        ids.forEach((noteId, k) => {
          if (seenNotes.has(noteId)) return;
          seenNotes.add(noteId);
          notes.push({
            id: noteId, name: names[k] || "", created: time(created[k]), modified: time(modified[k]),
            locked: !!locked[k], shared: !!shared[k], account: accountName, folder,
          });
        });
      }
      let subfolders = [];
      try {
        subfolders = folder.folders();
      } catch (e) {
        // No subfolders.
      }
      subfolders.forEach(visit);
    };
    account.folders().forEach(visit);
  }
  return notes;
}

function readAttachments(spec) {
  try {
    const names = spec.attachments.name();
    let urls = [];
    try {
      urls = spec.attachments.url();
    } catch (e) {
      // Only link attachments have one.
    }
    return names.map((name, k) => ({ name: name || "", url: (urls && urls[k]) || "" }));
  } catch (e) {
    return null;
  }
}

/** Writes a note: over `replaceId`, or as a new `<stamp>[ n].md` that never replaces a file. Returns its id. */
function writeNote(io, replaceId, stamp, md, modified, preferred) {
  if (replaceId) {
    const path = `${io.dir}/${replaceId}.md`;
    io.write(path, md);
    io.setMtime(path, modified);
    return replaceId;
  }
  const temp = `${io.dir}/.floatnote-apple-${io.uuid()}.tmp`;
  io.write(temp, md);
  io.setMtime(temp, modified);
  try {
    // The move refuses to replace a file, so a note the desktop app makes meanwhile just takes the next id.
    for (let tries = 0; tries < 100; tries++) {
      const id = tries === 0 && preferred ? preferred : pickId(stamp, (candidate) => io.exists(`${io.dir}/${candidate}.md`));
      if (!validId(id)) throw new Error(`Bad note id ${id}.`);
      if (io.move(temp, `${io.dir}/${id}.md`)) return id;
    }
    throw new Error(`No free note id for ${stamp}.`);
  } finally {
    if (io.exists(temp)) io.remove(temp);
  }
}

function runImport(io, Notes) {
  const record = loadRecord(io);
  io.mkdirs(io.dir);
  const notes = readAppleNotes(Notes);
  const plan = planImport(notes, record);
  const todo = plan.add.concat(plan.update);
  const summary = {
    dir: io.dir, added: [], updated: [], skipped: plan.skip.length, locked: plan.locked, attachments: [],
    checklists: [], failed: [], embedded: 0, saved: 0, storeError: null,
  };
  let store = null;
  if (todo.length && typeof io.store === "function") {
    try {
      store = io.store();
    } catch (e) {
      summary.storeError = e.message || String(e);
    }
  }
  let carried = {};
  if (store) {
    try {
      carried = storeData(store, todo);
    } catch (e) {
      summary.storeError = e.message || String(e);
      store = null;
    }
  }
  const attachDir = attachmentsDir(io.dir);
  try {
    todo.forEach((note, k) => {
      if (todo.length > 20 && k % 20 === 0) console.log(`Importing ${k + 1}–${Math.min(k + 20, todo.length)} of ${todo.length}…`);
      try {
        const found = carried[note.id];
        if (found && found.error && found.retry) throw new Error(`Notes' store couldn't be read yet: ${found.error}`);
        const rec = record.notes[note.id];
        const replace = rec && validId(rec.file) && reimportTarget(rec, io.mtime(`${io.dir}/${rec.file}.md`)) === "replace" ? rec.file : null;
        const stamp = noteId(new Date(note.created || note.modified || Date.now()));
        const target = replace || pickId(stamp, (candidate) => io.exists(`${io.dir}/${candidate}.md`));
        const spec = note.folder.notes.byId(note.id);
        const fromStore = found && found.paragraphs
          ? { paragraphs: found.paragraphs, rows: store.rows, get files() { return store.files; } }
          : null;
        const files = fromStore && typeof io.files === "function" ? io.files(`${attachDir}/${target}`) : null;
        const result = convertNote({ name: note.name, html: spec.body(), store: fromStore, attachments: readAttachments(spec) }, { files });
        const file = writeNote(io, replace, stamp, result.md, note.modified, target);
        record.notes[note.id] = {
          file, title: note.name, account: note.account, created: note.created, modified: note.modified,
          fileMtime: io.mtime(`${io.dir}/${file}.md`), imported: new Date().toISOString(),
          safe: result.safe, missing: result.missing, checklist: result.checklist, saved: result.saved,
        };
        // After every note, so a rerun after a crash never imports one twice.
        saveRecord(io, record);
        (rec ? summary.updated : summary.added).push(note);
        summary.embedded += result.embedded || 0;
        summary.saved += (result.saved || []).length;
        if (result.missing.length) summary.attachments.push({ note, missing: result.missing });
        if (result.checklist) summary.checklists.push(note);
      } catch (e) {
        summary.failed.push({ note, error: e.message || String(e) });
      }
    });
  } finally {
    if (store && typeof store.close === "function") store.close();
  }
  saveRecord(io, record);
  return importSummary(summary);
}

function currentPlan(io, Notes) {
  const notes = readAppleNotes(Notes);
  const record = loadRecord(io);
  return {
    record,
    plan: planEmpty(notes, record, (id) => validId(id) && io.exists(`${io.dir}/${id}.md`), (path) => io.exists(path)),
  };
}

function runPlanEmpty(io, Notes, planFile) {
  const { plan } = currentPlan(io, Notes);
  io.write(planFile, plan.remove.map((r) => r.note.id).join("\n"));
  return emptySummary(plan);
}

function runEmpty(io, Notes, planFile) {
  const wanted = new Set((io.read(planFile) || "").split("\n").filter(Boolean));
  const { record, plan } = currentPlan(io, Notes);
  const removable = new Map(plan.remove.map((r) => [r.note.id, r]));
  const deleted = [];
  const kept = [];
  for (const id of wanted) {
    const r = removable.get(id);
    // Checked again now: the list may be minutes old.
    if (!r) {
      kept.push(id);
      continue;
    }
    const spec = r.note.folder.notes.byId(id);
    if (time(spec.modificationDate()) !== record.notes[id].modified || spec.passwordProtected()) {
      kept.push(id);
      continue;
    }
    Notes.delete(spec);
    record.notes[id].emptied = new Date().toISOString();
    saveRecord(io, record);
    deleted.push(r.note);
  }
  const out = [`Deleted ${plural(deleted.length, "note")} from Apple Notes. They're in Recently Deleted there for 30 days.`];
  if (kept.length) out.push(`Kept ${plural(kept.length, "note")} that changed since the list was made (run import, then empty, again).`);
  return out.join("\n");
}

function main(argv) {
  const io = mac();
  try {
    const Notes = Application("Notes");
    const command = argv[0];
    if (command === "import") return runImport(io, Notes);
    if (command === "plan-empty" && argv[1]) return runPlanEmpty(io, Notes, argv[1]);
    if (command === "empty" && argv[1]) return runEmpty(io, Notes, argv[1]);
    throw new Error("usage: osascript -l JavaScript apple-notes.js import | plan-empty <file> | empty <file>");
  } finally {
    io.cleanup();
  }
}

// osascript calls run(argv); under bun nothing runs and the tests take the functions below.
// eslint-disable-next-line no-unused-vars
function run(argv) {
  if (typeof Application !== "function" || typeof ObjC === "undefined") return "";
  try {
    return main(argv);
  } catch (e) {
    console.log(`apple-notes: ${e.message || e}`);
    ObjC.import("stdlib");
    $.exit(1);
  }
}

if (typeof module !== "undefined") {
  module.exports = {
    tokenize, parseHtml, convertHtml, htmlToMarkdown, convertNote, noteId, pickId, validId, notesDir,
    attachmentsDir, planImport, planEmpty, reimportTarget, importSummary, emptySummary, emptyRecord, TRASH, run,
    gunzip, inflate, protobuf, utf8, fromHex, fromBase64, noteParagraphs, applyTicks, STYLE,
    sniff, fileName, saveName, attachmentKind, attachmentName, locate, galleryChildren, placeAttachments,
    carryFromStore, storeKey, storeData,
    // The osascript side, with Notes and the file system passed in.
    runImport, runPlanEmpty, runEmpty,
  };
}
