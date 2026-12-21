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
// checklist whose ticks Apple wouldn't tell us), whose modification date is still the imported one,
// and whose copy is still in the notes folder.
//
// osascript has no DOM, so the converter is a small tokenizer, a tree and a Markdown writer for the
// HTML subset Apple Notes produces. tests/apple-notes.test.js imports the pure functions under bun.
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

/**
 * Apple Notes' body HTML as Markdown, with what it carried: `images` embedded, `tables`, `missing`
 * (attachments left as a `[Attachment not imported: …]` line), `checklists`, `ticksUnknown` (a
 * checklist whose ticked items the HTML doesn't say), `first` (the first line's text).
 */
function convertHtml(html, options) {
  const opts = options || {};
  const ctx = {
    budget: opts.imageBudget === undefined ? IMAGE_BUDGET : opts.imageBudget,
    images: 0, tables: 0, missing: [], checklists: 0, ticksUnknown: false,
  };
  const b = builder(ctx);
  walk(parseHtml(String(html || "")), {}, b);
  flush(b);
  const blocks = tidy(b.blocks);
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
 * One Apple note (`name`, `html`, `attachments` [{name, url}] or null when Notes wouldn't list them)
 * as the Markdown file's content. The title is the first line: `# name`, unless the body already
 * starts with it. `safe` says whether everything came across, so `empty` may delete the original.
 */
function convertNote(note, options) {
  const result = convertHtml(note.html, options);
  const name = squash(note.name);
  let md = result.md;
  let title = "";
  if (name && squash(result.first) !== name) title = name;
  else if (!name && result.first === null) title = "New Note";
  if (title) md = `# ${lineMd([{ text: title, marks: {} }], false).replace(/#$/, "\\#")}${md ? `\n\n${md}` : ""}`;
  const extra = unaccounted(note.attachments, result, md);
  const shown = extra.filter((name) => !/^attachments \(/.test(name));
  if (shown.length) md += (md ? "\n\n" : "") + shown.map(placeholderMd).join("\n\n");
  const missing = result.missing.concat(extra);
  return { md: `${md}\n`, missing, checklist: result.ticksUnknown, safe: !missing.length && !result.ticksUnknown };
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
function planEmpty(notes, record, fileExists) {
  const plan = { remove: [], keep: [], notImported: [] };
  for (const note of notes) {
    const rec = record.notes[note.id];
    const keep = (reason) => plan.keep.push({ note, reason });
    if (note.locked) keep(rec ? "locked" : "locked, so not imported");
    else if (!rec) plan.notImported.push(note);
    else if (note.shared) keep("shared: deleting it would delete it for the people you share it with");
    else if (!keepsDeleted(note.account)) keep(`in ${note.account}, which may not keep deleted notes for 30 days`);
    else if (rec.modified !== note.modified) keep("changed in Apple Notes since the import: run import again");
    else if (rec.missing && rec.missing.length) keep(`attachments not carried over (${rec.missing.join(", ")})`);
    else if (rec.checklist) keep("has a checklist, and Apple doesn't say which items are ticked");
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
  out.push(`Attachments not carried over: ${plural(s.attachments.length, "note")}.`);
  if (s.attachments.length) {
    out.push("  Each has a line [Attachment not imported: …] in Agentum Notes, and empty leaves it in Apple Notes:");
    for (const done of s.attachments) out.push(`  - ${titleOf(done.note)} (${done.missing.join(", ")})`);
  }
  if (s.checklists.length) {
    out.push(`Checklists: ${plural(s.checklists.length, "note")} came over with every item unticked, since Apple doesn't say which are ticked. empty leaves them in Apple Notes:`);
    for (const note of s.checklists) out.push(`  - ${titleOf(note)}`);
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

// --- the Mac: Notes and files (osascript only) --------------------------------------------------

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
  const io = {
    home: ObjC.unwrap($.NSHomeDirectory()),
    exists: (path) => fm.fileExistsAtPath(path),
    read(path) {
      const text = $.NSString.stringWithContentsOfFileEncodingError(path, $.NSUTF8StringEncoding, null);
      return text.isNil() ? null : ObjC.unwrap(text);
    },
    write(path, text) {
      const error = Ref();
      if (!$(text).writeToFileAtomicallyEncodingError(path, true, $.NSUTF8StringEncoding, error)) throw new Error(`Couldn't write ${path}: ${nsError(error)}`);
    },
    mkdirs(path) {
      const error = Ref();
      if (!fm.createDirectoryAtPathWithIntermediateDirectoriesAttributesError(path, true, $(), error)) throw new Error(`Couldn't create ${path}: ${nsError(error)}`);
    },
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
  };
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
function writeNote(io, replaceId, stamp, md, modified) {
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
      const id = pickId(stamp, (candidate) => io.exists(`${io.dir}/${candidate}.md`));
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
  const summary = { dir: io.dir, added: [], updated: [], skipped: plan.skip.length, locked: plan.locked, attachments: [], checklists: [], failed: [] };
  todo.forEach((note, k) => {
    if (todo.length > 20 && k % 20 === 0) console.log(`Importing ${k + 1}–${Math.min(k + 20, todo.length)} of ${todo.length}…`);
    try {
      const spec = note.folder.notes.byId(note.id);
      const result = convertNote({ name: note.name, html: spec.body(), attachments: readAttachments(spec) });
      const rec = record.notes[note.id];
      const replace = rec && validId(rec.file) && reimportTarget(rec, io.mtime(`${io.dir}/${rec.file}.md`)) === "replace" ? rec.file : null;
      const file = writeNote(io, replace, noteId(new Date(note.created || note.modified || Date.now())), result.md, note.modified);
      record.notes[note.id] = {
        file, title: note.name, account: note.account, created: note.created, modified: note.modified,
        fileMtime: io.mtime(`${io.dir}/${file}.md`), imported: new Date().toISOString(),
        safe: result.safe, missing: result.missing, checklist: result.checklist,
      };
      // After every note, so a rerun after a crash never imports one twice.
      saveRecord(io, record);
      (rec ? summary.updated : summary.added).push(note);
      if (result.missing.length) summary.attachments.push({ note, missing: result.missing });
      if (result.checklist) summary.checklists.push(note);
    } catch (e) {
      summary.failed.push({ note, error: e.message || String(e) });
    }
  });
  saveRecord(io, record);
  return importSummary(summary);
}

function currentPlan(io, Notes) {
  const notes = readAppleNotes(Notes);
  const record = loadRecord(io);
  return { record, plan: planEmpty(notes, record, (id) => validId(id) && io.exists(`${io.dir}/${id}.md`)) };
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
  const Notes = Application("Notes");
  const command = argv[0];
  if (command === "import") return runImport(io, Notes);
  if (command === "plan-empty" && argv[1]) return runPlanEmpty(io, Notes, argv[1]);
  if (command === "empty" && argv[1]) return runEmpty(io, Notes, argv[1]);
  throw new Error("usage: osascript -l JavaScript apple-notes.js import | plan-empty <file> | empty <file>");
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
    planImport, planEmpty, reimportTarget, importSummary, emptySummary, emptyRecord, TRASH, run,
    // The osascript side, with Notes and the file system passed in.
    runImport, runPlanEmpty, runEmpty,
  };
}
