import { expect, test, type Page } from "@playwright/test";
import type { FakeMemoryOptions } from "../src/features/memory/fakeMemory";
import { makeNote, makeSuggestion, noteId } from "../src/features/memory/testData";
import { installFakeBridge, sampleBridge } from "./fakeData";

// Sahte köprü görüntüsü gerçek daemon kanıtı değildir; Tauri→daemon davranışı Rust testlerindedir.

const notes = () => [
  makeNote(1, { title: "Kahve tercihi", summary: "Sade kahve." }, { body: "Sade kahve içerim." }),
  makeNote(2, { title: "Kural notu", memory_type: "rule", visibility: "private", remote_allowed: false }),
];

async function install(page: Page, memory: FakeMemoryOptions) {
  await installFakeBridge(page, { ...sampleBridge(), memory });
}

for (const width of [1280, 390]) {
  test(`memory_screen_renders_lists_and_shows_receipt_source_at_${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 800 });
    await page.emulateMedia({ reducedMotion: "reduce" });
    await install(page, { notes: notes(), suggestions: [makeSuggestion(1)] });
    await page.goto("/");
    await page.getByRole("button", { name: "Hafıza", exact: true }).click();
    await expect(page).toHaveURL(/\/hafiza$/);
    await expect(page.getByRole("heading", { name: "Hafıza", level: 1 })).toBeVisible();
    await expect(page.getByRole("button", { name: /Kahve tercihi/ })).toBeVisible();
    await expect(page.getByRole("article", { name: "Örnek öneri 1" })).toBeVisible();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(0);
    await page.screenshot({ path: testInfo.outputPath(`memory-${width}.png`) });
    await page.getByRole("button", { name: /Kahve tercihi/ }).click();
    const dialog = page.getByRole("dialog", { name: "Not ayrıntısı" });
    await expect(dialog.getByLabel("Not metni (düz metin)")).toContainText("Sade kahve içerim.");
    await expect(dialog.getByText(/Kaynak görüntüsü: receipts\/sources\//)).toBeVisible();
    await expect(dialog.getByRole("link")).toHaveCount(0);
    const box = await dialog.boundingBox();
    expect(box!.width).toBeLessThanOrEqual(width);
    await page.screenshot({ path: testInfo.outputPath(`memory-detail-${width}.png`) });
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    // Odak, detayı açan satıra döner.
    await expect(page.getByRole("button", { name: /Kahve tercihi/ })).toBeFocused();
  });
}

test("quick_capture_shortcut_keyboard_focus_escape_and_save", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await install(page, { notes: notes() });
  await page.goto("/hafiza");
  const opener = page.getByRole("button", { name: "Hızlı not", exact: true }).first();
  await opener.focus();
  await page.keyboard.press("Control+Shift+N");
  const dialog = page.getByRole("dialog", { name: "Hızlı not" });
  const field = dialog.getByLabel("Not metni veya bağlantı");
  await expect(field).toBeFocused();
  // Odak tuzağı: Tab içeride döner.
  for (let i = 0; i < 8; i++) {
    await page.keyboard.press("Tab");
    expect(await dialog.evaluate((el) => el.contains(document.activeElement))).toBe(true);
  }
  await field.fill("Vazgeçilecek not");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(opener).toBeFocused();
  await expect(page.getByRole("button", { name: /Vazgeçilecek not/ })).toHaveCount(0);

  await page.keyboard.press("Control+Shift+N");
  await dialog.getByLabel("Not metni veya bağlantı").fill("https://example.invalid/baglanti");
  await dialog.getByRole("button", { name: "Kaydet" }).click();
  await expect(page.getByText("Not kaydedildi: https://example.invalid/baglanti")).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("button", { name: /https:\/\/example\.invalid\/baglanti/ })).toBeVisible();
});

test("quick_capture_command_opens_from_the_sidebar_on_any_screen", async ({ page }) => {
  await install(page, { notes: [] });
  await page.goto("/ayarlar");
  await page.getByRole("button", { name: "Hızlı not", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Hızlı not" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("edit_then_conflict_is_shown_and_reload_recovers", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await install(page, { notes: notes(), externalEditBeforeFirstUpdate: true });
  await page.goto("/hafiza");
  await page.getByRole("button", { name: /Kahve tercihi/ }).click();
  const dialog = page.getByRole("dialog", { name: "Not ayrıntısı" });
  await dialog.getByRole("button", { name: "Düzenle" }).click();
  await dialog.getByLabel("Başlık").fill("Benim sürümüm");
  await dialog.getByRole("button", { name: "Kaydet" }).click();
  await expect(dialog.getByRole("alert")).toContainText("başka bir yerde değişmiş");
  await expect(dialog.getByText(/Not güncellendi/)).toHaveCount(0);
  await dialog.getByRole("button", { name: "Güncel hâli yükle" }).click();
  await expect(dialog.getByRole("heading", { name: "Dış düzenleme" })).toBeVisible();
  await dialog.getByRole("button", { name: "Düzenle" }).click();
  await dialog.getByLabel("Başlık").fill("Kalıcı başlık");
  await dialog.getByRole("button", { name: "Kaydet" }).click();
  await expect(dialog.getByText(/Not güncellendi \(sürüm 3\)\./)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: /Kalıcı başlık/ })).toBeVisible();
});

test("suggestions_can_be_approved_and_rejected", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await install(page, { notes: [], suggestions: [makeSuggestion(1), makeSuggestion(2)] });
  await page.goto("/hafiza");
  const first = page.getByRole("article", { name: "Örnek öneri 1" });
  await first.getByRole("button", { name: "Onayla" }).click();
  await expect(page.getByText("Öneri onaylandı; yeni not hafızaya eklendi.")).toBeVisible();
  await expect(page.getByRole("button", { name: /Örnek öneri 1/ })).toBeVisible();
  const second = page.getByRole("article", { name: "Örnek öneri 2" });
  await second.getByRole("button", { name: "Reddet" }).click();
  await expect(page.getByText("Öneri reddedildi; hiçbir not yazılmadı.")).toBeVisible();
  await expect(page.getByRole("button", { name: /Örnek öneri 2/ })).toHaveCount(0);
  await expect(page.getByText("Bekleyen öneri yok.")).toBeVisible();
});

test("trash_requires_explicit_confirmation_and_removes_the_note", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await install(page, { notes: notes() });
  await page.goto("/hafiza");
  await page.getByRole("button", { name: /Kural notu/ }).click();
  const dialog = page.getByRole("dialog", { name: "Not ayrıntısı" });
  await dialog.getByRole("button", { name: "Ultron çöpüne taşı" }).click();
  await expect(dialog.getByText(/Ultron çöpüne taşınır/)).toBeVisible();
  await expect(page.getByRole("button", { name: /Kural notu/ })).toHaveCount(1);
  await dialog.getByRole("button", { name: "Evet, çöpe taşı" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("button", { name: /Kural notu/ })).toHaveCount(0);
  await expect(page.getByRole("button", { name: /Kahve tercihi/ })).toBeVisible();
});

test("reconnect_refreshes_the_memory_list", async ({ page }) => {
  await installFakeBridge(page, {
    ...sampleBridge(),
    memory: { notes: notes(), notesOnReconnect: [makeNote(3, { title: "Yeniden bağlanınca gelen" })] },
    daemonStream: { states: [{ state: "unavailable", error: { kind: "daemon_unavailable", reason: "örnek kopma" } }, { state: "ready" }], delayMs: 500 },
  });
  await page.goto("/hafiza");
  await expect(page.getByRole("button", { name: /Kahve tercihi/ })).toBeVisible();
  await expect(page.getByText("Servis kapalı")).toBeVisible();
  await expect(page.getByRole("button", { name: /Yeniden bağlanınca gelen/ })).toBeVisible({ timeout: 8000 });
  await expect(page.getByText("3 not gösteriliyor.")).toBeVisible();
});

test("background_suggestion_appears_without_manual_refresh", async ({ page }) => {
  await install(page, { notes: notes(), suggestionsAfter: { delayMs: 1500, items: [makeSuggestion(7)] } });
  await page.goto("/hafiza");
  await expect(page.getByRole("button", { name: /Kahve tercihi/ })).toBeVisible();
  await expect(page.getByRole("article", { name: "Örnek öneri 7" })).toHaveCount(0);
  await expect(page.getByRole("article", { name: "Örnek öneri 7" })).toBeVisible({ timeout: 10000 });
});

test("search_and_stale_filters_respond_with_real_results", async ({ page }) => {
  await install(page, { notes: notes() });
  await page.goto("/hafiza");
  await page.getByLabel("Hafızada ara").fill("kahve");
  await expect(page.getByRole("heading", { name: "Arama sonuçları" })).toBeVisible();
  await expect(page.getByRole("button", { name: /Kahve tercihi/ })).toBeVisible();
  await expect(page.getByRole("button", { name: /Kural notu/ })).toHaveCount(0);
  await page.getByLabel("Hafızada ara").fill("yok-boyle-bir-sey");
  await expect(page.getByText("Sonuç yok")).toBeVisible();
});

test("approval_card_shows_the_shadow_score_and_hides_a_stale_one", async ({ page }) => {
  const created = new Date().toISOString();
  const base = {
    chat_id: null, engine: "claude" as const, category: "Delete" as const, reason: "Örnek: dosyayı silmek için onay gerekiyor.",
    action_json: JSON.stringify({ Shell: { command: "rm example.txt", cwd: "/example" } }),
    status: "pending" as const, created_at: created, resolved_at: null, resolved_by: null,
  };
  await installFakeBridge(page, {
    ...sampleBridge(),
    approvals: [
      { ...base, id: "scored", reason: "Puanlı örnek", shadow: { p_safe: 0.87, model: "örnek", prompt_version: "örnek", measured_at: created } },
      { ...base, id: "stale", reason: "Bayat örnek", shadow: { p_safe: 0.99, model: "örnek", prompt_version: "örnek", measured_at: new Date(Date.now() - 3_600_000).toISOString() } },
      { ...base, id: "none", reason: "Puansız örnek" },
    ],
  });
  await page.goto("/");
  const cards = page.getByRole("article", { name: "Dosya silme" });
  await expect(cards).toHaveCount(3);
  await expect(page.getByText("yerel model: %87 güvenli (gölge)")).toHaveCount(1);
  await expect(page.getByText(/%99/)).toHaveCount(0);
  await expect(cards.filter({ hasText: "Puansız örnek" }).getByText(/yerel model/)).toHaveCount(0);
  await expect(cards.filter({ hasText: "Puanlı örnek" }).getByText(/yerel model: %87/)).toBeVisible();
});

test("note_html_and_javascript_links_do_not_execute_in_the_browser", async ({ page }) => {
  const hostile = '<img src=x onerror="window.__pwned=1">[tıkla](javascript:window.__pwned=2) <a href="javascript:window.__pwned=3">x</a>';
  await install(page, { notes: [makeNote(7, { title: "Zararlı örnek", summary: hostile }, { body: hostile })] });
  await page.goto("/hafiza");
  await page.getByRole("button", { name: /Zararlı örnek/ }).click();
  const dialog = page.getByRole("dialog", { name: "Not ayrıntısı" });
  await expect(dialog.getByLabel("Not metni (düz metin)")).toHaveText(hostile);
  await expect(dialog.locator("img, a, script")).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
  expect(noteId(7)).toBeTruthy();
});

for (const width of [1280, 390]) {
  test(`quarantine_and_conflict_files_are_listed_and_filterable_at_${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 });
    await page.emulateMedia({ reducedMotion: "reduce" });
    await install(page, {
      notes: notes(),
      problems: [
        { kind: "quarantined", locator: "inbox/bozuk.md", code: "invalid_yaml", message: "Notun ön bilgisi (YAML) çözümlenemedi; not indekslenmedi." },
        { kind: "conflict", locator: "me/kopya.md", code: "duplicate_id", message: "Aynı kimliğe sahip birden fazla not var." },
      ],
    });
    await page.goto("/hafiza");
    const section = page.locator("section").filter({ has: page.getByRole("heading", { name: "Dizine alınamayan dosyalar" }) });
    await expect(section.getByText("inbox/bozuk.md")).toBeVisible();
    await expect(section.getByText("me/kopya.md")).toBeVisible();
    await section.getByRole("button", { name: "Çakışma (1)" }).click();
    await expect(section.getByText("inbox/bozuk.md")).toHaveCount(0);
    await expect(section.getByText("me/kopya.md")).toBeVisible();
    await section.getByRole("button", { name: "Çakışma (1)" }).focus();
    await expect(section.getByRole("button", { name: "Çakışma (1)" })).toBeFocused();
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
    await section.scrollIntoViewIfNeeded();
  });
}
