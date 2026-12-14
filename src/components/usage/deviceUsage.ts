import { invoke } from "@tauri-apps/api/core";
import { z } from "zod";
import { resolveUsageRange, usageDayStart } from "@/lib/usageRange";
import type {
  DailyStats,
  ModelStats,
  UsageRangeSelection,
  UsageSummary,
  UsageSummaryByApp,
} from "@/types/usage";

const count = z.number().int().nonnegative();
const histogram = z.array(z.tuple([count, count.positive()])).default([]);
const row = z
  .object({
    d: z.iso.date(),
    h: z
      .string()
      .regex(/^([01]\d|2[0-3])$/)
      .optional(),
    a: z.string().min(1).max(64),
    m: z.string().min(1).max(256),
    n: count,
    ok: count,
    i: count,
    o: count,
    r: count,
    w: count,
    usd: z.number().nonnegative(),
    so: count.default(0),
    sg: count.default(0),
    eo: count.default(0),
    eg: count.default(0),
    ft: histogram,
    ef: histogram,
  })
  .strict();
const deviceId = z.enum(["windows", "mac", "windows2"]);
export const selection = z.enum(["all", ...deviceId.options]);
export type Selection = z.infer<typeof selection>;
export const labels = {
  all: "全部设备",
  windows: "Windows",
  mac: "Mac",
  windows2: "Windows 2",
};
export const usageFile = z
  .object({
    version: z.literal(1),
    local: z.enum(["windows", "mac"]),
    checked: count,
    notice: z.string(),
    thirdNotice: z.string(),
    devices: z
      .array(z.object({ id: deviceId, at: count, rows: z.array(row) }).strict())
      .min(1)
      .max(3),
  })
  .strict()
  .refine(
    (f) =>
      new Set(f.devices.map((d) => d.id)).size === f.devices.length &&
      f.devices.some((d) => d.id === f.local),
  );
export type UsageFile = z.infer<typeof usageFile>;
type Row = z.infer<typeof row>;

export async function readDevices() {
  const data = await invoke<string | null>("get_device_usage");
  return data == null ? null : usageFile.parse(JSON.parse(data));
}

function summary(rows: Row[]): UsageSummary {
  let n = 0,
    ok = 0,
    i = 0,
    o = 0,
    r = 0,
    w = 0,
    cost = 0;
  for (const x of rows) {
    n += x.n;
    ok += x.ok;
    i += x.i;
    o += x.o;
    r += x.r;
    w += x.w;
    cost += x.usd;
  }
  const input = i + w + r;
  return {
    totalRequests: n,
    totalCost: cost.toFixed(8),
    totalInputTokens: i,
    totalOutputTokens: o,
    totalCacheCreationTokens: w,
    totalCacheReadTokens: r,
    successRate: n ? (100 * ok) / n : 0,
    realTotalTokens: input + o,
    cacheHitRate: input ? r / input : 0,
  };
}

// Merge frequency counts, never average medians from different devices.
function median(rows: Row[], key: "ft" | "ef") {
  const bins = new Map<number, number>();
  let total = 0;
  for (const r of rows)
    for (const [ms, n] of r[key]) {
      bins.set(ms, (bins.get(ms) ?? 0) + n);
      total += n;
    }
  if (!total) return null;
  let pos = 0,
    lo = 0;
  for (const [ms, n] of [...bins].sort(([x], [y]) => x - y)) {
    if (pos * 2 < total) lo = ms;
    pos += n;
    if (pos * 2 > total) return Math.floor((lo + ms) / 2);
  }
  return null;
}

function stats(model: string, rows: Row[]): ModelStats {
  const s = summary(rows);
  let so = 0,
    sg = 0,
    eo = 0,
    eg = 0;
  for (const r of rows) {
    so += r.so;
    sg += r.sg;
    eo += r.eo;
    eg += r.eg;
  }
  return {
    model,
    requestCount: s.totalRequests,
    totalTokens: s.realTotalTokens,
    totalCost: s.totalCost,
    avgCostPerRequest: s.totalRequests
      ? (Number(s.totalCost) / s.totalRequests).toFixed(8)
      : "0",
    successRate: s.successRate,
    cacheReadTokens: s.totalCacheReadTokens,
    cacheableInputTokens: s.realTotalTokens - s.totalOutputTokens,
    speedOutputTokens: so,
    speedGenerationMs: sg,
    estSpeedOutputTokens: eo,
    estSpeedDurationMs: eg,
    firstTokenMedianMs: median(rows, "ft"),
    estFirstTokenMedianMs: median(rows, "ef"),
  };
}

function add<K>(groups: Map<K, Row[]>, key: K, r: Row) {
  const list = groups.get(key);
  if (list) list.push(r);
  else groups.set(key, [r]);
}

export function combine(
  file: UsageFile,
  scope: Selection,
  range: UsageRangeSelection,
  app: string,
  model: string,
  now: number,
) {
  const { startDate, endDate } = resolveUsageRange(range, now);
  const hourly = endDate - startDate <= 86400;
  const step = hourly ? 3600 : 86400;
  const floor = (sec: number) =>
    hourly ? Math.floor(sec / step) * step : usageDayStart(sec);
  const groups = new Map<string, Row[]>(),
    apps = new Map<string, Row[]>(),
    slots = new Map<number, Row[]>();
  const devices: ModelStats[] = [];
  const models = new Set<string>();
  let partial = false,
    first = Infinity;
  for (const d of file.devices) {
    if (scope !== "all" && scope !== d.id) continue;
    const selected: Row[] = [];
    for (const x of d.rows) {
      if (app !== "all" && app !== x.a) continue;
      const sec = Date.parse(x.d + "T" + (x.h ?? "00") + ":00:00+08:00") / 1000;
      if (
        sec > endDate ||
        sec + (x.h === undefined ? 86400 : 3600) <= startDate
      )
        continue;
      models.add(x.m);
      if (model && model !== x.m) continue;
      selected.push(x);
      add(groups, x.m, x);
      add(apps, x.a, x);
      if (hourly && x.h === undefined) {
        partial = true;
        continue;
      }
      first = Math.min(first, floor(sec));
      add(slots, floor(sec), x);
    }
    devices.push(stats(labels[d.id], selected));
  }
  const byApp: UsageSummaryByApp[] = [...apps].map(([appType, rs]) => ({
    appType,
    summary: summary(rs),
  }));
  const trend: DailyStats[] = [];
  if (slots.size) {
    const start = range.preset === "all" ? first : floor(startDate);
    const end = floor(Math.min(endDate, Math.floor(now / 1000)));
    for (let t = start; t <= end; t += step) {
      const s = summary(slots.get(t) ?? []);
      trend.push({
        date: new Date(t * 1000).toISOString(),
        requestCount: s.totalRequests,
        totalTokens: s.realTotalTokens,
        ...s,
      });
    }
  }
  return {
    byApp,
    trend,
    partial,
    devices,
    models: [...models].sort(),
    byModel: [...groups].map(([name, rs]) => stats(name, rs)),
  };
}
