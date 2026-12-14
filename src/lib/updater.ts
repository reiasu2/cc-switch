import { getVersion } from "@tauri-apps/api/app";
import { z } from "zod";

export type UpdateChannel = "stable" | "beta";

export interface UpdateInfo {
  currentVersion: string;
  availableVersion: string;
  notes?: string;
  pubDate?: string;
}

/** 自动更新在后台下好、等用户确认安装的版本（后端 `app_update::ReadyUpdate`）。 */
export interface ReadyUpdate {
  version: string;
  notes?: string | null;
}

/** 后端 `app_update::AutoUpdateStatus`。 */
export interface AutoUpdateStatus {
  /** 这台机器能不能自动安装（便携版、Linux 非 AppImage 不行） */
  supported: boolean;
  /** 自动下载开关是否打开 */
  enabled: boolean;
  downloading: boolean;
  ready: ReadyUpdate | null;
  /** 有应用在用路由服务：重启会切断进行中的请求 */
  routingInUse: boolean;
}

/** 待安装版本变了的事件，载荷是 {@link ReadyUpdate}；null 表示下好的版本被撤回 */
export const UPDATE_READY_EVENT = "app-update-ready";

export interface CheckOptions {
  timeout?: number;
  channel?: UpdateChannel;
}

export async function getCurrentVersion(): Promise<string> {
  try {
    return await getVersion();
  } catch {
    return "";
  }
}

export async function checkForUpdate(
  opts: CheckOptions = {},
): Promise<
  { status: "up-to-date" } | { status: "available"; info: UpdateInfo }
> {
  const currentVersion = await getVersion();
  const response = await fetch(
    "https://api.github.com/repos/reiasu2/cc-switch/releases/latest",
    {
      credentials: "omit",
      cache: "no-store",
      signal: AbortSignal.timeout(opts.timeout ?? 30000),
    },
  );
  if (response.status === 404) return { status: "up-to-date" };
  if (!response.ok) throw new Error("GitHub Releases HTTP " + response.status);
  const release = z
    .object({
      tag_name: z.string().regex(/^multi-v\d+\.\d+\.\d+$/),
      published_at: z.string(),
    })
    .parse(await response.json());
  const availableVersion = release.tag_name.slice("multi-v".length);
  const current = currentVersion.split(".").map(Number);
  const next = availableVersion.split(".").map(Number);
  const i = next.findIndex((n, j) => n !== current[j]);
  if (i < 0 || next[i] < current[i]) return { status: "up-to-date" };
  return {
    status: "available",
    info: {
      currentVersion,
      availableVersion,
      pubDate: release.published_at,
      notes:
        "CC Switch Multi 新版已构建。打开发布页下载对应系统的安装包，确认后更新。",
    },
  };
}
