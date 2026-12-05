import { useCallback, useEffect, useId, useRef, useState, type FormEvent, type MutableRefObject } from "react";
import type { Bridge, MemoryItemDetail, MemoryPatch, MemorySensitivity, MemoryVisibility } from "../../lib/bridge";
import { chatPath, navigate } from "../../state/router";
import { CapsuleButton, Chip } from "../../ui";
import {
  CLAIM_LABEL, INDEX_LABEL, REMOTE_WARNING, SENSITIVITY_LABEL, TYPE_LABEL, VISIBILITY_LABEL,
  classifyError, describeMemoryError, describeSource, isStale, newRequestId, parseTags, remoteWithoutVisibility,
} from "./model";

interface Draft {
  title: string;
  summary: string;
  body: string;
  tags: string;
  project: string;
  visibility: MemoryVisibility;
  remote_allowed: boolean;
  sensitivity: MemorySensitivity;
}

const toDraft = (detail: MemoryItemDetail): Draft => ({
  title: detail.item.title, summary: detail.item.summary, body: detail.body, tags: detail.item.tags.join(", "),
  project: detail.item.project ?? "", visibility: detail.item.visibility, remote_allowed: detail.item.remote_allowed,
  sensitivity: detail.item.sensitivity,
});

/** Yalnız değişen alanları içeren yama; boşsa `null`. */
export function buildPatch(detail: MemoryItemDetail, draft: Draft): MemoryPatch | null {
  const patch: MemoryPatch = {};
  const { item } = detail;
  if (draft.title.trim() !== item.title) patch.title = draft.title.trim();
  if (draft.summary !== item.summary) patch.summary = draft.summary;
  if (draft.body !== detail.body) patch.body = draft.body;
  const tags = parseTags(draft.tags);
  if (JSON.stringify(tags) !== JSON.stringify(item.tags)) patch.tags = tags;
  const project = draft.project.trim() || null;
  if (project !== item.project) patch.project = project;
  if (draft.visibility !== item.visibility) patch.visibility = draft.visibility;
  if (draft.remote_allowed !== item.remote_allowed) patch.remote_allowed = draft.remote_allowed;
  if (draft.sensitivity !== item.sensitivity) patch.sensitivity = draft.sensitivity;
  return Object.keys(patch).length ? patch : null;
}

const when = (iso: string) => {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? "—" : date.toLocaleString("tr-TR");
};

type Load = { status: "loading" } | { status: "error"; message: string } | { status: "ready"; detail: MemoryItemDetail };

export function NoteDetail({ bridge, id, guard, onClose, onChanged }: {
  bridge: Bridge;
  id: string;
  /** Üst Sheet kapanmadan önce çağırır: `false` dönerse kapanma ertelenir (kaydedilmemiş taslak, süren işlem). */
  guard: MutableRefObject<(() => boolean) | null>;
  onClose: () => void;
  onChanged: () => void;
}) {
  const [load, setLoad] = useState<Load>({ status: "loading" });
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<{ message: string; conflict: boolean } | null>(null);
  const [notice, setNotice] = useState("");
  const [discardWarning, setDiscardWarning] = useState(false);
  const [deleteStage, setDeleteStage] = useState<"idle" | "confirm" | "deleting">("idle");
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const generation = useRef(0);
  const attempt = useRef<{ key: string; id: string } | null>(null);
  const busy = useRef(false);
  // Çöpe taşıma yeniden denemesi aynı nota+sürüm için aynı istek kimliğini kullanır (yanıt kaybında uzlaşma).
  const deleteAttempt = useRef<{ key: string; id: string } | null>(null);
  const ids = useId();

  const reload = useCallback(async () => {
    const mine = ++generation.current;
    setLoad({ status: "loading" });
    try {
      const detail = await bridge.memoryGet(id);
      if (mine === generation.current) setLoad({ status: "ready", detail });
      return detail;
    } catch (err) {
      if (mine === generation.current) setLoad({ status: "error", message: describeMemoryError(err) });
      return null;
    }
  }, [bridge, id]);

  useEffect(() => {
    void reload();
    const counter = generation;
    return () => { counter.current++; };
  }, [reload]);

  const detail = load.status === "ready" ? load.detail : null;
  const patch = detail && draft && editing ? buildPatch(detail, draft) : null;

  useEffect(() => {
    guard.current = () => {
      if (busy.current) return false;
      if (editing && patch && !discardWarning) {
        setDiscardWarning(true);
        return false;
      }
      return true;
    };
    return () => { guard.current = null; };
  }, [guard, editing, patch, discardWarning]);

  function startEdit() {
    if (!detail) return;
    setDraft(toDraft(detail));
    setEditing(true);
    setSaveError(null);
    setNotice("");
    setDiscardWarning(false);
  }

  async function save(event: FormEvent) {
    event.preventDefault();
    if (!detail || !draft || busy.current) return;
    // Özel not uzaktan paylaşılamaz: düğme kapalı olsa da kayıt yolu da reddeder.
    if (draft.visibility === "private" && draft.remote_allowed) {
      setSaveError({ message: "Özel not uzaktan paylaşılamaz; paylaşımı kapat veya görünürlüğü değiştir.", conflict: false });
      return;
    }
    if (!patch) { setSaveError({ message: "Değişiklik yok.", conflict: false }); return; }
    if (draft.title.trim() === "") { setSaveError({ message: "Başlık boş olamaz.", conflict: false }); return; }
    busy.current = true;
    setSaving(true);
    setSaveError(null);
    const key = JSON.stringify({ revision: detail.item.revision, patch });
    if (!attempt.current || attempt.current.key !== key) attempt.current = { key, id: newRequestId("duz") };
    try {
      const updated = await bridge.memoryUpdate({
        request_id: attempt.current.id, id: detail.item.id, expected_revision: detail.item.revision, patch,
      });
      generation.current++;
      setLoad({ status: "ready", detail: updated });
      setEditing(false);
      setDraft(null);
      setNotice(`Not güncellendi (sürüm ${updated.item.revision}).`);
      onChanged();
    } catch (err) {
      setSaveError({ message: describeMemoryError(err), conflict: classifyError(err) === "conflict" });
    } finally {
      busy.current = false;
      setSaving(false);
    }
  }

  async function reloadAfterConflict() {
    setSaveError(null);
    setEditing(false);
    setDraft(null);
    const fresh = await reload();
    if (fresh) setNotice(`Güncel hâli yüklendi (sürüm ${fresh.item.revision}); değişikliklerin atıldı.`);
  }

  async function moveToTrash() {
    if (!detail || busy.current) return;
    busy.current = true;
    setDeleteStage("deleting");
    setDeleteError(null);
    const key = `${detail.item.id}:${detail.item.revision}`;
    if (!deleteAttempt.current || deleteAttempt.current.key !== key) deleteAttempt.current = { key, id: newRequestId("sil") };
    try {
      await bridge.memoryDelete({ request_id: deleteAttempt.current.id, id: detail.item.id, expected_revision: detail.item.revision });
      busy.current = false;
      onChanged();
      onClose();
    } catch (err) {
      // Başarısız silme notu kaldırılmış gibi göstermez.
      busy.current = false;
      setDeleteStage("confirm");
      setDeleteError(describeMemoryError(err));
    }
  }

  if (load.status === "loading") return <p role="status">Not okunuyor…</p>;
  if (load.status === "error") {
    return (
      <div role="alert" className="memory-detail">
        <p className="memory-error">{load.message}</p>
        <div className="memory-actions">
          <CapsuleButton variant="text" onClick={() => void reload()}>Yeniden dene</CapsuleButton>
          <CapsuleButton variant="text" onClick={onClose}>Kapat</CapsuleButton>
        </div>
      </div>
    );
  }
  const { item, body, receipts } = load.detail;
  return (
    <div className="memory-detail" aria-busy={saving || deleteStage === "deleting"}>
      <h4 className="memory-detail__title">{item.title}</h4>
      <div className="memory-chips">
        <Chip>{TYPE_LABEL[item.memory_type]}</Chip>
        <Chip>{VISIBILITY_LABEL[item.visibility]}</Chip>
        <Chip>{SENSITIVITY_LABEL[item.sensitivity]}</Chip>
        {item.remote_allowed && item.visibility !== "private" ? <Chip tone="orange">Telegram'a açık</Chip> : null}
        {item.index_state !== "indexed" ? <Chip tone="orange">{INDEX_LABEL[item.index_state]}</Chip> : null}
      </div>
      {remoteWithoutVisibility(item) ? <p className="memory-warning" role="note">{REMOTE_WARNING}</p> : null}
      {isStale(item.index_state) ? (
        <p className="memory-warning" role="status">Arama dizini bu notun son hâlini henüz yansıtmıyor; aramada çıkmayabilir. Hafıza ekranından "Hafızayı yenile" ile dizini düzelt.</p>
      ) : null}
      {item.index_state === "conflict" ? (
        <p className="memory-warning" role="status">Not çakışma durumunda (ör. kimlik çakışması). Ham içerik dizine alınmadı; düzenleme reddedilebilir.</p>
      ) : null}
      {item.index_state === "quarantined" ? (
        <p className="memory-warning" role="status">Not karantinada (gizli bilgi veya bozuk ön madde şüphesi). Dizine ve modele verilmez.</p>
      ) : null}
      <p className="memory-notice" role="status" aria-live="polite">{notice}</p>

      {editing && draft ? (
        <form className="memory-form" onSubmit={(event) => void save(event)}>
          <label htmlFor={`${ids}-title`}>Başlık</label>
          <input id={`${ids}-title`} className="quota-input" value={draft.title} maxLength={200} readOnly={saving}
            onChange={(event) => setDraft({ ...draft, title: event.target.value })} />
          <label htmlFor={`${ids}-summary`}>Özet</label>
          <textarea id={`${ids}-summary`} rows={2} value={draft.summary} readOnly={saving}
            onChange={(event) => setDraft({ ...draft, summary: event.target.value })} />
          <label htmlFor={`${ids}-body`}>İçerik (düz metin)</label>
          <textarea id={`${ids}-body`} rows={8} value={draft.body} readOnly={saving}
            onChange={(event) => setDraft({ ...draft, body: event.target.value })} />
          <label htmlFor={`${ids}-tags`}>Etiketler (virgülle)</label>
          <input id={`${ids}-tags`} className="quota-input" value={draft.tags} readOnly={saving}
            onChange={(event) => setDraft({ ...draft, tags: event.target.value })} />
          <label htmlFor={`${ids}-project`}>Proje</label>
          <input id={`${ids}-project`} className="quota-input" value={draft.project} readOnly={saving}
            onChange={(event) => setDraft({ ...draft, project: event.target.value })} />
          <label htmlFor={`${ids}-visibility`}>Görünürlük</label>
          <select id={`${ids}-visibility`} className="quota-input" value={draft.visibility} disabled={saving}
            onChange={(event) => {
              const visibility = event.target.value as MemoryVisibility;
              setDraft({ ...draft, visibility, remote_allowed: visibility === "private" ? false : draft.remote_allowed });
            }}>
            {(Object.keys(VISIBILITY_LABEL) as MemoryVisibility[]).map((value) => <option key={value} value={value}>{VISIBILITY_LABEL[value]}</option>)}
          </select>
          <label htmlFor={`${ids}-sensitivity`}>Hassasiyet</label>
          <select id={`${ids}-sensitivity`} className="quota-input" value={draft.sensitivity} disabled={saving}
            onChange={(event) => setDraft({ ...draft, sensitivity: event.target.value as MemorySensitivity })}>
            {(Object.keys(SENSITIVITY_LABEL) as MemorySensitivity[]).map((value) => <option key={value} value={value}>{SENSITIVITY_LABEL[value]}</option>)}
          </select>
          <label className="memory-check">
            <input type="checkbox" checked={draft.remote_allowed} // Mevcut açık bayrak özel notta KAPATILABİLİR; yalnız açmak engellenir.
              disabled={saving || (draft.visibility === "private" && !draft.remote_allowed)}
              onChange={(event) => setDraft({ ...draft, remote_allowed: event.target.checked })} />
            Telegram bu notu görebilir (uzaktan paylaşım)
          </label>
          <p className="memory-help">Özel notlar uzaktan paylaşılamaz. Telegram yalnız uzaktan paylaşımı açık ve görünürlüğü özel olmayan notları görür.</p>
          {draft.visibility === "private" && draft.remote_allowed ? <p role="alert" className="memory-error">Özel not uzaktan paylaşılamaz; paylaşımı kapat veya görünürlüğü değiştir.</p> : null}
          {saveError ? (
            <div role="alert" className="memory-error">
              <p>{saveError.message}</p>
              {saveError.conflict ? <CapsuleButton variant="text" onClick={() => void reloadAfterConflict()}>Güncel hâli yükle</CapsuleButton> : null}
            </div>
          ) : null}
          {discardWarning ? <p role="alert" className="memory-warning">Kaydedilmemiş değişiklikler var. Çıkmak için tekrar Kapat/Esc de ya da Vazgeç'e bas.</p> : null}
          <p role="status" className="memory-help">{saving ? "Kaydediliyor…" : ""}</p>
          <div className="memory-actions">
            <CapsuleButton variant="text" disabled={saving} onClick={() => { setEditing(false); setDraft(null); setSaveError(null); setDiscardWarning(false); }}>Vazgeç</CapsuleButton>
            <CapsuleButton type="submit" disabled={saving || !patch || (draft.visibility === "private" && draft.remote_allowed)}>Kaydet</CapsuleButton>
          </div>
        </form>
      ) : (
        <>
          {item.summary ? <p className="memory-summary">{item.summary}</p> : null}
          {/* Not içeriği her zaman düz metindir: Markdown/HTML ayrıştırılmaz, bağlantı açılmaz. */}
          <pre className="memory-body" tabIndex={0} aria-label="Not metni (düz metin)">{body || "Bu notun içeriği boş."}</pre>
          <dl className="memory-facts">
            <dt>Proje</dt><dd>{item.project ?? "Projesiz"}</dd>
            <dt>Etiketler</dt><dd>{item.tags.length ? item.tags.join(", ") : "Yok"}</dd>
            <dt>Sürüm</dt><dd>{item.revision}</dd>
            <dt>Oluşturuldu</dt><dd>{when(item.created_at)}</dd>
            <dt>Güncellendi</dt><dd>{when(item.updated_at)}</dd>
          </dl>
          <section aria-label="Kaynak makbuzları" className="memory-receipts">
            <h5>Kaynak makbuzları</h5>
            {receipts.length === 0 ? <p className="memory-help">Bu not için kanıt yok.</p> : null}
            {receipts.map((receipt) => (
              <article key={receipt.hash} className="memory-receipt">
                <p><strong>{describeSource(receipt.source)}</strong> · {CLAIM_LABEL[receipt.claim_status]} · {when(receipt.captured_at)}</p>
                {receipt.evidence_available ? <blockquote>{receipt.excerpt}</blockquote> : <p className="memory-help">Kanıt yok: kaynak artık okunamıyor.</p>}
                {receipt.source.kind === "event" ? (
                  <CapsuleButton variant="text" onClick={() => {
                    const source = receipt.source;
                    if (source.kind !== "event") return;
                    onClose();
                    navigate(chatPath(source.chat_id));
                  }}>Sohbete git</CapsuleButton>
                ) : null}
              </article>
            ))}
          </section>
          <div className="memory-actions">
            <CapsuleButton variant="text" onClick={onClose}>Kapat</CapsuleButton>
            <CapsuleButton onClick={startEdit} disabled={deleteStage === "deleting"}>Düzenle</CapsuleButton>
            {deleteStage === "idle" ? <CapsuleButton variant="danger" onClick={() => setDeleteStage("confirm")}>Ultron çöpüne taşı</CapsuleButton> : null}
          </div>
          {deleteStage !== "idle" ? (
            <div className="memory-confirm" role="group" aria-label="Çöpe taşıma onayı">
              <p>Bu not Ultron çöpüne taşınır ve hafızadan çıkar. Çöpten geri yükleme Ayarlar sayfasındaki çöp bölümündedir; geri yükleyince hafızayı yenilemen gerekir.</p>
              {deleteError ? <p role="alert" className="memory-error">{deleteError}</p> : null}
              <div className="memory-actions">
                <CapsuleButton variant="text" disabled={deleteStage === "deleting"} onClick={() => { setDeleteStage("idle"); setDeleteError(null); }}>Vazgeç</CapsuleButton>
                <CapsuleButton variant="danger" disabled={deleteStage === "deleting"} onClick={() => void moveToTrash()}>
                  {deleteStage === "deleting" ? "Taşınıyor…" : "Evet, çöpe taşı"}
                </CapsuleButton>
              </div>
            </div>
          ) : null}
        </>
      )}
    </div>
  );
}
