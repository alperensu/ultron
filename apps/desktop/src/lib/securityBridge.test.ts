import { expect, it } from "vitest";
import { createFakeBridge, createTauriBridge, type Approval } from "./bridge";
import { vi } from "vitest";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn().mockResolvedValue({}) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

it("security_commands_use_typed_tauri_arguments_without_credentials", async () => {
  const bridge = createTauriBridge();
  await bridge.listApprovals({ status: "pending", cursor: "example", limit: 32 });
  await bridge.resolveApproval("example", true);
  await bridge.getPolicyConfig();
  const settings = { config: { finance_paths: [], protected_paths: [], deploy_patterns: [], allow_list: [] }, trash_retention_days: 30 };
  await bridge.setPolicyConfig(settings);
  await bridge.listTrash();
  await bridge.restoreTrash("example");
  await bridge.purgeTrash("example");
  const telegramSettings = {
    notify: "away" as const, auto_continue_enabled: false,
    auto_continue_wait_minutes: 45, fallback_order: ["codex" as const],
  };
  await bridge.telegramStatus();
  await bridge.getTelegramSettings();
  const extraFields = { ...telegramSettings, token: "synthetic-extra", allowed_user_ids: [1] };
  await bridge.setTelegramSettings(extraFields);
  await bridge.telegramTest();
  expect(invoke.mock.calls).toEqual([
    ["list_approvals", { args: { status: "pending", cursor: "example", limit: 32 } }],
    ["resolve_approval", { args: { id: "example", approve: true } }],
    ["get_policy_config", undefined], ["set_policy_config", { args: { settings } }],
    ["list_trash", undefined], ["restore_trash", { args: { id: "example" } }], ["purge_trash", { args: { id: "example" } }],
    ["telegram_status", undefined], ["get_telegram_settings", undefined],
    ["set_telegram_settings", { args: telegramSettings }], ["telegram_test", undefined],
  ]);
});

it("fake_approvals_resolve_once_and_return_detached_data", async () => {
  const approval: Approval = { id: "example", chat_id: null, engine: "claude", category: "Delete", reason: "Örnek", action_json: "{}", created_at: new Date().toISOString(), status: "pending", resolved_at: null, resolved_by: null };
  const bridge = createFakeBridge({ approvals: [approval] });
  const first = await bridge.listApprovals();
  first.approvals[0]!.reason = "değiştirildi";
  expect((await bridge.listApprovals()).approvals[0]!.reason).toBe("Örnek");
  await bridge.resolveApproval("example", false);
  await expect(bridge.resolveApproval("example", true)).rejects.toMatchObject({ kind: "daemon" });
  expect((await bridge.listApprovals({ status: "pending" })).approvals).toHaveLength(0);
});

it("memory_commands_use_typed_tauri_arguments_without_paths_tokens_or_engine_tools", async () => {
  invoke.mockClear();
  const bridge = createTauriBridge();
  const id = "00000000-0000-4000-8000-000000000001";
  const hash = `sha256:${"a".repeat(64)}`;
  await bridge.memoryList({ limit: 20, cursor: "20", project: "Örnek", memory_type: "rule" });
  await bridge.memoryGet(id);
  await bridge.memorySearch({ query: "kahve", limit: 50 });
  await bridge.memoryCapture({ request_id: "not-1", text: "sentetik", title: "Başlık" });
  await bridge.memoryUpdate({ request_id: "duz-1", id, expected_revision: 3, patch: { title: "Yeni", project: null } });
  await bridge.memoryDelete({ request_id: "sil-1", id, expected_revision: 3 });
  await bridge.memorySuggestions({ status: "pending", limit: 10 });
  await bridge.memoryResolveSuggestion({ request_id: "oneri-1", id, accept: true, expected_candidate_hash: hash });
  await bridge.memoryRefresh("yenile-1");
  expect(invoke.mock.calls).toEqual([
    ["memory_list", { args: { limit: 20, cursor: "20", project: "Örnek", memory_type: "rule" } }],
    ["memory_get", { args: { id } }],
    ["memory_search", { args: { query: "kahve", limit: 50 } }],
    ["memory_capture", { args: { request_id: "not-1", text: "sentetik", title: "Başlık" } }],
    ["memory_update", { args: { request_id: "duz-1", id, expected_revision: 3, patch: { title: "Yeni", project: null } } }],
    ["memory_delete", { args: { request_id: "sil-1", id, expected_revision: 3 } }],
    ["memory_suggestions", { args: { status: "pending", limit: 10 } }],
    ["memory_resolve_suggestion", { args: { request_id: "oneri-1", id, accept: true, expected_candidate_hash: hash } }],
    ["memory_refresh", { args: { request_id: "yenile-1" } }],
  ]);
  // Webview hiçbir çağrıda belirteç, mutlak yol veya sohbet referansı göndermez.
  const wire = JSON.stringify(invoke.mock.calls);
  for (const forbidden of ["token", "chat_ref", "locator", "memory_tool", "ULTRON_TURN_TOKEN"]) expect(wire).not.toContain(forbidden);
});

it("fake_memory_is_idempotent_detaches_data_and_reports_conflicts", async () => {
  const note = (await import("../features/memory/testData")).makeNote(1);
  const bridge = createFakeBridge({ memory: { notes: [note] } });
  const first = await bridge.memoryCapture({ request_id: "ayni", text: "sentetik" });
  const again = await bridge.memoryCapture({ request_id: "ayni", text: "sentetik" });
  expect(again.item.id).toBe(first.item.id);
  await expect(bridge.memoryCapture({ request_id: "ayni", text: "başka" })).rejects.toMatchObject({ kind: "daemon" });
  first.item.title = "değiştirildi";
  expect((await bridge.memoryGet(first.item.id)).item.title).toBe("sentetik");
  await expect(bridge.memoryUpdate({ request_id: "u1", id: first.item.id, expected_revision: 9, patch: { title: "x" } }))
    .rejects.toMatchObject({ message: expect.stringContaining("çakışması") });
  const page = await bridge.memoryList({ limit: 1 });
  expect(page.items).toHaveLength(1);
  expect(page.next_cursor).toBe("1");
});
