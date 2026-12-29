import { waitFor, within } from "@testing-library/react";
import { BOOTSTRAP, type stubApi, user } from "../../test/app";

export const installedPlugin = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000a1",
  slug: "discord",
  name: "Discord",
  version: "1.2.0",
  description: "Posts new titles to a Discord webhook.",
  enabled: true,
  priority: 0,
  source_url: "https://plugins.mydia.dev/index.json",
  plugin_source_id: null,
  origin: "official",
  source_name: null,
  removable: true,
  capabilities: { "net:http": ["discord.com"], "events:subscribe": ["media_item.added"] },
  granted_capabilities: { "net:http": ["discord.com"], "events:subscribe": ["media_item.added"] },
  ungranted_capabilities: {},
  needs_reapproval: false,
  pending_approval: false,
  multi_instance: false,
  category: null,
  setup: false,
  instances: [],
  shelf_failures: { failing: 0, last_error: null },
  network_hosts: ["discord.com"],
  has_settings: true,
  icon: null,
  summary: null,
  needs_setup: false,
  adds: ["notifications"],
  settings: { webhook_url: "https://discord.com/api/webhooks/1", token: "" },
  role_ceilings: {},
  settings_schema: [
    {
      key: "webhook_url",
      label: "Webhook URL",
      type: "url",
      grants_host: true,
      hint: "Where to post.",
    },
    { key: "token", label: "Token", type: "secret" },
  ],
  env_keys: [],
  inserted_at: "2026-12-01T00:00:00Z",
  updated_at: "2026-12-01T00:00:00Z",
  ...over,
});

export const officialSource = {
  id: null,
  url: "https://plugins.mydia.dev/index.json",
  name: "Mydia plugin index",
  public_key: null,
  key_id: "ABC123FINGERPRINT",
  official: true,
  declared: false,
  enabled: true,
  last_error: null,
  last_fetched_at: null,
  plugin_count: null,
  removable: false,
};

export const declaredSource = {
  id: "00000000-0000-4000-8000-0000000000s2",
  url: "https://declared.example.com/index.json",
  name: "Declared plugins",
  public_key: null,
  key_id: "GHI789FINGERPRINT",
  official: false,
  declared: true,
  enabled: false,
  last_error: "catalog unreachable",
  last_fetched_at: null,
  plugin_count: null,
  removable: false,
};

export const thirdPartySource = {
  id: "00000000-0000-4000-8000-0000000000s1",
  url: "https://plugins.example.com/index.json",
  name: "Example plugins",
  public_key: "RWQ...",
  key_id: "DEF456FINGERPRINT",
  official: false,
  declared: false,
  enabled: true,
  last_error: null,
  last_fetched_at: null,
  plugin_count: 3,
  removable: true,
};

export const storeItem = (over: Record<string, unknown> = {}) => {
  const slug = String(over.slug ?? "assistant");
  return {
    slug,
    name: "Assistant",
    version: "0.6.1",
    description: "A long story about the assistant.",
    summary: "Chat with your library.",
    icon: "hero-sparkles",
    adds: ["page", "shelf"],
    author: "Mydia",
    package_url: `https://plugins.mydia.dev/${slug}.wasm`,
    integrity: "sha256:abc",
    source_url: "https://plugins.mydia.dev/index.json",
    source_id: null,
    source_name: null,
    manifest: { slug, capabilities: {}, settings_schema: [] },
    state: "not_installed",
    installed_version: null,
    installed_from: null,
    ...over,
  };
};

export const store = (catalog: unknown[], over: Record<string, unknown> = {}) => ({
  body: {
    catalog,
    status: catalog.length > 0 ? "available" : "empty",
    error: null,
    source_count: 1,
    failed_count: 0,
    ...over,
  },
});

export const section = (id: string) =>
  waitFor(() => {
    const el = document.getElementById(id);
    if (!el) {
      throw new Error(`no #${id}`);
    }
    return within(el);
  });

export function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/plugins/pages": { body: [] },
    "GET /api/v1/plugins": { body: [installedPlugin()] },
    "GET /api/v1/plugins/sources": { body: [officialSource] },
    "GET /api/v1/plugins/store": store([]),
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

export function queryRow(name: string): HTMLElement | null {
  const title = Array.from(document.querySelectorAll('[id^="plugin-row-"] .truncate')).find(
    (node) => node.textContent === name,
  );
  return (title?.closest('[id^="plugin-row-"]') as HTMLElement | null) ?? null;
}

export function getRow(name: string): HTMLElement {
  const row = queryRow(name);
  if (!row) {
    throw new Error(`no plugin row named ${name}`);
  }
  return row;
}

export async function findRow(name: string): Promise<HTMLElement> {
  return waitFor(() => getRow(name));
}

/** A reply whose body arrives when `send` is called. */
export function heldReply() {
  let controller: ReadableStreamDefaultController<Uint8Array> | undefined;
  const stream = new ReadableStream<Uint8Array>({
    start: (c) => {
      controller = c;
    },
  });
  return {
    reply: { stream },
    send: (body: unknown) => {
      controller?.enqueue(new TextEncoder().encode(JSON.stringify(body)));
      controller?.close();
    },
  };
}
