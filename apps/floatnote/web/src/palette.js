// Circuit palettes from the Floatnote macOS prototype.
const dark = {
  ground: "#0B0D10", deep: "#05070A", text: "#C9D1D9", bright: "#E6EDF3",
  dim: "#7D8894", mute: "#56606B", accent: "#FF3B45", signal: "#4FC3C9",
  alert: "#E8E03A", hair: "#2A323C",
};
const light = {
  ground: "#F7F8FA", deep: "#DDE3EA", text: "#24292F", bright: "#0B0D10",
  dim: "#5B6673", mute: "#8A94A1", accent: "#D92D3A", signal: "#0E8A94",
  alert: "#9A7B00", hair: "#D9DEE6",
};
export function palette(isDark) {
  return { colors: isDark ? dark : light };
}
