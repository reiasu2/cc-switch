import type { UsageRangePreset, UsageRangeSelection } from "@/types/usage";

const DAY_SECONDS = 24 * 60 * 60;

export interface ResolvedUsageRange {
  startDate: number;
  endDate: number;
}

export const USAGE_TIME_ZONE = "Asia/Shanghai";
export const USAGE_OFFSET_SECONDS = 8 * 60 * 60;

// 同步快照固定使用北京时间，所有设备按相同的自然日筛选。
export function usageDayStart(seconds: number): number {
  return (
    Math.floor((seconds + USAGE_OFFSET_SECONDS) / DAY_SECONDS) * DAY_SECONDS -
    USAGE_OFFSET_SECONDS
  );
}

// 仅用于日历运算。偏移后的年月日和时分秒通过 UTC 方法读写。
export function usageClock(ms: number): Date {
  return new Date(ms + USAGE_OFFSET_SECONDS * 1000);
}

export function resolveUsageRange(
  selection: UsageRangeSelection,
  nowMs: number = Date.now(),
): ResolvedUsageRange {
  const endDate = Math.floor(nowMs / 1000);

  switch (selection.preset) {
    case "today":
      return {
        startDate: usageDayStart(endDate),
        endDate,
      };
    case "1d":
      return {
        startDate: endDate - DAY_SECONDS,
        endDate,
      };
    case "7d":
    case "14d":
    case "30d": {
      const days =
        selection.preset === "7d" ? 7 : selection.preset === "14d" ? 14 : 30;
      return {
        startDate: usageDayStart(endDate) - (days - 1) * DAY_SECONDS,
        endDate,
      };
    }
    // 全部：从最早的记录算起，汇总和明细表按全量统计
    case "all":
      return { startDate: 0, endDate };
    case "custom": {
      const startDate = selection.customStartDate ?? endDate - DAY_SECONDS;
      const customEndDate = selection.liveEndTime
        ? endDate
        : (selection.customEndDate ?? endDate);
      return {
        startDate,
        endDate: customEndDate,
      };
    }
  }
}

export function getUsageRangePresetLabel(
  preset: UsageRangePreset,
  t: (key: string, options?: { defaultValue?: string }) => string,
): string {
  switch (preset) {
    case "today":
      return t("usage.presetToday", { defaultValue: "当天" });
    case "1d":
      return t("usage.preset1d", { defaultValue: "1d" });
    case "7d":
      return t("usage.preset7d", { defaultValue: "7d" });
    case "14d":
      return t("usage.preset14d", { defaultValue: "14d" });
    case "30d":
      return t("usage.preset30d", { defaultValue: "30d" });
    case "all":
      return t("usage.presetAll", { defaultValue: "全部" });
    case "custom":
      return t("usage.customRange", { defaultValue: "日历筛选" });
  }
}
