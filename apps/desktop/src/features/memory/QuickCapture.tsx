import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react";
import type { Bridge, MemoryItemDetail } from "../../lib/bridge";
import { useStore } from "../../state/store";
import { CapsuleButton, Sheet } from "../../ui";
import { describeMemoryError, newRequestId } from "./model";
import "./memory.css";

/** Daemon `MAX_CAPTURE_TEXT_BYTES` ile aynı sınır; aşılırsa istek hiç gönderilmez. */
export const MAX_CAPTURE_BYTES = 64 * 1024;

interface CaptureContext {
  /** Hızlı yakalama diyaloğunu açar (kenar çubuğu komutu ve Ctrl+Shift+N). */
  open(): void;
  /** Her başarılı kayıttan sonra artar; Hafıza ekranı listeyi yeniler. */
  savedVersion: number;
}
const Context = createContext<CaptureContext | null>(null);

export function useQuickCapture(): CaptureContext {
  const value = useContext(Context);
  if (!value) throw new Error("QuickCaptureProvider eksik");
  return value;
}

function isShortcut(event: KeyboardEvent): boolean {
  return event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey && event.key.toLowerCase() === "n";
}

/**
 * Uygulama içi hızlı yakalama: yalnız uygulama odaktayken `Ctrl+Shift+N` ve kenar çubuğu komutu.
 * İşletim sistemi genel kısayolu, dosya veya ekran görüntüsü yakalama yoktur (Aşama 5b).
 */
export function QuickCaptureProvider({ children }: { children: ReactNode }) {
  const { bridge } = useStore();
  const [isOpen, setOpen] = useState(false);
  const [savedVersion, setSavedVersion] = useState(0);
  const [notice, setNotice] = useState("");
  const busy = useRef(false);

  const open = useCallback(() => {
    setNotice("");
    setOpen(true);
  }, []);
  const close = useCallback(() => {
    // Kayıt sürerken iptal edilemez: yazma sonucu belirsiz kalmasın.
    if (!busy.current) setOpen(false);
  }, []);
  const saved = useCallback((detail: MemoryItemDetail) => {
    busy.current = false;
    setOpen(false);
    setNotice(`Not kaydedildi: ${detail.item.title}`);
    setSavedVersion((version) => version + 1);
  }, []);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (!isShortcut(event) || event.repeat) return;
      event.preventDefault();
      // Başka bir modal açıkken ikinci odak tuzağı kurulmaz.
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      open();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => setNotice(""), 8000);
    return () => clearTimeout(timer);
  }, [notice]);

  const value = useMemo(() => ({ open, savedVersion }), [open, savedVersion]);
  return (
    <Context.Provider value={value}>
      {children}
      <p className="memory-toast" role="status" aria-live="polite">{notice}</p>
      <Sheet open={isOpen} onClose={close} title="Hızlı not">
        <CaptureForm bridge={bridge} busy={busy} onCancel={close} onSaved={saved} />
      </Sheet>
    </Context.Provider>
  );
}

function CaptureForm({ bridge, busy, onCancel, onSaved }: {
  bridge: Bridge;
  busy: { current: boolean };
  onCancel: () => void;
  onSaved: (detail: MemoryItemDetail) => void;
}) {
  const [text, setText] = useState("");
  const [title, setTitle] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Başarısız denemenin tekrarı aynı istek kimliğini kullanır (çift kayıt olmaz); metin değişince yenilenir.
  const attempt = useRef<{ id: string; text: string; title: string } | null>(null);
  const bytes = new TextEncoder().encode(text).length;
  const tooLong = bytes > MAX_CAPTURE_BYTES;
  const empty = text.trim().length === 0;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy.current || empty || tooLong) return;
    busy.current = true;
    setSaving(true);
    setError(null);
    const trimmedTitle = title.trim();
    if (!attempt.current || attempt.current.text !== text || attempt.current.title !== trimmedTitle) {
      attempt.current = { id: newRequestId("not"), text, title: trimmedTitle };
    }
    try {
      const detail = await bridge.memoryCapture({
        request_id: attempt.current.id, text, ...(trimmedTitle ? { title: trimmedTitle } : {}),
      });
      onSaved(detail);
    } catch (err) {
      busy.current = false;
      setSaving(false);
      setError(describeMemoryError(err));
    }
  }

  return (
    <form className="memory-capture" onSubmit={(event) => void submit(event)} aria-busy={saving}>
      <label htmlFor="capture-text">Not metni veya bağlantı</label>
      <textarea id="capture-text" value={text} rows={6} spellCheck onChange={(event) => setText(event.target.value)}
        aria-describedby="capture-help" aria-invalid={tooLong} readOnly={saving} />
      <label htmlFor="capture-title">Başlık (isteğe bağlı)</label>
      <input id="capture-title" className="quota-input" type="text" value={title} maxLength={200} autoComplete="off"
        readOnly={saving} onChange={(event) => setTitle(event.target.value)} />
      <p id="capture-help" className="memory-help">
        Metin ve bağlantılar olduğu gibi kaydedilir: bağlantı açılmaz, sayfa getirilmez, panoya bakılmaz.
        Yakalanan not özel başlar ve Telegram'a açık değildir. Vazgeçersen hiçbir şey yazılmaz.
      </p>
      {tooLong ? <p role="alert" className="memory-error">Not 64 KiB sınırını aşıyor; kısalt.</p> : null}
      {error ? <p role="alert" className="memory-error">{error}</p> : null}
      <p role="status" className="memory-help">{saving ? "Kaydediliyor…" : ""}</p>
      <div className="memory-actions">
        <CapsuleButton variant="text" onClick={onCancel} disabled={saving}>Vazgeç</CapsuleButton>
        <CapsuleButton type="submit" disabled={saving || empty || tooLong}>Kaydet</CapsuleButton>
      </div>
    </form>
  );
}
