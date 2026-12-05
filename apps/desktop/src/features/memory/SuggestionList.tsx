import { useCallback, useEffect, useRef, useState } from "react";
import type { Bridge, MemorySuggestion } from "../../lib/bridge";
import { CapsuleButton, Chip, GroupedList } from "../../ui";
import { TYPE_LABEL, classifyError, describeMemoryError, newRequestId } from "./model";

const PAGE = 10;

function resultMessage(requestedAccept: boolean, suggestion: MemorySuggestion): string {
  const update = suggestion.candidate.target.kind === "update";
  switch (suggestion.status) {
    case "accepted":
      return requestedAccept
        ? `Öneri onaylandı; ${update ? "mevcut not güncellendi" : "yeni not hafızaya eklendi"}.`
        : "Öneri zaten onaylanmıştı; ilk karar geçerli, not hafızada.";
    case "rejected":
      return requestedAccept
        ? "Öneri zaten reddedilmişti; ilk karar geçerli, hiçbir not yazılmadı."
        : "Öneri reddedildi; hiçbir not yazılmadı.";
    case "conflict":
      return "Öneri çakıştı: içerik veya hedef not değişmiş. Hiçbir not yazılmadı.";
    default:
      return "Öneri hâlâ beklemede.";
  }
}

/** Onay bekleyen hafıza önerileri. Onay, kullanıcının gördüğü adayın hash'ine bağlıdır. */
export function SuggestionList({ bridge, reloadToken, onResolved }: {
  bridge: Bridge;
  reloadToken: number;
  onResolved: () => void;
}) {
  const [items, setItems] = useState<MemorySuggestion[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [status, setStatus] = useState<"loading" | "ready" | "error">("loading");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [message, setMessage] = useState("");
  const generation = useRef(0);
  const inFlight = useRef(new Set<string>());
  const attempts = useRef(new Map<string, { accept: boolean; requestId: string }>());

  const load = useCallback(async () => {
    const mine = ++generation.current;
    try {
      const page = await bridge.memorySuggestions({ status: "pending", limit: PAGE });
      if (mine !== generation.current) return;
      setItems(page.items);
      setNext(page.next_cursor);
      setStatus("ready");
      setError(null);
    } catch (err) {
      if (mine !== generation.current) return;
      setError(describeMemoryError(err));
      setStatus("error");
    }
  }, [bridge]);

  useEffect(() => {
    void load();
    const counter = generation;
    return () => { counter.current++; };
  }, [load, reloadToken]);

  async function more() {
    if (!next) return;
    const mine = generation.current;
    try {
      const page = await bridge.memorySuggestions({ status: "pending", limit: PAGE, cursor: next });
      if (mine !== generation.current) return;
      setItems((prev) => {
        const known = new Set(prev.map((item) => item.id));
        return [...prev, ...page.items.filter((item) => !known.has(item.id))];
      });
      setNext(page.next_cursor);
    } catch (err) {
      if (mine === generation.current) setError(describeMemoryError(err));
    }
  }

  async function resolve(suggestion: MemorySuggestion, accept: boolean) {
    // Aynı öneri için çift tık/yarış: ilk istek bitmeden ikinci karar gönderilmez.
    if (inFlight.current.has(suggestion.id)) return;
    inFlight.current.add(suggestion.id);
    setBusy(new Set(inFlight.current));
    setErrors(({ [suggestion.id]: _dropped, ...rest }) => rest);
    setMessage("");
    const previous = attempts.current.get(suggestion.id);
    const attempt = previous && previous.accept === accept ? previous : { accept, requestId: newRequestId("oneri") };
    attempts.current.set(suggestion.id, attempt);
    try {
      const result = await bridge.memoryResolveSuggestion({
        request_id: attempt.requestId, id: suggestion.id, accept, expected_candidate_hash: suggestion.candidate_hash,
      });
      attempts.current.delete(suggestion.id);
      generation.current++;
      setItems((prev) => prev.filter((item) => item.id !== suggestion.id));
      setMessage(resultMessage(accept, result));
      onResolved();
    } catch (err) {
      setErrors((prev) => ({ ...prev, [suggestion.id]: describeMemoryError(err) }));
      // Karar durumu belirsiz olabilir: servis durumunu yeniden oku, başarı varsayma.
      if (classifyError(err) === "conflict") { attempts.current.delete(suggestion.id); void load(); }
    } finally {
      inFlight.current.delete(suggestion.id);
      setBusy(new Set(inFlight.current));
    }
  }

  return (
    <GroupedList header="Onay bekleyen öneriler" footer="Öneri kabul edilene kadar hafızaya yazılmaz. Mevcut notu değiştiren öneriler yalnızca burada onaylanır.">
      <div className="memory-suggestions" aria-label="Hafıza önerileri" aria-busy={status === "loading"}>
        {status === "loading" ? <p role="status">Öneriler okunuyor…</p> : null}
        {error ? (
          <div role="alert" className="memory-error">
            <p>{error}</p>
            <CapsuleButton variant="text" onClick={() => void load()}>Önerileri yeniden yükle</CapsuleButton>
          </div>
        ) : null}
        <p className="memory-notice" role="status" aria-live="polite">{message}</p>
        {status === "ready" && items.length === 0 ? <p className="memory-help">Bekleyen öneri yok.</p> : null}
        {items.map((suggestion) => {
          const { candidate } = suggestion;
          const working = busy.has(suggestion.id);
          const heading = `suggestion-${suggestion.id}`;
          return (
            <article key={suggestion.id} className="memory-suggestion" aria-labelledby={heading} aria-busy={working}>
              <h3 id={heading}>{candidate.title}</h3>
              <div className="memory-chips">
                <Chip>{TYPE_LABEL[candidate.memory_type]}</Chip>
                <Chip tone={candidate.target.kind === "update" ? "orange" : "green"}>
                  {candidate.target.kind === "update" ? `Mevcut notu değiştirir (sürüm ${candidate.target.expected_revision})` : "Yeni not"}
                </Chip>
              </div>
              {candidate.summary ? <p>{candidate.summary}</p> : null}
              <pre className="memory-body memory-body--short" tabIndex={0} aria-label="Önerilen metin (düz metin)">{candidate.body}</pre>
              {errors[suggestion.id] ? <p role="alert" className="memory-error">{errors[suggestion.id]}</p> : null}
              <div className="memory-actions">
                <CapsuleButton aria-describedby={heading} disabled={working} onClick={() => void resolve(suggestion, true)}>Onayla</CapsuleButton>
                <CapsuleButton aria-describedby={heading} variant="danger" disabled={working} onClick={() => void resolve(suggestion, false)}>Reddet</CapsuleButton>
                {working ? <span role="status">Karar iletiliyor…</span> : null}
              </div>
            </article>
          );
        })}
        {next ? <CapsuleButton variant="text" onClick={() => void more()}>Daha fazla öneri</CapsuleButton> : null}
      </div>
    </GroupedList>
  );
}
