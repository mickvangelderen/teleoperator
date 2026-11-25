import "./sample-age-view.css";
import { setAttribute, setSelectableText } from "./dom";
import type { DeliveryHealth } from "./delivery-health";
import type { GroupMetric } from "./group-metrics";
import type { Capabilities } from "./protocol";
import { groupLabel } from "./group-name";
import { groupColor, mountGroupLegend, mountSparkline } from "./sparkline";
import type { MetricDisplay } from "./ui/metric-display";
import { formatMeasurement } from "./ui/format";
import { TwoSecondAverage } from "./statistics";

export function mountSampleAge(container: MetricDisplay) {
  const chart = mountSparkline(container, "age-chart", "How much time passed between obtaining the sample and using it to compute the frame.\nNo render-to-photon delay is added.\nEach frame contributes the age of its oldest used continuous sample, including frames that reuse a sample.\nThe headline and group values show 2 s averages.\nDelivery status is current. Delivery time and threshold show 2 s averages.");
  const delivery = document.createElement("strong"); delivery.id = "delivery-health-detail";
  chart.tooltip.prepend(delivery);
  const groups = mountGroupLegend(chart.tooltip, "ms");
  const sampleAverage = new TwoSecondAverage(), deliveryAverage = new TwoSecondAverage(), thresholdAverage = new TwoSecondAverage();
  return {
    reset() { chart.reset(); sampleAverage.reset(); deliveryAverage.reset(); thresholdAverage.reset(); },
    update(metrics: GroupMetric[], health: DeliveryHealth, capabilities?: Capabilities) {
      const { worst, atMs: now } = health;
      // Preserve transport health for existing consumers; its threshold applies
      // to first delivery, never to acquisition-to-frame sample age.
      setAttribute(container, "data-status", health.status);
      const continuous = metrics.filter(group => group.continuous);
      const available = continuous.flatMap(group => group.age === undefined ? [] : [group.age]);
      container.update(sampleAverage.update(available.length ? Math.max(...available) : undefined, now));
      const delivered = deliveryAverage.update(worst?.deliveryMs, now);
      const threshold = thresholdAverage.update(worst?.thresholdMs, now);
      setSelectableText(delivery, `Delivery: ${health.status === "Stalled" ? "no new samples" : health.status.toLowerCase()} · ${formatMeasurement(delivered, "ms", 1)} · late above ${formatMeasurement(threshold, "ms", 1)}`);
      groups(continuous.map(group => ({ group: group.group, label: groupLabel(capabilities, group.group), value: group.averageAge })));
      chart.update(continuous.map(group => ({ key: group.key, value: group.age, color: groupColor(group.group), peak: true, className: "sample-age-line" })), now);
    },
  };
}
