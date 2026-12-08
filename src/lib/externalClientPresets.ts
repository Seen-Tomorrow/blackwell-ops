/**
 * 1-click "Connect External Client" configuration presets for running llama-server slots.
 * Pure functions — zero DOM/Tauri coupling so unit tests verify every generated snippet.
 */

export type ExternalClientId =
  | "codex"
  | "claude-code"
  | "cline"
  | "roo-code"
  | "opencode"
  | "open-webui"
  | "continue";

export interface ExternalClientEndpoint {
  port: number;
  modelId: string;
  nCtx?: number;
}

export interface ExternalClientPreset {
  id: ExternalClientId;
  label: string;
  targetHint: string;
  snippet: string;
}

export const EXTERNAL_CLIENT_IDS: ExternalClientId[] = [
  "codex",
  "claude-code",
  "cline",
  "roo-code",
  "opencode",
  "open-webui",
  "continue",
];

function sanitizeModelId(raw: string): string {
  const trimmed = raw.trim();
  return trimmed.length > 0 ? trimmed : "local-model";
}

function tomlEscape(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

function yamlSingleQuote(value: string): string {
  return `'${value.replace(/'/g, "''")}'`;
}

export function buildExternalClientPreset(
  client: ExternalClientId,
  endpoint: ExternalClientEndpoint,
): ExternalClientPreset {
  const port = Math.max(1, Math.floor(endpoint.port));
  const rootUrl = `http://127.0.0.1:${port}`;
  const baseUrl = `${rootUrl}/v1`;
  const modelId = sanitizeModelId(endpoint.modelId);
  const ctx = endpoint.nCtx && endpoint.nCtx > 0 ? Math.floor(endpoint.nCtx) : 32768;

  switch (client) {
    case "codex":
      return {
        id: "codex",
        label: "Codex",
        targetHint: "~/.codex/config.toml (OpenAI Responses API)",
        snippet: [
          `model = "${tomlEscape(modelId)}"`,
          `model_provider = "blackwell"`,
          ``,
          `[model_providers.blackwell]`,
          `name = "Blackwell Ops"`,
          `base_url = "${baseUrl}"`,
          `env_key = "BLACKWELL_API_KEY"`,
          `wire_api = "responses"`,
          ``,
          `# PowerShell (once per shell): $env:BLACKWELL_API_KEY = "local"`,
        ].join("\n"),
      };

    case "claude-code":
      return {
        id: "claude-code",
        label: "Claude Code",
        targetHint: "PowerShell (llama-server native Anthropic /v1/messages)",
        snippet: [
          `$env:ANTHROPIC_BASE_URL = "${rootUrl}"`,
          `$env:ANTHROPIC_AUTH_TOKEN = "local"`,
          `$env:ANTHROPIC_MODEL = "${modelId.replace(/"/g, '`"')}"`,
          `claude --model "${modelId.replace(/"/g, '`"')}"`,
        ].join("\n"),
      };

    case "cline":
      return {
        id: "cline",
        label: "Cline",
        targetHint: "Cline Settings → API Provider: OpenAI Compatible",
        snippet: JSON.stringify(
          {
            apiProvider: "openai",
            openAiBaseUrl: baseUrl,
            openAiApiKey: "local",
            openAiModelId: modelId,
            openAiModelInfo: {
              contextWindow: ctx,
              maxTokens: Math.min(16384, ctx),
              supportsImages: false,
              supportsPromptCache: true,
            },
          },
          null,
          2,
        ),
      };

    case "roo-code":
      return {
        id: "roo-code",
        label: "Roo Code",
        targetHint: "Roo Code Settings → API Provider: OpenAI Compatible",
        snippet: JSON.stringify(
          {
            apiProvider: "openai",
            openAiBaseUrl: baseUrl,
            openAiApiKey: "local",
            openAiModelId: modelId,
            openAiCustomModelInfo: {
              contextWindow: ctx,
              maxTokens: Math.min(16384, ctx),
              supportsPromptCache: true,
            },
          },
          null,
          2,
        ),
      };

    case "opencode":
      return {
        id: "opencode",
        label: "OpenCode",
        targetHint: "opencode.json (project root or ~/.config/opencode/opencode.json)",
        snippet: JSON.stringify(
          {
            $schema: "https://opencode.ai/config.json",
            provider: {
              blackwell: {
                npm: "@ai-sdk/openai-compatible",
                name: "Blackwell Ops",
                options: {
                  baseURL: baseUrl,
                  apiKey: "local",
                },
                models: {
                  [modelId]: {
                    name: modelId,
                    limit: {
                      context: ctx,
                      output: Math.min(16384, ctx),
                    },
                  },
                },
              },
            },
            model: `blackwell/${modelId}`,
          },
          null,
          2,
        ),
      };

    case "open-webui":
      return {
        id: "open-webui",
        label: "Open WebUI",
        targetHint: "Admin Settings → Connections → OpenAI API (or Docker env)",
        snippet: [
          `# Open WebUI Admin → Connections → OpenAI API`,
          `URL:     ${baseUrl}`,
          `API Key: local`,
          `Model:   ${modelId}`,
          ``,
          `# Docker (host access from container):`,
          `OPENAI_API_BASE_URL=http://host.docker.internal:${port}/v1`,
          `OPENAI_API_KEY=local`,
        ].join("\n"),
      };

    case "continue":
      return {
        id: "continue",
        label: "Continue",
        targetHint: "~/.continue/config.yaml",
        snippet: [
          `models:`,
          `  - name: ${yamlSingleQuote(`Blackwell · ${modelId}`)}`,
          `    provider: openai`,
          `    apiBase: ${baseUrl}`,
          `    apiKey: local`,
          `    model: ${yamlSingleQuote(modelId)}`,
          `    defaultCompletionOptions:`,
          `      contextLength: ${ctx}`,
          `    roles:`,
          `      - chat`,
          `      - edit`,
          `      - apply`,
        ].join("\n"),
      };
  }
}

export function buildAllExternalClientPresets(
  endpoint: ExternalClientEndpoint,
): ExternalClientPreset[] {
  return EXTERNAL_CLIENT_IDS.map((id) => buildExternalClientPreset(id, endpoint));
}
