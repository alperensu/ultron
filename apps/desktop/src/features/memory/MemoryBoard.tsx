import { useCallback, useEffect, useRef, useState } from "react";
import { payloadOf, type MemoryIndexStatus, type MemoryItemView, type MemoryRefreshReport, type MemoryType } from "../../lib/bridge";
import { useStore } from "../../state/store";
import { CapsuleButton, EmptyState, GroupedList, Sheet } from "../../ui";
import { MemoryList } from "./MemoryList";
import { NoteDetail } from "./NoteDetail";
import { ProblemList } from "./ProblemList";
import { SuggestionList } from "./SuggestionList";
import { MEMORY_TYPES, TYPE_LABEL, VISIBILITY_LABEL, describeMemoryError, newRequestId } from "./model";
import { useQuickCapture } from "./QuickCapture";
import { useMemoryBoard, type VisibilityFilter } from "./useMemoryBoard";
import "./memory.css";

/** Servis olayları yalnız uyandırır; liste servisten yeniden okunur. */
const WAKE_EVENTS = new Set([
  "memory_item_changed", "memory_suggestion_created", "memory_suggestion_resolved", "memory_index_status_changed",
]);

/** Değişim günlüğü yoklama aralığı (Hafıza ekranı açıkken). */
const CHANGE_POLL_MS = 3000;

const INDEX_NOTE: Record<Exclude<MemoryIndexStatus, "ready">, string> = {
  rebuilding: "Hafıza dizini yeniden kuruluyor; arama sonuçları eksik olabilir.",
  degraded: "Hafıza dizini güncel değil; arama sonuçları eksik olabilir. “Hafızayı yenile” dizini düzeltir.",
};

function reportText(report: MemoryRefreshReport): string {
  const base = `Hafıza yenilendi: ${report.scanned} not tarandı, ${report.changed} değişti, ${report.conflicts} çakışma, ${report.quarantined} karantina.`;
  return report.conflicts + report.quarantined > 0
    ? `${base} Dizine alınamayan dosyalar aşağıdaki “Dizine alınamayan dosyalar” bölümünde listelenir; notlar listede ve aramada görünmez.`
    : base;
}

export function MemoryBoard() {
  const { bridge } = useStore();
  const capture = useQuickCapture();
  const [reloadToken, setReloadToken] = useState(0);
  const bump = useCallback(() => setReloadToken((token) => token + 1), []);
  const board = useMemoryBoard(bridge, reloadToken);
  const [selected, setSelected] = useState<string | null>(null);
  const guard = useRef<(() => boolean) | null>(null);
  const [indexStatus, setIndexStatus] = useState<{ status: MemoryIndexStatus; pending: number } | null>(null);
  const [refresh, setRefresh] = useState<{ running: boolean; message: string; error: string | null }>({ running: false, message: "", error: null });
  const refreshing = useRef(false);

  // Hızlı yakalama başarıyla kaydedilince liste servisten yeniden okunur.
  useEffect(() => { if (capture.savedVersion > 0) bump(); }, [capture.savedVersion, bump]);

  useEffect(() => {
    let disposed = false;
    const off: Array<() => void> = [];
    const track = (pending: Promise<() => void>) => {
      void pending.then((unsubscribe) => (disposed ? unsubscribe() : off.push(unsubscribe))).catch(() => undefined);
    };
    track(bridge.onEvent((event) => {
      if (disposed || !WAKE_EVENTS.has(event.kind)) return;
      const index = payloadOf<{ status?: MemoryIndexStatus; pending?: number }>(event, "memory_index_status_changed");
      if (index?.status) setIndexStatus({ status: index.status, pending: index.pending ?? 0 });
      bump();
    }));
    // Yeniden bağlanınca liste ve öneriler taze okunur.
    track(bridge.onDaemonState((state) => { if (!disposed && state.state === "ready") bump(); }));
    // Kalıcı değişim günlüğü yoklaması: arka plan önerisi, Telegram kararı ve dış değişiklik
    // elle yenilemeden görünür. Hata (bağlantı yok) sessizce atlanır; bağlanınca yeniden denenir.
    let cursor: number | undefined;
    let polling = false;
    const poll = async () => {
      if (disposed || polling || document.hidden) return;
      polling = true;
      try {
        const page = await bridge.memoryChangesSince(cursor);
        if (disposed) return;
        const first = cursor === undefined;
        cursor = page.next_cursor;
        // Taban çizgisi ilk kez alınınca bir kez yeniden okunur: ilk yükleme ile taban arasında
        // (veya ilk yoklama hatasından sonra) düşen değişiklik tabana gömülüp görünmez kalmasın.
        if (first || page.changes.length > 0) bump();
      } catch {
        /* sonraki turda yeniden denenir */
      } finally {
        polling = false;
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), CHANGE_POLL_MS);
    const onFocus = () => bump();
    window.addEventListener("focus", onFocus);
    return () => {
      disposed = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
      off.forEach((unsubscribe) => unsubscribe());
    };
  }, [bridge, bump]);

  const closeDetail = useCallback(() => {
    if (guard.current && !guard.current()) return;
    setSelected(null);
  }, []);

  async function refreshMemory() {
    if (refreshing.current) return;
    refreshing.current = true;
    setRefresh({ running: true, message: "", error: null });
    try {
      const report = await bridge.memoryRefresh(newRequestId("yenile"));
      setIndexStatus({ status: report.index_status, pending: 0 });
      setRefresh({ running: false, message: reportText(report), error: null });
      bump();
    } catch (err) {
      setRefresh({ running: false, message: "", error: describeMemoryError(err) });
    } finally {
      refreshing.current = false;
    }
  }

  const { state, rows } = board;
  const filtered = board.visibility !== "" || board.type !== "" || board.project.trim() !== "";
  const open = useCallback((item: MemoryItemView) => setSelected(item.id), []);

  return (
    <div className="memory-screen">
      <div className="memory-toolbar" role="search">
        <label className="memory-field memory-field--wide">
          <span>Hafızada ara</span>
          <input type="search" className="quota-input" value={board.query} maxLength={256} autoComplete="off"
            placeholder="Not, etiket veya içerik" onChange={(event) => board.setQuery(event.target.value)} />
        </label>
        <label className="memory-field">
          <span>Tür</span>
          <select className="quota-input" value={board.type} disabled={board.state.mode === "search"}
            onChange={(event) => board.setType(event.target.value as MemoryType | "")}>
            <option value="">Tümü</option>
            {MEMORY_TYPES.map((type) => <option key={type} value={type}>{TYPE_LABEL[type]}</option>)}
          </select>
        </label>
        <label className="memory-field">
          <span>Görünürlük</span>
          <select className="quota-input" value={board.visibility} onChange={(event) => board.setVisibility(event.target.value as VisibilityFilter)}>
            <option value="">Tümü</option>
            {(Object.keys(VISIBILITY_LABEL) as Array<keyof typeof VISIBILITY_LABEL>).map((value) => <option key={value} value={value}>{VISIBILITY_LABEL[value]}</option>)}
            <option value="remote">Telegram'a açık</option>
          </select>
        </label>
        <label className="memory-field">
          <span>Proje</span>
          <input className="quota-input" value={board.project} maxLength={128} autoComplete="off" placeholder="Proje adı"
            onChange={(event) => board.setProject(event.target.value)} />
        </label>
      </div>
      <div className="memory-actions memory-actions--start">
        <CapsuleButton onClick={capture.open}>Hızlı not</CapsuleButton>
        <CapsuleButton variant="text" disabled={refresh.running} onClick={() => void refreshMemory()}>
          {refresh.running ? "Yenileniyor…" : "Hafızayı yenile"}
        </CapsuleButton>
      </div>
      <p className="memory-notice" role="status" aria-live="polite">{refresh.message}</p>
      {refresh.error ? <p role="alert" className="memory-error">{refresh.error}</p> : null}
      {indexStatus && indexStatus.status !== "ready" ? (
        <p className="memory-warning" role="status">{INDEX_NOTE[indexStatus.status]}{indexStatus.pending ? ` (${indexStatus.pending} bekliyor)` : ""}</p>
      ) : null}

      <SuggestionList bridge={bridge} reloadToken={reloadToken} onResolved={bump} />

      <ProblemList bridge={bridge} reloadToken={reloadToken} />

      <GroupedList header={state.mode === "search" ? "Arama sonuçları" : "Notlar"}
        footer="Masaüstü tüm notları görür. Telegram yalnız uzaktan paylaşımı açık ve görünürlüğü özel olmayan notları görür; /not ile eklenenler otomatik paylaşılmaz.">
        <div className="memory-results" aria-busy={state.status === "loading"}>
          {state.status === "loading" ? <p role="status">Notlar okunuyor…</p> : null}
          {state.error ? (
            <div role="alert" className="memory-error">
              <p>{state.error}</p>
              <CapsuleButton variant="text" onClick={bump}>Yeniden dene</CapsuleButton>
            </div>
          ) : null}
          {state.status === "ready" && rows.length === 0 ? (
            state.mode === "search" ? (
              <EmptyState title="Sonuç yok" description="Aramayla eşleşen dizinli not bulunamadı. Dizin eskiyse “Hafızayı yenile” dene." />
            ) : filtered ? (
              <EmptyState title="Bu filtreyle not yok" description="Filtreleri gevşetmeyi dene." />
            ) : (
              <EmptyState title="Henüz not yok" description="Hızlı not ekle veya bir hafıza önerisini onayla." />
            )
          ) : null}
          {rows.length > 0 ? <MemoryList rows={rows} onOpen={open} /> : null}
          {state.truncated ? <p className="memory-help">Arama ilk {rows.length} sonucu gösterir; aramayı daralt.</p> : null}
          {state.next && state.mode === "list" ? (
            <CapsuleButton variant="text" disabled={state.loadingMore} onClick={board.loadMore}>
              {state.loadingMore ? "Yükleniyor…" : "Daha fazla not"}
            </CapsuleButton>
          ) : null}
          {state.status === "ready" ? <p className="memory-help" role="status">{`${rows.length} not gösteriliyor${board.visibility ? " (görünürlük süzgeci yüklenenlere uygulanır)" : ""}.`}</p> : null}
        </div>
      </GroupedList>

      <Sheet open={selected !== null} onClose={closeDetail} title="Not ayrıntısı" side="right">
        {selected ? (
          <NoteDetail key={selected} bridge={bridge} id={selected} guard={guard} onClose={closeDetail} onChanged={bump} />
        ) : null}
      </Sheet>
    </div>
  );
}
