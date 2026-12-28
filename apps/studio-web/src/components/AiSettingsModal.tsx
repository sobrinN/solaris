import { useEffect, useRef, useState, type SyntheticEvent } from "react";
import {
  Check,
  Copy,
  Cpu,
  KeyRound,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import type {
  AgentStatusResponse,
  ModelAdvisorResponse,
  ModelCandidate,
  SolarisEngineClient,
} from "@solaris/engine-client";
import {
  deleteDesktopOpenRouterKey,
  isDesktopTauri,
  saveDesktopOpenRouterKey,
} from "../lib/engineBridge";
import { formatCopyActionAriaLabel } from "../lib/studioAccessibility";
import { isOmniModalModel } from "../lib/modelCapabilities";
import {
  SolarDialog,
  SolarDialogBody,
  SolarDialogFooter,
  SolarDialogHeader,
} from "./ui/SolarDialog";
import { SolarField } from "./ui/SolarField";
import { SolarInlineConfirm } from "./ui/SolarInlineConfirm";
import { SolarLiveRegion, useLiveAnnouncer } from "./ui/SolarLiveRegion";
import { SolarSection } from "./ui/SolarPane";
import { SolarSelect } from "./ui/SolarSelect";
import { SolarToggleButton, SolarToggleGroup } from "./ui/SolarToggleGroup";
import { useRemovalFocusHandoff } from "../lib/useRemovalFocusHandoff";

interface AiSettingsModalProps {
  open: boolean;
  client: SolarisEngineClient;
  agentStatus: AgentStatusResponse | null;
  modelAdvisor: ModelAdvisorResponse | null;
  selectedModelOverride: string;
  onSelectModelOverride: (modelId: string) => void;
  onAgentStatusChange: (status: AgentStatusResponse) => void;
  onRefreshModels: () => Promise<void>;
  onClose: () => void;
}

function isVisionFallbackModel(candidate: ModelCandidate): boolean {
  if (candidate.match_tier) {
    return candidate.match_tier === "smart_fallback";
  }
  const inputs = candidate.input_modalities ?? [];
  return (
    candidate.supports_tools &&
    inputs.includes("image") &&
    inputs.includes("text") &&
    !isOmniModalModel(candidate)
  );
}

export function AiSettingsModal({
  open,
  client,
  agentStatus,
  modelAdvisor,
  selectedModelOverride,
  onSelectModelOverride,
  onAgentStatusChange,
  onRefreshModels,
  onClose,
}: AiSettingsModalProps) {
  const [apiKeyInput, setApiKeyInput] = useState("");
  const [savingKey, setSavingKey] = useState(false);
  const [confirmClearKey, setConfirmClearKey] = useState(false);
  const [savingModel, setSavingModel] = useState(false);
  const [refreshingModels, setRefreshingModels] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [apiKeyError, setApiKeyError] = useState<string | null>(null);
  const [successMsg, setSuccessMsg] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const { announce } = useLiveAnnouncer();
  const apiKeyInputRef = useRef<HTMLInputElement | null>(null);
  const refreshModelsButtonRef = useRef<HTMLButtonElement | null>(null);
  const doneButtonRef = useRef<HTMLButtonElement | null>(null);
  const { scheduleFocusHandoff, cancelFocusHandoff } = useRemovalFocusHandoff();

  const desktopKeychain = isDesktopTauri();
  const mcpEndpoint = `${client.getBaseUrl()}${agentStatus?.mcp_http_path ?? "/mcp"}`;

  useEffect(() => {
    setConfirmClearKey(false);
    if (!open) {
      cancelFocusHandoff();
      return;
    }
    setErrorMsg(null);
    setApiKeyError(null);
    setSuccessMsg(null);
  }, [cancelFocusHandoff, open]);

  useEffect(() => {
    if (!agentStatus?.openrouter_configured) {
      setConfirmClearKey(false);
    }
  }, [agentStatus?.openrouter_configured]);

  const copyText = (id: string, text: string, label?: string) => {
    const announcement = label ? `${label} copied to clipboard` : "Copied to clipboard";
    if (!navigator.clipboard?.writeText) {
      setErrorMsg("Clipboard access denied. Copy the command manually.");
      return;
    }
    void navigator.clipboard
      .writeText(text)
      .then(() => {
        setCopiedId(id);
        announce(announcement, "polite");
        setTimeout(() => setCopiedId((prev) => (prev === id ? null : prev)), 1600);
      })
      .catch(() => {
        setErrorMsg("Clipboard access denied. Copy the command manually.");
      });
  };

  const handleSaveKey = async (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    const trimmed = apiKeyInput.trim();
    if (!trimmed || savingKey) return;
    setConfirmClearKey(false);
    setSavingKey(true);
    setErrorMsg(null);
    setApiKeyError(null);
    setSuccessMsg(null);
    try {
      const updated = await client.setAgentCredentials({ api_key: trimmed });
      if (desktopKeychain) {
        await saveDesktopOpenRouterKey(trimmed);
      }
      onAgentStatusChange(updated);
      setApiKeyInput("");
      setSuccessMsg(
        desktopKeychain
          ? "OpenRouter API key saved to OS Keychain and activated."
          : "OpenRouter API key saved locally (owner-only disk file, never in browser storage) and activated.",
      );
      void onRefreshModels().catch(() => {});
    } catch (err) {
      setApiKeyError(err instanceof Error ? err.message : "Failed to save API key");
    } finally {
      setSavingKey(false);
    }
  };

  const handleClearKey = async (): Promise<boolean> => {
    if (savingKey) return false;
    const removedControl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setSavingKey(true);
    setErrorMsg(null);
    setApiKeyError(null);
    setSuccessMsg(null);
    try {
      const updated = await client.clearAgentCredentials();
      if (desktopKeychain) {
        await deleteDesktopOpenRouterKey();
      }
      setConfirmClearKey(false);
      scheduleFocusHandoff(
        [() => apiKeyInputRef.current, () => doneButtonRef.current],
        {
          removedControl,
          deferUntilRemoved: true,
        },
      );
      onAgentStatusChange(updated);
      setSuccessMsg("OpenRouter API key cleared from memory and local storage.");
      return true;
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to clear API key");
      return false;
    } finally {
      setSavingKey(false);
    }
  };

  const handlePickModel = async (modelId: string) => {
    setSavingModel(true);
    setErrorMsg(null);
    try {
      const updated =
        modelId === ""
          ? await client.setAgentCredentials({ clear_default_model: true })
          : await client.setAgentCredentials({ default_model: modelId });
      onAgentStatusChange(updated);
      onSelectModelOverride(modelId);
      setSuccessMsg(
        modelId
          ? `Active Swarm model set to ${modelId}.`
          : "Swarm model reset to Model Advisor automatic selection.",
      );
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to update model");
    } finally {
      setSavingModel(false);
    }
  };

  const handleRefreshModels = async () => {
    if (refreshingModels) return;
    setRefreshingModels(true);
    setErrorMsg(null);
    announce("Refreshing AI models...", "polite");
    try {
      await onRefreshModels();
      announce("AI models refreshed.", "polite");
    } catch (err) {
      setErrorMsg(
        err instanceof Error ? err.message : "Failed to refresh AI models",
      );
    } finally {
      setRefreshingModels(false);
    }
  };

  const directorCandidates = modelAdvisor?.director.candidates ?? [];
  const omniCandidates = directorCandidates.filter(isOmniModalModel).slice(0, 6);
  const programmaticCandidates = directorCandidates
    .filter((cand) => !isOmniModalModel(cand))
    .slice(0, 6);

  const renderModelCard = (cand: ModelCandidate) => {
    const isAutoPrimary = !selectedModelOverride && modelAdvisor?.director.primary === cand.id;
    const active = selectedModelOverride === cand.id || isAutoPrimary;
    return (
      <SolarToggleButton
        key={cand.id}
        active={active}
        disabled={savingModel}
        onClick={() => void handlePickModel(cand.id)}
        className={`flex w-full items-center justify-between gap-2 rounded-xl border px-3 py-2 text-left transition-colors motion-reduce:transition-none ${
          active
            ? "border-laranja-criacao/65 bg-accent"
            : "border-border-control bg-carbono/65 hover:border-areia/50"
        }`}
      >
        <div className="min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="truncate font-medium text-areia">{cand.id}</span>
            {isAutoPrimary && (
              <span className="shrink-0 rounded-full border border-amarelo-ideias/40 bg-amarelo-ideias/10 px-1.5 py-0.5 text-2xs font-medium text-amarelo-ideias">
                Auto
              </span>
            )}
          </div>
          <div className="mt-0.5 truncate text-2xs text-areia/55">
            {cand.input_modalities.join(", ") || "text"} ·{" "}
            <span className="tabular-nums">
              {cand.context_length > 0 ? `${Math.round(cand.context_length / 1000)}k` : "n/a"}
            </span>
          </div>
        </div>
        <span className="tabular-nums shrink-0 text-2xs text-amarelo-ideias">
          {typeof cand.prompt_usd_per_m === "number"
            ? `$${cand.prompt_usd_per_m.toFixed(2)}/M`
            : "n/a"}
        </span>
      </SolarToggleButton>
    );
  };

  return (
    <SolarDialog
      open={open}
      onClose={onClose}
      variant="modal"
      aria-labelledby="ai-settings-title"
      className="bg-void/80 p-4 backdrop-blur-md"
    >
      <div className="flex max-h-[88dvh] min-h-0 w-full max-w-3xl flex-col overflow-hidden rounded-2xl border border-areia/14 bg-carbono shadow-2xl">
        {/* Header */}
        <SolarDialogHeader>
          <div className="flex min-w-0 items-center gap-2.5">
            <Cpu className="h-4 w-4 shrink-0 text-amarelo-ideias" />
            <h2 id="ai-settings-title" className="text-sm font-semibold text-areia">
              AI Director, OpenRouter BYOK &amp; MCP Mode
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="solaris-target-24 grid h-8 w-8 shrink-0 place-items-center rounded-full border border-border-control text-areia/75 hover:text-areia"
            aria-label="Close AI settings"
          >
            <X className="h-4 w-4" />
          </button>
        </SolarDialogHeader>

        <SolarDialogBody className="space-y-5 text-xs">
          <SolarLiveRegion
            variant="alert"
            className="rounded-xl border border-vermelho-foco/45 bg-vermelho-foco/15 px-3 py-2 text-areia"
          >
            {errorMsg}
          </SolarLiveRegion>
          <SolarLiveRegion
            variant="status"
            className="rounded-xl border border-amarelo-ideias/35 bg-amarelo-ideias/10 px-3 py-2 text-areia"
          >
            {successMsg}
          </SolarLiveRegion>

          {/* Section 1: BYOK OpenRouter Key */}
          <SolarSection
            headingLevel="h3"
            title={
              <>
                <KeyRound className="h-4 w-4 shrink-0 text-laranja-criacao" aria-hidden="true" />
                OpenRouter API Key (BYOK)
              </>
            }
            headerClassName="flex flex-wrap items-center justify-between gap-2"
            titleClassName="flex items-center gap-2 text-xs font-semibold text-areia"
            actions={
              <div className="flex flex-wrap items-center gap-1.5">
                <span
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-2xs font-medium ${
                    agentStatus?.openrouter_configured
                      ? "border-amarelo-ideias/45 bg-amarelo-ideias/15 text-amarelo-ideias"
                      : "border-areia/15 bg-grafite/70 text-areia/65"
                  }`}
                >
                  <ShieldCheck className="h-3 w-3" />
                  {agentStatus?.openrouter_configured
                    ? desktopKeychain
                      ? "Connected · OS Keychain"
                      : "Connected · Local Vault"
                    : "Not Configured (Local Fallback)"}
                </span>
                <span
                  className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-2xs font-medium ${
                    agentStatus?.stt_ready
                      ? "border-amarelo-ideias/35 bg-carbono text-amarelo-ideias"
                      : "border-areia/15 bg-carbono text-areia/65"
                  }`}
                >
                  {agentStatus?.stt_backend === "whisper_cli"
                    ? "STT · Local whisper.cpp"
                    : agentStatus?.stt_backend === "ffmpeg_whisper"
                      ? "STT · FFmpeg Whisper"
                      : agentStatus?.stt_backend === "openrouter_stt"
                        ? "STT · OpenRouter Audio"
                        : "STT · Configure OpenRouter or Whisper"}
                </span>
              </div>
            }
            className="space-y-3 rounded-2xl border border-areia/12 bg-void/60 p-4"
          >

            <p className="text-caption leading-relaxed text-areia/65">
              Bring your own OpenRouter key so Solaris can route multimodal video/audio Director
              planning, parallel specialist tool calls, and Stage-3 Vision QA. Keys are never
              stored in <code className="font-sans tabular-nums text-areia/85">localStorage</code> or echoed back to the browser.
            </p>

            <form onSubmit={(e) => void handleSaveKey(e)}>
              <SolarField label="API Key" error={apiKeyError}>
                {(field) => (
                  <div className="flex flex-wrap items-center gap-2">
                    <input
                      {...field}
                      ref={apiKeyInputRef}
                      type="password"
                      autoComplete="off"
                      value={apiKeyInput}
                      onChange={(e) => {
                        setApiKeyInput(e.target.value);
                        if (apiKeyError) setApiKeyError(null);
                      }}
                      placeholder="sk-or-v1-..."
                      className={`solaris-focus-ring min-h-9 min-w-[min(100%,12rem)] flex-1 rounded-xl border bg-carbono px-3 py-1.5 text-xs text-areia placeholder:text-text-muted ${
                        apiKeyError ? "border-vermelho-foco" : "border-border-control"
                      }`}
                    />
                    <button
                      type="submit"
                      disabled={savingKey || !apiKeyInput.trim()}
                      className="btn-solar-outline solaris-target-24 min-h-9 px-4 py-1.5 text-xs leading-tight font-medium text-areia disabled:opacity-45"
                    >
                      {savingKey ? "Saving..." : "Save Key"}
                    </button>
                    {agentStatus?.openrouter_configured && (
                      <SolarInlineConfirm
                        size="md"
                        armed={confirmClearKey}
                        onArmedChange={setConfirmClearKey}
                        busy={savingKey}
                        triggerContent={
                          <>
                            <Trash2
                              className="h-3.5 w-3.5 shrink-0 text-vermelho-foco-fg"
                              aria-hidden="true"
                            />
                            <span>Clear</span>
                          </>
                        }
                        triggerClassName="min-h-9 gap-1 rounded-full border border-vermelho-foco px-3 py-1.5 text-xs leading-tight text-areia/85 hover:border-border-danger hover:bg-vermelho-foco/20"
                        confirmLabel="Clear Key"
                        busyLabel="Clearing..."
                        cancelLabel="Cancel"
                        cancelAriaLabel="Cancel clearing OpenRouter API key"
                        groupAriaLabel="Confirm clearing OpenRouter API key"
                        armedAnnouncement="Confirm clearing saved OpenRouter API key? Choose Clear Key to continue or Cancel to dismiss."
                        completedAnnouncement="OpenRouter API key cleared from memory and local storage."
                        onConfirm={handleClearKey}
                      />
                    )}
                  </div>
                )}
              </SolarField>
            </form>
          </SolarSection>

          {/* Section 2: Model Advisor */}
          <SolarSection
            headingLevel="h3"
            title={
              <>
                <Sparkles className="h-3.5 w-3.5 shrink-0 text-amarelo-ideias" aria-hidden="true" />
                OpenRouter Model Advisor
              </>
            }
            subtitle={
              <p className="mt-0.5 text-2xs text-areia/55">
                Curated top models: native Omni-Modal (video + audio + tools) and fast, low-cost Programmatic editors.
              </p>
            }
            headerClassName="flex flex-wrap items-center justify-between gap-2"
            titleClassName="flex items-center gap-1.5 font-semibold text-areia"
            actions={
              <button
                ref={refreshModelsButtonRef}
                type="button"
                disabled={refreshingModels}
                onClick={() => void handleRefreshModels()}
                className="solaris-target-24 flex min-h-7 shrink-0 items-center gap-1 rounded-full border border-border-control bg-carbono px-2.5 py-1 text-2xs leading-tight text-areia/80 hover:border-amarelo-ideias/50 disabled:opacity-45"
              >
                <RefreshCw
                  className={`h-3 w-3 shrink-0 text-amarelo-ideias ${
                    refreshingModels ? "animate-spin motion-reduce:animate-none" : ""
                  }`}
                />
                <span>Refresh</span>
              </button>
            }
            className="space-y-3 rounded-2xl border border-areia/12 bg-void/60 p-4"
          >

            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-2xs font-medium uppercase tracking-[0.14em] text-areia/55">
                Active Swarm Model
              </span>
              {selectedModelOverride && (
                <button
                  type="button"
                  disabled={savingModel}
                  onClick={(e) => {
                    scheduleFocusHandoff(
                      [() => refreshModelsButtonRef.current, () => doneButtonRef.current],
                      {
                        removedControl: e.currentTarget,
                        deferUntilRemoved: true,
                      },
                    );
                    void handlePickModel("");
                  }}
                  className="rounded-full border border-border-control bg-carbono px-2.5 py-0.5 text-2xs text-amarelo-ideias hover:border-amarelo-ideias/45 disabled:opacity-45"
                >
                  Reset to Auto
                </button>
              )}
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-2">
                <div className="rounded-xl border border-amarelo-ideias/30 bg-amarelo-ideias/10 p-2.5">
                  <span className="inline-block rounded-full bg-amarelo-ideias px-2 py-0.5 text-2xs font-semibold text-void">
                    BEST MATCH · OMNI-MODAL
                  </span>
                  <p className="mt-1.5 text-caption leading-relaxed text-areia/85">
                    Video + Audio + Image + Text + Tools. Sees raw footage, hears pacing,
                    and inspects QA frames natively.
                  </p>
                </div>
                {omniCandidates.length > 0 && (
                  <SolarToggleGroup label="Omni-modal models" className="space-y-1.5">
                    {omniCandidates.map(renderModelCard)}
                  </SolarToggleGroup>
                )}
              </div>

              <div className="space-y-2">
                <div className="rounded-xl border border-areia/12 bg-carbono/80 p-2.5">
                  <span className="inline-block rounded-full border border-laranja-criacao/45 bg-laranja-criacao/15 px-2 py-0.5 text-2xs font-semibold text-areia">
                    PROGRAMMATIC · FAST &amp; CHEAP
                  </span>
                  <p className="mt-1.5 text-caption leading-relaxed text-areia/75">
                    Vision + Text + Tools. Edits timelines &amp; GFX programmatically using
                    keyframes, transcripts, and beat JSON at low cost.
                  </p>
                </div>
                {programmaticCandidates.length > 0 && (
                  <SolarToggleGroup label="Programmatic models" className="space-y-1.5">
                    {programmaticCandidates.map(renderModelCard)}
                  </SolarToggleGroup>
                )}
              </div>
            </div>

            {directorCandidates.length > 12 && (
              <SolarSelect
                variant="field"
                wrapperClassName="w-full"
                disabled={savingModel}
                aria-label="Browse all OpenRouter models"
                value={selectedModelOverride}
                onChange={(e) => void handlePickModel(e.target.value)}
                className="bg-carbono"
              >
                <option value="" className="bg-carbono">
                  Auto Recommended ({modelAdvisor?.director.primary ?? "meta/muse-ember-1.1"})
                </option>
                {directorCandidates.map((cand) => {
                  const badge = isOmniModalModel(cand)
                    ? "[Omni-Modal]"
                    : isVisionFallbackModel(cand)
                      ? "[Programmatic]"
                      : "[Tools]";
                  const price =
                    typeof cand.prompt_usd_per_m === "number"
                      ? ` · $${cand.prompt_usd_per_m.toFixed(2)}/M`
                      : "";
                  return (
                    <option key={cand.id} value={cand.id} className="bg-carbono">
                      {cand.id} {badge}
                      {price}
                    </option>
                  );
                })}
              </SolarSelect>
            )}
          </SolarSection>

          {/* Section 3: External MCP Agent Mode */}
          <SolarSection
            headingLevel="h3"
            title={
              <>
                <Terminal className="h-4 w-4 shrink-0 text-laranja-criacao" aria-hidden="true" />
                External MCP Agent Mode (Codex · Antigravity · Claude Code)
              </>
            }
            titleClassName="flex items-center gap-2 font-semibold text-areia"
            className="space-y-2.5 rounded-2xl border border-areia/12 bg-void/60 p-4"
          >
            <p className="text-caption text-areia/65">
              Connect any external MCP client directly to Solaris&apos;s Streamable HTTP endpoint or
              install all 6 bundled directing skills locally:
            </p>
            <div className="space-y-1.5">
              {[
                { id: "mcp-url", label: "Streamable HTTP Endpoint", value: mcpEndpoint },
                {
                  id: "skills-agy",
                  label: "Install Skills (Antigravity)",
                  value: "solaris-mcp install-skills --target antigravity",
                },
                {
                  id: "skills-codex",
                  label: "Install Skills (Codex / Claude)",
                  value: "solaris-mcp install-skills --target codex",
                },
              ].map((row) => (
                <div
                  key={row.id}
                  className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-areia/10 bg-carbono px-3 py-2"
                >
                  <div className="min-w-0 flex-1">
                    <div className="text-2xs uppercase tracking-[0.12em] text-areia/50">
                      {row.label}
                    </div>
                    <code className="block break-all font-sans tabular-nums text-caption text-areia/90">
                      {row.value}
                    </code>
                  </div>
                  <button
                    type="button"
                    aria-label={formatCopyActionAriaLabel(copiedId === row.id, row.label)}
                    onClick={() => copyText(row.id, row.value, row.label)}
                    className="solaris-target-24 flex min-h-7 shrink-0 items-center gap-1 rounded-full border border-border-control bg-void/70 px-2.5 py-1 text-2xs leading-tight text-areia/80 hover:border-amarelo-ideias/50"
                  >
                    {copiedId === row.id ? (
                      <Check className="h-3 w-3 shrink-0 text-amarelo-ideias" />
                    ) : (
                      <Copy className="h-3 w-3 shrink-0 text-laranja-criacao" />
                    )}
                    <span>{copiedId === row.id ? "Copied" : "Copy"}</span>
                  </button>
                </div>
              ))}
            </div>
          </SolarSection>
        </SolarDialogBody>

        <SolarDialogFooter>
          <button
            ref={doneButtonRef}
            type="button"
            onClick={onClose}
            className="solaris-target-24 min-h-8 rounded-full border border-border-control px-4 py-1.5 text-xs leading-tight text-areia/85 hover:bg-accent"
          >
            Done
          </button>
        </SolarDialogFooter>
      </div>
    </SolarDialog>
  );
}
