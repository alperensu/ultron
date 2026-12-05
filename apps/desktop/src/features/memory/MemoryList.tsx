import type { MemoryItemView } from "../../lib/bridge";
import { Chip } from "../../ui";
import { VirtualRows } from "../agents/VirtualRows";
import "../agents/agents.css";
import { INDEX_LABEL, TYPE_LABEL, VISIBILITY_LABEL } from "./model";
import type { BoardRow } from "./useMemoryBoard";

export const MEMORY_ROW_HEIGHT = 88;

const day = (iso: string) => {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? "" : date.toLocaleDateString("tr-TR");
};

/** Sabit satır boyuyla sanallaştırılmış not listesi; yalnız görünen aralık çizilir. */
export function MemoryList({ rows, onOpen }: { rows: BoardRow[]; onOpen: (item: MemoryItemView) => void }) {
  return (
    <div className="memory-list">
      <VirtualRows rows={rows} height={MEMORY_ROW_HEIGHT} label="Hafıza notları" render={({ item, snippet }) => (
        <button type="button" className="memory-row press" onClick={() => onOpen(item)}>
          <span className="memory-row__body">
            <strong>{item.title}</strong>
            {/* Arama parçası ve özet düz metindir; hiçbir biçim ayrıştırılmaz. */}
            <span>{snippet ?? (item.summary || "Özet yok")}</span>
            <small>
              {TYPE_LABEL[item.memory_type]} · {VISIBILITY_LABEL[item.visibility]}
              {item.project ? ` · ${item.project}` : ""}
              {item.remote_allowed && item.visibility !== "private" ? " · Telegram'a açık" : ""}
              {item.remote_allowed && item.visibility === "private" ? " · uyarı: uzaktan izinli ama özel" : ""}
            </small>
          </span>
          <span className="memory-row__side">
            <time dateTime={item.updated_at}>{day(item.updated_at)}</time>
            {item.index_state !== "indexed" ? <Chip tone="orange">{INDEX_LABEL[item.index_state]}</Chip> : null}
          </span>
        </button>
      )} />
    </div>
  );
}
