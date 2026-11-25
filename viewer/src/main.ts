import { DEFAULT_DELIVERY_SETTINGS, MAX_FIXED_LEAD_MS, type DeliverySettings } from "./publication-timing";
import { Connection, initialState } from "./connection";
import { mountOperatorChooser, operatorPickerMarkup } from "./operator-chooser";
import { operatorOrigin } from "./operator-address";
import { spatialFrames, staleBundle, trackingQuality } from "./tracking-view";
import { spaceNames } from "./protocol";
import type { Session } from "./session";
import { selectedBundle } from "./session";
import type { State } from "./connection";
import "./style.css";
import type { SpatialView } from "./spatial";
import { profiler } from "./performance";
import { mountPerformancePanel } from "./performance-view";
import { panelHeader } from "./ui/panel";
import { MetricDisplay } from "./ui/metric-display";
import { SubscriptionEditor } from "./ui/subscription-editor";
import { Recorder } from "./recording";
import { setAttribute, setText } from "./dom";
import { Visualization } from "./visualization";
import { RollingRate, DashboardAverage } from "./statistics";
import { GroupMetrics } from "./group-metrics";
import { groupLabel } from "./group-name";
import { mountSampleAge } from "./sample-age-view";
import { groupColor, mountGroupLegend, mountSparkline, neutralColor } from "./sparkline";

const icon = (name: "head" | "controller" | "body") => {
  const paths = {
    head: '<path d="M5 8h14l2 4-2 6h-5l-2-2-2 2H5l-2-6z"/><path d="M7 8V6h10v2M7 12h3m4 0h3"/>',
    controller:
      '<path d="M8 10 6 20h4l3-8M9 3c-4 0-6 3-5 6s4 4 8 3 6-4 4-7-4-2-7-2Z"/><path d="M8 7h4m-2-2v4"/>',
    body: '<circle cx="12" cy="5" r="2"/><path d="m5 9 7 2 7-2m-7 2v5m0 0-5 5m5-5 5 5"/>',
  };
  return `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[name]}</svg>`;
};

document.querySelector<HTMLDivElement>("#app")!.innerHTML = `
  <header class="topbar">
    <h1 class="product-title"><a class="brand" href="/" aria-label="Teleoperator protocol home"><span class="brand-mark" aria-hidden="true">×</span><span>Teleoperator protocol</span></a></h1>
    <div class="connection-box"><button type="button" id="choose-operator" aria-haspopup="dialog" aria-controls="operator-picker" aria-label="Choose operator" aria-describedby="selected-address"><span class="section-label">Operator</span><span id="selected-address" class="mono"></span><span aria-hidden="true">⌄</span></button><span class="connection-status"><span id="status-dot" class="status-dot" aria-hidden="true"></span><span id="status" aria-live="polite">Disconnected</span></span><button id="connect" class="primary">Connect <span aria-hidden="true">↗</span></button></div>
  </header>
  ${operatorPickerMarkup}
  <main>
    <div id="error" class="status-message" data-tone="error" role="alert" hidden></div>
    <p id="recording-status" class="recording-status" role="status" hidden></p>
    <section class="metrics" aria-label="Viewer metrics">
      <viewer-metric id="age-metric" label="SAMPLE AGE" value-id="sample-age" unit="ms" precision="1"></viewer-metric>
      <viewer-metric id="miss-metric" label="SAMPLE MISS RATE" value-id="sample-miss-rate" unit="%" precision="1"></viewer-metric>
      <viewer-metric id="arrival-metric" label="ARRIVAL RATE" value-id="arrival-rate" unit="Hz" precision="1"></viewer-metric>
      <viewer-metric id="latency-metric" label="NETWORK LATENCY" value-id="estimated-latency" unit="ms" precision="2"></viewer-metric>
      <viewer-metric id="lag-metric" label="SAMPLE LAG" value-id="sample-lag" unit="ms" precision="2"></viewer-metric>
      <viewer-metric id="frame-metric" label="VIEWER FRAME RATE" value-id="frame-rate" unit="fps" precision="0"></viewer-metric>
    </section>
    <section class="panel workspace">
      <p class="visualization-note status-message" role="status" hidden></p><div id="controller-view"></div><div id="sample-inspector"></div>
      <div class="viewport"><div id="poses"></div><div id="empty-state" class="empty-state"><span class="empty-icon">${icon("head")}</span><h3 id="workspace-title">Ready to connect</h3><p id="workspace-note">Connect to inspect the device’s tracking data.</p></div></div>
      <div class="view-controls control-row"><div class="spatial-controls"><label>Skeleton pose <select id="skeleton-view"><option value="live">From operator</option><option value="rest">Rest pose</option></select></label><label>Reference frame <select id="reference-frame"><option value="source">Source frame</option><option value="body" title="Origin between the shoulders, with torso heading and gravity up.">Body (forward-facing)</option></select></label><label>View <select id="view-angle"><option value="iso">Perspective</option><option value="front">Front</option><option value="side">Side</option></select></label><label>Zoom <input id="view-zoom" type="range" min="0.6" max="1.5" step="0.1" value="1"></label><label title="Meta upper-body skin, calibrated with the latest available rest pose"><input id="show-body-mesh" type="checkbox" checked> Body mesh</label><label><input id="show-joints" type="checkbox" checked> Joint overlay</label><label><input id="continuous-render" type="checkbox" checked> Continuous rendering</label></div><label>Render-to-photon <input id="render-to-photon" type="number" min="0" max="1000" step="any" value="0" required aria-label="Render-to-photon latency in milliseconds"> ms</label><div class="control-row" role="group" aria-label="Automatic publication timing"><label title="Automatic schedules use recent delivery times to target this maximum percentage of missed updates.">Max miss rate target <input id="max-miss-percent" type="number" min="0" max="100" step="any" value="${DEFAULT_DELIVERY_SETTINGS.maxMissPercent}" required> %</label><label title="Time from scheduled publication to frame computation. A fixed value overrides the miss-rate target for automatic schedules. Clear to resume estimation.">Fixed publication lead <input id="fixed-lead-ms" type="number" min="0" max="${MAX_FIXED_LEAD_MS}" step="any" placeholder="Auto" aria-describedby="delivery-lead-help"> ms</label><span id="delivery-lead-help">Clear the fixed lead to use the miss-rate target.</span></div><div class="view-status"><span id="body-quality" hidden></span><span id="graphics-status" class="status-message" role="status">Loading 3D view…</span>
        <ul class="tracking-legend" aria-label="Tracking quality">${Object.values(trackingQuality).map(q => `<li style="--swatch: ${q.color}">${q.label}</li>`).join("")}</ul>
      </div></div>
    </section>
    <section class="panel subscriptions-panel"><span id="sample-summary" class="tag" hidden></span><p id="subscription-prompt" class="subscriptions-empty">Connect to discover selectable samples.</p><div id="subscriptions"></div></section>
    <section class="panel performance-panel" id="performance" aria-label="Performance profiling"></section>
  </main>`;

const element = <T extends HTMLElement = HTMLElement>(id: string) =>
  document.getElementById(id) as T;
const text = (id: string, value: string) => {
  setText(element(id), value);
};
const workspace = document.querySelector<HTMLElement>(".workspace")!;
const visualization = new Visualization(workspace);
workspace.prepend(panelHeader("Tracking workspace", visualization.label));
document.querySelector(".subscriptions-panel")!.prepend(panelHeader("Subscriptions", element("sample-summary")));
const target = element<HTMLInputElement>("target");
let connection: Connection | null = null;
let recording: Recorder | undefined;
let current = initialState();
let spatial: SpatialView | undefined;
let spatialKey = "";
let spatialSession: Session | undefined;
const referenceFrame = element<HTMLSelectElement>("reference-frame");
let preferBodyFrame = false;
let trackingView = spatialFrames(undefined, 0);
let mountedSession: Session | undefined;
let subscriptionEditor: SubscriptionEditor | undefined;
let graphicsStatus = "Loading 3D view…";
const setGraphicsStatus = (message: string) => { graphicsStatus = message; };
const groupMetrics = new GroupMetrics();
const latencyAverage = new DashboardAverage();
const frameRateAverage = new DashboardAverage();
const nonSpatialFrames = new RollingRate();
let renderToPhotonMs = 0;
let deliverySettings: DeliverySettings = DEFAULT_DELIVERY_SETTINGS;
const animate = (frameTime: number) => {
  frame = requestAnimationFrame(animate);
  if (document.hidden) return;
  performancePanel.measureFrame();
  profiler.animationFrame(frameTime);
  // The frame timestamp may precede packet callbacks already processed this frame.
  const now = performance.now();
  connection?.frame(frameTime, now, renderToPhotonMs);
  const session = current.session;
  const rest = element<HTMLSelectElement>("skeleton-view").value === "rest";
  const bodyFacing = preferBodyFrame && !rest;
  const subscriptions = [...(session?.active.values() ?? [])];
  const overlappingGroups = new Set(subscriptions.map(s => s.request.group)).size < subscriptions.length;
  const lateGenerations = new Set(current.deliveryHealth.streams.filter(stream => stream.status === "Late" || stream.status === "Stalled").map(stream => stream.generation));
  const key = `${[...lateGenerations]}:${rest}:${bodyFacing}:${overlappingGroups ? session?.consumptionTime : ""}:` + subscriptions.map(s => `${s.generation}:${s.version}:` + s.bundles.map((_, i) => { const p = selectedBundle(s, i)?.packet; return `${p?.timestamp}:${p?.predictedFor}:${staleBundle(s, i, now)}`; }).join(",")).join(";");
  if (session !== spatialSession || key !== spatialKey) {
    spatialSession = session;
    spatialKey = key;
    trackingView = spatialFrames(session, now, rest, lateGenerations, bodyFacing);
  }
  const activeView = visualization.update(session, trackingView.values, now);
  if (activeView === "spatial") spatial?.update(trackingView.poses, trackingView.sources, trackingView.body, trackingView.hierarchy, trackingView.bodyMesh);
  const started = profiler.begin();
  try { renderState(current, trackingView, now); } finally { profiler.end("ui", started); }
  if (activeView === "spatial") spatial?.renderFrame();
  else nonSpatialFrames.add(now);
  performancePanel.renderFrame();
};
let frame = requestAnimationFrame(animate);
const performancePanel = mountPerformancePanel(element("performance"));
const sampleAgeIndicator = mountSampleAge(element<MetricDisplay>("age-metric"));
const missChart = mountSparkline(element("miss-metric"), "miss-chart", "Estimated percentage of expected updates missed at consumption.\nAutomatic schedules use the frame closest to the planned delivery deadline. Without a planned deadline, the first frame at or after publication checks the latest due update. Frames between updates are skipped.\nA miss means the due update or a newer one had not arrived by that frame. Publication slots are estimated from acquisition times.\nEach plotted point divides misses by expected updates in that 100 ms bucket. The group values and headline use the last 5 s. The headline divides all misses by all expected updates.");
const missGroups = mountGroupLegend(missChart.tooltip, "%", 1);
const arrivalChart = mountSparkline(element("arrival-metric"), "arrival-chart", "Message arrivals per second by group.\nEach group shows its 5 s average. The headline averages the continuous dynamic groups equally.\nSolid: actual. Dashed: requested.");
const arrivalGroups = mountGroupLegend(arrivalChart.tooltip, "Hz");
const latencyChart = mountSparkline(element("latency-metric"), "latency-chart", "Estimated one-way latency.\nThe headline shows a 5 s average.");
const frameChart = mountSparkline(element("frame-metric"), "frame-chart", "Frames rendered per second.\nThe headline shows a 5 s average.");
const lagChart = mountSparkline(element("lag-metric"), "lag-chart", "How far the time the sample represents falls behind the expected display time.\nExpected display time = frame computation time + render-to-photon delay.\nEach group shows its 5 s average. The headline averages the available groups equally.\nUnavailable groups are excluded.\nMissing actual sample times stay unavailable. Negative means the sample represents a time ahead of expected display.");
const lagGroups = mountGroupLegend(lagChart.tooltip, "ms", 2);
let metricSession: Session | undefined;
void import("./spatial").then(({ SpatialView }) => {
  spatial = new SpatialView(element("poses"), setGraphicsStatus);
  spatial.showBodyMesh(element<HTMLInputElement>("show-body-mesh").checked);
  spatial.showJoints(element<HTMLInputElement>("show-joints").checked);
  spatialKey = "uninitialized";
  spatial.setContinuousRendering(element<HTMLInputElement>("continuous-render").checked);
}).catch(() => setGraphicsStatus("WebGL is unavailable."));

function renderState(state: State, view: ReturnType<typeof spatialFrames>, now: number) {
  if (metricSession !== state.session) {
    metricSession = state.session;
    for (const chart of [sampleAgeIndicator, missChart, arrivalChart, latencyChart, lagChart]) chart.reset();
    latencyAverage.reset();
  }
  text("graphics-status", graphicsStatus);
  setAttribute(element("graphics-status"), "hidden", graphicsStatus ? null : "");
  if (recording) {
    const status = element("recording-status");
    setAttribute(status, "hidden", null);
    const label = recording.status === "error" ? "Recording stopped" : recording.status === "recording" ? "Recording" : recording.savedBytes < recording.bytes ? "Saving recording" : recording.status === "limit" ? "Recording stopped · 128 MiB limit" : "Recording saved";
    setText(status, `${label} · ${(recording.savedBytes / 1024 ** 2).toFixed(1)} MiB saved${recording.error ? ` · ${recording.error}` : ""}`);
    setAttribute(status, "title", recording.path);
  } else setAttribute(element("recording-status"), "hidden", "");
  const live = state.status === "Connected", busy = state.status === "Connecting";
  setAttribute(element("choose-operator"), "disabled", live || busy ? "" : null);
  setAttribute(element("choose-operator"), "title", live ? "Disconnect to change the operator address." : busy ? "Cancel to change the operator address." : null);
  text("status", state.status === "Error" ? "Disconnected" : state.status);
  element("status-dot").classList.toggle("live", live);
  element("status-dot").classList.toggle("busy", busy);
  text("connect", live ? "Disconnect" : busy ? "Cancel" : state.status === "Error" ? "Retry" : "Connect ↗");
  element("connect").classList.toggle("secondary", live || busy);
  setAttribute(element("error"), "hidden", state.status !== "Error" ? "" : null);
  text("error", state.detail);
  const session = state.session;
  if (mountedSession && mountedSession !== session) {
    mountedSession = undefined; subscriptionEditor = undefined;
    element("subscriptions").replaceChildren();
  }
  setAttribute(element("sample-summary"), "hidden", session?.capabilities ? null : "");
  setAttribute(element("subscription-prompt"), "hidden", session?.capabilities ? "" : null);
  if (!session?.capabilities) {
    text("subscription-prompt", state.status === "Error" ? state.detail
      : busy ? "Waiting for operator capabilities…" : "Connect to discover selectable samples.");
  }
  if (session?.capabilities && mountedSession !== session) mountCapabilities(session);
  const metrics = groupMetrics.update(session, now, renderToPhotonMs);
  sampleAgeIndicator.update(metrics.groups, state.deliveryHealth, session?.capabilities);
  const continuous = metrics.groups.filter(group => group.continuous);
  element<MetricDisplay>("miss-metric").update(metrics.missRate);
  missGroups(continuous.map(g => ({ group: g.group, label: groupLabel(session?.capabilities, g.group), value: g.missRate })));
  missChart.update(continuous.map(g => ({ key: g.key, missObservations: g.missObservations, color: groupColor(g.group) })), now);
  element<MetricDisplay>("arrival-metric").update(metrics.arrival);
  arrivalGroups(metrics.groups.map(g => ({ ...g, label: groupLabel(session?.capabilities, g.group), value: g.averageArrival })));
  arrivalChart.update(metrics.groups.flatMap(group => [
    ...group.requested === undefined ? [] : [{ key: `${group.key}:requested`, value: group.requested, color: groupColor(group.group), dashed: true, className: "arrival-requested-line" }],
    { key: `${group.key}:actual`, value: group.arrival, color: groupColor(group.group), className: "arrival-actual-line" },
  ]), now);
  element<MetricDisplay>("lag-metric").update(metrics.lag);
  lagGroups(continuous.map(g => ({ ...g, label: groupLabel(session?.capabilities, g.group), value: g.averageLag })));
  lagChart.update(continuous.map(group => ({ key: group.key, value: group.lag, color: groupColor(group.group), peak: true })), now);
  const latency = session?.latestNetworkLatency(now);
  const displayedLatency = latencyAverage.update(latency, now);
  element<MetricDisplay>("latency-metric").update(displayedLatency);
  latencyChart.update([{ key: "probe", value: latency, color: neutralColor, peak: true }], now);
  const fps = workspace.dataset.view === "spatial" ? spatial?.frameRate(now) : nonSpatialFrames.rate(now);
  const displayedFps = frameRateAverage.update(fps, now);
  element<MetricDisplay>("frame-metric").update(displayedFps);
  frameChart.update([{ key: "frames", value: fps, color: neutralColor }], now);
  const source = view.space && view.space > 0 ? spaceNames[view.space] : undefined;
  const label = view.space !== undefined && view.space < 0 ? "Skeleton rest frame" : source === "local_floor" ? "Local floor" : source ? source[0].toUpperCase() + source.slice(1) : "Source frame";
  setText(referenceFrame.options[0], label);
  referenceFrame.disabled = view.rest;
  const frameValue = preferBodyFrame && !view.rest ? "body" : "source";
  if (referenceFrame.value !== frameValue) referenceFrame.value = frameValue;
  const waitingForBody = live && view.missingReference;
  setAttribute(element("empty-state"), "hidden", view.poses.poses.length || view.body.active ? "" : null);
  text("workspace-title", view.mixedSpaces ? "Mixed reference spaces" : waitingForBody ? "Body reference unavailable" : live ? "No current poses" : busy ? "Connecting to operator…" : state.status === "Error" ? "Operator disconnected" : "Ready to connect");
  text("workspace-note", view.mixedSpaces ? "Choose the same reference space for the pose samples." : waitingForBody ? "Use the source frame until both live shoulder positions give a valid horizontal heading." : live ? "Select pose samples and start publication. Select the associated validity and tracking samples to see component quality." : "Connect to inspect the device’s tracking data.");
  const bodyQuality = [view.outdated.size ? "Rest revision pending" : "", view.confidence === undefined ? "" : `Body confidence ${(100 * view.confidence).toFixed(0)}%`].filter(Boolean).join(" · ");
  text("body-quality", bodyQuality);
  setAttribute(element("body-quality"), "hidden", bodyQuality ? null : "");
  subscriptionEditor?.update(now);
}

function mountCapabilities(session: Session) {
  mountedSession = session;
  const capabilities = session.capabilities!, container = element("subscriptions");
  container.replaceChildren();
  const groups = capabilities.groups.length;
  text("sample-summary", `${capabilities.descriptors.length} samples · ${groups} acquisition group${groups === 1 ? "" : "s"}`);
  subscriptionEditor = new SubscriptionEditor();
  subscriptionEditor.configure(connection!);
  container.append(subscriptionEditor);
}

const opener = element<HTMLButtonElement>("choose-operator");
const connectButton = element<HTMLButtonElement>("connect");
const dialog = element<HTMLDialogElement>("operator-picker");
const chooser = mountOperatorChooser(dialog, opener, () => {
  target.setCustomValidity("");
  recording = undefined;
  profiler.resetConnectionMetrics();
  if (current.status === "Error") current = initialState();
});
function activateConnection() {
  if (
    connection &&
    ["Connecting", "Connected"].includes(connection.state.status)
  ) {
    connection.close();
    connection = null;
    return;
  }
  let address: string;
  try { address = operatorOrigin(target.value); }
  catch (error) {
    chooser.open();
    target.setCustomValidity((error as Error).message);
    target.reportValidity();
    return;
  }
  target.value = address;
  chooser.pin();
  chooser.close(connectButton);
  connection?.close();
  recording = import.meta.env.DEV ? new Recorder() : undefined;
  let saved = false;
  const next = new Connection((state) => {
    if (connection !== next) return;
    if (state.status === "Connected" && !saved) {
      saved = true;
      chooser.remember(address);
    }
    current = state.status === "Error" ? { ...state, detail: `${address} — ${state.detail}` } : state;
  }, recording);
  next.setDeliverySettings(deliverySettings);
  connection = next;
  opener.disabled = true;
  void next.connect(address, () => {
    if (connection === next) {
      saved = true;
      chooser.remember(address);
    }
  });
}
connectButton.onclick = activateConnection;
dialog.querySelector("form")!.onsubmit = event => { event.preventDefault(); activateConnection(); };
document.addEventListener("visibilitychange", () => {
  if (document.hidden) groupMetrics.pauseMissObservation();
  connection?.visibilityChanged(performance.now(), !document.hidden);
});
window.addEventListener("pagehide", () => { cancelAnimationFrame(frame); chooser.dispose(); connection?.close(); performancePanel.dispose(); });

for (const id of ["view-angle", "view-zoom"]) element(id).oninput = () => {
  spatial?.setView(element<HTMLSelectElement>("view-angle").value, Number(element<HTMLInputElement>("view-zoom").value));
};

element("continuous-render").onchange = () => {
  const continuous = element<HTMLInputElement>("continuous-render").checked;
  spatial?.setContinuousRendering(continuous);
};

const maxMissInput = element<HTMLInputElement>("max-miss-percent");
const fixedLeadInput = element<HTMLInputElement>("fixed-lead-ms");

maxMissInput.oninput = () => {
  if (!maxMissInput.validity.valid) return;
  deliverySettings = { ...deliverySettings, maxMissPercent: maxMissInput.valueAsNumber };
  connection?.setDeliverySettings(deliverySettings);
};
fixedLeadInput.oninput = () => {
  if (!fixedLeadInput.validity.valid) return;
  deliverySettings = { ...deliverySettings, fixedLeadMs: fixedLeadInput.value === "" ? undefined : fixedLeadInput.valueAsNumber };
  connection?.setDeliverySettings(deliverySettings);
};

element<HTMLInputElement>("render-to-photon").oninput = () => {
  const input = element<HTMLInputElement>("render-to-photon"), value = input.valueAsNumber;
  if (!input.validity.valid || !Number.isFinite(value)) return;
  renderToPhotonMs = value;
};

referenceFrame.onchange = () => {
  preferBodyFrame = referenceFrame.value === "body";
  spatial?.reframe();
};
element("skeleton-view").onchange = () => spatial?.reframe();
element("show-body-mesh").onchange = () => spatial?.showBodyMesh(element<HTMLInputElement>("show-body-mesh").checked);
element("show-joints").onchange = () => spatial?.showJoints(element<HTMLInputElement>("show-joints").checked);
if (import.meta.hot) import.meta.hot.dispose(() => { cancelAnimationFrame(frame); chooser.dispose(); connection?.close(); spatial?.dispose(); performancePanel.dispose(); });
