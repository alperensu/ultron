import {
  toBridgeError,
  type MemoryClaimStatus,
  type MemoryIndexState,
  type MemoryItemView,
  type MemorySensitivity,
  type MemorySourceRef,
  type MemoryType,
  type MemoryVisibility,
} from "../../lib/bridge";

export const TYPE_LABEL: Record<MemoryType, string> = {
  user: "Kullanıcı", project: "Proje", home: "Ev", tool: "Araç", person: "Kişi", rule: "Kural", decision: "Karar",
};
export const MEMORY_TYPES = Object.keys(TYPE_LABEL) as MemoryType[];

export const VISIBILITY_LABEL: Record<MemoryVisibility, string> = {
  private: "Özel", project: "Proje", shared: "Paylaşılan",
};
export const SENSITIVITY_LABEL: Record<MemorySensitivity, string> = {
  normal: "Normal", personal: "Kişisel", finance: "Finans",
};
export const INDEX_LABEL: Record<MemoryIndexState, string> = {
  indexed: "Dizinli", pending: "Dizin bekliyor", stale: "Dizin eski", conflict: "Çakışma",
  quarantined: "Karantina", inactive: "Pasif",
};
export const CLAIM_LABEL: Record<MemoryClaimStatus, string> = {
  claimed: "Model iddiası", verified: "Doğrulandı", user_authored: "Kullanıcı yazdı",
};

/** Daemon istek kimliği sınırı: 1–64, yalnız `[A-Za-z0-9_-]`. */
export function newRequestId(prefix = "ui"): string {
  const random = typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
    ? crypto.randomUUID()
    : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
  return `${prefix}-${random}`.slice(0, 64);
}

export type MemoryFailure = "conflict" | "quarantined" | "index" | "not_found" | "other";

/** Servis hata metninden güvenli sınıf; sınıflandırma yalnız kullanıcı mesajını belirler. */
export function classifyError(err: unknown): MemoryFailure {
  const e = toBridgeError(err);
  if (e.kind !== "daemon") return "other";
  const message = e.message;
  if (message.includes("çakışması")) return "conflict";
  if (message.includes("güvenli çakışma durumunda")) return "quarantined";
  if (message.includes("indeksi hazır değil")) return "index";
  if (message.includes("bulunamadı")) return "not_found";
  return "other";
}

export function describeMemoryError(err: unknown): string {
  const e = toBridgeError(err);
  switch (classifyError(err)) {
    case "conflict": return "Not başka bir yerde değişmiş (sürüm uyuşmuyor). Hiçbir şey kaydedilmedi.";
    case "quarantined": return "Not güvenli çakışma durumunda; ham içerik gösterilmez. Hafızayı yenileyip tekrar dene.";
    case "index": return "Hafıza dizini hazır değil. Biraz sonra tekrar dene veya hafızayı yenile.";
    case "not_found": return "Not bulunamadı; silinmiş veya taşınmış olabilir.";
    default:
      if (e.kind === "daemon_unavailable") return `Servis başlatılamadı: ${e.reason}`;
      if (e.kind === "daemon" && e.message.includes("hafıza servisi")) return "Hafıza servisi şu an kullanılamıyor. Servis kapalı veya kasa açılamadı.";
      return e.message;
  }
}

/** `remote_allowed` açık ama görünürlük özel: açık görünürlük seçilmemiş olabilir. */
export function remoteWithoutVisibility(item: Pick<MemoryItemView, "remote_allowed" | "visibility">): boolean {
  return item.remote_allowed && item.visibility === "private";
}

export const REMOTE_WARNING =
  "Bu not uzaktan paylaşım izinli işaretli ama görünürlüğü açıkça seçilmemiş (özel). " +
  "Telegram bu notu görmez; paylaşmak istiyorsan görünürlüğü düzenleyerek seç, istemiyorsan uzaktan paylaşımı kapat.";

/** Makbuz kaynağının bounded, yürütülmeyen metni; yol veya URL açılmaz. */
export function describeSource(source: MemorySourceRef): string {
  switch (source.kind) {
    case "event":
      return `Sohbet olayı ${source.seq_from === source.seq_to ? `#${source.seq_from}` : `#${source.seq_from}–#${source.seq_to}`}`;
    case "file":
      return `Kaynak görüntüsü: ${source.locator}`;
    case "import":
      return `İçe aktarma: ${source.importer}`;
  }
}

export function parseTags(text: string): string[] {
  const seen = new Set<string>();
  for (const part of text.split(",")) {
    const tag = part.trim();
    if (tag) seen.add(tag);
  }
  return [...seen];
}

export function isStale(state: MemoryIndexState): boolean {
  return state === "stale" || state === "pending";
}
