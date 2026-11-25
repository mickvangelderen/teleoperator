import "../src/style.css";
import "../src/performance-view.css";
import { MetricDisplay } from "../src/ui/metric-display";
import { SubscriptionEditor } from "../src/ui/subscription-editor";
import { Session } from "./session-fixture";
import { timing, preferredFormat, NON_MAX } from "../src/protocol";
import type { SubscriptionPort } from "../src/subscription-editor";
import { MetricSummaryTable } from "../src/ui/metric-summary-table";
import { TimeSeriesGraph } from "../src/ui/time-series-graph";
import { panelHeader } from "../src/ui/panel";
import { mountSampleAge } from "../src/sample-age-view";
import { GroupMetrics } from "../src/group-metrics";
import { setClock } from "./clock-fixture";
import { mountSparkline, mountGroupLegend, groupColor } from "../src/sparkline";
import type { Request, Capabilities } from "../src/protocol";

const fixture = document.querySelector<HTMLElement>("#fixture")!;
fixture.innerHTML = `<h1>Viewer components</h1>
  <section class="metrics" aria-label="Example metrics">
    <viewer-metric id="example-metric" label="SAMPLE LAG" unit="ms" precision="2"></viewer-metric>
    <viewer-metric id="missing-metric" label="UNAVAILABLE" unit="Hz" precision="1"></viewer-metric>
  </section>`;
const metric = fixture.querySelector<MetricDisplay>("#example-metric")!;
metric.update(-3);
const chart = mountSparkline(metric, "example-chart", "Solid: measured. Dashed: reference.");
const legend = mountGroupLegend(chart.tooltip, "ms", 2);
legend([{ group: 0, label: "Body tracking", value: -3 }, { group: 1 }]);
for (let now = 0; now <= 10000; now += 100) chart.update([
  { key: "measured", color: groupColor(0), value: now === 5000 ? undefined : 10 + 4 * Math.sin(now / 1000) },
  { key: "reference", color: groupColor(0), value: 20, dashed: true },
], now);
for (const size of ["default", "compact"]) {
  const panel = document.createElement("section"); panel.className = "panel"; panel.dataset.size = size;
  panel.innerHTML = `<div class="view-controls control-row">
    <label>Number <input type="number" value="20" min="0"></label>
    <label>Text <input type="text" value="Example" style="width: 100px"></label>
    <label>Choice <select><option>Live</option><option>Rest</option></select></label>
    <label><input type="checkbox" checked> Overlay</label>
    <label>Zoom <input type="range" min="0" max="10" value="5"></label>
    <button>Apply</button><button disabled>Disabled</button>
    <label class="field">Delay <input type="number" value="-1" aria-invalid="true" aria-describedby="error-${size}" style="width: 76px"> ms<span class="field-error" id="error-${size}">Enter zero or more.</span></label>
  </div>`;
  panel.prepend(panelHeader(`${size} controls`)); fixture.append(panel);
}
const capabilities: Capabilities = {
  groups: [90, 60], skeletons: [], descriptors: [0, 1].flatMap(group => [
    { id: `pose-${group}`, name: "Pose", description: "Example pose", kind: 10, formats: [10, 11], group, spaces: [1, 2] },
    { id: `button-${group}`, name: "Button", description: "Example button", kind: 2, formats: [1], group, spaces: [] },
  ]),
};
const sampleAgeMetric = new MetricDisplay();
sampleAgeMetric.id = "age-example"; sampleAgeMetric.setAttribute("label", "SAMPLE AGE");
sampleAgeMetric.setAttribute("unit", "ms"); sampleAgeMetric.setAttribute("precision", "1");
fixture.querySelector(".metrics")!.append(sampleAgeMetric);
const age = mountSampleAge(sampleAgeMetric);
const ageSession = new Session(), groupMetrics = new GroupMetrics();
ageSession.receive({ tag: 2, version: 1 }); ageSession.receive({ tag: 3, capabilities });
setClock(ageSession, { at: 0, offset: 0n, delay: 0n });
for (const group of [0, 1]) {
  const descriptor = capabilities.descriptors.findIndex(d => d.group === group && d.kind === 2);
  ageSession.request({ id: group + 1, group, delivery: 1, ...timing(60), sequenceNumberFormat: null,
    bundles: [[{ descriptor, format: 1, space: 0 }]] });
  ageSession.receive({ tag: 5, id: group + 1 });
}
function ageFrame(now: number, acquisitions: (number | undefined)[]) {
  acquisitions.forEach((acquired, group) => {
    if (acquired === undefined) return; // This group reuses its last publication.
    const bytes = new Uint8Array(21), view = new DataView(bytes.buffer);
    view.setUint32(0, group + 1, true);
    view.setBigUint64(4, BigInt(acquired) * 1_000_000n, true);
    view.setBigUint64(12, NON_MAX, true);
    bytes[20] = 1;
    ageSession.tracking(bytes, now);
  });
  ageSession.consume(now);
  age.update(groupMetrics.update(ageSession, now).groups, ageSession.deliveryHealth(now), capabilities);
}
ageFrame(1000, [994, 998]);
ageFrame(1010, [undefined, undefined]);
ageFrame(1040, [1038, undefined]);
ageFrame(1044, [1040, 1042]);
ageSession.retire();
const requests: Request[] = [], session = new Session(), automatic = new Set<number>();
session.receive({ tag: 2, version: 1 }); session.receive({ tag: 3, capabilities });
capabilities.groups.forEach((_, group) => {
  const id = session.allocateId(); automatic.add(id);
  session.request({ id, group, delivery: 1, ...timing(60), sequenceNumberFormat: null,
    bundles: [capabilities.descriptors.flatMap((d, descriptor) => d.group === group ? [{ descriptor, format: preferredFormat(d), space: d.spaces[0] ?? 0 }] : [])] });
  session.receive({ tag: 5, id });
});
const port: SubscriptionPort = { session, isAutomatic: id => automatic.has(id),
  publish(request, align) {
    const id = session.allocateId(); request = { ...request, id }; requests.push(request);
    if (align) automatic.add(id);
    session.request(request); return { kind: "pending", id };
  }, unsubscribe(id) { session.stop(id); } };
const editor = new SubscriptionEditor(); editor.configure(port); fixture.append(editor);
const layout = document.createElement("section"); layout.className = "panel timing-layout";
const graph = new TimeSeriesGraph(), summary = new MetricSummaryTable();
graph.configure("example-detail", "Example timings", "ms", 40);
const definitions = { example: { label: "Example", color: groupColor(0) } };
summary.configure("example", "Example timings", "ms", "last 5 s", definitions);
const series = [{ key: "example", color: groupColor(0), samples: [{ at: 0, value: 5 }, { at: 5000, value: undefined }, { at: 9000, value: 10 }, { at: 10000, value: 15 }], summary: { average: 12.5, current: 15, median: 12.5, p95: 15, max: 15 } }];
summary.update(series);
layout.append(graph, summary); fixture.append(layout);
graph.update(series, 10000, 10000);
const state = { metric, chart, legend, editor, requests, session, graph, summary, series };
declare global { interface Window { componentsFixture: typeof state } }
window.componentsFixture = state;
