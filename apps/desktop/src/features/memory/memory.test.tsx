import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createFakeBridge, type FakeBridge, type FakeBridgeOptions, type MemoryCaptureArgs } from "../../lib/bridge";
import { createAppStore, StoreProvider } from "../../state/store";
import { MemoryBoard } from "./MemoryBoard";
import { NoteDetail } from "./NoteDetail";
import { QuickCaptureProvider } from "./QuickCapture";
import { makeNote, makeSuggestion, noteId } from "./testData";

afterEach(() => { vi.restoreAllMocks(); });

function setup(memory: FakeBridgeOptions["memory"], extra: FakeBridgeOptions = {}) {
  const bridge = createFakeBridge({ memory, ...extra });
  const store = createAppStore(bridge);
  const view = render(
    <StoreProvider value={store}><QuickCaptureProvider><MemoryBoard /></QuickCaptureProvider></StoreProvider>,
  );
  return { bridge, view, user: userEvent.setup() };
}

const callsOf = (bridge: FakeBridge, cmd: string) => bridge.calls.filter((call) => call.cmd === cmd);
/** İlk yükleme + taban yoklaması + taban sonrası tek yeniden okuma bitene dek bekler. */
async function settled(bridge: FakeBridge) {
  await waitFor(() => expect(callsOf(bridge, "memory_changes_since").length).toBeGreaterThanOrEqual(1));
  await waitFor(() => expect(callsOf(bridge, "memory_list").length).toBeGreaterThanOrEqual(2));
  await screen.findByText(/not gösteriliyor/);
}
const detailDialog = () => screen.getByRole("dialog", { name: "Not ayrıntısı" });

it("lists_notes_virtualized_pages_and_opens_detail_with_receipt_source", async () => {
  const notes = Array.from({ length: 45 }, (_, i) => makeNote(i + 1));
  const { bridge, user } = setup({ notes });
  await screen.findByText("20 not gösteriliyor.");
  await settled(bridge);
  // Sanallaştırma: yüklenen 20 satırın yalnız görünen aralığı DOM'da.
  expect(screen.getAllByRole("listitem").length).toBeLessThan(20);
  await user.click(await screen.findByRole("button", { name: "Daha fazla not" }));
  await screen.findByText("40 not gösteriliyor.");
  expect(callsOf(bridge, "memory_list").slice(-2).map((call) => (call.args[0] as { cursor?: string }).cursor)).toEqual([undefined, "20"]);
  await user.click(screen.getByRole("button", { name: /Örnek not 45/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  expect(await within(dialog).findByLabelText("Not metni (düz metin)")).toHaveTextContent("Örnek gövde 45");
  expect(within(dialog).getByText(/Kaynak görüntüsü: receipts\/sources\//)).toBeInTheDocument();
  expect(within(dialog).getByText("Kullanıcı yazdı", { exact: false })).toBeInTheDocument();
  // Kaynak gösterimi yürütme değildir: bağlantı veya mutlak yol yoktur.
  expect(within(dialog).queryByRole("link")).toBeNull();
  expect(dialog.textContent).not.toMatch(/[A-Za-z]:\\/);
});

it("shows_honest_loading_empty_and_error_states", async () => {
  const empty = setup({ notes: [] });
  expect(screen.getByText("Notlar okunuyor…")).toBeInTheDocument();
  expect(await screen.findByText("Henüz not yok")).toBeInTheDocument();
  empty.view.unmount();
  const broken = setup({ notes: [makeNote(1)] });
  broken.bridge.memory.fail("memory_list", { kind: "daemon", message: "hafıza servisi kullanılamıyor" });
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  const alert = await screen.findByText(/Hafıza servisi şu an kullanılamıyor/);
  expect(alert.closest('[role="alert"]')).not.toBeNull();
});

it("ignores_a_late_search_response_after_a_newer_query", async () => {
  const notes = [makeNote(1, { title: "Kahve notu" }, { body: "kahve sade" }), makeNote(2, { title: "Çay notu" }, { body: "çay demli" })];
  const { bridge, user } = setup({ notes });
  await screen.findByText("2 not gösteriliyor.");
  const release = bridge.memory.hold("memory_search");
  const input = screen.getByLabelText("Hafızada ara");
  await user.type(input, "kahve");
  await waitFor(() => expect(callsOf(bridge, "memory_search")).toHaveLength(1));
  await user.clear(input);
  await user.type(input, "çay");
  await waitFor(() => expect(callsOf(bridge, "memory_search")).toHaveLength(2));
  await screen.findByRole("button", { name: /Çay notu/ });
  await act(async () => { release(); });
  // Geç gelen "kahve" yanıtı yeni aramanın sonucunu ezmez.
  expect(screen.queryByRole("button", { name: /Kahve notu/ })).toBeNull();
  expect(screen.getByRole("button", { name: /Çay notu/ })).toBeInTheDocument();
});

it("filters_by_type_project_and_visibility", async () => {
  const notes = [
    makeNote(1, { memory_type: "rule", title: "Kural notu", project: "Ultron", visibility: "private", remote_allowed: false }),
    makeNote(2, { memory_type: "user", title: "Kullanıcı notu", visibility: "shared", remote_allowed: true }),
  ];
  const { bridge, user } = setup({ notes });
  await screen.findByText("2 not gösteriliyor.");
  await user.selectOptions(screen.getByLabelText("Tür"), "rule");
  await screen.findByText("1 not gösteriliyor.");
  expect(callsOf(bridge, "memory_list").at(-1)!.args[0]).toMatchObject({ memory_type: "rule" });
  await user.selectOptions(screen.getByLabelText("Tür"), "");
  await screen.findByText("2 not gösteriliyor.");
  await user.selectOptions(screen.getByLabelText("Görünürlük"), "remote");
  expect(await screen.findByText(/1 not gösteriliyor/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: /Kullanıcı notu/ })).toBeInTheDocument();
  await user.selectOptions(screen.getByLabelText("Görünürlük"), "");
  await user.type(screen.getByLabelText("Proje"), "Ultron");
  await waitFor(() => expect(callsOf(bridge, "memory_list").at(-1)!.args[0]).toMatchObject({ project: "Ultron" }));
  await screen.findByText("1 not gösteriliyor.");
  expect(screen.getByRole("button", { name: /Kural notu/ })).toBeInTheDocument();
});

it("quick_capture_shortcut_opens_dialog_and_escape_writes_nothing_and_returns_focus", async () => {
  const fetchSpy = vi.spyOn(globalThis, "fetch");
  const { bridge, user } = setup({ notes: [] });
  await screen.findByText("Henüz not yok");
  const opener = screen.getByRole("button", { name: "Hızlı not" });
  opener.focus();
  await user.keyboard("{Control>}{Shift>}n{/Shift}{/Control}");
  const dialog = await screen.findByRole("dialog", { name: "Hızlı not" });
  await waitFor(() => expect(within(dialog).getByLabelText("Not metni veya bağlantı")).toHaveFocus());
  await user.type(within(dialog).getByLabelText("Not metni veya bağlantı"), "yazılmamalı");
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Hızlı not" })).toBeNull());
  expect(callsOf(bridge, "memory_capture")).toHaveLength(0);
  expect(opener).toHaveFocus();
  // Vazgeç düğmesi de yazmaz.
  await user.click(opener);
  await user.click(await screen.findByRole("button", { name: "Vazgeç" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Hızlı not" })).toBeNull());
  expect(callsOf(bridge, "memory_capture")).toHaveLength(0);
  expect(fetchSpy).not.toHaveBeenCalled();
});

it("quick_capture_does_not_read_clipboard_or_fetch_links_and_saves_verbatim", async () => {
  const readText = vi.fn();
  Object.defineProperty(navigator, "clipboard", { value: { readText, read: readText }, configurable: true });
  const fetchSpy = vi.spyOn(globalThis, "fetch");
  const { bridge, user } = setup({ notes: [] });
  await screen.findByText("Henüz not yok");
  await user.click(screen.getByRole("button", { name: "Hızlı not" }));
  const dialog = await screen.findByRole("dialog", { name: "Hızlı not" });
  await user.type(within(dialog).getByLabelText("Not metni veya bağlantı"), "https://example.invalid/sayfa");
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  await screen.findByText("Not kaydedildi: https://example.invalid/sayfa");
  expect(callsOf(bridge, "memory_capture")).toHaveLength(1);
  expect((callsOf(bridge, "memory_capture")[0]!.args[0] as MemoryCaptureArgs).text).toBe("https://example.invalid/sayfa");
  expect(readText).not.toHaveBeenCalled();
  expect(fetchSpy).not.toHaveBeenCalled();
  // Kayıt sonrası liste servisten yeniden okunur.
  expect(await screen.findByRole("button", { name: /https:\/\/example\.invalid\/sayfa/ })).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Hızlı not" })).toBeNull());
});

it("quick_capture_failure_keeps_text_never_shows_success_and_retry_reuses_request_id", async () => {
  const { bridge, user } = setup({ notes: [] });
  await screen.findByText("Henüz not yok");
  bridge.memory.fail("memory_capture", { kind: "daemon", message: "hafıza servisi kullanılamıyor" });
  await user.click(screen.getByRole("button", { name: "Hızlı not" }));
  const dialog = await screen.findByRole("dialog", { name: "Hızlı not" });
  const field = within(dialog).getByLabelText("Not metni veya bağlantı");
  await user.type(field, "kalıcı olmalı");
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("Hafıza servisi şu an kullanılamıyor");
  expect(screen.queryByText(/Not kaydedildi/)).toBeNull();
  expect(field).toHaveValue("kalıcı olmalı");
  expect(screen.getByRole("dialog", { name: "Hızlı not" })).toBeInTheDocument();
  // Aynı metinle yeniden deneme aynı istek kimliğini kullanır; metin değişirse yenisi üretilir.
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  await within(dialog).findByRole("alert");
  const ids = callsOf(bridge, "memory_capture").map((call) => (call.args[0] as MemoryCaptureArgs).request_id);
  expect(ids).toHaveLength(2);
  expect(ids[0]).toBe(ids[1]);
  await user.type(field, " daha");
  bridge.memory.fail("memory_capture", null);
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  await screen.findByText("Not kaydedildi: kalıcı olmalı daha");
  const all = callsOf(bridge, "memory_capture").map((call) => (call.args[0] as MemoryCaptureArgs).request_id);
  expect(all[2]).not.toBe(all[1]);
});

it("quick_capture_double_submit_sends_one_request", async () => {
  const { bridge, user } = setup({ notes: [] });
  await screen.findByText("Henüz not yok");
  const release = bridge.memory.hold("memory_capture");
  await user.click(screen.getByRole("button", { name: "Hızlı not" }));
  const dialog = await screen.findByRole("dialog", { name: "Hızlı not" });
  await user.type(within(dialog).getByLabelText("Not metni veya bağlantı"), "tek kayıt");
  const form = within(dialog).getByRole("button", { name: "Kaydet" }).closest("form")!;
  fireEvent.submit(form);
  fireEvent.submit(form);
  fireEvent.submit(form);
  await waitFor(() => expect(within(dialog).getByRole("button", { name: "Kaydet" })).toBeDisabled());
  expect(callsOf(bridge, "memory_capture")).toHaveLength(1);
  // Kayıt sürerken Escape iptal etmez: sonuç belirsiz bırakılmaz.
  await user.keyboard("{Escape}");
  expect(screen.getByRole("dialog", { name: "Hızlı not" })).toBeInTheDocument();
  await act(async () => { release(); });
  await screen.findByText("Not kaydedildi: tek kayıt");
  expect(callsOf(bridge, "memory_capture")).toHaveLength(1);
  expect(bridge.memory.notes()).toHaveLength(1);
});

it("suggestion_accept_and_reject_resolve_with_candidate_hash_and_refresh_the_list", async () => {
  const first = makeSuggestion(1);
  const second = makeSuggestion(2);
  const { bridge, user } = setup({ notes: [], suggestions: [first, second] });
  const accept = await screen.findByRole("article", { name: "Örnek öneri 1" });
  await user.click(within(accept).getByRole("button", { name: "Onayla" }));
  await screen.findByText("Öneri onaylandı; yeni not hafızaya eklendi.");
  expect(callsOf(bridge, "memory_resolve_suggestion")[0]!.args[0]).toMatchObject({
    id: first.id, accept: true, expected_candidate_hash: first.candidate_hash,
  });
  expect(await screen.findByRole("button", { name: /Örnek öneri 1/ })).toBeInTheDocument();
  const reject = await screen.findByRole("article", { name: "Örnek öneri 2" });
  await user.click(within(reject).getByRole("button", { name: "Reddet" }));
  await screen.findByText("Öneri reddedildi; hiçbir not yazılmadı.");
  expect(screen.queryByRole("button", { name: /Örnek öneri 2/ })).toBeNull();
  expect(bridge.memory.notes()).toHaveLength(1);
});

it("suggestion_double_click_race_sends_one_decision_and_first_decision_stands", async () => {
  const suggestion = makeSuggestion(1);
  const { bridge, user } = setup({ notes: [], suggestions: [suggestion] });
  const card = await screen.findByRole("article", { name: "Örnek öneri 1" });
  const release = bridge.memory.hold("memory_resolve_suggestion");
  await user.click(within(card).getByRole("button", { name: "Onayla" }));
  expect(within(card).getByRole("button", { name: "Onayla" })).toBeDisabled();
  expect(within(card).getByRole("button", { name: "Reddet" })).toBeDisabled();
  fireEvent.click(within(card).getByRole("button", { name: "Reddet" }));
  fireEvent.click(within(card).getByRole("button", { name: "Onayla" }));
  expect(callsOf(bridge, "memory_resolve_suggestion")).toHaveLength(1);
  await act(async () => { release(); });
  await screen.findByText("Öneri onaylandı; yeni not hafızaya eklendi.");
  expect(callsOf(bridge, "memory_resolve_suggestion")).toHaveLength(1);
});

it("suggestion_decided_elsewhere_reports_the_first_decision_without_claiming_success", async () => {
  const suggestion = makeSuggestion(1);
  const { bridge, user } = setup({ notes: [], suggestions: [suggestion] });
  const card = await screen.findByRole("article", { name: "Örnek öneri 1" });
  // Başka bir istemci (ör. Telegram) önerinin ilk kararını verdi.
  await bridge.memoryResolveSuggestion({ request_id: "baska-istemci", id: suggestion.id, accept: false, expected_candidate_hash: suggestion.candidate_hash });
  await user.click(within(card).getByRole("button", { name: "Onayla" }));
  await screen.findByText("Öneri zaten reddedilmişti; ilk karar geçerli, hiçbir not yazılmadı.");
  expect(bridge.memory.notes()).toHaveLength(0);
});

it("suggestion_conflict_and_errors_are_shown_and_never_accepted_silently", async () => {
  const target = makeNote(1);
  const update = makeSuggestion(1, { candidate: { ...makeSuggestion(1).candidate, target: { kind: "update", id: target.item.id, expected_revision: 1 }, title: "Güncelleme önerisi" } });
  const { bridge, user } = setup({ notes: [target], suggestions: [update, makeSuggestion(2)] });
  const card = await screen.findByRole("article", { name: "Güncelleme önerisi" });
  expect(within(card).getByText("Mevcut notu değiştirir (sürüm 1)")).toBeInTheDocument();
  bridge.memory.editExternally(target.item.id, "Dışarıdan değişti");
  await user.click(within(card).getByRole("button", { name: "Onayla" }));
  await screen.findByText(/Öneri çakıştı/);
  expect(bridge.memory.notes()[0]!.item.title).toBe("Dışarıdan değişti");
  const other = await screen.findByRole("article", { name: "Örnek öneri 2" });
  bridge.memory.fail("memory_resolve_suggestion", { kind: "protocol", message: "onaylayıcı yanıtı alınamadı" });
  await user.click(within(other).getByRole("button", { name: "Onayla" }));
  expect(await within(other).findByRole("alert")).toHaveTextContent("onaylayıcı yanıtı alınamadı");
  // Hata onay sayılmaz: öneri bekleyenlerde kalır.
  expect(screen.getByRole("article", { name: "Örnek öneri 2" })).toBeInTheDocument();
});

it("edit_uses_expected_revision_updates_list_and_shows_conflict_on_mismatch", async () => {
  const note = makeNote(1);
  const { bridge, user } = setup({ notes: [note] });
  await user.click(await screen.findByRole("button", { name: /Örnek not 1/ }));
  let dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Düzenle" }));
  const title = within(dialog).getByLabelText("Başlık");
  await user.clear(title);
  await user.type(title, "Yeni başlık");
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  await within(dialog).findByText("Not güncellendi (sürüm 2).");
  expect(callsOf(bridge, "memory_update")[0]!.args[0]).toMatchObject({ id: note.item.id, expected_revision: 1, patch: { title: "Yeni başlık" } });
  expect(Object.keys((callsOf(bridge, "memory_update")[0]!.args[0] as { patch: object }).patch)).toEqual(["title"]);
  expect(await screen.findByRole("button", { name: /Yeni başlık/ })).toBeInTheDocument();
  // Dışarıdan değişim: eski revision ile kayıt conflict olur, sessizce ezilmez.
  bridge.memory.editExternally(note.item.id, "Dış düzenleme");
  await user.click(within(dialog).getByRole("button", { name: "Düzenle" }));
  const again = within(dialog).getByLabelText("Başlık");
  await user.clear(again);
  await user.type(again, "Benim sürümüm");
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("başka bir yerde değişmiş");
  expect(within(dialog).queryByText(/Not güncellendi \(sürüm 4\)/)).toBeNull();
  expect(bridge.memory.notes()[0]!.item.title).toBe("Dış düzenleme");
  await user.click(within(dialog).getByRole("button", { name: "Güncel hâli yükle" }));
  await within(dialog).findByText(/Güncel hâli yüklendi \(sürüm 3\)/);
  expect(within(dialog).getByRole("heading", { name: "Dış düzenleme" })).toBeInTheDocument();
  dialog = detailDialog();
  expect(dialog).toBeInTheDocument();
});

it("failed_edit_save_never_shows_success", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1)] });
  await user.click(await screen.findByRole("button", { name: /Örnek not 1/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Düzenle" }));
  bridge.memory.fail("memory_update", { kind: "daemon", message: "hafıza indeksi hazır değil" });
  await user.type(within(dialog).getByLabelText("Özet"), " ek");
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("dizini hazır değil");
  expect(within(dialog).queryByText(/Not güncellendi/)).toBeNull();
  expect(within(dialog).getByRole("button", { name: "Kaydet" })).toBeEnabled();
});

it("trash_failure_keeps_the_note_and_success_removes_it", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1), makeNote(2)] });
  await user.click(await screen.findByRole("button", { name: /Örnek not 2/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Ultron çöpüne taşı" }));
  expect(callsOf(bridge, "memory_delete")).toHaveLength(0);
  bridge.memory.fail("memory_delete", { kind: "protocol", message: "onaylayıcı yanıtı alınamadı" });
  await user.click(within(dialog).getByRole("button", { name: "Evet, çöpe taşı" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("onaylayıcı yanıtı alınamadı");
  expect(bridge.memory.notes()).toHaveLength(2);
  bridge.memory.fail("memory_delete", null);
  await user.click(within(dialog).getByRole("button", { name: "Evet, çöpe taşı" }));
  await waitFor(() => expect(bridge.memory.notes()).toHaveLength(1));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Not ayrıntısı" })).toBeNull());
  await waitFor(() => expect(screen.queryByRole("button", { name: /Örnek not 2/ })).toBeNull());
  expect(callsOf(bridge, "memory_delete")[1]!.args[0]).toMatchObject({ id: noteId(2), expected_revision: 1 });
});

it("index_rebuild_and_stale_states_reflect_the_backend", async () => {
  const stale = makeNote(1, { index_state: "stale" });
  const { bridge, user } = setup({ notes: [makeNote(2), stale] });
  await screen.findByText("1 not gösteriliyor.");
  expect(screen.queryByRole("button", { name: /Örnek not 1/ })).toBeNull();
  await act(async () => {
    bridge.emit({ id: "idx", chat_id: "", session_id: null, seq: 1, ts: new Date().toISOString(), kind: "memory_index_status_changed", payload: { type: "memory_index_status_changed", status: "rebuilding", pending: 3 } });
  });
  expect(await screen.findByText(/Hafıza dizini yeniden kuruluyor.*3 bekliyor/)).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Hafızayı yenile" }));
  await screen.findByText(/Hafıza yenilendi: 2 not tarandı, 1 değişti, 0 çakışma, 0 karantina\./);
  expect(screen.queryByText(/yeniden kuruluyor/)).toBeNull();
  expect(await screen.findByRole("button", { name: /Örnek not 1/ })).toBeInTheDocument();
});

it("detail_explains_stale_conflict_and_quarantine_states", async () => {
  for (const [state, text] of [["stale", /son hâlini henüz yansıtmıyor/], ["conflict", /çakışma durumunda/], ["quarantined", /karantinada/]] as const) {
    const bridge = createFakeBridge({ memory: { notes: [makeNote(1, { index_state: state })] } });
    const view = render(<NoteDetail bridge={bridge} id={noteId(1)} guard={{ current: null }} onClose={() => undefined} onChanged={() => undefined} />);
    expect(await screen.findByText(text)).toBeInTheDocument();
    view.unmount();
  }
});

it("refresh_reports_counts_and_points_to_the_real_problem_list", async () => {
  const problems = [
    { kind: "quarantined" as const, locator: "inbox/bozuk.md", code: "invalid_yaml" as const, message: "Notun ön bilgisi (YAML) çözümlenemedi." },
    { kind: "conflict" as const, locator: "me/kopya.md", code: "duplicate_id" as const, message: "Aynı kimliğe sahip birden fazla not var." },
  ];
  const { user } = setup({ notes: [makeNote(1)], problems });
  await screen.findByText("1 not gösteriliyor.");
  await user.click(screen.getByRole("button", { name: "Hafızayı yenile" }));
  const text = await screen.findByText(/1 çakışma, 1 karantina\./);
  expect(text).toHaveTextContent("Dizine alınamayan dosyalar");
  expect(text).not.toHaveTextContent("henüz yok");
});

it("problem_list_shows_quarantine_and_conflict_files_with_filters_and_safe_text", async () => {
  const problems = [
    { kind: "quarantined" as const, locator: "inbox/bozuk.md", code: "invalid_yaml" as const, message: "Notun ön bilgisi (YAML) çözümlenemedi." },
    { kind: "conflict" as const, locator: "me/kopya.md", code: "duplicate_id" as const, message: "Aynı kimliğe sahip birden fazla not var." },
    { kind: "quarantined" as const, locator: "<img src=x onerror=window.__pwned=1>.md", code: "secret_detected" as const, message: "<script>window.__pwned=2</script>" },
  ];
  const { user, view } = setup({ notes: [makeNote(1)], problems });
  const section = (await screen.findByRole("group", { name: "Dosya durumu süzgeci" })).closest("section")!;
  expect(within(section).getByText("inbox/bozuk.md")).toBeInTheDocument();
  expect(within(section).getByText("me/kopya.md")).toBeInTheDocument();
  expect(within(section).getByRole("button", { name: "Karantina (2)" })).toBeInTheDocument();
  await user.click(within(section).getByRole("button", { name: "Çakışma (1)" }));
  expect(within(section).getByText("me/kopya.md")).toBeInTheDocument();
  expect(within(section).queryByText("inbox/bozuk.md")).toBeNull();
  await user.click(within(section).getByRole("button", { name: "Karantina (2)" }));
  expect(within(section).queryByText("me/kopya.md")).toBeNull();
  // Konum ve mesaj düz metindir; yürütülmez, ham içerik alanı yoktur.
  expect(view.container.querySelector("img, script")).toBeNull();
  expect((window as unknown as { __pwned?: number }).__pwned).toBeUndefined();
  // Sorunlu dosyalar not listesinde görünmez.
  expect(screen.queryByRole("button", { name: /bozuk/ })).toBeNull();
});

it("problem_list_empty_not_scanned_and_error_states_reflect_the_backend", async () => {
  const empty = setup({ notes: [makeNote(1)], problems: [] });
  expect(await screen.findByText("Çakışma veya karantinada dosya yok.")).toBeInTheDocument();
  empty.view.unmount();
  const unscanned = setup({ notes: [makeNote(1)] });
  expect(await screen.findByText(/Servis kasa taramasını henüz tamamlamadı/)).toBeInTheDocument();
  await unscanned.user.click(screen.getByRole("button", { name: "Hafızayı yenile" }));
  expect(await screen.findByText("Çakışma veya karantinada dosya yok.")).toBeInTheDocument();
  unscanned.view.unmount();
  const broken = setup({ notes: [makeNote(1)] });
  broken.bridge.memory.fail("memory_problems", { kind: "daemon", message: "hafıza servisi kullanılamıyor" });
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  const alerts = await screen.findAllByRole("alert");
  expect(alerts.some((alert) => /Hafıza servisi şu an kullanılamıyor/.test(alert.textContent ?? ""))).toBe(true);
  expect(screen.queryByText("Çakışma veya karantinada dosya yok.")).toBeNull();
});

it("refresh_picks_up_newly_quarantined_files", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1)], problems: [] });
  expect(await screen.findByText("Çakışma veya karantinada dosya yok.")).toBeInTheDocument();
  bridge.memory.setProblems([{ kind: "quarantined", locator: "inbox/yeni.md", code: "secret_detected", message: "Gizli bilgi şüphesi." }]);
  await user.click(screen.getByRole("button", { name: "Hafızayı yenile" }));
  expect(await screen.findByText("inbox/yeni.md")).toBeInTheDocument();
});

it("problem_list_marks_an_incomplete_scan_and_never_calls_it_clean", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1)], problems: [] });
  expect(await screen.findByText("Çakışma veya karantinada dosya yok.")).toBeInTheDocument();
  bridge.memory.setScanComplete(false);
  await user.click(screen.getByRole("button", { name: "Hafızayı yenile" }));
  const alerts = await screen.findAllByRole("alert");
  expect(alerts.some((alert) => /Tarama tamamlanmadı, liste eksik olabilir/.test(alert.textContent ?? ""))).toBe(true);
  expect(screen.queryByText("Çakışma veya karantinada dosya yok.")).toBeNull();
  expect(screen.getByText(/sorun yok denemez/)).toBeInTheDocument();
});

it("problem_list_retry_drops_a_stale_response_that_arrives_after_a_newer_one", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1)], problems: [{ kind: "conflict", locator: "me/eski.md", code: "duplicate_id", message: "Aynı kimliğe sahip birden fazla not var." }] });
  await screen.findByText("me/eski.md");
  bridge.memory.fail("memory_problems", { kind: "daemon", message: "hafıza servisi kullanılamıyor" });
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  const retry = await screen.findByRole("button", { name: "Yeniden dene" });
  bridge.memory.fail("memory_problems", null);
  const releaseSlow = bridge.memory.hold("memory_problems");
  await user.click(retry); // yavaş (eski) yanıt tutulur
  bridge.memory.setProblems([{ kind: "quarantined", locator: "inbox/yeni.md", code: "secret_detected", message: "Gizli bilgi şüphesi." }]);
  await user.click(screen.getByRole("button", { name: "Hafızayı yenile" }));
  expect(await screen.findByText("inbox/yeni.md")).toBeInTheDocument();
  await act(async () => { releaseSlow(); });
  expect(screen.getByText("inbox/yeni.md")).toBeInTheDocument();
  expect(screen.queryByText("me/eski.md")).toBeNull();
});

it("save_path_rejects_private_with_remote_even_if_the_form_is_submitted_directly", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1, { visibility: "private", remote_allowed: true })] });
  await user.click(await screen.findByRole("button", { name: /Örnek not 1/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Düzenle" }));
  await user.type(within(dialog).getByLabelText("Özet"), " ek");
  fireEvent.submit(within(dialog).getByRole("button", { name: "Kaydet" }).closest("form")!);
  expect((await within(dialog).findAllByRole("alert")).some((alert) => /Özel not uzaktan paylaşılamaz/.test(alert.textContent ?? ""))).toBe(true);
  expect(callsOf(bridge, "memory_update")).toHaveLength(0);
});

it("note_markdown_html_and_javascript_links_never_execute", async () => {
  const hostile = '<img src=x onerror="window.__pwned=1"><script>window.__pwned=2</script>[tıkla](javascript:window.__pwned=3) **kalın** <a href="javascript:window.__pwned=4">x</a>';
  const note = makeNote(1, { title: "<b>Başlık</b>", summary: hostile }, { body: hostile });
  const { user, view } = setup({ notes: [note] });
  const row = await screen.findByRole("button", { name: /Başlık/ });
  expect(row.querySelector("b, img, script, a")).toBeNull();
  await user.click(row);
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  const body = await within(dialog).findByLabelText("Not metni (düz metin)");
  expect(body.textContent).toBe(hostile);
  expect(body.querySelector("*")).toBeNull();
  expect(dialog.querySelector("img, script, a")).toBeNull();
  expect(view.container.querySelector("img, script, a")).toBeNull();
  expect((window as unknown as { __pwned?: number }).__pwned).toBeUndefined();
  await user.click(await within(dialog).findByRole("button", { name: "Düzenle" }));
  expect(within(dialog).getByLabelText("İçerik (düz metin)")).toHaveValue(hostile);
});

it("remote_allowed_without_explicit_visibility_shows_a_clear_warning", async () => {
  const note = makeNote(1, { visibility: "private", remote_allowed: true });
  const { user } = setup({ notes: [note] });
  expect(await screen.findByText(/uyarı: uzaktan izinli ama özel/)).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: /Örnek not 1/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  expect(await within(dialog).findByText(/uzaktan paylaşım izinli işaretli ama görünürlüğü açıkça seçilmemiş/)).toBeInTheDocument();
  expect(within(dialog).queryByText("Telegram'a açık")).toBeNull();
});

it("late_detail_response_for_a_previous_note_does_not_overwrite_the_current_one", async () => {
  const bridge = createFakeBridge({ memory: { notes: [makeNote(1), makeNote(2)] } });
  const guard = { current: null };
  const release = bridge.memory.hold("memory_get");
  const view = render(<NoteDetail bridge={bridge} id={noteId(1)} guard={guard} onClose={() => undefined} onChanged={() => undefined} />);
  await waitFor(() => expect(callsOf(bridge, "memory_get")).toHaveLength(1));
  view.rerender(<NoteDetail key="b" bridge={bridge} id={noteId(2)} guard={guard} onClose={() => undefined} onChanged={() => undefined} />);
  expect(await screen.findByRole("heading", { name: "Örnek not 2" })).toBeInTheDocument();
  await act(async () => { release(); });
  expect(screen.getByRole("heading", { name: "Örnek not 2" })).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: "Örnek not 1" })).toBeNull();
});

it("reconnect_refreshes_the_list", async () => {
  const { bridge } = setup({ notes: [makeNote(1)], notesOnReconnect: [makeNote(2)] });
  await screen.findByText("1 not gösteriliyor.");
  await act(async () => { bridge.emitDaemonState({ state: "ready" }); });
  await screen.findByText("2 not gösteriliyor.");
  expect(screen.getByRole("button", { name: /Örnek not 2/ })).toBeInTheDocument();
});

it("unsaved_edit_requires_a_second_close_to_discard", async () => {
  const { user } = setup({ notes: [makeNote(1)] });
  await user.click(await screen.findByRole("button", { name: /Örnek not 1/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Düzenle" }));
  await user.type(within(dialog).getByLabelText("Özet"), " yeni");
  await user.keyboard("{Escape}");
  expect(await within(dialog).findByText(/Kaydedilmemiş değişiklikler var/)).toBeInTheDocument();
  expect(screen.getByRole("dialog", { name: "Not ayrıntısı" })).toBeInTheDocument();
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Not ayrıntısı" })).toBeNull());
  // Odak, detayı açan satıra döner.
  expect(screen.getByRole("button", { name: /Örnek not 1/ })).toHaveFocus();
});

// --- Düzeltme turu 1 ---

it("paging_is_locked_while_a_new_query_loads_and_never_sends_an_old_cursor", async () => {
  const notes = Array.from({ length: 45 }, (_, i) => makeNote(i + 1, { memory_type: i % 2 ? "rule" : "user" }));
  const { bridge, user } = setup({ notes });
  await screen.findByText("20 not gösteriliyor.");
  await settled(bridge);
  expect(screen.getByRole("button", { name: "Daha fazla not" })).toBeEnabled();
  const base = callsOf(bridge, "memory_list").length;
  const release = bridge.memory.hold("memory_list");
  await user.selectOptions(screen.getByLabelText("Tür"), "rule");
  await waitFor(() => expect(callsOf(bridge, "memory_list")).toHaveLength(base + 1));
  // Yeni sorgunun ilk sayfası gelmeden eski imleçle sayfalama yapılamaz.
  expect(screen.queryByRole("button", { name: "Daha fazla not" })).toBeNull();
  await act(async () => { release(); });
  await screen.findByRole("button", { name: "Daha fazla not" });
  const cursors = callsOf(bridge, "memory_list").map((call) => (call.args[0] as { cursor?: string; memory_type?: string }));
  expect(cursors.filter((args) => args.memory_type === "rule" && args.cursor !== undefined)).toHaveLength(0);
});

it("private_note_with_remote_flag_can_be_fixed_by_turning_the_flag_off_and_filter_excludes_it", async () => {
  const note = makeNote(1, { visibility: "private", remote_allowed: true });
  const { bridge, user } = setup({ notes: [note, makeNote(2)] });
  await screen.findByText("2 not gösteriliyor.");
  await user.selectOptions(screen.getByLabelText("Görünürlük"), "remote");
  await screen.findByText(/1 not gösteriliyor/);
  expect(screen.queryByRole("button", { name: /Örnek not 1/ })).toBeNull();
  await user.selectOptions(screen.getByLabelText("Görünürlük"), "");
  await user.click(await screen.findByRole("button", { name: /Örnek not 1/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Düzenle" }));
  const check = within(dialog).getByRole("checkbox", { name: /Telegram bu notu görebilir/ });
  expect(check).toBeEnabled();
  expect(check).toBeChecked();
  expect(within(dialog).getByRole("button", { name: "Kaydet" })).toBeDisabled();
  await user.click(check);
  await user.click(within(dialog).getByRole("button", { name: "Kaydet" }));
  await within(dialog).findByText("Not güncellendi (sürüm 2).");
  expect(callsOf(bridge, "memory_update")[0]!.args[0]).toMatchObject({ patch: { remote_allowed: false } });
  expect(within(dialog).queryByText(/uzaktan paylaşım izinli işaretli/)).toBeNull();
});

it("trash_retry_reuses_the_request_id_so_a_lost_success_response_reconciles", async () => {
  const { bridge, user } = setup({ notes: [makeNote(1)] });
  await user.click(await screen.findByRole("button", { name: /Örnek not 1/ }));
  const dialog = await screen.findByRole("dialog", { name: "Not ayrıntısı" });
  await user.click(await within(dialog).findByRole("button", { name: "Ultron çöpüne taşı" }));
  bridge.memory.loseResponse("memory_delete");
  await user.click(within(dialog).getByRole("button", { name: "Evet, çöpe taşı" }));
  expect(await within(dialog).findByRole("alert")).toHaveTextContent("onaylayıcı yanıtı alınamadı");
  // Daemon silmeyi tamamladı ama yanıt kayboldu; aynı kimlikle yeniden deneme başarı olarak uzlaşır.
  expect(bridge.memory.notes()).toHaveLength(0);
  await user.click(within(dialog).getByRole("button", { name: "Evet, çöpe taşı" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Not ayrıntısı" })).toBeNull());
  const ids = callsOf(bridge, "memory_delete").map((call) => (call.args[0] as { request_id: string }).request_id);
  expect(ids).toHaveLength(2);
  expect(ids[0]).toBe(ids[1]);
});

// --- Değişim günlüğü yoklaması (C4) ---
it("change_poll_shows_a_new_background_suggestion_without_manual_refresh", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const { bridge } = setup({ notes: [makeNote(1)], suggestions: [] });
    await screen.findByText("1 not gösteriliyor.");
    // İlk yoklama taban çizgisidir (imleç yok): liste yeniden okunmaz.
    await waitFor(() => expect(callsOf(bridge, "memory_changes_since").length).toBe(1));
    const listCalls = callsOf(bridge, "memory_list").length;
    expect(screen.queryByText("Örnek öneri 1")).toBeNull();
    bridge.memory.addSuggestion(makeSuggestion(1));
    await act(async () => { await vi.advanceTimersByTimeAsync(3100); });
    expect(await screen.findByText("Örnek öneri 1")).toBeInTheDocument();
    expect(callsOf(bridge, "memory_list").length).toBeGreaterThan(listCalls);
    expect(callsOf(bridge, "memory_changes_since")[1]!.args[0]).toBe(0);
  } finally {
    vi.useRealTimers();
  }
});

it("change_poll_survives_outage_and_reconciles_after_reconnect", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const { bridge } = setup({ notes: [makeNote(1)], suggestions: [] });
    await screen.findByText("1 not gösteriliyor.");
    await waitFor(() => expect(callsOf(bridge, "memory_changes_since").length).toBe(1));
    bridge.memory.fail("memory_changes_since", { kind: "daemon_unavailable", message: "servis kapalı" } as never);
    bridge.memory.addSuggestion(makeSuggestion(2));
    await act(async () => { await vi.advanceTimersByTimeAsync(3100); });
    expect(screen.queryByText("Örnek öneri 2")).toBeNull();
    bridge.memory.fail("memory_changes_since", null);
    await act(async () => { bridge.emitDaemonState({ state: "ready" }); });
    expect(await screen.findByText("Örnek öneri 2")).toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});

it("change_arriving_before_the_baseline_cursor_is_not_lost", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const bridge = createFakeBridge({ memory: { notes: [makeNote(1)], suggestions: [] } });
    // Taban yoklamasının yanıtı tutulur; değişiklik, taban imleci okunduktan sonra ama
    // yanıt ulaşmadan önce düşer ve tabana gömülür.
    const release = bridge.memory.hold("memory_changes_since");
    const store = createAppStore(bridge);
    render(<StoreProvider value={store}><QuickCaptureProvider><MemoryBoard /></QuickCaptureProvider></StoreProvider>);
    await screen.findByText("1 not gösteriliyor.");
    await waitFor(() => expect(callsOf(bridge, "memory_changes_since").length).toBe(1));
    await screen.findByText("Henüz öneri yok", { exact: false }).catch(() => undefined);
    bridge.memory.addSuggestion(makeSuggestion(3));
    // Yeniden bakış: taban sonucu değişikliği içermiyor (hesaplama tutma öncesinde yapıldı).
    await act(async () => { release(); });
    expect(await screen.findByText("Örnek öneri 3")).toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});
