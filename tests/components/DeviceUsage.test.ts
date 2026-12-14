import { describe, expect, it } from "vitest";
import { combine, usageFile } from "../../src/components/usage/deviceUsage";

const now = Date.parse("2026-03-12T12:00:00+08:00");
const row = {
  d: "2026-03-12",
  h: "09",
  m: "model",
  a: "codex",
  i: 10,
  o: 40,
  r: 80,
  w: 10,
  n: 4,
  ok: 4,
  usd: 0.5,
  ft: [
    [1000, 1],
    [2000, 3],
  ],
  so: 300,
  sg: 2000,
};
const a = { id: "windows", at: 1, rows: [row] };
const b = {
  id: "windows2",
  at: 1,
  rows: [{ ...row, h: "10", n: 2, ok: 1, ft: [[5000, 1]], so: 500, sg: 6000 }],
};
const snapshot = {
  version: 1,
  local: "windows",
  checked: 1,
  notice: "",
  thirdNotice: "",
  devices: [a, b],
};
const file = usageFile.parse(snapshot);

describe("read-only device aggregation", () => {
  it("excludes the previous Beijing hour at midnight on every device", () => {
    const sample = usageFile.parse({
      ...snapshot,
      devices: [
        a,
        {
          ...b,
          rows: [
            { ...row, d: "2026-03-11", h: "23", n: 12 },
            { ...row, h: "00" },
          ],
        },
      ],
    });
    const total = combine(
      sample,
      "windows2",
      { preset: "today" },
      "codex",
      "",
      Date.parse("2026-03-11T16:00:00Z"),
    );
    expect(total.byApp[0].summary.totalRequests).toBe(row.n);
    expect(total.trend).toHaveLength(1);
    expect(total.trend[0].date).toBe("2026-03-11T16:00:00.000Z");
  });
  it("keeps cache denominators, speeds, medians and columns consistent", () => {
    const total = combine(file, "all", { preset: "today" }, "all", "", now);
    expect(total.byModel[0]).toMatchObject({
      requestCount: 6,
      totalTokens: 280,
      cacheableInputTokens: 200,
      cacheReadTokens: 160,
      speedOutputTokens: 800,
      speedGenerationMs: 8000,
      firstTokenMedianMs: 2000,
    });
    expect(total.byApp[0].summary.cacheHitRate).toBe(0.8);
    expect(total.byApp[0].summary.successRate).toBeCloseTo(83.333, 2);
    expect(
      total.trend.filter((t) => t.requestCount).map((t) => t.requestCount),
    ).toEqual([4, 2]);
    expect(
      combine(file, "windows2", { preset: "today" }, "codex", "model", now)
        .byModel[0].requestCount,
    ).toBe(2);
    expect(
      combine(file, "all", { preset: "today" }, "claude", "", now).byModel,
    ).toHaveLength(0);
  });
  it("does not duplicate devices, accept raw logs, or invent hourly rollups", () => {
    expect(usageFile.safeParse({ ...snapshot, devices: [a, a] }).success).toBe(
      false,
    );
    expect(
      usageFile.safeParse({
        ...snapshot,
        devices: [{ ...a, summary: "private" }],
      }).success,
    ).toBe(false);
    const daily = usageFile.parse({
      ...snapshot,
      devices: [
        {
          ...a,
          rows: [
            {
              ...row,
              h: undefined,
              ft: [
                [40, 1],
                [80, 1],
              ],
            },
          ],
        },
      ],
    });
    const total = combine(daily, "all", { preset: "today" }, "all", "", now);
    expect(total.partial).toBe(true);
    expect(total.trend).toHaveLength(0);
    expect(total.byModel[0].firstTokenMedianMs).toBe(60);
  });
});
