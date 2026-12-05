// Yalnız testler ve e2e: tamamı sentetik, "örnek" etiketli hafıza verisi.
import type { MemoryItemDetail, MemoryItemView, MemorySuggestion } from "../../lib/bridge";

const minutesAgo = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();

export const noteId = (n: number) => `00000000-0000-4000-9000-${String(n).padStart(12, "0")}`;

export function makeNote(
  n: number,
  over: Partial<MemoryItemView> = {},
  extra: Partial<Omit<MemoryItemDetail, "item">> = {},
): MemoryItemDetail {
  const hash = `sha256:${String(n).padStart(64, "0")}`;
  return {
    item: {
      id: noteId(n), memory_type: "user", title: `Örnek not ${n}`, summary: `Örnek özet ${n}`, project: null,
      visibility: "shared", remote_allowed: true, sensitivity: "normal", revision: 1, content_hash: hash,
      created_at: minutesAgo(1000 - n), updated_at: minutesAgo(1000 - n), review_at: null, tags: ["ornek"],
      index_state: "indexed", receipt_count: 1, ...over,
    },
    body: `Örnek gövde ${n}`,
    receipts: [{
      hash: `sha256:${String(n + 5000).padStart(64, "0")}`,
      source: { kind: "file", locator: `receipts/sources/${noteId(n)}.md`, content_hash: hash },
      claim_status: "user_authored", captured_at: minutesAgo(1000 - n), excerpt: `Örnek alıntı ${n}`, evidence_available: true,
    }],
    ...extra,
  };
}

export function makeSuggestion(n: number, over: Partial<MemorySuggestion> = {}): MemorySuggestion {
  return {
    id: noteId(900 + n), chat_id: "c1", logical_turn_id: `turn-${n}`, end_seq: 2,
    candidate: {
      target: { kind: "new" }, memory_type: "rule", title: `Örnek öneri ${n}`, summary: `Öneri özeti ${n}`,
      body: `Örnek öneri gövdesi ${n}`, tags: ["ornek"], project: null,
    },
    candidate_hash: `sha256:${String(900 + n).padStart(64, "a")}`, receipts: [], status: "pending",
    created_at: minutesAgo(10 - n), decided_at: null, decided_by: null, ...over,
  };
}
