import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Bridge, MemoryItemView, MemoryType, MemoryVisibility } from "../../lib/bridge";
import { describeMemoryError } from "./model";

export const LIST_PAGE = 20;
export const SEARCH_LIMIT = 50;
const DEBOUNCE_MS = 250;

export interface BoardRow {
  item: MemoryItemView;
  snippet: string | null;
}

export type VisibilityFilter = "" | MemoryVisibility | "remote";

export interface BoardState {
  status: "loading" | "ready" | "error";
  rows: BoardRow[];
  next: string | null;
  error: string | null;
  loadingMore: boolean;
  /** Arama sayfalamayı desteklemez; üst sınıra ulaşıldıysa kullanıcıya söylenir. */
  truncated: boolean;
  mode: "list" | "search";
}

const INITIAL: BoardState = { status: "loading", rows: [], next: null, error: null, loadingMore: false, truncated: false, mode: "list" };

/**
 * Liste/arama durumu. Her yükleme bir nesil numarası alır: geç gelen eski yanıt (arama, sayfa veya
 * yenileme) daha yeni sorgunun sonucunu ezmez.
 */
export function useMemoryBoard(bridge: Bridge, reloadToken: number) {
  const [query, setQuery] = useState("");
  const [project, setProject] = useState("");
  const [type, setType] = useState<MemoryType | "">("");
  const [visibility, setVisibility] = useState<VisibilityFilter>("");
  const [applied, setApplied] = useState({ query: "", project: "" });
  const [state, setState] = useState<BoardState>(INITIAL);
  const generation = useRef(0);
  const stateRef = useRef(state);
  stateRef.current = state;

  useEffect(() => {
    if (query === applied.query && project === applied.project) return;
    const timer = setTimeout(() => setApplied({ query, project }), DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [query, project, applied]);

  useEffect(() => {
    const mine = ++generation.current;
    const text = applied.query.trim();
    const scope = applied.project.trim();
    const filters = { ...(scope ? { project: scope } : {}) };
    // Yenilemede eldeki satırlar kalır; yalnız ilk yüklemede boş yükleniyor ekranı çıkar.
    // Eski imleç yeni sorguya ait değildir: ilk sayfa gelene dek sayfalama kilitlenir.
    setState((prev) => ({ ...prev, next: null, status: prev.rows.length ? prev.status : "loading", error: null, loadingMore: false, mode: text ? "search" : "list" }));
    const request = text
      ? bridge.memorySearch({ query: text, limit: SEARCH_LIMIT, ...filters }).then((page) => ({
        rows: page.items.map((hit) => ({ item: hit.item, snippet: hit.snippet || null })),
        next: null as string | null,
        truncated: page.items.length >= SEARCH_LIMIT,
      }))
      : bridge.memoryList({ limit: LIST_PAGE, ...(type ? { memory_type: type } : {}), ...filters }).then((page) => ({
        rows: page.items.map((item) => ({ item, snippet: null })),
        next: page.next_cursor,
        truncated: false,
      }));
    request.then(
      (result) => {
        if (mine !== generation.current) return;
        setState({ status: "ready", rows: result.rows, next: result.next, error: null, loadingMore: false, truncated: result.truncated, mode: text ? "search" : "list" });
      },
      (err: unknown) => {
        if (mine !== generation.current) return;
        setState((prev) => ({ ...prev, status: "error", error: describeMemoryError(err), loadingMore: false }));
      },
    );
  }, [bridge, applied, type, reloadToken]);

  const loadMore = useCallback(() => {
    const current = stateRef.current;
    if (!current.next || current.loadingMore || current.mode !== "list") return;
    const mine = generation.current;
    const scope = applied.project.trim();
    setState((prev) => ({ ...prev, loadingMore: true, error: null }));
    bridge.memoryList({ limit: LIST_PAGE, cursor: current.next, ...(type ? { memory_type: type } : {}), ...(scope ? { project: scope } : {}) }).then(
      (page) => {
        if (mine !== generation.current) return;
        setState((prev) => {
          const known = new Set(prev.rows.map((row) => row.item.id));
          const fresh = page.items.filter((item) => !known.has(item.id)).map((item) => ({ item, snippet: null }));
          return { ...prev, rows: [...prev.rows, ...fresh], next: page.next_cursor, loadingMore: false };
        });
      },
      (err: unknown) => {
        if (mine !== generation.current) return;
        setState((prev) => ({ ...prev, loadingMore: false, error: describeMemoryError(err) }));
      },
    );
  }, [bridge, applied.project, type]);

  const rows = useMemo(() => state.rows.filter(({ item }) => {
    if (!visibility) return true;
    return visibility === "remote" ? item.remote_allowed && item.visibility !== "private" : item.visibility === visibility;
  }), [state.rows, visibility]);

  return { query, setQuery, project, setProject, type, setType, visibility, setVisibility, state, rows, loadMore };
}
