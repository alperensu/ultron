// Yalnız testler ve e2e: tamamı sentetik, bellek içi hafıza arka ucu. Gerçek daemon kanıtı değildir.
// Davranış, daemon sözleşmesini yansıtır: liste/arama yalnız `indexed` kayıtları döndürür,
// `expected_revision`/aday hash uyuşmazlığı conflict hatasıdır, aynı `request_id` aynı sonucu verir.

import type {
  BridgeError,
  MemoryCaptureArgs,
  MemoryChangePage,
  MemoryDeleteArgs,
  MemoryIndexStatus,
  MemoryItemDetail,
  MemoryItemView,
  MemoryListArgs,
  MemoryPage,
  MemoryProblem,
  MemoryProblemList,
  MemoryRefreshReport,
  MemoryResolveArgs,
  MemorySearchArgs,
  MemorySearchHit,
  MemorySuggestion,
  MemorySuggestionsArgs,
  MemoryUpdateArgs,
} from "../../lib/bridge";

export interface FakeMemoryOptions {
  notes?: MemoryItemDetail[];
  suggestions?: MemorySuggestion[];
  /** Servis "ready" durumuna döndüğünde görünür olan notlar (yeniden bağlanma testi). */
  notesOnReconnect?: MemoryItemDetail[];
  indexStatus?: MemoryIndexStatus;
  /** Son taramada çakışma/karantinaya alınmış dosyalar (verilirse tarama yapılmış sayılır). */
  problems?: MemoryProblem[];
  /** Yalnız e2e: bu süre sonra arka planda yeni öneriler oluşur (elle yenileme olmadan görünmeli). */
  suggestionsAfter?: { delayMs: number; items: MemorySuggestion[] };
  /** Yalnız e2e: ilk düzenleme isteğinden hemen önce nota dışarıdan düzenleme gelmiş gibi sürümü artırır. */
  externalEditBeforeFirstUpdate?: boolean;
}

export interface FakeMemoryControl {
  /** Verilen komutun SONRAKİ çağrısının yanıtını, dönen işlev çağrılana dek tutar. */
  hold(cmd: string): () => void;
  /** Komutu kalıcı olarak (null verilene dek) hatayla reddeder. */
  fail(cmd: string, error: BridgeError | null): void;
  /** Komutun SONRAKİ çağrısı uygulanır ama yanıt kaybolur (hata döner). */
  loseResponse(cmd: string): void;
  notes(): MemoryItemDetail[];
  suggestions(): MemorySuggestion[];
  /** Arayüz dışından (ör. dış düzenleme) bir notun sürümünü değiştirir. */
  editExternally(id: string, title: string): void;
  addNote(detail: MemoryItemDetail): void;
  /** Sonraki "taramada" görünecek sorun listesini değiştirir (yenileme ile yayınlanır). */
  setProblems(items: MemoryProblem[]): void;
  /** Sonraki "tarama" bütçeyi aşmış (eksik) olarak yayınlanır; yenileme ile geçerli olur. */
  setScanComplete(complete: boolean): void;
  /** Arka planda yeni öneri oluşmuş gibi ekler ve değişim günlüğüne yazar. */
  addSuggestion(item: MemorySuggestion): void;
}

const CONFLICT = "hafıza kaydı çakışması (revision/hash uyuşmuyor)";
const daemonError = (message: string): BridgeError => ({ kind: "daemon", message });
const DEFAULT_LIMIT = 20;
const MAX_LIMIT = 50;

function fold(text: string): string {
  return text.toLocaleLowerCase("tr").normalize("NFKD").replace(/[̀-ͯ]/g, "").replace(/ı/g, "i");
}

export function createFakeMemory(
  opts: FakeMemoryOptions | undefined,
  before: (cmd: string, args: unknown[]) => void,
) {
  const notes = new Map<string, MemoryItemDetail>();
  for (const note of opts?.notes ?? []) notes.set(note.item.id, structuredClone(note));
  const suggestions = new Map<string, MemorySuggestion>();
  for (const item of opts?.suggestions ?? []) suggestions.set(item.id, structuredClone(item));
  let indexStatus: MemoryIndexStatus = opts?.indexStatus ?? "ready";
  const requests = new Map<string, { fingerprint: string; result: unknown }>();
  const gates = new Map<string, Array<Promise<void>>>();
  const failures = new Map<string, BridgeError>();
  const lost = new Set<string>();
  let sequence = 0;
  let reconnected = false;
  let problemItems: MemoryProblem[] = structuredClone(opts?.problems ?? []);
  let scannedAt: string | null = opts?.problems ? new Date().toISOString() : null;
  let pendingProblems: MemoryProblem[] | null = null;
  let scanComplete = true;
  let pendingScanComplete: boolean | null = null;
  const changeLog: Array<{ cursor: number; item_id: string | null; suggestion_id: string | null; kind: string }> = [];
  const record = (kind: string, item_id: string | null, suggestion_id: string | null) => {
    changeLog.push({ cursor: changeLog.length + 1, item_id, suggestion_id, kind });
  };
  let externalEditPending = opts?.externalEditBeforeFirstUpdate === true;

  const newId = () => `00000000-0000-4000-8000-${String(++sequence).padStart(12, "0")}`;
  const now = () => new Date().toISOString();

  async function exec<T>(cmd: string, args: unknown[], fn: () => T): Promise<T> {
    before(cmd, args);
    const failure = failures.get(cmd);
    if (failure) throw structuredClone(failure);
    // Sonuç, tutma noktasından ÖNCE hesaplanır: geç gelen yanıt eski durumu taşır.
    const result = structuredClone(fn());
    const gate = gates.get(cmd)?.shift();
    if (gate) await gate;
    if (lost.delete(cmd)) throw { kind: "protocol", message: "onaylayıcı yanıtı alınamadı" } satisfies BridgeError;
    return result;
  }

  /** Aynı `request_id` + aynı yük aynı sonucu verir; farklı yük çakışmadır. */
  function idempotent<T>(requestId: string, fingerprint: unknown, run: () => T): T {
    const key = JSON.stringify(fingerprint);
    const seen = requests.get(requestId);
    if (seen) {
      if (seen.fingerprint !== key) throw daemonError(CONFLICT);
      return structuredClone(seen.result) as T;
    }
    const result = run();
    requests.set(requestId, { fingerprint: key, result: structuredClone(result) });
    return result;
  }

  const view = (note: MemoryItemDetail): MemoryItemView => structuredClone(note.item);
  const sorted = () =>
    [...notes.values()].filter((note) => note.item.index_state === "indexed")
      .sort((a, b) => b.item.updated_at.localeCompare(a.item.updated_at) || a.item.id.localeCompare(b.item.id));

  function page<T>(all: T[], cursor: string | undefined, limit: number | undefined): MemoryPage<T> {
    const size = Math.min(MAX_LIMIT, Math.max(1, limit ?? DEFAULT_LIMIT));
    const start = cursor ? Number.parseInt(cursor, 10) : 0;
    if (!Number.isInteger(start) || start < 0) throw daemonError("geçersiz hafıza isteği");
    const items = all.slice(start, start + size);
    return { items, next_cursor: start + size < all.length ? String(start + size) : null };
  }

  function requireNote(id: string): MemoryItemDetail {
    const note = notes.get(id);
    if (!note) throw daemonError("hafıza kaydı bulunamadı");
    return note;
  }

  function createNote(input: {
    title: string; summary: string; body: string; tags: string[]; project: string | null;
    memory_type: MemoryItemView["memory_type"]; source: "capture" | "suggestion";
  }): MemoryItemDetail {
    const id = newId();
    const at = now();
    const hash = `sha256:${String(sequence).padStart(64, "0")}`;
    const note: MemoryItemDetail = {
      item: {
        id, memory_type: input.memory_type, title: input.title, summary: input.summary, project: input.project,
        // Daemon varsayılanı: kişisel not özel ve uzaktan kapalıdır.
        visibility: "private", remote_allowed: false, sensitivity: "personal", revision: 1, content_hash: hash,
        created_at: at, updated_at: at, review_at: null, tags: input.tags, index_state: "indexed", receipt_count: 1,
      },
      body: input.body,
      receipts: [{
        hash: `sha256:${String(sequence + 1000).padStart(64, "0")}`,
        source: { kind: "file", locator: `receipts/sources/${id}.md`, content_hash: hash },
        claim_status: input.source === "capture" ? "user_authored" : "claimed",
        captured_at: at,
        excerpt: input.body.slice(0, 200),
        evidence_available: true,
      }],
    };
    notes.set(id, note);
    return note;
  }

  const control: FakeMemoryControl = {
    hold(cmd) {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      gates.set(cmd, [...(gates.get(cmd) ?? []), gate]);
      return release;
    },
    fail(cmd, error) {
      if (error) failures.set(cmd, error);
      else failures.delete(cmd);
    },
    loseResponse(cmd) {
      lost.add(cmd);
    },
    notes: () => structuredClone([...notes.values()]),
    suggestions: () => structuredClone([...suggestions.values()]),
    editExternally(id, title) {
      const note = requireNote(id);
      note.item.title = title;
      note.item.revision += 1;
      note.item.updated_at = now();
      record("external_change", id, null);
    },
    addSuggestion(item) {
      suggestions.set(item.id, structuredClone(item));
      record("suggestion_created", null, item.id);
    },
    setProblems(items) {
      pendingProblems = structuredClone(items);
    },
    setScanComplete(complete) {
      pendingScanComplete = complete;
    },
    addNote(detail) {
      notes.set(detail.item.id, structuredClone(detail));
      record("created", detail.item.id, null);
    },
  };

  if (opts?.suggestionsAfter) {
    const { delayMs, items } = opts.suggestionsAfter;
    setTimeout(() => { for (const item of items) control.addSuggestion(item); }, delayMs);
  }

  return {
    control,
    onReconnect() {
      if (reconnected) return;
      reconnected = true;
      for (const note of opts?.notesOnReconnect ?? []) notes.set(note.item.id, structuredClone(note));
    },
    list: (args: MemoryListArgs) => exec("memory_list", [args], () => {
      const all = sorted().filter((note) =>
        (!args.project || note.item.project === args.project) && (!args.memory_type || note.item.memory_type === args.memory_type));
      return page(all.map(view), args.cursor, args.limit);
    }),
    get: (id: string) => exec("memory_get", [id], () => structuredClone(requireNote(id))),
    search: (args: MemorySearchArgs) => exec("memory_search", [args], () => {
      const needle = fold(args.query.trim());
      if (!needle) throw daemonError("geçersiz hafıza isteği");
      const hits: MemorySearchHit[] = sorted()
        .filter((note) => !args.project || note.item.project === args.project)
        .filter((note) => fold(`${note.item.title}\n${note.item.summary}\n${note.body}\n${note.item.tags.join(" ")}`).includes(needle))
        .map((note) => ({ item: view(note), snippet: (note.item.summary || note.body).slice(0, 160) }));
      return page(hits, undefined, args.limit);
    }),
    capture: (args: MemoryCaptureArgs) => exec("memory_capture", [args], () => idempotent(
      args.request_id, { text: args.text, title: args.title ?? null, project: args.project ?? null, tags: args.tags ?? [] },
      () => {
        if (!args.text.trim()) throw daemonError("geçersiz hafıza isteği");
        const title = args.title?.trim() || args.text.trim().split("\n")[0]!.slice(0, 60);
        return createNote({
          title, summary: "", body: args.text, tags: args.tags ?? [], project: args.project ?? null,
          memory_type: "user", source: "capture",
        });
      },
    )),
    update: (args: MemoryUpdateArgs) => exec("memory_update", [args], () => idempotent(
      args.request_id, { id: args.id, expected_revision: args.expected_revision, patch: args.patch },
      () => {
        const note = requireNote(args.id);
        if (externalEditPending) {
          externalEditPending = false;
          control.editExternally(args.id, "Dış düzenleme");
        }
        if (note.item.revision !== args.expected_revision) throw daemonError(CONFLICT);
        const { patch } = args;
        if (patch.visibility === "private" && patch.remote_allowed) throw daemonError("geçersiz hafıza isteği");
        if (patch.title !== undefined) note.item.title = patch.title;
        if (patch.summary !== undefined) note.item.summary = patch.summary;
        if (patch.body !== undefined) note.body = patch.body;
        if (patch.tags !== undefined) note.item.tags = patch.tags;
        if (patch.project !== undefined) note.item.project = patch.project;
        if (patch.visibility !== undefined) note.item.visibility = patch.visibility;
        if (patch.remote_allowed !== undefined) note.item.remote_allowed = patch.remote_allowed;
        if (patch.sensitivity !== undefined) note.item.sensitivity = patch.sensitivity;
        note.item.revision += 1;
        note.item.updated_at = now();
        return structuredClone(note);
      },
    )),
    delete: (args: MemoryDeleteArgs) => exec("memory_delete", [args], () => idempotent(
      args.request_id, { id: args.id, expected_revision: args.expected_revision },
      () => {
        const note = requireNote(args.id);
        if (note.item.revision !== args.expected_revision) throw daemonError(CONFLICT);
        notes.delete(args.id);
        return { id: args.id };
      },
    )),
    suggestions: (args: MemorySuggestionsArgs) => exec("memory_suggestions", [args], () => {
      const all = [...suggestions.values()]
        .filter((item) => !args.status || item.status === args.status)
        .sort((a, b) => a.created_at.localeCompare(b.created_at) || a.id.localeCompare(b.id));
      return page(all, args.cursor, Math.min(args.limit ?? 10, 10));
    }),
    resolve: (args: MemoryResolveArgs) => exec("memory_resolve_suggestion", [args], () => idempotent(
      args.request_id, { id: args.id, accept: args.accept, hash: args.expected_candidate_hash },
      () => {
        const suggestion = suggestions.get(args.id);
        if (!suggestion) throw daemonError("hafıza kaydı bulunamadı");
        // Terminal karar ilk karar olarak kalır.
        if (suggestion.status !== "pending") return structuredClone(suggestion);
        const decide = (status: MemorySuggestion["status"]) => {
          suggestion.status = status;
          suggestion.decided_at = now();
          suggestion.decided_by = "desktop";
          record("suggestion_resolved", null, suggestion.id);
          return structuredClone(suggestion);
        };
        if (args.expected_candidate_hash !== suggestion.candidate_hash) return decide("conflict");
        if (!args.accept) return decide("rejected");
        const { candidate } = suggestion;
        if (candidate.target.kind === "update") {
          const target = notes.get(candidate.target.id);
          if (!target || target.item.revision !== candidate.target.expected_revision) return decide("conflict");
          target.item.title = candidate.title;
          target.item.summary = candidate.summary;
          target.body = candidate.body;
          target.item.revision += 1;
          target.item.updated_at = now();
        } else {
          createNote({
            title: candidate.title, summary: candidate.summary, body: candidate.body, tags: candidate.tags,
            project: candidate.project, memory_type: candidate.memory_type, source: "suggestion",
          });
        }
        return decide("accepted");
      },
    )),
    changesSince: (cursor?: number) => exec("memory_changes_since", [cursor], (): MemoryChangePage => {
      if (cursor === undefined) return { changes: [], next_cursor: changeLog.length };
      const changes = changeLog.filter((c) => c.cursor > cursor).slice(0, 50).map((c) => ({ ...c, revision: null }));
      return { changes, next_cursor: changes.at(-1)?.cursor ?? cursor };
    }),
    problems: () => exec("memory_problems", [], (): MemoryProblemList => ({ scanned_at: scannedAt, items: structuredClone(problemItems), truncated: false, scan_complete: scanComplete })),
    refresh: (requestId: string) => exec("memory_refresh", [requestId], (): MemoryRefreshReport => {
      let changed = 0;
      for (const note of notes.values()) {
        if (note.item.index_state === "stale" || note.item.index_state === "pending") {
          note.item.index_state = "indexed";
          changed += 1;
        }
      }
      indexStatus = "ready";
      if (pendingProblems) {
        problemItems = pendingProblems;
        pendingProblems = null;
      }
      if (pendingScanComplete !== null) {
        scanComplete = pendingScanComplete;
        pendingScanComplete = null;
      }
      scannedAt = now();
      const all = [...notes.values()];
      return {
        scanned: all.length,
        changed,
        conflicts: all.filter((note) => note.item.index_state === "conflict").length + problemItems.filter((p) => p.kind === "conflict").length,
        quarantined: all.filter((note) => note.item.index_state === "quarantined").length + problemItems.filter((p) => p.kind === "quarantined").length,
        index_status: indexStatus,
      };
    }),
  };
}
