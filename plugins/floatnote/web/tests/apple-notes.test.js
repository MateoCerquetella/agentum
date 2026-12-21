import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Window } from "happy-dom";

// apple-notes/apple-notes.js runs under osascript on a Mac; here its pure parts, and its import and
// empty steps against a fake Notes app and a temporary folder.
const notes = require("../apple-notes/apple-notes.js");
const { htmlToMarkdown, convertHtml, convertNote, noteId, pickId, validId, notesDir, planImport, planEmpty, reimportTarget } = notes;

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
      check: "has a checklist, and Apple doesn't say which items are ticked",
      gone: "its copy, gone.md, isn't in the notes folder any more",
    });
    expect(plan.notImported.map((n) => n.id)).toEqual(["never"]);
  });

  test("Recently Deleted is recognised in other languages", () => {
    for (const name of ["Recently Deleted", "Eliminado recientemente", "Eliminados recientemente", "Zuletzt gelöscht", "Suppressions récentes"]) expect(notes.TRASH.test(name)).toBe(true);
    expect(notes.TRASH.test("Notes")).toBe(false);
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

  test("outside osascript, run does nothing", () => {
    expect(notes.run(["import"])).toBe("");
  });
});
