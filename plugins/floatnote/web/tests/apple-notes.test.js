import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { Window } from "happy-dom";

// apple-notes/apple-notes.js runs under osascript on a Mac; here its pure parts, and its import and
// empty steps against a fake Notes app and a temporary folder.
const notes = require("../apple-notes/apple-notes.js");
const { htmlToMarkdown, convertHtml, convertNote, noteId, pickId, validId, notesDir, attachmentsDir, planImport, planEmpty, reimportTarget } = notes;

const w = new Window();
Object.assign(globalThis, {
  window: w, document: w.document, navigator: w.navigator, Node: w.Node, HTMLElement: w.HTMLElement,
  getComputedStyle: w.getComputedStyle.bind(w), MutationObserver: w.MutationObserver, DOMParser: w.DOMParser,
  Element: w.Element, Text: w.Text, DocumentFragment: w.DocumentFragment, requestAnimationFrame: (f) => setTimeout(f, 0),
});
const { makeEditor } = await import("../src/editor.js");

const PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

// A note as AppleScript's `body` gives it: one <div> per line, the title as <h1>, lists beside their items.
const GROCERIES = `<div><h1>Groceries &amp; errands</h1></div>
<div>Buy <b>milk </b>and <i>eggs</i>,&nbsp;<strike>bread</strike>, <u>soap</u>.</div>
<div><br></div>
<ul>
<li>apples</li>
<li>pears<br></li>
<ul>
<li>green</li>
<li>red</li>
</ul>
<li>5 * 3 = 15_x [a]</li>
</ul>
<div><br></div>
<ol start="3"><li>three</li><li>four</li></ol>
<div>first line<br>second line<br></div>
<div><a href="https://example.com/a_(b)">a link</a> on <a href="x-apple-data-detectors://3">Friday</a></div>
<div><object><table cellspacing="0" cellpadding="0" style="border-collapse: collapse; direction: ltr"><tbody>
<tr><td valign="top" style="border-style: solid; border-width: 1.0px"><div>Item</div></td><td valign="top"><div>Qty | unit</div></td></tr>
<tr><td valign="top"><div><b>Milk</b></div></td><td valign="top"><div>2<br>litres</div></td></tr>
<tr><td valign="top"><div>Eggs</div></td></tr>
</tbody></table></object><br></div>
<div><tt>let total = 1;</tt></div>
<div><tt>&nbsp; &nbsp; return total;</tt></div>
<div><img style="max-width: 100%; max-height: 100%;" src="${PNG}"><br></div>
<div><br></div>
<div><br></div>`;

describe("htmlToMarkdown", () => {
  test("an Apple note: title, marks, blank lines, lists, a table, code, an image", () => {
    expect(htmlToMarkdown(GROCERIES)).toBe([
      "# Groceries & errands",
      "Buy **milk** and *eggs*, ~~bread~~, <u>soap</u>.",
      "&nbsp;",
      "- apples\n- pears\n  - green\n  - red\n- 5 \\* 3 = 15\\_x \\[a\\]",
      "&nbsp;",
      "3. three\n4. four",
      "first line\\\nsecond line",
      "[a link](https://example.com/a_%28b%29) on Friday",
      "| Item | Qty \\| unit |\n| --- | --- |\n| **Milk** | 2<br>litres |\n| Eggs |  |",
      "```\nlet total = 1;\n    return total;\n```",
      `![](${PNG})`,
    ].join("\n\n"));
  });

  test("nested lists inside their item, and nested numbered lists", () => {
    const md = htmlToMarkdown("<ol><li>one<ul><li>a<ol><li>deep</li></ol></li></ul></li><li>two</li></ol>");
    expect(md).toBe("1. one\n   - a\n     1. deep\n2. two");
  });

  test("checklists: ticks the HTML states are kept; without them, every item is unticked and flagged", () => {
    const stated = convertHtml(`<ul class="checklist"><li class="checked">done</li><li class="unchecked">todo</li><li data-checked="true">also done</li><li><input type="checkbox"> box</li><li><input type="checkbox" checked> ticked box</li></ul>`);
    expect(stated.md).toBe("- [x] done\n- [ ] todo\n- [x] also done\n- [ ] box\n- [x] ticked box");
    expect(stated.ticksUnknown).toBe(false);
    const unstated = convertHtml(`<ul class="Apple-checklist"><li>milk</li><li>bread</li></ul>`);
    expect(unstated.md).toBe("- [ ] milk\n- [ ] bread");
    expect(unstated.checklists).toBe(1);
    expect(unstated.ticksUnknown).toBe(true);
    // A plain bulleted (or Apple's dashed) list is no checklist.
    expect(convertHtml(`<ul class="Apple-dash-list"><li>x</li></ul>`)).toMatchObject({ md: "- x", checklists: 0, ticksUnknown: false });
  });

  test("entities, and text that would read as Markdown", () => {
    expect(htmlToMarkdown("<div>&lt;b&gt; &amp; &quot;x&quot; &#39;y&#x27; caf&eacute; &copy; &amp;amp;</div>")).toBe("\\<b> & \"x\" 'y' café © &amp;amp;");
    // An entity it doesn't know stays as written.
    expect(htmlToMarkdown("<div>&bogus; x</div>")).toBe("&amp;bogus; x");
    expect(htmlToMarkdown("<div># not a heading</div><div>- not a list</div><div>1. not numbered</div><div>&gt; not a quote</div><div>==not highlighted== ~x~ `y`</div>"))
      .toBe("\\# not a heading\n\n\\- not a list\n\n1\\. not numbered\n\n\\> not a quote\n\n\\=\\=not highlighted\\=\\= \\~x\\~ \\`y\\`");
  });

  test("spaces: collapsed like HTML, indentation kept, marks never open on a space", () => {
    expect(htmlToMarkdown("<div>&nbsp;&nbsp;&nbsp;&nbsp;indented</div>")).toBe("    indented");
    expect(htmlToMarkdown("<div>a   b\n c</div>")).toBe("a b c");
    expect(htmlToMarkdown("<div><b> bold </b>plain<i>it </i><b>x</b><b>y</b></div>")).toBe("**bold** plain*it* **xy**");
    expect(htmlToMarkdown("<div><b>bold <i>both</i></b><i> italic</i></div>")).toBe("**bold *both*** *italic*");
    // Where `*` can't open or close, an HTML tag, as the editor writes it.
    expect(htmlToMarkdown("<div><i>a<b>b</b></i><b>c</b> x<b>\"q\"</b>y</div>")).toBe("*a**b***<strong>c</strong> x<strong>\"q\"</strong>y");
    expect(htmlToMarkdown(`<div><span style="font-weight: bold">b</span> <span style="font-style:italic;text-decoration: line-through">s</span></div>`)).toBe("**b** *~~s~~*");
  });

  test("blank lines: a div's last <br> only ends it; a lone <br> or &nbsp; is a blank line", () => {
    expect(htmlToMarkdown("<div>a<br></div><div><br></div><div>&nbsp;</div><div>b<br><br></div><div>c</div>")).toBe("a\n\n&nbsp;\n\n&nbsp;\n\nb\n\n&nbsp;\n\nc");
    expect(htmlToMarkdown("<div><br></div><div>only</div><div><br></div>")).toBe("only");
  });

  test("images: data URIs within the budget; HEIC, oversized and missing ones leave a line", () => {
    const heic = convertHtml(`<div><img src="data:image/heic;base64,AAAA"></div>`);
    expect(heic.md).toBe("\\[Attachment not imported: HEIC image\\]");
    expect(heic.missing).toEqual(["HEIC image"]);
    const over = convertHtml(`<div><img src="${PNG}"></div><div><img src="${PNG}"></div>`, { imageBudget: PNG.length + 10 });
    expect(over.images).toBe(1);
    expect(over.md).toBe(`![](${PNG})\n\n\\[Attachment not imported: PNG image\\]`);
    expect(htmlToMarkdown(`<img src="https://example.com/a b.png">`)).toBe("![](https://example.com/a%20b.png)");
    expect(htmlToMarkdown(`<div>See<img src="${PNG}">this</div>`)).toBe(`See\n\n![](${PNG})\n\nthis`);
  });

  test("attachments in <object> that aren't tables leave a line", () => {
    const r = convertHtml(`<div>Scan:</div><div><object type="application/pdf"></object><br></div><div>after</div>`);
    expect(r.md).toBe("Scan:\n\n\\[Attachment not imported: attachment\\]\n\nafter");
    expect(r.missing).toEqual(["attachment"]);
  });

  test("an old note's full HTML document, and HTML that isn't well-formed", () => {
    expect(htmlToMarkdown(`<!DOCTYPE html><html><head><meta charset="utf-8"><style>div { color: red }</style><title>t</title></head><body><div>Hello <!-- x --> there</div></body></html>`)).toBe("Hello there");
    expect(htmlToMarkdown("<div>a < b and <b>bold<i>both</div><div>next")).toBe("a \\< b and **bold*both***\n\nnext");
    expect(htmlToMarkdown("<ul><li>one<li>two</ul><table><tr><td>a<td>b<tr><td>c</table>")).toBe("- one\n- two\n\n| a | b |\n| --- | --- |\n| c |  |");
  });

  test("monostyled lines join one code block; inline monospace is a code span", () => {
    expect(htmlToMarkdown("<div><tt>a</tt></div><div><tt><br></tt></div><div><tt>b</tt></div><div>call <tt>f(x)</tt> now</div>"))
      .toBe("```\na\n\nb\n```\n\ncall `f(x)` now");
    expect(htmlToMarkdown("<pre>  x\n  ```\n</pre>")).toBe("````\n  x\n  ```\n````");
  });

  test("what it writes is what the Notes editor reads", () => {
    const el = document.createElement("div");
    document.body.appendChild(el);
    const editor = makeEditor(el, {});
    const r = convertNote({ name: "Groceries & errands", html: GROCERIES + `<ul class="checklist"><li class="checked">paid</li><li class="unchecked">post</li></ul>`, attachments: [] });
    editor.commands.setContent(r.md, { contentType: "markdown" });
    const doc = editor.getJSON();
    const types = [];
    const marks = new Set();
    (function visit(node) {
      types.push(node.type);
      for (const mark of node.marks || []) marks.add(mark.type);
      (node.content || []).forEach(visit);
    })(doc);
    expect(doc.content[0]).toMatchObject({ type: "heading", attrs: { level: 1 }, content: [{ text: "Groceries & errands" }] });
    for (const type of ["bulletList", "orderedList", "table", "tableHeader", "codeBlock", "image", "hardBreak", "taskList"]) expect(types).toContain(type);
    for (const mark of ["bold", "italic", "strike", "underline", "link"]) expect(marks.has(mark)).toBe(true);
    // Apple's blank lines stay blank lines.
    expect(doc.content[2]).toEqual({ type: "paragraph" });
    const tasks = doc.content.find((node) => node.type === "taskList").content.map((item) => item.attrs.checked);
    expect(tasks).toEqual([true, false]);
    const table = doc.content.find((node) => node.type === "table");
    expect(JSON.stringify(table)).toContain("Qty | unit");
    editor.destroy();
  });
});

describe("convertNote", () => {
  test("the title isn't doubled when the body starts with it", () => {
    expect(convertNote({ name: "Groceries", html: "<div><h1>Groceries</h1></div><div>milk</div>", attachments: [] }).md).toBe("# Groceries\n\nmilk\n");
    expect(convertNote({ name: "Plain title", html: "<div>Plain title</div><div>text</div>", attachments: [] }).md).toBe("Plain title\n\ntext\n");
    expect(convertNote({ name: "Shopping", html: "<ul><li>Shopping</li><li>eggs</li></ul>", attachments: [] }).md).toBe("- Shopping\n- eggs\n");
  });

  test("otherwise the name goes first as a title", () => {
    expect(convertNote({ name: "Trip #2", html: "<div>Rome</div>", attachments: [] }).md).toBe("# Trip #2\n\nRome\n");
    expect(convertNote({ name: "C#", html: "", attachments: [] }).md).toBe("# C\\#\n");
    expect(convertNote({ name: "", html: `<div><img src="${PNG}"></div>`, attachments: [{ name: "Image.png" }] }).md).toBe(`# New Note\n\n![](${PNG})\n`);
  });

  test("attachments Apple left out of the HTML get a line and keep the note in Apple Notes", () => {
    const r = convertNote({
      name: "Trip",
      html: `<div>Trip</div><div><img src="${PNG}"></div><div>Booking: <a href="https://hotel.example/b">hotel</a></div><div>#travel</div>`,
      attachments: [{ name: "IMG_0001.png" }, { name: "Tickets.pdf" }, { name: "", url: "https://hotel.example/b" }, { name: "#travel" }, { name: "Drawing" }],
    });
    expect(r.md).toBe(`Trip\n\n![](${PNG})\n\nBooking: [hotel](https://hotel.example/b)\n\n\\#travel\n\n\\[Attachment not imported: Tickets.pdf\\]\n\n\\[Attachment not imported: Drawing\\]\n`);
    expect(r.missing).toEqual(["Tickets.pdf", "Drawing"]);
    expect(r.safe).toBe(false);
  });

  test("a table only covers an attachment that looks like one; a PDF beside it still counts", () => {
    const html = "<div>Budget</div><div><object><table><tr><td>a</td></tr></table></object></div>";
    expect(convertNote({ name: "Budget", html, attachments: [{ name: "" }] })).toMatchObject({ safe: true, missing: [] });
    expect(convertNote({ name: "Budget", html, attachments: [{ name: "Invoice.pdf" }] })).toMatchObject({ safe: false, missing: ["Invoice.pdf"] });
  });

  test("an <object> placeholder stands for one listed attachment, not two", () => {
    const r = convertNote({ name: "Scan", html: "<div>Scan</div><div><object></object></div>", attachments: [{ name: "Scan.pdf" }] });
    expect(r.missing).toEqual(["attachment"]);
    expect(r.md.match(/Attachment not imported/g)).toHaveLength(1);
  });

  test("attachments Notes wouldn't list make the note unsafe to delete", () => {
    expect(convertNote({ name: "x", html: "<div>x</div>", attachments: null })).toMatchObject({ safe: false, md: "x\n" });
  });

  test("checklists without stated ticks are imported but not safe to delete", () => {
    expect(convertNote({ name: "List", html: `<div>List</div><ul class="checklist"><li>a</li></ul>`, attachments: [] })).toMatchObject({ checklist: true, safe: false });
  });
});

describe("ids", () => {
  test("a note's id is its local creation time, as the hub stamps it", () => {
    expect(noteId(new Date(2024, 0, 2, 3, 4, 5))).toBe("2024-01-02 03.04.05");
    expect(noteId(new Date(2025, 10, 30, 23, 59, 9))).toBe("2025-11-30 23.59.09");
    expect(validId(noteId(new Date()))).toBe(true);
  });

  test("a taken id gets ` 2`, ` 3`… like create_in", () => {
    const taken = new Set(["2024-01-02 03.04.05", "2024-01-02 03.04.05 2"]);
    expect(pickId("2024-01-02 03.04.05", (id) => taken.has(id))).toBe("2024-01-02 03.04.05 3");
    expect(pickId("2024-01-02 03.04.06", (id) => taken.has(id))).toBe("2024-01-02 03.04.06");
  });

  test("valid_id's rules", () => {
    for (const id of ["", ".hidden", "a/b", "x".repeat(201), "ünïcode"]) expect(validId(id)).toBe(false);
    for (const id of ["2024-01-02 03.04.05 2", "a_b-c.d"]) expect(validId(id)).toBe(true);
  });

  test("the notes folder: device.json's notes_dir, else ~/Documents/Notes", () => {
    expect(notesDir(null, "/Users/me")).toBe("/Users/me/Documents/Notes");
    expect(notesDir(JSON.stringify({ hub: {} }), "/Users/me")).toBe("/Users/me/Documents/Notes");
    expect(notesDir(JSON.stringify({ notes_dir: "/Volumes/Data/Notes/" }), "/Users/me")).toBe("/Volumes/Data/Notes");
    expect(notesDir(JSON.stringify({ notes_dir: "~/Sync/Notes" }), "/Users/me")).toBe("/Users/me/Sync/Notes");
  });
});

describe("planning", () => {
  const note = (id, extra = {}) => ({ id, name: `Note ${id}`, modified: 1000, locked: false, shared: false, account: "iCloud", ...extra });
  const rec = (extra = {}) => ({ file: "2024-01-01 10.00.00", modified: 1000, fileMtime: 1000, safe: true, missing: [], checklist: false, ...extra });

  test("import adds new notes, skips unchanged ones, updates edited ones, lists locked ones", () => {
    const record = { notes: { same: rec(), edited: rec(), lockedBefore: rec() } };
    const plan = planImport([note("new"), note("same"), note("edited", { modified: 2000 }), note("locked", { locked: true }), note("lockedBefore", { locked: true })], record);
    expect(plan.add.map((n) => n.id)).toEqual(["new"]);
    expect(plan.skip.map((n) => n.id)).toEqual(["same", "lockedBefore"]);
    expect(plan.update.map((n) => n.id)).toEqual(["edited"]);
    expect(plan.locked.map((n) => n.id)).toEqual(["locked"]);
  });

  test("an edited note replaces its file only while that file is as imported", () => {
    expect(reimportTarget(rec(), 1000)).toBe("replace");
    expect(reimportTarget(rec(), 1500)).toBe("new");
    expect(reimportTarget(rec(), null)).toBe("new");
  });

  test("empty deletes only notes imported intact, unchanged, with their copy in place", () => {
    const record = {
      notes: {
        ok: rec(), onMac: rec(), locked: rec(), shared: rec(), gmail: rec(), changed: rec(), attach: rec({ safe: false, missing: ["Scan.pdf"] }),
        check: rec({ safe: false, checklist: true }), gone: rec({ file: "gone" }),
      },
    };
    const plan = planEmpty([
      note("ok"), note("onMac", { account: "On My Mac" }), note("locked", { locked: true }), note("shared", { shared: true }),
      note("gmail", { account: "Gmail" }), note("changed", { modified: 2000 }), note("attach"), note("check"), note("gone"), note("never"),
    ], record, (file) => file !== "gone");
    expect(plan.remove.map((r) => r.note.id)).toEqual(["ok", "onMac"]);
    expect(Object.fromEntries(plan.keep.map((k) => [k.note.id, k.reason]))).toEqual({
      locked: "locked",
      shared: "shared: deleting it would delete it for the people you share it with",
      gmail: "in Gmail, which may not keep deleted notes for 30 days",
      changed: "changed in Apple Notes since the import: run import again",
      attach: "attachments not carried over (Scan.pdf)",
      check: "has a checklist whose ticks couldn't be read from Notes' store",
      gone: "its copy, gone.md, isn't in the notes folder any more",
    });
    expect(plan.notImported.map((n) => n.id)).toEqual(["never"]);
  });

  test("empty keeps a note when a saved attachment has gone", () => {
    const record = { notes: { note: rec({ saved: ["/Users/me/Documents/Apple Notes attachments/2024-01-01 10.00.00/a.pdf"] }) } };
    const plan = planEmpty([note("note")], record, () => true, () => false);
    expect(plan.remove).toEqual([]);
    expect(plan.keep[0].reason).toBe("an attachment it saved isn't in the Apple Notes attachments folder any more");
  });

  test("Recently Deleted is recognised in other languages", () => {
    for (const name of ["Recently Deleted", "Eliminado recientemente", "Eliminados recientemente", "Zuletzt gelöscht", "Suppressions récentes"]) expect(notes.TRASH.test(name)).toBe(true);
    expect(notes.TRASH.test("Notes")).toBe(false);
  });
});

// --- Notes' own store: gzip/protobuf notes, checklist ticks, attachments ---

const pbVarint = (n) => {
  const out = [];
  n = Math.max(0, Math.floor(n));
  do {
    let b = n % 128;
    n = Math.floor(n / 128);
    if (n) b |= 0x80;
    out.push(b);
  } while (n);
  return out;
};
const pbInt = (num, value) => [...pbVarint(num * 8), ...pbVarint(value)];
const pbBytes = (num, bytes) => [...pbVarint(num * 8 + 2), ...pbVarint(bytes.length), ...bytes];
const pbStr = (num, text) => pbBytes(num, [...Buffer.from(text, "utf8")]);
const pbMsg = (num, parts) => pbBytes(num, parts.flat(Infinity));
const noteRun = (length, opts = {}) => {
  const parts = [pbInt(1, length)];
  if (opts.style !== undefined || opts.done !== undefined || opts.indent !== undefined) {
    const para = [];
    if (opts.style !== undefined) para.push(pbInt(1, opts.style));
    if (opts.indent !== undefined) para.push(pbInt(4, opts.indent));
    if (opts.done !== undefined) para.push(pbMsg(5, [pbBytes(1, [1, 2, 3]), pbInt(2, opts.done ? 1 : 0)]));
    parts.push(pbMsg(2, para));
  }
  if (opts.attachment) parts.push(pbMsg(12, [pbStr(1, opts.attachment.id), pbStr(2, opts.attachment.uti)]));
  return pbMsg(5, parts);
};
const noteZData = (text, runs) => new Uint8Array(zlib.gzipSync(Buffer.from(pbMsg(2, [pbInt(2, 1), pbMsg(3, [pbStr(2, text), ...runs])]))));
const galleryZData = (items) => new Uint8Array(zlib.gzipSync(Buffer.from(pbMsg(2, [
  pbMsg(3, items.map(([order, uuid]) => pbMsg(3, [
    pbMsg(13, [pbMsg(3, [pbMsg(2, [pbStr(4, uuid)])])]),
    pbMsg(9, [pbMsg(1, [pbInt(2, order)])]),
  ]))),
]))));

describe("Notes' store", () => {
  test("gunzip reads stored, fixed and dynamic DEFLATE", () => {
    const text = "Ünïcødé ✓ 🎉 ".repeat(300);
    for (const options of [{ level: 0 }, { level: 1 }, { level: 6 }, { level: 9 }, { strategy: zlib.constants.Z_FIXED }]) {
      const gz = zlib.gzipSync(Buffer.from(text), options);
      expect(Buffer.from(notes.gunzip(new Uint8Array(gz))).toString()).toBe(text);
    }
    expect(() => notes.gunzip(new Uint8Array([0, 1, 2]))).toThrow("gzip");
  });

  test("a note's text, paragraph styles, checklist ticks and attachment runs", () => {
    const text = "List 🎉\nmilk\nbread\n￼\nend";
    const data = noteZData(text, [
      noteRun("List 🎉\n".length, { style: 0 }),
      noteRun("milk\n".length, { style: 103, done: false }),
      noteRun("bread\n".length, { style: 103, done: true }),
      noteRun("￼\n".length, { attachment: { id: "A1", uti: "com.adobe.pdf" } }),
      noteRun("end".length),
    ]);
    expect(notes.noteParagraphs(notes.gunzip(data))).toEqual([
      { text: "List 🎉", style: 0, indent: 0, attachments: [] },
      { text: "milk", style: 103, indent: 0, done: false, attachments: [] },
      { text: "bread", style: 103, indent: 0, done: true, attachments: [] },
      { text: "￼", style: -1, indent: 0, attachments: [{ id: "A1", uti: "com.adobe.pdf" }] },
      { text: "end", style: -1, indent: 0, attachments: [] },
    ]);
  });

  test("checklist ticks come from the store, and an uncertain match stays unchecked", () => {
    const html = `<div><h1>Groceries</h1></div><ul class="Apple-checklist"><li>milk</li><li>bread</li></ul>`;
    const store = {
      paragraphs: [
        { text: "Groceries", style: 0, indent: 0, attachments: [] },
        { text: "milk", style: 103, indent: 0, done: true, attachments: [] },
        { text: "bread", style: 103, indent: 0, done: false, attachments: [] },
      ],
      rows: {},
      files: [],
    };
    const ok = convertNote({ name: "Groceries", html, store, attachments: [] });
    expect(ok.md).toBe("# Groceries\n\n- [x] milk\n- [ ] bread\n");
    expect(ok).toMatchObject({ checklist: false, safe: true });

    const odd = convertNote({
      name: "Groceries",
      html,
      store: { paragraphs: [store.paragraphs[0], { ...store.paragraphs[1], text: "milk" }, { ...store.paragraphs[2], text: "eggs" }], rows: {}, files: [] },
      attachments: [],
    });
    expect(odd.md).toBe("# Groceries\n\n- [ ] milk\n- [ ] bread\n");
    expect(odd).toMatchObject({ checklist: true, safe: false });

    const unstated = convertNote({ name: "Groceries", html, attachments: [] });
    expect(unstated).toMatchObject({ checklist: true, safe: false, md: "# Groceries\n\n- [ ] milk\n- [ ] bread\n" });
  });

  test("base64 and byte sniffing read what Notes stores", () => {
    expect([...notes.fromBase64("AAEC/w==")]).toEqual([0, 1, 2, 255]);
    expect(notes.sniff(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))).toBe("png");
    expect(notes.sniff(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe("jpeg");
    expect(notes.sniff(new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31]))).toBe("pdf");
    expect(notes.sniff(new Uint8Array([1, 2, 3]))).toBeNull();
    expect(notes.fileName("../a:b\u0000.pdf", "fallback")).toBe("-a-b-.pdf");
    expect(notes.fileName(".hidden", "fallback")).toBe("hidden");
    expect(notes.fileName("dir/", "fallback")).toBe("dir-");
    expect(notes.fileName("/", "fallback")).toBe("-");
  });

  test("attachments are found in Notes' media and fallback folders", () => {
    expect(notes.locate({ id: "A", uti: "com.adobe.pdf", mediaId: "M", filename: "Scan.pdf", generation: "1_G" },
      ["Accounts/LocalAccount/Media/M/1_G/Scan.pdf"])).toBe("Accounts/LocalAccount/Media/M/1_G/Scan.pdf");
    expect(notes.locate({ id: "A", uti: "public.data", mediaId: "M", filename: "photo.jpg" }, ["Accounts/iCloud/Media/M/photo.jpg"])).toBe("Accounts/iCloud/Media/M/photo.jpg");
    expect(notes.locate({ id: "D", uti: "com.apple.drawing", imageGeneration: "1_G" },
      ["Accounts/LocalAccount/FallbackImages/D/1_G/FallbackImage.png"])).toBe("Accounts/LocalAccount/FallbackImages/D/1_G/FallbackImage.png");
    expect(notes.locate({ id: "S", uti: "com.apple.paper.doc.scan", pdfGeneration: "1_G" },
      ["Accounts/LocalAccount/FallbackPDFs/S/1_G/FallbackPDF.pdf"])).toBe("Accounts/LocalAccount/FallbackPDFs/S/1_G/FallbackPDF.pdf");
    expect(notes.locate({ id: "A", uti: "com.adobe.pdf", mediaId: "M", filename: "Scan.pdf", generation: "1_G" },
      ["Accounts/LocalAccount/Media/M/1_H/Scan.pdf"])).toBeNull();
  });

  test("a gallery's pages come from its mergeable data, in order", () => {
    const data = galleryZData([[2, "SECOND"], [1, "FIRST"]]);
    expect(notes.galleryChildren(notes.gunzip(data))).toEqual(["FIRST", "SECOND"]);
  });

  test("a PDF attachment replaces the placeholder with a link to its saved copy", () => {
    const html = `<div><h1>PDF note</h1></div><div>The PDF is attached.</div><div><object></object></div>`;
    const store = {
      paragraphs: [
        { text: "PDF note", style: 0, indent: 0, attachments: [] },
        { text: "The PDF is attached.", style: -1, indent: 0, attachments: [] },
        { text: "￼", style: -1, indent: 0, attachments: [{ id: "PDF1", uti: "com.adobe.pdf" }] },
      ],
      rows: {
        PDF1: { id: "PDF1", uti: "com.adobe.pdf", mediaId: "MEDIA", filename: "Tickets.pdf", generation: "1_GEN" },
      },
      files: ["Accounts/LocalAccount/Media/MEDIA/1_GEN/Tickets.pdf"],
    };
    const saved = [];
    const files = {
      inspect: (rel) => ({ path: `/store/${rel}`, size: 12, format: "pdf" }),
      embed: () => null,
      save: (file, name) => {
        const dest = `/Users/me/Documents/Apple Notes attachments/note/${name}`;
        saved.push([file.path, name, dest]);
        return dest;
      },
    };
    const r = convertNote({ name: "PDF note", html, store, attachments: [] }, { files });
    expect(r.md).toContain("[Attachment: Tickets.pdf](file:///Users/me/Documents/Apple%20Notes%20attachments/note/Tickets.pdf)");
    expect(r.md).toContain("/Users/me/Documents/Apple Notes attachments/note/Tickets.pdf");
    expect(r.md).not.toContain("Attachment not imported");
    expect(saved).toEqual([["/store/Accounts/LocalAccount/Media/MEDIA/1_GEN/Tickets.pdf", "Tickets.pdf", "/Users/me/Documents/Apple Notes attachments/note/Tickets.pdf"]]);
    expect(r).toMatchObject({ missing: [], safe: true, embedded: 0, saved: ["/Users/me/Documents/Apple Notes attachments/note/Tickets.pdf"] });
  });

  test("an image attachment embeds, unless the HTML already has that image", () => {
    const html = `<div><h1>Photo</h1></div><div><object></object></div>`;
    const store = {
      paragraphs: [{ text: "Photo", style: 0, indent: 0, attachments: [] }, { text: "￼", style: -1, indent: 0, attachments: [{ id: "IMG", uti: "public.data" }] }],
      rows: { IMG: { id: "IMG", uti: "public.data", mediaId: "M", filename: "M", generation: "1_G" } },
      files: ["Accounts/LocalAccount/Media/M/1_G/M"],
    };
    const files = {
      inspect: () => ({ path: "/store/M", size: 10, format: "png" }),
      embed: () => "data:image/png;base64,AAAA",
      save: () => { throw new Error("should embed"); },
    };
    const r = convertNote({ name: "Photo", html, store, attachments: [] }, { files });
    expect(r.md).toBe("# Photo\n\n![](data:image/png;base64,AAAA)\n");
    expect(r).toMatchObject({ missing: [], safe: true, embedded: 1, saved: [] });

    const already = `<div><h1>Photo</h1></div><div><img src="data:image/png;base64,AAAA"></div><div><object></object></div>`;
    const r2 = convertNote({ name: "Photo", html: already, store, attachments: [] }, { files });
    expect(r2).toMatchObject({ missing: [], safe: true, embedded: 0, saved: [] });
    expect(r2.md.match(/!\[\]/g)).toHaveLength(1);
  });

  test("gallery pages and attachments that aren't there are carried or named missing", () => {
    const html = `<div><h1>Scan</h1></div><div><object></object></div>`;
    const mergeable = Buffer.from(galleryZData([[1, "PAGE1"], [2, "PAGE2"]])).toString("hex");
    const store = {
      paragraphs: [{ text: "Scan", style: 0, indent: 0, attachments: [] }, { text: "￼", style: -1, indent: 0, attachments: [{ id: "GAL", uti: "com.apple.notes.gallery" }] }],
      rows: { GAL: { id: "GAL", uti: "com.apple.notes.gallery", mergeable } },
      files: ["Accounts/A/Media/M1/1_G/p1.png", "Accounts/A/Media/M2/1_G/p2.png"],
    };
    const files = {
      inspect: (rel) => ({ path: `/store/${rel}`, size: 100, format: "png", rel }),
      embed: () => null,
      save: (file, name) => `/attachments/Scan/${name}`,
    };
    // The children live in separate rows, referenced by identifier.
    store.rows.PAGE1 = { id: "PAGE1", uti: "public.png", mediaId: "M1", filename: "p1.png", generation: "1_G" };
    store.rows.PAGE2 = { id: "PAGE2", uti: "public.png", mediaId: "M2", filename: "p2.png", generation: "1_G" };
    const r = convertNote({ name: "Scan", html, store, attachments: [] }, { files });
    expect(r.saved).toEqual(["/attachments/Scan/scanned document 1.png", "/attachments/Scan/scanned document 2.png"]);
    expect(r.safe).toBe(true);

    store.files = ["Accounts/A/Media/M1/1_G/p1.png"];
    const missing = convertNote({ name: "Scan", html, store, attachments: [] }, { files });
    expect(missing).toMatchObject({ safe: false, missing: ["scanned document"], saved: ["/attachments/Scan/scanned document 1.png"] });
    expect(missing.md).toContain("Attachment not imported: scanned document");
  });

  test("the attachments folder sits next to the notes folder", () => {
    expect(attachmentsDir("/Users/me/Documents/Notes")).toBe("/Users/me/Documents/Apple Notes attachments");
    expect(attachmentsDir("/Users/me/Sync/Notes/")).toBe("/Users/me/Sync/Apple Notes attachments");
  });
});

// --- the osascript side, against a fake Notes app and a real temporary folder ---

function fakeIo(root) {
  const io = {
    home: root,
    dir: path.join(root, "Documents/Notes"),
    support: path.join(root, "Library/Application Support/dev.agentum.floatnote"),
    exists: (p) => fs.existsSync(p),
    read: (p) => (fs.existsSync(p) ? fs.readFileSync(p, "utf8") : null),
    write: (p, text) => {
      fs.writeFileSync(`${p}.part`, text);
      fs.renameSync(`${p}.part`, p);
    },
    mkdirs: (p) => fs.mkdirSync(p, { recursive: true }),
    mtime: (p) => (fs.existsSync(p) ? fs.statSync(p).mtimeMs : null),
    setMtime: (p, ms) => fs.utimesSync(p, new Date(ms), new Date(ms)),
    move: (from, to) => {
      if (fs.existsSync(to)) return false;
      fs.renameSync(from, to);
      return true;
    },
    remove: (p) => fs.rmSync(p, { force: true }),
    uuid: () => crypto.randomUUID(),
  };
  io.recordPath = path.join(io.support, "apple-notes-import.json");
  return io;
}

/** Notes' scripting objects, as far as apple-notes.js uses them. `accounts`: {account: {folder: [note]}}. */
function fakeNotes(accounts) {
  const deleted = [];
  const folders = [];
  for (const [account, byFolder] of Object.entries(accounts)) {
    for (const [name, list] of Object.entries(byFolder)) {
      const column = (key) => () => list.map((n) => n[key]);
      const find = (id) => list.find((n) => n.id === id);
      folders.push({
        account,
        list,
        spec: {
          id: () => `${account}/${name}`,
          name: () => name,
          folders: () => [],
          notes: {
            id: column("id"), name: column("name"), creationDate: column("created"), modificationDate: column("modified"),
            passwordProtected: () => list.map((n) => !!n.locked), shared: () => list.map((n) => !!n.shared),
            byId: (id) => ({
              id: () => id,
              body: () => {
                if (find(id).locked) throw new Error("This note is locked.");
                return find(id).body;
              },
              modificationDate: () => find(id).modified,
              passwordProtected: () => !!find(id).locked,
              attachments: { name: () => (find(id).attachments || []).map((a) => a.name), url: () => (find(id).attachments || []).map((a) => a.url || null) },
            }),
          },
        },
      });
    }
  }
  return {
    deleted,
    accounts: () => Object.keys(accounts).map((account) => ({ name: () => account, folders: () => folders.filter((f) => f.account === account).map((f) => f.spec) })),
    delete: (spec) => {
      const id = spec.id();
      for (const folder of folders) {
        const at = folder.list.findIndex((n) => n.id === id);
        if (at >= 0) folder.list.splice(at, 1);
      }
      deleted.push(id);
    },
  };
}

describe("import and empty on a fake Mac", () => {
  const quiet = (fn) => {
    const log = console.log;
    console.log = () => {};
    try {
      return fn();
    } finally {
      console.log = log;
    }
  };

  test("import, import again, edit, empty", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "apple-notes-"));
    try {
      const io = fakeIo(root);
      const created = new Date(2024, 4, 6, 7, 8, 9);
      const at = (n) => new Date(2024, 5, 1, 12, 0, n);
      const icloud = [
        { id: "n1", name: "Groceries", created, modified: at(1), body: "<div><h1>Groceries</h1></div><div>milk</div>" },
        { id: "n2", name: "Same second", created, modified: at(2), body: "<div>Same second</div>" },
        { id: "n3", name: "Bank", created, modified: at(3), locked: true },
        { id: "n4", name: "Trip", created: at(0), modified: at(4), body: "<div>Trip</div>", attachments: [{ name: "Tickets.pdf" }] },
        { id: "n5", name: "List", created: at(0), modified: at(5), body: `<div>List</div><ul class="checklist"><li>a</li></ul>` },
      ];
      const trash = [{ id: "t1", name: "Old", created, modified: at(6), body: "<div>Old</div>" }];
      const Notes = fakeNotes({ iCloud: { Notes: icloud, "Recently Deleted": trash } });

      const first = quiet(() => notes.runImport(io, Notes));
      const stamp = noteId(created);
      const files = fs.readdirSync(io.dir).sort();
      expect(files).toEqual([`${stamp} 2.md`, `${stamp}.md`, `${noteId(at(0))} 2.md`, `${noteId(at(0))}.md`]);
      expect(fs.readFileSync(path.join(io.dir, `${stamp}.md`), "utf8")).toBe("# Groceries\n\nmilk\n");
      expect(fs.statSync(path.join(io.dir, `${stamp}.md`)).mtimeMs).toBe(at(1).getTime());
      expect(first).toContain("Imported 4 notes into");
      expect(first).toContain("Locked: 1 note not imported.");
      expect(first).toContain("  - Bank");
      expect(first).toContain("Attachments not carried over: 1 note.");
      expect(first).toContain("  - Trip (Tickets.pdf)");
      expect(first).toContain("  - List");
      const record = JSON.parse(fs.readFileSync(io.recordPath, "utf8"));
      expect(record.notes.n1).toMatchObject({ file: stamp, modified: at(1).getTime(), safe: true });
      expect(record.notes.n4).toMatchObject({ safe: false, missing: ["Tickets.pdf"] });
      expect(record.notes.t1).toBeUndefined();

      // Again: nothing new.
      const second = quiet(() => notes.runImport(io, Notes));
      expect(second).toContain("Imported 0 notes");
      expect(second).toContain("Skipped 4 notes already imported.");
      expect(fs.readdirSync(io.dir)).toHaveLength(4);

      // Edited in Apple Notes: the untouched file is rewritten in place...
      icloud[0].modified = at(11);
      icloud[0].body = "<div><h1>Groceries</h1></div><div>milk, eggs</div>";
      expect(quiet(() => notes.runImport(io, Notes))).toContain("Updated 1 note edited in Apple Notes");
      expect(fs.readFileSync(path.join(io.dir, `${stamp}.md`), "utf8")).toBe("# Groceries\n\nmilk, eggs\n");
      expect(fs.readdirSync(io.dir)).toHaveLength(4);
      // ...but one edited in Agentum Notes too is left alone, and the new version is a new note.
      fs.writeFileSync(path.join(io.dir, `${stamp}.md`), "# Groceries\n\nmilk, eggs, my edit\n");
      icloud[0].modified = at(12);
      quiet(() => notes.runImport(io, Notes));
      expect(fs.readFileSync(path.join(io.dir, `${stamp}.md`), "utf8")).toBe("# Groceries\n\nmilk, eggs, my edit\n");
      expect(fs.readFileSync(path.join(io.dir, `${stamp} 3.md`), "utf8")).toBe("# Groceries\n\nmilk, eggs\n");

      // empty: the plan lists the safe notes only.
      const planFile = path.join(root, "plan");
      const listing = quiet(() => notes.runPlanEmpty(io, Notes, planFile));
      expect(fs.readFileSync(planFile, "utf8").split("\n").sort()).toEqual(["n1", "n2"]);
      expect(listing).toContain("Ready to delete 2 notes");
      expect(listing).toContain("Bank: locked, so not imported");
      expect(listing).toContain("Trip: attachments not carried over (Tickets.pdf)");
      // A note edited between the list and the yes stays.
      icloud[1].modified = at(22);
      const done = quiet(() => notes.runEmpty(io, Notes, planFile));
      expect(Notes.deleted).toEqual(["n1"]);
      expect(done).toContain("Deleted 1 note from Apple Notes");
      expect(done).toContain("Kept 1 note that changed");
      expect(trash).toHaveLength(1);
      expect(JSON.parse(fs.readFileSync(io.recordPath, "utf8")).notes.n1.emptied).toBeString();
      // Nothing in the notes folder was touched by empty.
      expect(fs.readdirSync(io.dir)).toHaveLength(5);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test("import reads ticks and attachments from Notes' store, and records what it saved", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "apple-notes-store-"));
    try {
      const io = fakeIo(root);
      const created = new Date(2024, 4, 6, 7, 8, 9);
      const modified = new Date(2024, 5, 1, 12, 0, 0);
      const nid = "x-coredata://STORE/ICNote/p1";
      const body = `<div><h1>PDF note</h1></div><div>The PDF is attached.</div><div><object></object></div>`;
      const zdata = noteZData("PDF note\nThe PDF is attached.\n￼", [
        noteRun("PDF note\n".length, { style: 0 }),
        noteRun("The PDF is attached.\n".length),
        noteRun("￼".length, { attachment: { id: "PDF1", uti: "com.adobe.pdf" } }),
      ]);
      let closed = false;
      io.store = () => ({
        uuid: "STORE",
        notes: (pks) => (pks.includes(1) ? { 1: { modified: modified.getTime(), data: zdata } } : {}),
        rows: { PDF1: { id: "PDF1", uti: "com.adobe.pdf", mediaId: "M1", filename: "Tickets.pdf", generation: "1_GEN" } },
        files: ["Accounts/ICloud/Media/M1/1_GEN/Tickets.pdf"],
        close: () => { closed = true; },
      });
      io.files = (folder) => ({
        inspect: (rel) => ({ path: `/store/${rel}`, size: 10, format: "pdf" }),
        embed: () => null,
        save: (file, name) => `${folder}/${name}`,
      });
      const Notes = fakeNotes({ iCloud: { Notes: [{ id: nid, name: "PDF note", created, modified, body, attachments: [] }] } });
      const out = quiet(() => notes.runImport(io, Notes));
      const file = notes.noteId(created);
      const md = fs.readFileSync(path.join(io.dir, `${file}.md`), "utf8");
      expect(md).toContain("The PDF is attached.");
      expect(md).toContain("Attachment: Tickets.pdf");
      expect(md).not.toContain("Attachment not imported");
      expect(out).toContain("Attachments carried over: 0 images embedded, 1 file saved in Apple Notes attachments.");
      expect(out).toContain("Attachments not carried over: 0 notes.");
      const savedPath = `${io.dir.replace(/\/Notes$/, "")}/Apple Notes attachments/${file}/Tickets.pdf`;
      const record = JSON.parse(fs.readFileSync(io.recordPath, "utf8"));
      expect(record.notes[nid]).toMatchObject({ file, safe: true, missing: [], checklist: false, saved: [savedPath] });
      expect(closed).toBe(true);
      // empty leaves it while the saved attachment isn't on disk.
      const plan = quiet(() => notes.runPlanEmpty(io, Notes, path.join(root, "plan")));
      expect(plan).toContain("an attachment it saved isn't in the Apple Notes attachments folder any more");
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test("import still runs with HTML only when Notes' store can't be opened", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "apple-notes-nostore-"));
    try {
      const io = fakeIo(root);
      io.store = () => { throw new Error("no access"); };
      const created = new Date(2024, 4, 6, 7, 8, 9);
      const modified = new Date(2024, 5, 1, 12, 0, 0);
      const Notes = fakeNotes({ iCloud: { Notes: [{ id: "n1", name: "Plain", created, modified, body: "<div><h1>Plain</h1></div><div>text</div>" }] } });
      const out = quiet(() => notes.runImport(io, Notes));
      expect(out).toContain("Imported 1 note into");
      expect(out).toContain("Couldn't read Notes' own data (no access)");
      expect(fs.readFileSync(path.join(io.dir, `${notes.noteId(created)}.md`), "utf8")).toBe("# Plain\n\ntext\n");
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test("outside osascript, run does nothing", () => {
    expect(notes.run(["import"])).toBe("");
  });
});
