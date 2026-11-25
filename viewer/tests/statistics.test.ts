import { test } from "node:test";
import assert from "node:assert/strict";
import { DashboardAverage, Latest, RollingRate } from "../src/statistics";

test("rolling rate sums values over an exact second and survives bursts", () => {
  const rate = new RollingRate();
  rate.add(0, 1000); rate.add(200, 2000); rate.add(999, 3000);
  assert.equal(rate.rate(999), 6000);
  assert.equal(rate.rate(1000), 5000);
  assert.equal(rate.rate(1200), 3000);
  assert.equal(rate.rate(1999), 0);
  for (let i = 0; i < 2000; i++) rate.add(2000 + i, 10);
  assert.equal(rate.rate(3999), 10000);
  assert.equal(rate.rate(4999), 0);
});

test("rolling rate counts events, expires during silence, and clears accumulated state", () => {
  const rate = new RollingRate();
  assert.equal(rate.rate(0), 0);
  rate.add(100); rate.add(120);
  assert.equal(rate.rate(120), 2);
  assert.equal(rate.rate(1100), 1);
  rate.clear();
  assert.equal(rate.rate(1100), 0);
  rate.add(1200);
  assert.equal(rate.rate(2199), 1);
  assert.equal(rate.rate(2200), 0);
});

test("a slow consumer holds exactly the latest value", () => {
  const consumer = new Latest<number>();
  for (let i = 0; i < 100; i++) consumer.put(i);
  assert.equal(consumer.coalesced, 99); assert.equal(consumer.take(), 99);
  assert.equal(consumer.take(), null); assert.equal(consumer.consumed, 1);
});

test("five-second average includes spikes and expires old measurements", () => {
  const average = new DashboardAverage();
  assert.equal(average.update(10, 10), 10);
  assert.equal(average.update(20, 120), 15);
  assert.equal(average.update(1000, 1200), 1030 / 3);
  assert.equal(average.update(30, 5030), 350);
  assert.equal(average.update(40, 10_040), 40);
});

test("missing values and resets clear the average history", () => {
  const average = new DashboardAverage();
  assert.equal(average.update(60, 100), 60);
  assert.equal(average.update(undefined, 200), undefined);
  assert.equal(average.update(30, 340), 30);
  average.reset();
  assert.equal(average.update(10, 410), 10);
});

test("arrival rate average smooths short bursts, follows sustained changes and falls to zero", () => {
  const average = new DashboardAverage();
  for (let now = 0; now < 5000; now += 10) assert.equal(average.update(60, now), 60);
  for (let now = 5000; now < 5200; now += 10) average.update(600, now);
  assert.equal(average.update(30, 5200), (479 * 60 + 20 * 600 + 30) / 500);
  for (let now = 5210; now < 10_200; now += 10) average.update(30, now);
  assert.equal(average.update(30, 10_200), 30);
  for (let now = 10_210; now < 15_210; now += 10) average.update(0, now);
  assert.equal(average.update(0, 15_210), 0);
});

test("average history expires at exactly five seconds", () => {
  const average = new DashboardAverage();
  average.update(60, 0);
  assert.equal(average.update(30, 4999), 45);
  assert.equal(average.update(30, 5000), 30);
});
