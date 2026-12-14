import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowUpFromLine,
  MonitorSmartphone,
  RefreshCw,
  Check,
  KeyRound,
  Copy,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from "@/components/ui/dialog";
import { settingsApi } from "@/lib/api/settings";
import { toast } from "@/lib/toast";
import { USAGE_TIME_ZONE } from "@/lib/usageRange";
import { cn } from "@/lib/utils";

type Status = {
  mode: "off" | "personal" | "upload";
  paired: boolean;
  memory: boolean;
  lastAt: number;
  message: string;
};
type Setup =
  | { mode: "off" }
  | {
      mode: "personal";
      token: string;
      memory: boolean;
      passphrase: string;
      recoveryCode?: string;
      migrate: boolean;
    }
  | { mode: "upload"; token: string };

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
  const [memory, setMemory] = useState(false);
  const [migrate, setMigrate] = useState(false);
  const [recovery, setRecovery] = useState<"none" | "export" | "import">(
    "none",
  );
  const [error, setError] = useState("");
  const refresh = () =>
    client.invalidateQueries({ queryKey: ["multi-device-usage"] });
  const setup = async () => {
    setRecovery("none");
    setError("");
    try {
      const v = await invoke<Status>("device_sync_status");
      setStatus(v);
      setMode(v.mode === "upload" ? "upload" : "personal");
      setMemory(v.mode === "personal" ? v.memory : v.paired);
      setMigrate(v.paired && v.mode !== "personal");
      setOpen(true);
    } catch (e) {
      toast.error(String(e));
    }
  };
  const copyRecovery = async () => {
    setBusy(true);
    setError("");
    try {
      await invoke("copy_device_recovery_code");
      setRecovery("none");
      toast.success("恢复码已复制，请粘贴到 1Password 的安全笔记里");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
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
            : input?.mode === "personal" && input.recoveryCode
              ? "恢复码已验证，已接入个人设备同步"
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
    status &&
    !status.paired &&
    status.mode !== "personal" &&
    recovery !== "import";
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
                CC Switch 运行时每 30 秒检查一次，只上传有变化的加密数据。
              </DialogDescription>
            </DialogHeader>
            <form
              className="flex min-h-0 flex-auto flex-col gap-4 overflow-y-auto px-6 pb-5 pt-1 text-body"
              onSubmit={(e) => {
                e.preventDefault();
                const form = new FormData(e.currentTarget);
                const token = String(form.get("token") ?? "");
                void apply(
                  mode === "personal"
                    ? {
                        mode,
                        token,
                        memory,
                        migrate,
                        passphrase: String(form.get("passphrase") ?? ""),
                        ...(recovery === "import"
                          ? { recoveryCode: String(form.get("recoveryCode")) }
                          : {}),
                      }
                    : { mode, token },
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
                  onClick={() => {
                    setMode("upload");
                    setRecovery("none");
                    setError("");
                  }}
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
              <div className="rounded-control bg-subtle p-3 space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <strong>GitHub · 私有仓库</strong>
                  <button
                    type="button"
                    className="underline text-caption text-fg-2"
                    onClick={() =>
                      void settingsApi.openExternal(
                        "https://github.com/settings/personal-access-tokens/new?name=" +
                          encodeURIComponent(
                            mode === "personal"
                              ? "CC Switch Multi personal"
                              : "CC Switch Multi upload only",
                          ) +
                          "&contents=write",
                      )
                    }
                  >
                    创建细粒度令牌 ↗
                  </button>
                </div>
                {mode === "personal" ? (
                  <>
                    <p>
                      <b>cc-switch-private</b>　个人用量与记忆摘要
                    </p>
                    <p>
                      <b>cc-switch-usage-win2</b>　接收第三台用量
                    </p>
                  </>
                ) : (
                  <>
                    <p>
                      <b>cc-switch-usage-win2</b>　仅发送本机用量
                    </p>
                    <p className="text-caption text-fg-2">
                      只给本机令牌选这个仓库。先在个人设备上开启汇总。此模式会暂停本机的
                      WebDAV 配置同步。
                    </p>
                  </>
                )}
              </div>
              <label className="flex flex-col gap-2">
                <span>细粒度令牌 · Contents 读写</span>
                <input
                  key={mode}
                  name="token"
                  type="password"
                  autoComplete="new-password"
                  className={field}
                  required={mode !== "personal" || status.mode !== "personal"}
                  aria-label="GitHub 细粒度令牌"
                  placeholder={
                    mode === "personal" && status.mode === "personal"
                      ? "已保存，留空继续使用"
                      : "只保存在这台电脑上"
                  }
                />
                <span className="text-caption text-fg-2">
                  选择 Only select repositories，仅勾选上方
                  {mode === "personal" ? "两个仓库" : "一个仓库"}。无需授权公开
                  Fork。
                </span>
              </label>
              {mode === "personal" ? (
                <>
                  {status.mode !== "upload" && (
                    <section className="space-y-2 rounded-control border border-border p-3">
                      <div className="flex items-center justify-between gap-2">
                        <span className="flex items-center gap-2 font-semibold">
                          <KeyRound size={15} />
                          换机恢复
                        </span>
                        <Button
                          type="button"
                          size="regular"
                          variant="neutral"
                          disabled={busy}
                          onClick={() => {
                            setError("");
                            setRecovery(
                              recovery !== "none"
                                ? "none"
                                : status.mode === "personal"
                                  ? "export"
                                  : "import",
                            );
                          }}
                        >
                          {recovery !== "none"
                            ? "取消" + (recovery === "import" ? "导入" : "导出")
                            : status.mode === "personal"
                              ? "导出恢复码"
                              : "导入恢复码"}
                        </Button>
                      </div>
                      {recovery === "export" ? (
                        <>
                          <p className="text-caption text-fg-2">
                            恢复码可解密个人用量和记忆摘要。请存入
                            1Password，别发给他人。码中不含 GitHub 令牌。
                          </p>
                          <Button
                            type="button"
                            size="regular"
                            variant="solid"
                            disabled={busy}
                            onClick={() => void copyRecovery()}
                          >
                            <Copy size={14} /> 复制恢复码
                          </Button>
                        </>
                      ) : recovery === "import" ? (
                        <label className="flex flex-col gap-2">
                          <span>原设备的恢复码</span>
                          <input
                            className={field}
                            name="recoveryCode"
                            type="password"
                            autoComplete="off"
                            spellCheck={false}
                            required
                            aria-label="原设备的恢复码"
                            placeholder="CCM1-…"
                          />
                          <span className="text-caption text-fg-2">
                            使用同一 GitHub
                            账号的令牌。更换同系统电脑时，请先停止旧机同步。仅恢复已同步的汇总和密钥，不含聊天原文。
                          </span>
                        </label>
                      ) : (
                        <p className="text-caption text-fg-2">
                          {status.mode === "personal"
                            ? "换机前保存恢复码。GitHub 令牌可重新创建。"
                            : "已有恢复码时，可直接使用原配对密钥。"}
                        </p>
                      )}
                    </section>
                  )}
                  {status.paired && recovery !== "import" && (
                    <p className="text-caption text-fg-2">
                      使用原有个人配对密钥，无需重新填写口令。
                    </p>
                  )}
                  {needsPassphrase && (
                    <label className="flex flex-col gap-1">
                      <span>个人 Windows 和 Mac 填写相同的配对口令</span>
                      <input
                        className={field}
                        name="passphrase"
                        type="password"
                        autoComplete="new-password"
                        required
                        minLength={12}
                        placeholder="至少 12 个字符，用于两端加密"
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
                </>
              ) : (
                <p className="text-caption text-fg-2">
                  发送按小时、应用和模型汇总的请求数、Token、费用、速度和首字耗时。不发送对话、逐条请求、配置或记忆。
                </p>
              )}
              {status.mode !== "off" && (
                <div className="flex items-center justify-between gap-3 text-caption text-fg-2">
                  <span>
                    {status.mode === "upload" ? "仅上传用量" : "汇总设备"} ·{" "}
                    {status.lastAt
                      ? new Date(status.lastAt * 1000).toLocaleString(
                          undefined,
                          { timeZone: USAGE_TIME_ZONE },
                        )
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
                  disabled={busy}
                >
                  {busy
                    ? "正在连接…"
                    : mode === "personal"
                      ? recovery === "import"
                        ? "验证并导入"
                        : "开启汇总"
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
