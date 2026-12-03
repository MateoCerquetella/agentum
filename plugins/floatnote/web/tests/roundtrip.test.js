import { test, expect } from "bun:test";
import { Window } from "happy-dom";
const w = new Window(); Object.assign(globalThis, { window: w, document: w.document, navigator: w.navigator, Node: w.Node, HTMLElement: w.HTMLElement, getComputedStyle: w.getComputedStyle.bind(w), MutationObserver: w.MutationObserver, DOMParser: w.DOMParser, Element: w.Element, Text: w.Text, DocumentFragment: w.DocumentFragment, requestAnimationFrame: (f) => setTimeout(f, 0) });
const { makeEditor } = await import("../src/editor.js");

const sample = `# Groceries

Buy **milk** and *eggs*, ~~bread~~, \`code\`.

- [ ] apples
- [x] pears

1. one
2. two

> quote

\`\`\`js
const x = 1;
\`\`\`

[link](https://example.com)`;

test("markdown round-trips", () => {
  const el = document.createElement("div"); document.body.appendChild(el);
  const ed = makeEditor(el, { onUpdate() {} });
  ed.commands.setContent(sample, { contentType: "markdown" });
  const out = ed.getMarkdown();
  console.log(out);
  for (const bit of ["# Groceries", "**milk**", "*eggs*", "~~bread~~", "`code`", "- [ ] apples", "- [x] pears", "1. one", "> quote", "```js", "[link](https://example.com)"]) expect(out).toContain(bit);
});
