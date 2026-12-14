import { describe, expect, it } from "vitest";
import { resolveUsageRange } from "@/lib/usageRange";

describe("usage ranges in Beijing time", () => {
  it.each([
    ["today", "2026-03-08T15:59:59Z", "2026-03-08"],
    ["today", "2026-03-08T16:00:00Z", "2026-03-09"],
    ["7d", "2026-03-09T00:30:00+08:00", "2026-03-03"],
    ["14d", "2026-03-09T00:30:00+08:00", "2026-02-24"],
    ["7d", "2026-11-02T23:30:00+08:00", "2026-10-27"],
    ["30d", "2026-11-02T23:30:00+08:00", "2026-10-04"],
    ["7d", "2026-09-06T12:00:00+08:00", "2026-08-31"],
  ] as const)(
    "starts %s at Beijing midnight for %s",
    (preset, now, firstDay) => {
      const range = resolveUsageRange({ preset }, Date.parse(now));
      expect(range.startDate).toBe(
        Date.parse(firstDay + "T00:00:00+08:00") / 1000,
      );
      expect(range.endDate).toBe(Date.parse(now) / 1000);
    },
  );

  it("keeps 1d as an elapsed 24-hour window", () => {
    const now = Date.parse("2026-03-09T00:30:00+08:00");
    const { startDate, endDate } = resolveUsageRange({ preset: "1d" }, now);
    expect(endDate - startDate).toBe(24 * 60 * 60);
  });
});
