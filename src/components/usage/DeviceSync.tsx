import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowUpFromLine,
  MonitorSmartphone,
  RefreshCw,
  Check,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from "@/components/ui/dialog";
import { toast } from "@/lib/toast";
import { cn } from "@/lib/utils";

type Status = {
  mode: "off" | "personal" | "upload";
  paired: boolean;
  configured: boolean;
  reuse: boolean;
  memory: boolean;
  lastAt: number;
  message: string;
};
type Setup =
  | { mode: "off" }
  | { mode: "personal"; memory: boolean; passphrase: string; migrate: boolean }
  | { mode: "upload"; reuse: boolean; username: string; password: string };

export function DeviceSync({
  checked,
  onConfigured,
}: {
  checked?: string;
  onConfigured: () => void;
}) {
  const client = useQueryClient();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<Status>();
  const [mode, setMode] = useState<"personal" | "upload">("personal");
  const [reuse, setReuse] = useState(false);
  const [memory, setMemory] = useState(false);
  const [migrate, setMigrate] = useState(false);
  const [error, setError] = useState("");
  const refresh = () =>
    client.invalidateQueries({ queryKey: ["multi-device-usage"] });
  const setup = async () => {
    setError("");
    try {
      const v = await invoke<Status>("device_sync_status");
      setStatus(v);
      setMode(
        v.mode === "upload" || (v.mode === "off" && !v.configured && !v.paired)
          ? "upload"
          : "personal",
      );
      setMemory(v.mode === "personal" ? v.memory : v.paired);
      setMigrate(v.paired && v.mode !== "personal");
      setReuse(v.configured && (v.mode === "upload" ? v.reuse : true));
      setOpen(true);
    } catch (e) {
      toast.error(String(e));
    }
  };
  const apply = async (input?: Setup) => {
    setBusy(true);
    setError("");
    try {
      if (input) await invoke("configure_device_sync", { input });
      else await invoke("sync_device_usage");
      if (input) onConfigured();
      setOpen(false);
      toast.success(
        input?.mode === "off"
          ? "本机已停止多设备同步"
          : input?.mode === "upload"
            ? "已上传本机用量"
            : "设备同步完成",
      );
    } catch (e) {
      if (open) setError(String(e));
      else toast.error(String(e));
    } finally {
      await refresh();
      setBusy(false);
    }
  };
  const field =
    "h-9 w-full rounded-control border border-border-strong bg-background px-3 text-body text-fg-1";
  const button =
    "flex flex-1 flex-col items-start gap-1 rounded-control border p-3 text-left";
  const needsPassphrase =
    status && !status.paired && status.mode !== "personal";
  return (
    <>
      {checked && (
        <Button
          variant="neutral"
          size="regular"
          title="立即同步所有设备"
          disabled={busy}
          onClick={() => void apply()}
        >
          <RefreshCw className={cn("h-3.5 w-3.5", busy && "animate-spin")} />
          {busy ? "同步中" : checked}
        </Button>
      )}
      <Button
        size="regular"
        variant="neutral"
        onClick={() => void setup()}
        disabled={busy}
      >
        <MonitorSmartphone className="h-4 w-4" />
        设备同步
      </Button>
      <Dialog
        open={open}
        onOpenChange={(v) => {
          if (!busy) setOpen(v);
        }}
      >
        {status && (
          <DialogContent className="max-w-[530px] max-h-[90vh] overflow-y-auto">
            <DialogHeader>
              <DialogTitle>设备同步</DialogTitle>
              <DialogDescription>
                CC Switch 运行时每 5 分钟同步一次。每台电脑单独选择用途。
              </DialogDescription>
            </DialogHeader>
            <form
              className="flex min-h-0 flex-auto flex-col gap-4 overflow-y-auto px-6 pb-5 pt-1 text-body"
              onSubmit={(e) => {
                e.preventDefault();
                const form = new FormData(e.currentTarget);
                void apply(
                  mode === "personal"
                    ? {
                        mode,
                        memory,
                        migrate,
                        passphrase: String(form.get("passphrase") ?? ""),
                      }
                    : {
                        mode,
                        reuse,
                        username: String(form.get("username") ?? ""),
                        password: String(form.get("password") ?? ""),
                      },
                );
              }}
            >
              <div className="flex gap-2" role="group" aria-label="本机用途">
                <button
                  type="button"
                  aria-pressed={mode === "personal"}
                  className={cn(
                    button,
                    mode === "personal"
                      ? "border-fg-1 bg-subtle"
                      : "border-border",
                  )}
                  onClick={() => setMode("personal")}
                >
                  <span className="flex items-center gap-2 font-semibold">
                    <MonitorSmartphone size={16} />
                    汇总设备{mode === "personal" && <Check size={14} />}
                  </span>
                  <span className="text-caption text-fg-2">
                    个人 Windows 和 Mac
                  </span>
                </button>
                <button
                  type="button"
                  aria-pressed={mode === "upload"}
                  className={cn(
                    button,
                    mode === "upload"
                      ? "border-fg-1 bg-subtle"
                      : "border-border",
                  )}
                  onClick={() => setMode("upload")}
                >
                  <span className="flex items-center gap-2 font-semibold">
                    <ArrowUpFromLine size={16} />
                    仅上传用量{mode === "upload" && <Check size={14} />}
                  </span>
                  <span className="text-caption text-fg-2">
                    额外的 Windows 电脑
                  </span>
                </button>
              </div>
              {mode === "personal" ? (
                <>
                  <p>
                    {status.configured
                      ? "使用 CC Switch 已连接的坚果云。"
                      : "请先在 CC Switch 的数据设置里连接坚果云。"}
                    {status.paired ? "已找到原配对，无需重新填写口令。" : ""}
                  </p>
                  {needsPassphrase && (
                    <label className="space-y-2">
                      <span>两台个人设备使用相同的配对口令</span>
                      <input
                        className={field}
                        name="passphrase"
                        type="password"
                        autoComplete="new-password"
                        required
                        minLength={12}
                        placeholder="至少 12 个字符，仅用于个人设备间加密"
                      />
                    </label>
                  )}
                  <label className="flex gap-2">
                    <input
                      type="checkbox"
                      checked={memory}
                      onChange={(e) => setMemory(e.target.checked)}
                    />
                    仅在个人 Windows 和 Mac 之间同步 Codex 记忆摘要
                  </label>
                  {status.paired && (
                    <label className="flex gap-2">
                      <input
                        type="checkbox"
                        checked={migrate}
                        onChange={(e) => setMigrate(e.target.checked)}
                      />
                      连接成功后停用旧 CodexBridge 和它的登录项
                    </label>
                  )}
                  <p className="rounded-control bg-subtle p-3 text-caption text-fg-2">
                    首次连接后，另一台电脑就能向 CodexUsage-Win2
                    上传加密统计。该目录只用于接收用量。
                  </p>
                </>
              ) : (
                <>
                  <p>
                    只发送本机按小时、应用和模型汇总的请求数、Token、费用、速度和首字耗时。只接收加密公钥，不下载其他设备用量、配置或记忆。
                  </p>
                  <div className="flex justify-between rounded-control bg-subtle p-3">
                    <span>坚果云目录</span>
                    <strong>CodexUsage-Win2</strong>
                  </div>
                  {status.configured && (
                    <label className="flex gap-2">
                      <input
                        type="checkbox"
                        checked={reuse}
                        onChange={(e) => setReuse(e.target.checked)}
                      />
                      使用 CC Switch 已有的坚果云连接
                    </label>
                  )}
                  {!reuse && (
                    <>
                      <input
                        className={field}
                        aria-label="坚果云账号"
                        name="username"
                        placeholder="坚果云账号"
                        autoComplete="off"
                        required
                      />
                      <input
                        className={field}
                        aria-label="坚果云应用密码"
                        name="password"
                        type="password"
                        placeholder="坚果云应用密码"
                        autoComplete="new-password"
                        required
                      />
                    </>
                  )}
                  <p className="text-caption text-fg-2">
                    先在个人设备上开启汇总。本机的 WebDAV 配置同步会暂停。共用账号时，应用密码仍拥有该账号的访问权限。
                  </p>
                </>
              )}
              {status.mode !== "off" && (
                <div className="flex items-center justify-between gap-3 text-caption text-fg-2">
                  <span>
                    {status.mode === "upload" ? "仅上传用量" : "汇总设备"} ·{" "}
                    {status.lastAt
                      ? new Date(status.lastAt * 1000).toLocaleString()
                      : "已设置"}
                  </span>
                  <Button
                    type="button"
                    size="regular"
                    variant="quiet"
                    disabled={busy}
                    onClick={() => void apply()}
                  >
                    立即同步
                  </Button>
                </div>
              )}
              {(error || status.message) && (
                <p role="alert" className="text-destructive">
                  {error || status.message}
                </p>
              )}
              <div className="flex items-center justify-end gap-2">
                {status.mode !== "off" && (
                  <Button
                    type="button"
                    size="regular"
                    variant="quiet"
                    disabled={busy}
                    className="me-auto"
                    onClick={() => void apply({ mode: "off" })}
                  >
                    停止同步
                  </Button>
                )}
                <Button
                  type="button"
                  size="regular"
                  variant="neutral"
                  disabled={busy}
                  onClick={() => setOpen(false)}
                >
                  取消
                </Button>
                <Button
                  type="submit"
                  size="regular"
                  variant="solid"
                  disabled={busy || (mode === "personal" && !status.configured)}
                >
                  {busy
                    ? "正在连接…"
                    : mode === "personal"
                      ? "开启汇总"
                      : "同意并上传用量"}
                </Button>
              </div>
            </form>
          </DialogContent>
        )}
      </Dialog>
    </>
  );
}
