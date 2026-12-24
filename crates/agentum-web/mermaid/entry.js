// Mermaid for Agentum's markdown: built into one lazily loaded asset and themed from the
// active look (looks.json's sRGB tokens, or the CSS variables of a plugin look).
import mermaid from "mermaid";
import LOOKS from "../style/looks.json";

const canvas = document.createElement("canvas");
const ctx = canvas.getContext("2d");

/** A CSS colour as the canvas serializes it (#rrggbb / rgba), or null when it is not a plain sRGB colour. */
function solid(value, fallback) {
  if (!value) return fallback;
  ctx.fillStyle = "#000000";
  ctx.fillStyle = value;
  const out = ctx.fillStyle;
  if (/^#[0-9a-f]{6}$/i.test(out)) return out;
  const rgba = /^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/i.exec(out);
  if (!rgba) return fallback;
  const [r, g, b, a = "1"] = rgba.slice(1);
  // Translucent surfaces are flattened onto the page so nodes stay legible.
  const page = /^#[0-9a-f]{6}$/i.test(fallback) ? fallback : "#ffffff";
  const pr = parseInt(page.slice(1, 3), 16), pg = parseInt(page.slice(3, 5), 16), pb = parseInt(page.slice(5, 7), 16);
  const mix = (c, p) => Math.round(parseInt(c, 10) * Number(a) + p * (1 - Number(a)));
  return `#${[mix(r, pr), mix(g, pg), mix(b, pb)].map((n) => n.toString(16).padStart(2, "0")).join("")}`;
}

function tokens() {
  const root = document.documentElement;
  const name = root.dataset.look || root.dataset.theme || "studio";
  const scheme = root.dataset.scheme === "light" ? "light" : "dark";
  const look = LOOKS[name];
  if (look) {
    return {
      ...look,
      ...look[scheme],
      dark: scheme === "dark",
    };
  }
  const css = (prop) => getComputedStyle(root).getPropertyValue(prop).trim();
  const bg = solid(css("--bg"), scheme === "dark" ? "#17191a" : "#fdfefe");
  return {
    dark: scheme === "dark",
    bg,
    widget: solid(css("--widget"), bg),
    sidebar: solid(css("--sidebar"), bg),
    hl: solid(css("--hl"), bg),
    border: solid(css("--border"), bg),
    "border-strong": solid(css("--border-strong"), bg),
    hi: solid(css("--hi"), bg),
    text: solid(css("--text"), bg),
    base: solid(css("--base"), bg),
    primary: solid(css("--primary"), bg),
    font: css("--font") || "system-ui, sans-serif",
  };
}

function configure() {
  const t = tokens();
  const font = t.font || "system-ui, sans-serif";
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    theme: "base",
    fontFamily: font,
    themeVariables: {
      darkMode: t.dark,
      background: t.bg,
      mainBkg: t.widget,
      primaryColor: t.hl,
      primaryTextColor: t.hi,
      primaryBorderColor: t["border-strong"] || t.border,
      secondaryColor: t.sidebar,
      tertiaryColor: t.widget,
      textColor: t.text,
      nodeTextColor: t.hi,
      nodeBorder: t["border-strong"] || t.border,
      clusterBkg: t.sidebar,
      clusterBorder: t.border,
      edgeLabelBackground: t.widget,
      titleColor: t.hi,
      lineColor: t.base,
      fontFamily: font,
      fontSize: "14px",
    },
    flowchart: { htmlLabels: true, curve: "basis", useMaxWidth: false },
    sequence: { useMaxWidth: false },
  });
}

let sequence = 0;

async function render(source) {
  configure();
  const id = `agentum-mermaid-${++sequence}`;
  try {
    const { svg } = await mermaid.render(id, String(source).trim());
    return svg;
  } catch (error) {
    // Mermaid can leave its temporary error node behind; remove it so the page stays clean.
    document.getElementById(`d${id}`)?.remove();
    document.getElementById(id)?.remove();
    throw error;
  }
}

window.agentumMermaid = { render };
