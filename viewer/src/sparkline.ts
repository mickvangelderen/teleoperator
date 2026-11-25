import "./sparkline.css";
import { setAttribute, setSelectableText } from "./dom";
import { ViewerTooltip } from "./ui/tooltip";
import { formatMeasurement } from "./ui/format";

import { DASHBOARD_HISTORY_MS } from "./statistics";
import type { MissObservation } from "./sample-misses";
import { SparklineHistory, SPARKLINE_BUCKET_MS } from "./sparkline-history";
import { groupColor, referenceDash } from "./ui/graph-style";
export { groupColor, neutralColor } from "./ui/graph-style";

type Series = { key: string; missObservations?: readonly MissObservation[]; value?: number; color: string; dashed?: boolean; peak?: boolean; className?: string };

const msPerXUnit = DASHBOARD_HISTORY_MS / 100;
const historyLabel = `Graph shows the last ${DASHBOARD_HISTORY_MS / 1000} s.`;

export function mountSparkline(container: HTMLElement, id: string, description: string) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.id = id; svg.classList.add("metric-chart");
  svg.setAttribute("viewBox", "0 0 100 48"); svg.setAttribute("preserveAspectRatio", "none");
  svg.setAttribute("role", "img"); svg.setAttribute("aria-label", `${description} ${historyLabel}`);
  const plot = new ViewerTooltip(); plot.classList.add("metric-plot");
  container.tabIndex = 0;
  container.setAttribute("role", "group");
  container.setAttribute("aria-label", container.getAttribute("label") ?? description);
  plot.configure(svg, `${description}\n${historyLabel}`, `${id}-tooltip`, container);
  const tooltip = plot.content;
  container.append(plot);
  const lines = new Map<string, { path: SVGPathElement; history: SparklineHistory }>();
  let lastDraw = -Infinity;
  return {
    tooltip,
    reset() { lines.clear(); svg.replaceChildren(); lastDraw = -Infinity; },
    update(series: Series[], now: number) {
      for (const [key, line] of lines) if (!series.some(s => s.key === key)) {
        line.path.remove(); lines.delete(key); lastDraw = -Infinity;
      }
      for (const item of series) {
        let line = lines.get(item.key);
        if (!line) {
          const path = document.createElementNS(svg.namespaceURI, "path") as SVGPathElement;
          path.setAttribute("stroke", item.color);
          if (item.missObservations) path.setAttribute("stroke-linecap", "round");
          if (item.dashed) path.setAttribute("stroke-dasharray", referenceDash.join(" "));
          if (item.className) path.setAttribute("class", item.className);
          svg.append(path);
          line = { path, history: new SparklineHistory() }; lines.set(item.key, line);
          lastDraw = -Infinity;
        }
        if (item.missObservations) line.history.addMisses(now, item.missObservations);
        else line.history.add(now, item.value, item.peak);
      }
      if (!lines.size) return;
      // Scroll each frame between 10 Hz path redraws.
      const elapsed = now - lastDraw;
      if (elapsed < 100) {
        setAttribute(svg, "viewBox", `${(elapsed / msPerXUnit).toFixed(3)} 0 100 48`);
        return;
      }
      setAttribute(svg, "viewBox", "0 0 100 48");
      lastDraw = now;
      let min = 0, max = 1;
      for (const { history } of lines.values()) for (const { value } of history.samples) {
        if (value !== undefined) { min = Math.min(min, value); max = Math.max(max, value); }
      }
      const range = max - min;
      for (const { path, history } of lines.values()) {
        let previous = -Infinity, data = "";
        for (const sample of history.samples) {
          if (sample.value === undefined) { previous = -Infinity; continue; }
          const start = sample.at - previous > SPARKLINE_BUCKET_MS;
          data += `${start ? "M" : "L"}${((sample.at - now + DASHBOARD_HISTORY_MS) / msPerXUnit).toFixed(3)},${(46 - (sample.value - min) / range * 42).toFixed(2)}`;
          // A lone due update between empty buckets is a visible point.
          if (start && sample.expected) data += "l0,0";
          previous = sample.at;
        }
        setAttribute(path, "d", data);
      }
    },
  };
}

export function mountGroupLegend(container: HTMLElement, unit: string, precision = 1) {
  const legend = document.createElement("div"); legend.className = "metric-groups";
  container.append(legend);
  const rows = new Map<number, { row: HTMLElement; label: HTMLElement; value: HTMLElement; note: HTMLElement }>();
  return (groups: { group: number; label?: string; onChange?: boolean; value?: number; status?: string }[]) => {
    const unique = [...new Map(groups.map(g => [g.group, g])).values()];
    for (const [group, item] of rows) if (!unique.some(g => g.group === group)) { item.row.remove(); rows.delete(group); }
    for (const group of unique) {
      let item = rows.get(group.group);
      if (!item) {
        const row = document.createElement("div"); row.className = "metric-group"; row.dataset.group = String(group.group);
        const label = document.createElement("span"); label.className = "group-label";
        label.style.setProperty("--group-color", groupColor(group.group));
        const value = document.createElement("span"); value.className = "group-value";
        const note = document.createElement("span"); note.className = "group-note";
        row.append(label, value, note); legend.append(row);
        item = { row, label, value, note }; rows.set(group.group, item);
      }
      setSelectableText(item.label, group.label ?? `Group ${group.group}`);
      setSelectableText(item.value, formatMeasurement(group.value, unit, precision));
      setSelectableText(item.note, group.status ?? (group.value === undefined ? "Unavailable" : group.onChange ? "On change" : ""));
    }
  };
}
