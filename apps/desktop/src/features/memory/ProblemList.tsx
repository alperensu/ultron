import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Bridge, MemoryProblem, MemoryProblemKind, MemoryProblemList } from "../../lib/bridge";
import { CapsuleButton, Chip, GroupedList } from "../../ui";
import { VirtualRows } from "../agents/VirtualRows";
import "../agents/agents.css";
import { describeMemoryError } from "./model";

const KIND_LABEL: Record<MemoryProblemKind, string> = { conflict: "Çakışma", quarantined: "Karantina" };
const ROW_HEIGHT = 112;

/**
 * Dizine alınamayan (çakışma/karantina) not dosyaları. Veri, servisin son taramasından gelir; ham içerik
 * ve mutlak yol yoktur. Bu dosyalar not olarak açılamaz, arama ve modelden de uzak tutulur.
 */
export function ProblemList({ bridge, reloadToken }: { bridge: Bridge; reloadToken: number }) {
  const [data, setData] = useState<MemoryProblemList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<MemoryProblemKind | "">("");
  const generation = useRef(0);

  const load = useCallback(() => {
    const mine = ++generation.current;
    bridge.memoryProblems().then(
      (list) => { if (mine === generation.current) { setData(list); setError(null); } },
      (err: unknown) => { if (mine === generation.current) setError(describeMemoryError(err)); },
    );
  }, [bridge]);

  useEffect(() => {
    load();
    const counter = generation;
    return () => { counter.current++; };
  }, [load, reloadToken]);

  const rows = useMemo(() => (data?.items ?? []).filter((item) => !filter || item.kind === filter), [data, filter]);
  const count = (kind: MemoryProblemKind) => (data?.items ?? []).filter((item) => item.kind === kind).length;

  return (
    <GroupedList header="Dizine alınamayan dosyalar"
      footer="Çakışma ve karantinadaki dosyalar arama, model ve Telegram'a verilmez; ham içerik gösterilmez. Dosyayı düzenleyip “Hafızayı yenile” ile yeniden taratabilirsin.">
      <div className="memory-results memory-problems" aria-busy={!data && !error}>
        {!data && !error ? <p role="status">Dosya durumu okunuyor…</p> : null}
        {error ? (
          <div role="alert" className="memory-error">
            <p>{error}</p>
            <CapsuleButton variant="text" onClick={() => { setError(null); load(); }}>Yeniden dene</CapsuleButton>
          </div>
        ) : null}
        {data && data.scanned_at === null ? <p className="memory-help" role="status">Servis kasa taramasını henüz tamamlamadı; “Hafızayı yenile” ile başlat.</p> : null}
        {data && data.scanned_at !== null ? (
          <>
            <div className="memory-chips" role="group" aria-label="Dosya durumu süzgeci">
              {([["", `Tümü (${data.items.length})`], ["conflict", `Çakışma (${count("conflict")})`], ["quarantined", `Karantina (${count("quarantined")})`]] as const).map(([value, label]) => (
                <button key={value} type="button" className="memory-filter press" aria-pressed={filter === value} onClick={() => setFilter(value)}>{label}</button>
              ))}
            </div>
            {!data.scan_complete ? (
              <p className="memory-help memory-error" role="alert">Tarama tamamlanmadı, liste eksik olabilir. Dosya sayısı veya süre sınırı aşıldı; “Hafızayı yenile” ile yeniden dene.</p>
            ) : null}
            {rows.length === 0 ? (
              <p className="memory-help" role="status">{data.items.length === 0 ? (data.scan_complete ? "Çakışma veya karantinada dosya yok." : "Taranan kısımda çakışma veya karantina bulunmadı; tarama eksik olduğundan sorun yok denemez.") : "Bu durumda dosya yok."}</p>
            ) : (
              <div className="memory-list">
                <VirtualRows rows={rows} height={ROW_HEIGHT} label="Dizine alınamayan dosyalar" render={(problem: MemoryProblem) => (
                  <div className="memory-problem">
                    <div className="memory-chips">
                      <Chip tone={problem.kind === "quarantined" ? "red" : "orange"}>{KIND_LABEL[problem.kind]}</Chip>
                      <code className="memory-problem__path">{problem.locator}</code>
                    </div>
                    <p>{problem.message}</p>
                    <small>Kod: {problem.code}</small>
                  </div>
                )} />
              </div>
            )}
            {data.truncated ? <p className="memory-help">Liste ilk {data.items.length} dosyayla sınırlı.</p> : null}
            <p className="memory-help">{`Son tarama: ${new Date(data.scanned_at).toLocaleString("tr-TR")}`}</p>
          </>
        ) : null}
      </div>
    </GroupedList>
  );
}
