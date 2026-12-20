#!/usr/bin/env python3
"""Ultron yardımcı aracı: Claude Code oturumlarını açar, pencerelere yazar, pencereleri ekranlara dizer.

Yalnız Python standart kütüphanesi ve ctypes kullanır (Windows). Tüm çıktı stdout'a UTF-8 JSON'dur.
Hatalar {"hata": "..."} biçiminde ve sıfırdan farklı çıkış koduyla döner.
Pano hiç kullanılmaz; metin dosyası içeriği hiçbir zaman yazdırılmaz.

Güven modeli: `yaz`, `odakla --baslik`, `yerlestir --baslik` ve `--konum-bul` yalnız `ac` komutunun kendi
açtığı ve durum dosyasına (%LOCALAPPDATA%\\Fisilti\\ultron-pencereler.json) kaydettiği pencerelere gider.
"""
import argparse
import ctypes
import difflib
import json
import os
import re
import shutil
import subprocess
import sys
import time
import unicodedata
from ctypes import wintypes

USERHOME = os.path.expanduser("~")
# İsteğe bağlı proje kataloğu (satır biçimi: "- **Ad** — `klasör`"). ULTRON_KATALOG ile değiştirilebilir.
KATALOG = os.environ.get("ULTRON_KATALOG") or os.path.join(
    os.environ.get("LOCALAPPDATA") or os.path.join(USERHOME, "AppData", "Local"), "Fisilti", "projeler.md")
# "ac X" aramasında taranan ek proje kökleri (USERHOME'a göre); ULTRON_PROJE_KOKLERI ile (; ile ayrılmış) değişir.
PROJE_KOKLERI = tuple(k for k in (os.environ.get("ULTRON_PROJE_KOKLERI") or "Documents;Desktop").split(";") if k.strip())
OTURUM_KOKU = os.path.join(USERHOME, ".claude", "projects")
DURUM_DIZINI = os.path.join(os.environ.get("LOCALAPPDATA") or os.path.join(USERHOME, "AppData", "Local"), "Fisilti")
UUID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", re.I)
KONUMLAR = ("tam", "sol", "sag", "ust", "alt", "sol-ust", "sag-ust", "sol-alt", "sag-alt")
EKRANLAR = ("sol", "sag")
ESIK = 0.6
BELIRSIZ_FARK = 0.08
ALT_ESIK = 0.4
BASLIK_SINIRI = 80
YAZ_SINIRI = 4000
PARCA_BOYU = 64
ACIK_PENCERESI_SN = 600
BAYAT_OTURUM_SN = 6 * 3600
PENCERE_BEKLEME = 15.0
MASAUSTU_SINIFLARI = {"progman", "workerw", "shell_traywnd", "shell_secondarytraywnd"}
WT_ONEK = "c:\\program files\\windowsapps\\microsoft.windowsterminal_"
WT_EXELER = {"windowsterminal.exe", "openconsole.exe"}


class Hata(Exception):
    def __init__(self, mesaj, **ek):
        super().__init__(mesaj)
        self.mesaj = mesaj
        self.ek = ek


# --------------------------------------------------------------------------- saf mantık

_TR = str.maketrans({"ı": "i", "İ": "i", "ş": "s", "Ş": "s", "ğ": "g", "Ğ": "g", "ü": "u", "Ü": "u",
                     "ö": "o", "Ö": "o", "ç": "c", "Ç": "c", "â": "a", "î": "i", "û": "u"})


def sade(s):
    """Türkçeye duyarlı, noktalama ve boşluksuz küçük harf biçimi."""
    s = unicodedata.normalize("NFKD", (s or "").translate(_TR))
    s = "".join(c for c in s if not unicodedata.combining(c))
    return "".join(c for c in s.casefold() if c.isalnum())


def sesli(s):
    """Dikte hatalarına dayanıklı yaklaşık ses biçimi."""
    s = sade(s)
    s = s.replace("wh", "v").replace("w", "v").replace("th", "t").replace("ph", "f")
    s = s.replace("q", "k").replace("x", "ks")
    return re.sub(r"(.)\1+", r"\1", s)


def eslesme(sorgu, ad):
    """0..1 arası benzerlik puanı."""
    q, n = sesli(sorgu), sesli(ad)
    if not q or not n:
        return 0.0
    if q == n:
        return 1.0
    if len(n) >= 3 and n in q:
        return 0.95
    if q in n and len(q) >= 2:
        return 0.7 + 0.3 * len(q) / len(n)
    en = difflib.SequenceMatcher(None, q, n).ratio()
    for kelime in re.split(r"\s+", (sorgu or "").strip()):
        k = sesli(kelime)
        if len(k) >= 3 and k != q:
            if k == n:
                en = max(en, 0.97)
            elif k in n:
                en = max(en, 0.7 + 0.3 * len(k) / len(n))
            else:
                en = max(en, difflib.SequenceMatcher(None, k, n).ratio())
    return en


def belirsiz_mi(adaylar):
    """Skora göre sıralı adaylar için: en iyi skor eşiğin altındaysa ya da ilk ikisi çok yakınsa True."""
    if not adaylar or adaylar[0]["skor"] < ESIK:
        return True
    return len(adaylar) > 1 and adaylar[0]["skor"] - adaylar[1]["skor"] < BELIRSIZ_FARK


def slug_yap(yol):
    """Claude Code'un proje klasör adı: harf/rakam dışındaki her karakter '-' olur."""
    return re.sub(r"[^A-Za-z0-9]", "-", yol)


def klasor_duzelt(yol):
    return os.path.normpath(yol.replace("/", "\\")) if yol else yol


def kisalt(s, sinir=BASLIK_SINIRI):
    """Yazdırılacak her başlık için: boşlukları sadeleştirir, sinir karakterde keser."""
    s = re.sub(r"\s+", " ", s or "").strip()
    return s if len(s) <= sinir else s[: sinir - 1].rstrip() + "…"


def baslik_temizle(s):
    s = "".join(c for c in s if c.isprintable() and c not in ";\"'`")
    return s.strip().lstrip("-").strip()


def kisa_ad(katalog_adi, klasor):
    """Pencere başlığı olacak kısa proje adı (ör. 'MY COOL APP!' -> 'MyCoolApp')."""
    taban = os.path.basename(klasor.rstrip("\\/")) if klasor else ""
    ad = re.sub(r"\([^)]*\)", " ", katalog_adi or "")
    ad = re.split(r"\s[/—–]\s", ad)[0]
    kelimeler = [k for k in re.split(r"[\s!?.:,;]+", ad) if k]
    if katalog_adi and 1 <= len(kelimeler) <= 3:
        parcalar = [k if (not k.isupper() or len(kelimeler) == 1) else k.capitalize() for k in kelimeler]
        sonuc = "".join(p[:1].upper() + p[1:] for p in parcalar)
    else:
        sonuc = taban[:1].upper() + taban[1:]
    sonuc = sonuc.strip() or taban or "Ultron"
    return kisalt(baslik_temizle(sonuc))


def proje_baslik_mi(baslik, ad):
    """Pencere başlığı 'Ad' ya da 'Ad 2' biçiminde mi?"""
    return re.fullmatch(re.escape(ad) + r"(?: \d+)?", baslik or "") is not None


def benzersiz_baslik(ad, alinmis):
    """Kullanımda olmayan ilk başlık: Ad, Ad 2, Ad 3 ..."""
    if ad not in alinmis:
        return ad
    n = 2
    while "%s %d" % (ad, n) in alinmis:
        n += 1
    return "%s %d" % (ad, n)


def katalog_ayikla(metin):
    """Katalog satırlarından {ad, klasor} listesi çıkarır."""
    sonuc = []
    for satir in metin.splitlines():
        m = re.match(r"^- \*\*(.+?)\*\*\s+—\s+`([^`]+)`", satir)
        if m:
            sonuc.append({"ad": m.group(1).strip(), "klasor": klasor_duzelt(m.group(2).strip())})
    return sonuc


def _ilk_metin(icerik):
    if isinstance(icerik, str):
        return icerik
    if isinstance(icerik, list):
        for blok in icerik:
            if isinstance(blok, dict) and blok.get("type") == "text" and blok.get("text"):
                return blok["text"]
    return ""


def baslik_cikar(kayitlar_bas, kayitlar_son=()):
    """Kayıtlardan (tam_baslik, cwd). Başlık kayıtları sırayla gezilir, SON olan kazanır:
    custom-title/agent-name > ai-title (summary) > ilk gerçek kullanıcı mesajı."""
    ozel = ai = ilk = cwd = None
    for kayit in list(kayitlar_bas) + list(kayitlar_son):
        if not isinstance(kayit, dict):
            continue
        t = kayit.get("type")
        if t == "custom-title" and kayit.get("customTitle"):
            ozel = kayit["customTitle"]
        elif t == "agent-name" and kayit.get("agentName"):
            ozel = kayit["agentName"]
        elif t == "ai-title" and kayit.get("aiTitle"):
            ai = kayit["aiTitle"]
        elif t == "summary" and kayit.get("summary"):
            ai = kayit["summary"]
    for kayit in kayitlar_bas:
        if not isinstance(kayit, dict):
            continue
        if cwd is None and kayit.get("cwd"):
            cwd = kayit["cwd"]
        if ilk is None and kayit.get("type") == "user" and not kayit.get("isMeta") and not kayit.get("isSidechain"):
            msg = kayit.get("message")
            metin = _ilk_metin(msg.get("content") if isinstance(msg, dict) else None).strip()
            if metin and not metin.startswith("<") and not metin.startswith("[Request interrupted"):
                ilk = metin
    return re.sub(r"\s+", " ", ozel or ai or ilk or "").strip(), cwd


_KULLANICI_RE = re.compile(rb'"type"\s*:\s*"user"')  # yalnız ön süzgeç; asıl tür JSON'dan okunur
_ISARETLER = (b'"custom-title"', b'"agent-name"', b'"ai-title"', b'"summary"')


def dosya_tara(yol):
    """JSONL'i satır satır tarar (tamamı); yalnız başlık işaretli satırları ve ilk kullanıcı/cwd kayıtlarını
    JSON'a çevirir. (tam_baslik, cwd) döner."""
    bas, isaretli, ilk_bulundu = [], [], False
    with open(yol, "rb") as f:
        for i, satir in enumerate(f):
            isaret = any(m in satir for m in _ISARETLER)
            ilk = (not ilk_bulundu) and i < 5000 and _KULLANICI_RE.search(satir) is not None
            if not (isaret or ilk or (i < 300 and b'"cwd"' in satir and not bas)):
                continue
            try:
                o = json.loads(satir)
            except ValueError:
                continue
            if isaret and isinstance(o, dict) and o.get("type") in ("custom-title", "agent-name", "ai-title", "summary"):
                isaretli.append(o)
            elif isinstance(o, dict) and len(bas) < 40:
                if o.get("type") == "user":
                    if not ilk_bulundu:
                        bas.append(o)
                        ilk_bulundu = bool(baslik_cikar([o])[0])
                elif o.get("cwd") and not any(k.get("cwd") for k in bas):
                    bas.append(o)
    return baslik_cikar(bas, isaretli)


def bolge_rect(calisma, konum):
    """Çalışma alanı (l,t,r,b) içinde bölge dikdörtgeni. Bölme tam sayıdır, kenarlar çakışmaz."""
    l, t, r, b = calisma
    if konum not in KONUMLAR:
        raise Hata("Geçersiz konum: %s" % konum)
    ox, oy = l + (r - l) // 2, t + (b - t) // 2
    yatay = {"sol": (l, ox), "sag": (ox, r)}
    dikey = {"ust": (t, oy), "alt": (oy, b)}
    if konum == "tam":
        return (l, t, r, b)
    if konum in yatay:
        return (yatay[konum][0], t, yatay[konum][1], b)
    if konum in dikey:
        return (l, dikey[konum][0], r, dikey[konum][1])
    d, y = konum.split("-")
    return (yatay[d][0], dikey[y][0], yatay[d][1], dikey[y][1])


def konum_tahmin(pencere, calisma):
    """Pencere dikdörtgeninin hangi bölgeye benzediği."""
    l, t, r, b = calisma
    W, H = max(r - l, 1), max(b - t, 1)
    pl, pt, pr, pb = pencere
    gen_tam = (pr - pl) / W > 0.85
    yuk_tam = (pb - pt) / H > 0.85
    cx, cy = (pl + pr) / 2, (pt + pb) / 2
    yatay = "sol" if cx < l + W / 2 else "sag"
    dikey = "ust" if cy < t + H / 2 else "alt"
    if gen_tam and yuk_tam:
        return "tam"
    if yuk_tam:
        return yatay
    if gen_tam:
        return dikey
    return "%s-%s" % (yatay, dikey)


def kenar_duzelt(hedef, pencere_rect, gorunen_rect):
    """DWM'in görünmez gölge kenarları için SetWindowPos hedefini düzeltir."""
    sol = gorunen_rect[0] - pencere_rect[0]
    ust = gorunen_rect[1] - pencere_rect[1]
    sag = pencere_rect[2] - gorunen_rect[2]
    alt = pencere_rect[3] - gorunen_rect[3]
    return (hedef[0] - sol, hedef[1] - ust, hedef[2] + sag, hedef[3] + alt)


def tam_ekran_mi(pencere, monitor):
    """Pencere tüm monitörü kaplıyorsa (görev çubuğu dahil) tam ekran sayılır."""
    return pencere[0] <= monitor[0] and pencere[1] <= monitor[1] and pencere[2] >= monitor[2] and pencere[3] >= monitor[3]


def _sistem_koku():
    return (os.environ.get("SystemRoot") or "C:\\Windows").replace("/", "\\").rstrip("\\")


def tam_ekran_engel(yol, sinif, pencere, monitor, hedef_mi=False, sistem_koku=None):
    """Tam ekran bir uygulama engel mi? Engelse süreç adını (bilinmiyorsa 'bilinmiyor') döner, değilse None.
    Muaf yalnız: (a) üzerinde işlem yapılacak hedef pencerenin kendisi, (b) sahibi doğrulanmış
    SystemRoot\\explorer.exe olan masaüstü kabuğu pencereleri (Progman/WorkerW...). Sınıf adı tek başına yetmez;
    tarayıcılar, yolu okunamayan süreçler ve kayıtlı pencereler (hedef değilse) dahil her şey engeldir."""
    if hedef_mi or not tam_ekran_mi(pencere, monitor):
        return None
    kok = (sistem_koku or _sistem_koku()).replace("/", "\\").rstrip("\\")
    explorer = bool(yol) and yol.replace("/", "\\").casefold() == (kok + "\\explorer.exe").casefold()
    if explorer and (sinif or "").casefold() in MASAUSTU_SINIFLARI:
        return None
    return os.path.basename(yol) if yol else "bilinmiyor"


def guvenilir_terminal_yolu(yol, sistem_koku=None):
    y = (yol or "").replace("/", "\\").casefold()
    ad = y.rsplit("\\", 1)[-1]
    if y.startswith(WT_ONEK) and ad in WT_EXELER:
        return True
    kok = (sistem_koku or _sistem_koku()).replace("/", "\\").casefold().rstrip("\\")
    return y == kok + "\\system32\\conhost.exe" or y == kok + "\\system32\\openconsole.exe"


def arguman_dogrula(*degerler):
    """wt komut satırına girecek değerlerde ';' (wt ayırıcısı), tırnak veya denetim karakteri olamaz."""
    for d in degerler:
        s = str(d)
        if ";" in s or '"' in s or "'" in s or "`" in s or any(ord(c) < 32 for c in s):
            raise Hata("Güvenli olmayan karakter içeren argüman reddedildi.")
    return degerler


def cwd_dogrula(cwd, kok=None):
    """Oturum dosyasından gelen cwd: mutlak, var olan, kullanıcı klasörü altında ve bağlantı noktası (junction/
    symlink) olmayan bir dizin olmalı; değilse Hata. Kanonik yolu döner."""
    kok = kok or USERHOME
    if not cwd or not isinstance(cwd, str) or not os.path.isabs(cwd):
        raise Hata("Oturumun çalışma klasörü geçersiz.")
    norm = os.path.normpath(cwd)
    if not os.path.isdir(norm):
        raise Hata("Proje klasörü yok: %s" % kisalt(norm, 120))
    gercek = os.path.realpath(norm)
    if gercek.startswith("\\\\?\\"):
        gercek = gercek[4:]
    if os.path.normcase(gercek) != os.path.normcase(norm):
        raise Hata("Çalışma klasörü bağlantı noktası içeriyor; reddedildi.")
    try:
        if getattr(os.lstat(norm), "st_file_attributes", 0) & 0x400:
            raise Hata("Çalışma klasörü bağlantı noktası; reddedildi.")
        if os.path.commonpath([os.path.normcase(os.path.abspath(kok)), os.path.normcase(norm)]) != \
                os.path.normcase(os.path.abspath(kok)):
            raise Hata("Çalışma klasörü kullanıcı klasörü dışında; reddedildi.")
    except ValueError:
        raise Hata("Çalışma klasörü kullanıcı klasörü dışında; reddedildi.")
    return norm


def oturum_kapali_dogrula(sid, ts, calisan, simdi, pencere_sn=ACIK_PENCERESI_SN):
    """Oturum resume edilebilir mi? Belirsizlik = reddet. Hata fırlatır, aksi halde None."""
    if calisan is None:
        raise Hata("Çalışan oturumlar sorgulanamadı; güvenlik için açılmadı.")
    if sid.lower() in calisan:
        raise Hata("Bu oturum zaten açık", oturum=sid)
    son = time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(ts))
    kimliksiz = getattr(calisan, "kimliksiz", ())
    if kimliksiz and simdi - ts <= BAYAT_OTURUM_SN and any(b < ts for b in kimliksiz):
        raise Hata("Bu oturum açık olabilir", oturum=sid, son_degisim=son,
                   aciklama="Oturum kimliği taşımayan çalışan bir claude.exe, bu oturum dosyası son değiştirilmeden "
                            "önce başlamış; bu oturum olabilir. Kullanıcıya sor.")
    if simdi - ts < pencere_sn:
        raise Hata("Bu oturum şu an açık görünüyor", oturum=sid,
                   son_degisim=time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(ts)))


def oturum_sec(oturumlar, ara=None):
    """Başlığa göre sırala (ara verilmişse), yoksa tarihe göre. Eşleşme tam başlıkla yapılır."""
    def tam(o):
        return o.get("_baslik_tam", o.get("baslik", ""))
    if not ara:
        return sorted(oturumlar, key=lambda o: o["tarih"], reverse=True)
    puanli = [(eslesme(ara, tam(o)) if tam(o) else 0.0, o) for o in oturumlar]
    puanli.sort(key=lambda p: (p[0], p[1]["tarih"]), reverse=True)
    sonuc = []
    for p, o in puanli:
        o = dict(o)
        o["skor"] = round(p, 3)
        sonuc.append(o)
    return sonuc


def parcala(metin, n=PARCA_BOYU):
    """Metni UTF-16 kod birimi listesi parçalarına böler; vekil (surrogate) çiftleri bölünmez."""
    b = metin.encode("utf-16-le", "surrogatepass")
    birimler = [int.from_bytes(b[i:i + 2], "little") for i in range(0, len(b), 2)]
    parcalar, i = [], 0
    while i < len(birimler):
        j = min(i + n, len(birimler))
        if j < len(birimler) and j - i > 1 and 0xD800 <= birimler[j - 1] <= 0xDBFF:
            j -= 1
        parcalar.append(birimler[i:j])
        i = j
    return parcalar


def metin_hazirla(ham):
    """Yazılacak metni hazırlar: satır sonları ve denetim karakterleri boşluğa çevrilir, uzunluk sınırlanır."""
    m = (ham or "").lstrip("\ufeff").strip()
    birlesti = bool(re.search(r"[\r\n]", m))
    m = re.sub(r"\s*[\r\n]+\s*", " ", m)
    m = "".join(" " if (c == "\t" or ord(c) < 32) else c for c in m)
    if not m.strip():
        raise Hata("Yazılacak metin boş.")
    if len(m) > YAZ_SINIRI:
        raise Hata("Metin çok uzun (en fazla %d karakter)." % YAZ_SINIRI)
    return m, birlesti


def yaz_calistir(parcalar, dogrula, parca_gonder, son_giris, enter_gonder=None, bekle=None):
    """Parça parça yazar. Her parçadan ve Enter'dan hemen önce pencere yeniden doğrulanır ve kullanıcının araya
    giriş yapıp yapmadığına (son giriş zamanı bizim son parçamızdan farklı mı) bakılır. Sorunda Hata."""
    tik = son_giris()
    yazilan = 0

    def kontrol():
        if not dogrula():
            raise Hata("Pencere/odak değişti; yazma durduruldu.", yazilan_birim=yazilan)
        if son_giris() != tik:
            raise Hata("Kullanıcı girişi algılandı; yazma durduruldu.", yazilan_birim=yazilan)

    for p in parcalar:
        kontrol()
        parca_gonder(p)
        tik = son_giris()          # kendi SendInput'umuz döner dönmez; bekleme bundan SONRA
        yazilan += len(p)
        if bekle:
            bekle()
    if enter_gonder:
        kontrol()
        enter_gonder()
    return yazilan


# --------------------------------------------------------------------------- durum dosyası, kilitler


def _durum_yolu():
    return os.path.join(DURUM_DIZINI, "ultron-pencereler.json")


def _dizin_hazirla(yol):
    os.makedirs(yol, exist_ok=True)


def kilit_al(yol, bayat_sn=60, bekle_sn=0.0):
    """O_EXCL kilit dosyası. Alındıysa True. bayat_sn'den eski kilit kırılır."""
    _dizin_hazirla(os.path.dirname(yol))
    bitis = time.time() + bekle_sn
    while True:
        try:
            fd = os.open(yol, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
            os.write(fd, ("%d %d" % (os.getpid(), time.time())).encode())
            os.close(fd)
            return True
        except FileExistsError:
            try:
                if time.time() - os.path.getmtime(yol) > bayat_sn:
                    os.remove(yol)
                    continue
            except OSError:
                pass
            if time.time() >= bitis:
                return False
            time.sleep(0.05)


def kilit_birak(yol):
    try:
        os.remove(yol)
    except OSError:
        pass


def oturum_kilit_yolu(sid):
    if not UUID_RE.fullmatch(sid or ""):
        raise Hata("Geçersiz oturum kimliği.")
    return os.path.join(DURUM_DIZINI, "kilit", sid.lower() + ".lock")


def durum_oku():
    try:
        with open(_durum_yolu(), encoding="utf-8") as f:
            veri = json.load(f)
    except (OSError, ValueError):
        return []
    return [k for k in veri if isinstance(k, dict) and isinstance(k.get("hwnd"), int)] if isinstance(veri, list) else []


def durum_yaz(liste):
    _dizin_hazirla(DURUM_DIZINI)
    gecici = _durum_yolu() + ".%d.tmp" % os.getpid()
    with open(gecici, "w", encoding="utf-8") as f:
        json.dump(liste, f, ensure_ascii=False)
    os.replace(gecici, _durum_yolu())


def durum_degistir(fn):
    """Durum dosyasını kilit altında okuyup fn(liste)->liste ile günceller."""
    kilit = os.path.join(DURUM_DIZINI, "durum.lock")
    if not kilit_al(kilit, bayat_sn=10, bekle_sn=3.0):
        raise Hata("Durum dosyası kilitli.")
    try:
        yeni = fn(durum_oku())
        durum_yaz(yeni)
        return yeni
    finally:
        kilit_birak(kilit)


def kayit_gecerli(kayit, anlik):
    """Kayıt hâlâ aynı pencere mi? anlik: {baslik, terminal, pid} ya da pencere yoksa None."""
    return bool(anlik) and anlik["baslik"] == kayit.get("baslik") and bool(anlik["terminal"]) \
        and anlik["pid"] == kayit.get("owner_pid")


def kanonik(yol):
    """Karşılaştırma için kanonik klasör yolu."""
    return os.path.normcase(os.path.normpath(yol or ""))


def yeni_kayit(hwnd, baslik, oturum_id, klasor, pid, simdi=None, proje_klasor=None):
    return {"hwnd": int(hwnd), "baslik": baslik, "oturum_id": oturum_id, "klasor": klasor, "owner_pid": int(pid),
            "created_at": int(simdi if simdi is not None else time.time()),
            "proje_klasor": kanonik(proje_klasor or klasor)}


def mevcut_pencereler(pencereler, ad, proje_klasor):
    """Aynı projeye (kanonik klasör) ve başlığa ('Ad'/'Ad N') ait Ultron pencereleri."""
    k = kanonik(proje_klasor)
    return [p for p in pencereler if p.get("ultron_penceresi") and proje_baslik_mi(p["_baslik_tam"], ad)
            and p.get("_proje_klasor") == k]


def yeni_pencere_sec(adaylar):
    """Açılıştan sonra görünen eşleşen yeni pencereler: tam bir tane olmalı (0 -> None, >1 -> Hata)."""
    if not adaylar:
        return None
    if len(adaylar) > 1:
        raise Hata("Açılıştan sonra birden çok eşleşen yeni pencere göründü; hiçbiri kaydedilmedi.",
                   adet=len(adaylar))
    return adaylar[0]


def oturum_cwd_uygun(cwd, proje_klasor, dizin, documents_koku=None):
    """Oturumun cwd'si seçilen proje klasörü ya da kullanıcının Documents kökü olmalı ve oturumun bulunduğu
    Claude proje dizinine karşılık gelmeli; aksi halde Hata."""
    kok = documents_koku or os.path.join(USERHOME, "Documents")
    if kanonik(cwd) not in {kanonik(proje_klasor), kanonik(kok)} or slug_yap(cwd).casefold() != (dizin or "").casefold():
        raise Hata("Oturumun klasörü seçilen projeyle uyuşmuyor; açılmadı.")


def varsayilan_oturum(oturumlar):
    """İstek yokken: projenin KENDİ klasöründeki en yeni oturum. Yalnız başlıkla eşleşenler varsa Hata
    (asistan kullanıcıya sorsun); hiç oturum yoksa None (yeni oturum)."""
    kendi = [o for o in oturumlar if o.get("eslesme") == "klasor"]
    if kendi:
        return sorted(kendi, key=lambda o: o["tarih"], reverse=True)[0]
    if oturumlar:
        raise Hata("Projenin kendi klasöründe oturum yok; yalnız başlığında proje adı geçen oturumlar var. "
                   "Açmak için --oturum <id> ile açıkça seç ya da --yeni kullan.",
                   adaylar=[_aday(o) for o in oturum_sec(oturumlar)[:5]])
    return None


def _aday(o):
    return {"id": o["id"], "tarih": o["tarih"], "baslik": kisalt(o.get("_baslik_tam", o.get("baslik", ""))),
            "eslesme": o.get("eslesme"), "skor": o.get("skor")}


def ara_hedefi(sirali):
    """--ara için sıralı oturumlardan tek hedef; belirsiz/zayıf/başlık-eşleşmeliyse Hata."""
    if not sirali or sirali[0].get("skor", 0) < 0.3:
        raise Hata("Aramaya uyan oturum yok.")
    ilk = sirali[0]
    if len(sirali) > 1 and ilk["skor"] - sirali[1].get("skor", 0) < BELIRSIZ_FARK:
        raise Hata("Aramaya uyan birden çok oturum var; hangisi olduğu belirsiz. --oturum <id> ile seç.",
                   adaylar=[_aday(o) for o in sirali[:5]])
    if ilk.get("eslesme") == "baslik":
        raise Hata("Bu oturum yalnız başlığında proje adı geçtiği için eşleşti; açmak için --oturum <id> ile "
                   "açıkça onayla.", adaylar=[_aday(ilk)])
    return ilk


# --------------------------------------------------------------------------- projeler / oturumlar


def _jsonl_dosyalari(klasor):
    try:
        adlar = [a for a in os.listdir(klasor) if a.endswith(".jsonl") and UUID_RE.fullmatch(a[:-6])]
    except OSError:
        return []
    cikti = []
    for a in adlar:
        yol = os.path.join(klasor, a)
        try:
            cikti.append((os.path.getmtime(yol), yol))
        except OSError:
            pass
    cikti.sort(reverse=True)
    return cikti


def _iso(ts):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(ts)) if ts else None


def _gecici_mi(yol):
    y = (yol or "").replace("/", "\\").casefold()
    return "\\appdata\\" in y or "\\.local\\bin" in y or "\\temp\\" in y


_ONBELLEK = {"veri": None, "kirli": False}


def _onbellek():
    if _ONBELLEK["veri"] is None:
        try:
            with open(os.path.join(DURUM_DIZINI, "ultron-basliklar.json"), encoding="utf-8") as f:
                v = json.load(f)
            _ONBELLEK["veri"] = v if isinstance(v, dict) else {}
        except (OSError, ValueError):
            _ONBELLEK["veri"] = {}
    return _ONBELLEK["veri"]


def onbellek_kaydet():
    if not _ONBELLEK["kirli"] or _ONBELLEK["veri"] is None:
        return
    try:
        _dizin_hazirla(DURUM_DIZINI)
        gecici = os.path.join(DURUM_DIZINI, "ultron-basliklar.json.%d.tmp" % os.getpid())
        with open(gecici, "w", encoding="utf-8") as f:
            json.dump(_ONBELLEK["veri"], f, ensure_ascii=False)
        os.replace(gecici, os.path.join(DURUM_DIZINI, "ultron-basliklar.json"))
    except OSError:
        pass


def oturum_bilgisi(yol):
    """(tam_baslik, cwd); (mtime, boyut) değişmediyse önbellekten."""
    st = os.stat(yol)
    anahtar = os.path.normcase(yol)
    kayit = _onbellek().get(anahtar)
    if kayit and kayit[0] == st.st_mtime_ns and kayit[1] == st.st_size:
        return kayit[2], kayit[3]
    baslik, cwd = dosya_tara(yol)
    _onbellek()[anahtar] = [st.st_mtime_ns, st.st_size, baslik, cwd]
    _ONBELLEK["kirli"] = True
    return baslik, cwd


def proje_listesi(ara=None):
    """Katalog + oturum klasörleri (+ aramada yerel klasörler) aday projeleri. ara varsa skora göre sıralı
    ve skor >= ALT_ESIK olanlar; yoksa son oturum tarihine göre."""
    adaylar = {}

    def ekle(ad, klasor, kaynak):
        if not klasor:
            return
        a = klasor.replace("/", "\\").rstrip("\\").casefold()
        if a in adaylar:
            if kaynak == "katalog":
                adaylar[a].update(ad=ad, katalog=True)
            return
        adaylar[a] = {"ad": ad, "klasor": klasor, "katalog": kaynak == "katalog", "kaynak": kaynak}

    try:
        with open(KATALOG, encoding="utf-8", errors="replace") as f:
            for p in katalog_ayikla(f.read()):
                ekle(p["ad"], p["klasor"], "katalog")
    except OSError:
        pass
    slug_haritasi = {slug_yap(v["klasor"]).casefold() for v in adaylar.values()}
    try:
        dizinler = [d for d in os.listdir(OTURUM_KOKU) if os.path.isdir(os.path.join(OTURUM_KOKU, d))]
    except OSError:
        dizinler = []
    for d in dizinler:
        dosyalar = _jsonl_dosyalari(os.path.join(OTURUM_KOKU, d))
        if d.casefold() in slug_haritasi or not dosyalar:
            continue
        try:
            cwd = oturum_bilgisi(dosyalar[0][1])[1]
        except OSError:
            cwd = None
        if not cwd or _gecici_mi(cwd) or os.path.basename(cwd.rstrip("\\/")).casefold() == "documents":
            continue
        if slug_yap(cwd).casefold() != d.casefold():
            continue
        ekle(os.path.basename(cwd.rstrip("\\/")), cwd, "oturum")
    if ara:
        for ust in PROJE_KOKLERI:
            kok = os.path.join(USERHOME, ust)
            try:
                for ad in os.listdir(kok):
                    if not ad.startswith(".") and os.path.isdir(os.path.join(kok, ad)):
                        ekle(ad, os.path.join(kok, ad), "klasor")
            except OSError:
                pass
    sonuc = []
    for v in adaylar.values():
        if not os.path.isdir(v["klasor"]):
            continue
        dosyalar = _jsonl_dosyalari(os.path.join(OTURUM_KOKU, slug_yap(v["klasor"])))
        son = dosyalar[0][0] if dosyalar else None
        kisa = kisa_ad(v["ad"] if v["katalog"] else None, v["klasor"])
        o = {"ad": kisa, "tam_ad": v["ad"], "klasor": v["klasor"], "son_oturum_tarihi": _iso(son), "_ts": son or 0,
             "_oncelik": v["katalog"] or bool(dosyalar), "_kaynak": v["kaynak"]}
        if ara:
            adlar = {v["ad"], os.path.basename(v["klasor"].rstrip("\\/")), kisa}
            o["skor"] = round(max(eslesme(ara, a) for a in adlar), 3)
        sonuc.append(o)
    if ara:
        onemli = {sesli(o["ad"]) for o in sonuc if o["_oncelik"]}
        sonuc = [o for o in sonuc if o["skor"] >= ALT_ESIK and (o["_oncelik"] or sesli(o["ad"]) not in onemli)]
        sonuc.sort(key=lambda o: (o["skor"], o["_oncelik"], o["_ts"]), reverse=True)
    else:
        sonuc = [o for o in sonuc if o["_oncelik"]]
        sonuc.sort(key=lambda o: o["_ts"], reverse=True)
    return sonuc


def _dis(o):
    return {k: v for k, v in o.items() if not k.startswith("_")}


def proje_bul(ad):
    adaylar = proje_listesi(ad)
    if not adaylar:
        raise Hata("Proje bulunamadı: %s" % kisalt(ad))
    if belirsiz_mi(adaylar):
        raise Hata("Proje belirsiz: %s" % kisalt(ad), belirsiz=True,
                   adaylar=[{"ad": o["ad"], "skor": o["skor"]} for o in adaylar[:5]])
    return adaylar[0]


def powershell_yolu():
    yol = os.path.join(_sistem_koku(), "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
    if not os.path.isfile(yol):
        raise Hata("powershell.exe bulunamadı.")
    return yol


class Calisanlar(set):
    """Komut satırında oturum kimliği olan claude.exe'lerin kimlikleri; `kimliksiz`: kimliği olmayan
    claude.exe süreçlerinin başlangıç zamanları (epoch sn; bilinmiyorsa 0)."""
    kimliksiz = ()


def calisanlari_ayikla(veri):
    c = Calisanlar()
    kimliksiz = []
    for o in veri if isinstance(veri, list) else [veri]:
        o = o or {}
        bulunan = UUID_RE.findall(o.get("CommandLine") or "")
        if bulunan:
            c.update(m.lower() for m in bulunan)
        else:
            try:
                kimliksiz.append(int(o.get("Basla") or 0))
            except (TypeError, ValueError):
                kimliksiz.append(0)
    c.kimliksiz = tuple(kimliksiz)
    return c


def calisan_oturumlar():
    """Çalışan claude.exe süreçleri (Calisanlar); sorgu başarısızsa None (= bilinmiyor)."""
    komut = ("Get-CimInstance Win32_Process -Filter \"Name='claude.exe'\" | ForEach-Object { "
             "[pscustomobject]@{CommandLine=$_.CommandLine; "
             "Basla=[int64]([DateTimeOffset]$_.CreationDate).ToUnixTimeSeconds()} } | ConvertTo-Json -Compress")
    try:
        r = subprocess.run([powershell_yolu(), "-NoProfile", "-NonInteractive", "-Command", komut],
                           capture_output=True, timeout=25, creationflags=0x08000000)
        metin = r.stdout.decode("utf-8", "replace").strip()
    except (OSError, subprocess.SubprocessError, Hata):
        return None
    if r.returncode != 0:
        return None
    if not metin:
        return Calisanlar()
    try:
        veri = json.loads(metin)
    except ValueError:
        return None
    return calisanlari_ayikla(veri)


def proje_oturumlari(proje, calisan=None):
    """Projenin oturumları. Üst klasörlerdeki (ör. Documents) oturumlar yalnız başlıkta proje adı geçiyorsa
    eklenir ve eslesme='baslik' ile işaretlenir (asistan onaylasın)."""
    klasor = proje["klasor"]
    slug = slug_yap(klasor)
    dizinler = [(slug, False)]
    try:
        for d in os.listdir(OTURUM_KOKU):
            if d.casefold() != slug.casefold() and slug.casefold().startswith(d.casefold() + "-"):
                dizinler.append((d, True))
    except OSError:
        pass
    adlar = {sade(os.path.basename(klasor.rstrip("\\/"))), sade(proje.get("ad", "")), sade(proje.get("tam_ad", ""))}
    adlar = {a for a in adlar if len(a) >= 4}
    sonuc = []
    for d, ust in dizinler:
        for ts, yol in _jsonl_dosyalari(os.path.join(OTURUM_KOKU, d)):
            try:
                baslik, cwd = oturum_bilgisi(yol)
            except OSError:
                continue
            if ust and not (baslik and any(a in sade(baslik) for a in adlar)):
                continue
            if not baslik and not cwd:
                continue
            sid = os.path.basename(yol)[:-6].lower()
            sonuc.append({"id": sid, "tarih": _iso(ts), "baslik": kisalt(baslik), "klasor": cwd or klasor,
                          "eslesme": "baslik" if ust else "klasor",
                          "calisiyor": (sid in calisan) if calisan is not None else None,
                          "_baslik_tam": baslik, "_ts": ts, "_dizin": d})
    return sonuc


# --------------------------------------------------------------------------- Windows (ctypes)

if os.name == "nt":
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)
    ULONG_PTR = ctypes.c_size_t

    class MONITORINFOEXW(ctypes.Structure):
        _fields_ = [("cbSize", wintypes.DWORD), ("rcMonitor", wintypes.RECT), ("rcWork", wintypes.RECT),
                    ("dwFlags", wintypes.DWORD), ("szDevice", wintypes.WCHAR * 32)]

    class KEYBDINPUT(ctypes.Structure):
        _fields_ = [("wVk", wintypes.WORD), ("wScan", wintypes.WORD), ("dwFlags", wintypes.DWORD),
                    ("time", wintypes.DWORD), ("dwExtraInfo", ULONG_PTR)]

    class MOUSEINPUT(ctypes.Structure):
        _fields_ = [("dx", wintypes.LONG), ("dy", wintypes.LONG), ("mouseData", wintypes.DWORD),
                    ("dwFlags", wintypes.DWORD), ("time", wintypes.DWORD), ("dwExtraInfo", ULONG_PTR)]

    class _GIRDI_BIRLESIM(ctypes.Union):
        _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT)]

    class INPUT(ctypes.Structure):
        _anonymous_ = ("u",)
        _fields_ = [("type", wintypes.DWORD), ("u", _GIRDI_BIRLESIM)]

    class LASTINPUTINFO(ctypes.Structure):
        _fields_ = [("cbSize", wintypes.UINT), ("dwTime", wintypes.DWORD)]

    WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    MONITORENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HANDLE, wintypes.HDC,
                                         ctypes.POINTER(wintypes.RECT), wintypes.LPARAM)

    user32.EnumWindows.argtypes = [WNDENUMPROC, wintypes.LPARAM]
    user32.IsWindowVisible.argtypes = [wintypes.HWND]
    user32.IsIconic.argtypes = [wintypes.HWND]
    user32.IsZoomed.argtypes = [wintypes.HWND]
    user32.IsWindow.argtypes = [wintypes.HWND]
    user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
    user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.GetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int]
    user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    user32.GetWindow.argtypes = [wintypes.HWND, wintypes.UINT]
    user32.GetWindow.restype = wintypes.HWND
    user32.GetForegroundWindow.restype = wintypes.HWND
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user32.AttachThreadInput.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.BOOL]
    user32.SetForegroundWindow.argtypes = [wintypes.HWND]
    user32.BringWindowToTop.argtypes = [wintypes.HWND]
    user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
    user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                    ctypes.c_int, wintypes.UINT]
    user32.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
    user32.MonitorFromWindow.restype = wintypes.HANDLE
    user32.GetMonitorInfoW.argtypes = [wintypes.HANDLE, ctypes.POINTER(MONITORINFOEXW)]
    user32.EnumDisplayMonitors.argtypes = [wintypes.HDC, ctypes.POINTER(wintypes.RECT), MONITORENUMPROC,
                                           wintypes.LPARAM]
    user32.SendInput.argtypes = [wintypes.UINT, ctypes.POINTER(INPUT), ctypes.c_int]
    user32.GetAsyncKeyState.argtypes = [ctypes.c_int]
    user32.GetLastInputInfo.argtypes = [ctypes.POINTER(LASTINPUTINFO)]
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                                    ctypes.POINTER(wintypes.DWORD)]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.GetCurrentThreadId.restype = wintypes.DWORD
    dwmapi.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]

GWL_EXSTYLE = -20
WS_EX_TOOLWINDOW = 0x80
WS_EX_APPWINDOW = 0x40000
SW_MAXIMIZE, SW_RESTORE = 3, 9
SWP_NOZORDER, SWP_NOACTIVATE = 0x4, 0x10
VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_RETURN = 0x11, 0x10, 0x12, 0x5B, 0x5C, 0x0D
KEYEVENTF_KEYUP, KEYEVENTF_UNICODE = 0x2, 0x4


DPI_DURUMU = {"per_monitor": None, "yontem": "ayarlanmadı"}


def _dpi_adimlari():
    shcore = ctypes.WinDLL("shcore")

    def zaten():
        v = ctypes.c_int(-1)
        return shcore.GetProcessDpiAwareness(None, ctypes.byref(v)) == 0 and v.value == 2

    def baglam():
        user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
        user32.SetProcessDpiAwarenessContext.restype = wintypes.BOOL
        return bool(user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)))

    def shcore_2():
        return shcore.SetProcessDpiAwareness(2) == 0

    return [("zaten per-monitor", zaten), ("SetProcessDpiAwarenessContext(PerMonitorV2)", baglam),
            ("SetProcessDpiAwareness(2)", shcore_2)]


def dpi_ayarla(adimlar=None, eski=None):
    """Per-monitor DPI farkındalığını sonucu denetleyerek kurar; {per_monitor, yontem} döner."""
    try:
        adimlar = adimlar if adimlar is not None else _dpi_adimlari()
    except (AttributeError, OSError):
        adimlar = []
    for ad, fn in adimlar:
        try:
            if fn():
                return {"per_monitor": True, "yontem": ad}
        except (AttributeError, OSError):
            pass
    try:
        ok = bool((eski or user32.SetProcessDPIAware)())
    except (AttributeError, OSError, NameError):
        ok = False
    return {"per_monitor": False, "yontem": "SetProcessDPIAware (yalnız sistem DPI)" if ok else "kurulamadı"}


def _rect(r):
    return (r.left, r.top, r.right, r.bottom)


def monitorler():
    """Soldan sağa sıralı [{ad, tam, calisma, handle, birincil}]; isimler sol/sag/orta."""
    liste = []

    def cb(hmon, hdc, lprc, lp):
        mi = MONITORINFOEXW()
        mi.cbSize = ctypes.sizeof(MONITORINFOEXW)
        if user32.GetMonitorInfoW(hmon, ctypes.byref(mi)):
            liste.append({"handle": hmon, "tam": _rect(mi.rcMonitor), "calisma": _rect(mi.rcWork),
                          "birincil": bool(mi.dwFlags & 1), "cihaz": mi.szDevice})
        return True

    user32.EnumDisplayMonitors(None, None, MONITORENUMPROC(cb), 0)
    liste.sort(key=lambda m: (m["tam"][0], m["tam"][1]))
    for i, m in enumerate(liste):
        m["ad"] = "sol" if i == 0 else ("sag" if i == len(liste) - 1 else "orta%d" % i)
    return liste


def monitor_bul(ad):
    for m in monitorler():
        if m["ad"] == ad:
            return m
    raise Hata("%s ekran bulunamadı." % ("Sağ" if ad == "sag" else "Sol" if ad == "sol" else ad))


def pencere_monitoru(hwnd, mons=None):
    mons = mons or monitorler()
    h = user32.MonitorFromWindow(hwnd, 2)
    for m in mons:
        if m["handle"] == h:
            return m
    return mons[0]


def baslik_al(hwnd):
    n = user32.GetWindowTextLengthW(hwnd)
    if n <= 0:
        return ""
    buf = ctypes.create_unicode_buffer(n + 1)
    user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value


def sinif_al(hwnd):
    buf = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(hwnd, buf, 256)
    return buf.value


def pid_al(hwnd):
    pid = wintypes.DWORD(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return pid.value


def surec_yolu(hwnd):
    pid = pid_al(hwnd)
    if not pid:
        return ""
    h = kernel32.OpenProcess(0x1000, False, pid)
    if not h:
        return ""
    try:
        buf = ctypes.create_unicode_buffer(1024)
        n = wintypes.DWORD(1024)
        return buf.value if kernel32.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(n)) else ""
    finally:
        kernel32.CloseHandle(h)


def gizli_mi(hwnd):
    c = wintypes.DWORD(0)
    return dwmapi.DwmGetWindowAttribute(hwnd, 14, ctypes.byref(c), 4) == 0 and c.value != 0


def pencere_rect(hwnd):
    r = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return _rect(r)


def gorunen_rect(hwnd):
    r = wintypes.RECT()
    if dwmapi.DwmGetWindowAttribute(hwnd, 9, ctypes.byref(r), ctypes.sizeof(r)) == 0:
        return _rect(r)
    return pencere_rect(hwnd)


def tum_hwndler():
    """Görünürlüğe bakmadan tüm üst düzey pencere tanıtıcıları (açılış öncesi/sonrası farkı için)."""
    s = set()

    def cb(hwnd, lp):
        s.add(int(hwnd))
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return s


def anlik_bilgi(hwnd):
    """Kayıtlı pencerenin şu anki durumu; pencere yoksa None."""
    if not user32.IsWindow(hwnd):
        return None
    return {"baslik": baslik_al(hwnd), "terminal": guvenilir_terminal_yolu(surec_yolu(hwnd)), "pid": pid_al(hwnd)}


def durum_budama():
    """Ölü/başlığı değişmiş/sahibi değişmiş kayıtları siler; geçerli kayıtları {hwnd: kayit} döner."""
    gecerli = {}

    def isle(liste):
        kalan = [k for k in liste if kayit_gecerli(k, anlik_bilgi(k["hwnd"]))]
        for k in kalan:
            gecerli[k["hwnd"]] = k
        return kalan if len(kalan) != len(liste) else liste

    if os.path.exists(_durum_yolu()):
        durum_degistir(isle)
    return gecerli


def pencereleri_say(mons=None, durum=None):
    mons = mons or monitorler()
    durum = durum_budama() if durum is None else durum
    sonuc = []

    def cb(hwnd, lp):
        if not user32.IsWindowVisible(hwnd):
            return True
        baslik = baslik_al(hwnd)
        if not baslik.strip():
            return True
        ex = user32.GetWindowLongW(hwnd, GWL_EXSTYLE)
        if (ex & WS_EX_TOOLWINDOW) and not (ex & WS_EX_APPWINDOW):
            return True
        if user32.GetWindow(hwnd, 4) or gizli_mi(hwnd):
            return True
        yol = surec_yolu(hwnd)
        mon = pencere_monitoru(hwnd, mons)
        rect = gorunen_rect(hwnd)
        pid = pid_al(hwnd)
        terminal = guvenilir_terminal_yolu(yol)
        kayit = durum.get(int(hwnd))
        ultron = bool(kayit and terminal and kayit["baslik"] == baslik and kayit["owner_pid"] == pid)
        sonuc.append({"hwnd": int(hwnd), "baslik": kisalt(baslik), "surec": os.path.basename(yol) if yol else "",
                      "ekran": mon["ad"], "konum": konum_tahmin(rect, mon["calisma"]), "terminal": terminal,
                      "ultron_penceresi": ultron, "_baslik_tam": baslik, "_pid": pid, "_yol": yol,
                      "_sinif": sinif_al(hwnd), "_oturum_id": kayit.get("oturum_id") if ultron else None,
                      "_olusturma": kayit.get("created_at", 0) if ultron else 0,
                      "_proje_klasor": kayit.get("proje_klasor") if ultron else None})
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return sonuc


def tam_ekran_kontrol(zorla, hedef=None):
    """Önde tam ekran bir uygulama varsa Hata. Yalnız `hedef` pencerenin kendisi ve doğrulanmış explorer
    masaüstü kabuğu muaftır."""
    if zorla:
        return
    fg = user32.GetForegroundWindow()
    if not fg or not user32.IsWindowVisible(fg):
        return
    mon = pencere_monitoru(fg)
    ad = tam_ekran_engel(surec_yolu(fg), sinif_al(fg), pencere_rect(fg), mon["tam"],
                         hedef is not None and int(fg) == int(hedef))
    if ad:
        raise Hata("Tam ekran uygulama açık", tam_ekran=ad)


def son_giris():
    li = LASTINPUTINFO()
    li.cbSize = ctypes.sizeof(LASTINPUTINFO)
    user32.GetLastInputInfo(ctypes.byref(li))
    return li.dwTime


def _girdi(vk=0, birim=0, bayrak=0):
    g = INPUT()
    g.type = 1
    g.ki = KEYBDINPUT(vk, birim, bayrak, 0, 0)
    return g


def girdileri_gonder(olaylar):
    dizi = (INPUT * len(olaylar))(*olaylar)
    if user32.SendInput(len(olaylar), dizi, ctypes.sizeof(INPUT)) != len(olaylar):
        raise Hata("Tuş gönderilemedi.")


def birimleri_yaz(birimler):
    """UTF-16 kod birimlerini KEYEVENTF_UNICODE ile yazar (pano yok)."""
    olaylar = []
    for b in birimler:
        olaylar.append(_girdi(0, b, KEYEVENTF_UNICODE))
        olaylar.append(_girdi(0, b, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP))
    girdileri_gonder(olaylar)


def enter_gonder():
    girdileri_gonder([_girdi(VK_RETURN), _girdi(VK_RETURN, 0, KEYEVENTF_KEYUP)])


def on_plana_getir(hwnd, zorla=False, deneme=3):
    """AttachThreadInput tekniği; thread bağlantısı her zaman çözülür. Geri yükleme (ShowWindow) dahil her
    işlemden ve her denemeden önce tam ekran kontrolü yapılır. Başarıyı doğrular."""
    tam_ekran_kontrol(zorla, hwnd)
    if user32.IsIconic(hwnd):
        user32.ShowWindow(hwnd, SW_RESTORE)
    for _ in range(deneme):
        tam_ekran_kontrol(zorla, hwnd)
        fg = user32.GetForegroundWindow()
        t_fg = user32.GetWindowThreadProcessId(fg, None) if fg else 0
        t_ben = kernel32.GetCurrentThreadId()
        bagli = False
        try:
            if t_fg and t_fg != t_ben:
                bagli = bool(user32.AttachThreadInput(t_ben, t_fg, True))
            user32.BringWindowToTop(hwnd)
            user32.SetForegroundWindow(hwnd)
        finally:
            if bagli:
                user32.AttachThreadInput(t_ben, t_fg, False)
        time.sleep(0.12)
        if user32.GetForegroundWindow() == hwnd:
            return True
    return False


def pencere_dogrula(hwnd, baslik, pid):
    """Önde tam olarak bu pencere mi; başlık birebir, sahip süreç kayıttaki ve güvenilir terminal mi?"""
    if user32.GetForegroundWindow() != hwnd or not user32.IsWindow(hwnd):
        return False
    return baslik_al(hwnd) == baslik and pid_al(hwnd) == pid and guvenilir_terminal_yolu(surec_yolu(hwnd))


def _sec(pencereler, baslik=None, hwnd=None, tam=False):
    """Başlığa (birebir; tam=False ise büyük/küçük harf farkı da) ya da hwnd'ye göre tek pencere."""
    if hwnd is not None:
        for p in pencereler:
            if p["hwnd"] == hwnd:
                return p
        raise Hata("Pencere bulunamadı (hwnd=%s)." % hwnd)
    bire = [p for p in pencereler if p["_baslik_tam"] == baslik]
    if not bire and not tam:
        bire = [p for p in pencereler if p["_baslik_tam"].casefold() == (baslik or "").casefold()]
    if not bire:
        raise Hata("Pencere bulunamadı: %s" % kisalt(baslik))
    if len(bire) > 1:
        raise Hata("Aynı başlıkta birden çok pencere var: %s" % kisalt(baslik), adet=len(bire))
    return bire[0]


def konum_bul(pencereler, spec):
    """'sol:sag-ust' biçiminde ekran:konum için bir Ultron terminal penceresi."""
    if ":" not in (spec or ""):
        raise Hata("--konum-bul EKRAN:KONUM biçiminde olmalı (ör. sag:sol-ust).")
    ekran, konum = spec.split(":", 1)
    if ekran not in EKRANLAR or konum not in KONUMLAR:
        raise Hata("Geçersiz ekran veya konum: %s" % spec)
    uygun = [p for p in pencereler if p.get("ultron_penceresi") and p["terminal"] and p["ekran"] == ekran
             and p["konum"] == konum]
    if not uygun:
        raise Hata("Bu bölgede Ultron terminali yok: %s" % spec)
    if len(uygun) > 1:
        raise Hata("Bu bölgede birden çok terminal var: %s" % spec, adaylar=[kisalt(p["_baslik_tam"]) for p in uygun])
    return uygun[0]


def _hedef(args, yazma=False):
    pencereler = pencereleri_say()
    ultron = [p for p in pencereler if p["ultron_penceresi"]]
    if getattr(args, "konum_bul", None):
        return konum_bul(pencereler, args.konum_bul)
    if getattr(args, "hwnd", None) is not None:
        if yazma:
            raise Hata("yaz yalnız Ultron'un açtığı pencerelere yazar.")
        return _sec(pencereler, hwnd=args.hwnd)
    if getattr(args, "baslik", None):
        return _sec(ultron, baslik=args.baslik, tam=yazma)
    raise Hata("--baslik, --hwnd veya --konum-bul gerekli.")


def yerlestir_pencere(p, ekran, konum, zorla=False):
    mon = monitor_bul(ekran)
    hwnd = p["hwnd"]
    tam_ekran_kontrol(zorla, hwnd)   # herhangi bir restore/ShowWindow/taşıma öncesi
    if user32.IsIconic(hwnd) or user32.IsZoomed(hwnd):
        user32.ShowWindow(hwnd, SW_RESTORE)
        time.sleep(0.1)
    hedef = bolge_rect(mon["calisma"], konum)
    for tur in range(2):  # ikinci tur görünmez kenar farkını düzeltir
        l, t, r, b = kenar_duzelt(hedef, pencere_rect(hwnd), gorunen_rect(hwnd)) if tur else hedef
        if not user32.SetWindowPos(hwnd, None, l, t, r - l, b - t, SWP_NOZORDER | SWP_NOACTIVATE):
            raise Hata("Pencere taşınamadı (SetWindowPos başarısız).")
        time.sleep(0.05)
    if konum == "tam":
        user32.ShowWindow(hwnd, SW_MAXIMIZE)
        time.sleep(0.05)
        if not user32.IsZoomed(hwnd):
            raise Hata("Pencere büyütülemedi.")
    if not on_plana_getir(hwnd, zorla):
        raise Hata("Pencere öne getirilemedi.")
    dogrulandi = konum_tahmin(gorunen_rect(hwnd), mon["calisma"]) == konum
    return {"hwnd": p["hwnd"], "baslik": kisalt(p["_baslik_tam"]), "ekran": ekran, "konum": konum,
            "dogrulandi": dogrulandi}


def degistirici_bekle(sure=2.0):
    bitis = time.time() + sure
    while time.time() < bitis:
        if not any(user32.GetAsyncKeyState(v) & 0x8000 for v in (VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN)):
            return
        time.sleep(0.05)
    raise Hata("Değiştirici tuş (Ctrl/Alt/Shift/Win) basılı kaldığı için yazılmadı.")


def yaz_pencereye(p, metin, gonder, zorla=False):
    hwnd, baslik, pid = p["hwnd"], p["_baslik_tam"], p["_pid"]
    if not p["terminal"] or not p.get("ultron_penceresi"):
        raise Hata("Pencere Ultron'un açtığı güvenilir bir terminal değil; yazılmadı.")
    if not on_plana_getir(hwnd, zorla) or not pencere_dogrula(hwnd, baslik, pid):
        raise Hata("Pencere doğrulanamadı; yazılmadı.")
    degistirici_bekle()
    time.sleep(0.1)

    yaz_calistir(parcala(metin), lambda: pencere_dogrula(hwnd, baslik, pid), birimleri_yaz, son_giris,
                 enter_gonder if gonder else None, lambda: time.sleep(0.02))


# --------------------------------------------------------------------------- komutlar


def claude_yolu():
    yol = shutil.which("claude")
    if not yol or not os.path.isabs(yol) or not yol.casefold().endswith(".exe") or not os.path.isfile(yol):
        raise Hata("claude.exe bulunamadı (mutlak yol ve .exe gerekli).")
    return yol


def wt_yolu():
    yol = shutil.which("wt")
    if not yol or not os.path.isabs(yol):
        raise Hata("wt.exe (Windows Terminal) bulunamadı.")
    return yol


def wt_komutu(wt, baslik, klasor, claude, oturum_id):
    """wt.exe argüman listesi (her seferinde yeni pencere: -w new); oturum_id None ise yeni oturum."""
    arguman_dogrula(baslik, klasor, claude, *([oturum_id] if oturum_id else []))
    if oturum_id and not UUID_RE.fullmatch(oturum_id):
        raise Hata("Geçersiz oturum kimliği.")
    kmt = [wt, "-w", "new", "new-tab", "--title", baslik, "--suppressApplicationTitle", "-d", klasor, claude]
    if oturum_id:
        kmt += ["--resume", oturum_id]
    return kmt


def cmd_projeler(args):
    liste = proje_listesi(args.ara)
    if args.ara:
        liste = liste[:8]
    cikti_ = {"projeler": [{k: v for k, v in _dis(o).items() if k != "tam_ad"} for o in liste]}
    if args.ara:
        cikti_["belirsiz"] = belirsiz_mi(liste)
    return cikti_


def cmd_oturumlar(args):
    proje = proje_bul(args.proje)
    oturumlar = proje_oturumlari(proje, calisan_oturumlar())
    sirali = [_dis(o) for o in oturum_sec(oturumlar, args.ara)[: max(1, args.limit)]]
    return {"proje": {"ad": proje["ad"], "klasor": proje["klasor"]}, "oturumlar": sirali}


def cmd_pencereler(args):
    return {"monitorler": [{"ad": m["ad"], "calisma": list(m["calisma"]), "birincil": m["birincil"]}
                           for m in monitorler()],
            "dpi": DPI_DURUMU, "pencereler": [_dis(p) for p in pencereleri_say()]}


def cmd_yerlestir(args):
    p = _hedef(args)
    return yerlestir_pencere(p, args.ekran, args.konum or "tam", args.zorla)


def cmd_odakla(args):
    p = _hedef(args)
    if not on_plana_getir(p["hwnd"], args.zorla):
        raise Hata("Pencere öne getirilemedi.")
    return {"hwnd": p["hwnd"], "baslik": kisalt(p["_baslik_tam"]), "odakli": True}


def cmd_yaz(args):
    try:
        with open(args.dosya, encoding="utf-8-sig") as f:
            ham = f.read()
    except OSError:
        raise Hata("Metin dosyası okunamadı.")
    metin, birlesti = metin_hazirla(ham)
    p = _hedef(args, yazma=True)
    yaz_pencereye(p, metin, args.gonder, args.zorla)
    return {"hwnd": p["hwnd"], "baslik": kisalt(p["_baslik_tam"]), "yazildi": True, "karakter": len(metin),
            "gonderildi": bool(args.gonder), "satirlar_birlestirildi": birlesti}


def _oturum_hedefi(args, oturumlar):
    """--oturum/--ara isteğine göre hedef oturum (yoksa None). Hata fırlatabilir."""
    if args.oturum:
        if not UUID_RE.fullmatch(args.oturum):
            raise Hata("Geçersiz oturum kimliği.")
        sec = [o for o in oturumlar if o["id"] == args.oturum.lower()]
        if not sec:
            raise Hata("Oturum bu projede bulunamadı.")
        return sec[0]
    if args.ara:
        return ara_hedefi(oturum_sec(oturumlar, args.ara))
    return None


def cmd_ac(args):
    proje = proje_bul(args.proje)
    ad = proje["ad"]
    arguman_dogrula(ad, proje["klasor"])
    if not ad or ad != baslik_temizle(ad):
        raise Hata("Proje adı pencere başlığı olarak güvenli değil.")
    pencereler = pencereleri_say()
    mevcut = mevcut_pencereler(pencereler, ad, proje["klasor"])
    istek = bool(args.oturum or args.ara)
    p = hedef = None
    oturumlar = []
    if not args.yeni:
        oturumlar = proje_oturumlari(proje)
        hedef = _oturum_hedefi(args, oturumlar)
    if mevcut and not args.yeni:
        if not istek:
            p = max(mevcut, key=lambda w: w["_olusturma"])
        else:
            uyan = [w for w in mevcut if w["_oturum_id"] == hedef["id"]]
            if not uyan:
                raise Hata("%s penceresinde başka oturum açık" % kisalt(ad), istenen_oturum=hedef["id"],
                           acik_oturumlar=[w["_oturum_id"] for w in mevcut])
            p = uyan[0]
        sonuc = {"pencere": p["hwnd"], "baslik": kisalt(p["_baslik_tam"]), "oturum": p["_oturum_id"],
                 "yeni_acildi": False}
    else:
        if not args.yeni and hedef is None:
            hedef = varsayilan_oturum(oturumlar)
        oturum_id = None if args.yeni or hedef is None else hedef["id"]
        if oturum_id:
            oturum_cwd_uygun(hedef["klasor"], proje["klasor"], hedef.get("_dizin"))
        cwd = cwd_dogrula(hedef["klasor"] if oturum_id else proje["klasor"])
        baslik = benzersiz_baslik(ad, {x["_baslik_tam"] for x in pencereler})
        arguman_dogrula(baslik)
        kilit = None
        try:
            if oturum_id:
                kilit = oturum_kilit_yolu(oturum_id)
                if not kilit_al(kilit, bayat_sn=120):
                    kilit = None
                    raise Hata("Bu oturum için başka bir açma işlemi sürüyor.", oturum=oturum_id)
                oturum_kapali_dogrula(oturum_id, hedef["_ts"], calisan_oturumlar(), time.time())
            kmt = wt_komutu(wt_yolu(), baslik, cwd, claude_yolu(), oturum_id)
            tam_ekran_kontrol(args.zorla)
            once = tum_hwndler()
            env = dict(os.environ, CLAUDE_CODE_DISABLE_TERMINAL_TITLE="1")
            try:
                subprocess.Popen(kmt, env=env, close_fds=True, creationflags=0x00000008 | 0x00000200)
            except OSError as e:
                raise Hata("Windows Terminal başlatılamadı: %s" % e.strerror)

            def yeniler():
                return [a for a in pencereleri_say(durum={})
                        if a["hwnd"] not in once and a["terminal"] and a["_baslik_tam"] == baslik]

            p = None
            bitis = time.time() + PENCERE_BEKLEME
            while time.time() < bitis and p is None:
                time.sleep(0.4)
                if yeniler():
                    time.sleep(1.0)            # eşzamanlı başka bir yeni pencere var mı diye bekle
                    p = yeni_pencere_sec(yeniler())
            if p is None:
                raise Hata("Pencere %d saniye içinde görünmedi." % PENCERE_BEKLEME)
            kayit = yeni_kayit(p["hwnd"], baslik, oturum_id, cwd, p["_pid"], proje_klasor=proje["klasor"])
            durum_degistir(lambda liste: [k for k in liste if k["hwnd"] != kayit["hwnd"]] + [kayit])
            p["ultron_penceresi"] = True
        finally:
            if kilit:
                kilit_birak(kilit)
        sonuc = {"pencere": p["hwnd"], "baslik": kisalt(baslik), "oturum": oturum_id, "yeni_acildi": True}
    if args.ekran or args.konum:
        ekran = args.ekran or pencere_monitoru(p["hwnd"])["ad"]
        yer = yerlestir_pencere(p, ekran, args.konum or "tam", args.zorla)
        sonuc.update({k: yer[k] for k in ("ekran", "konum", "dogrulandi")})
    elif not on_plana_getir(p["hwnd"], args.zorla):
        sonuc["uyari"] = "Pencere öne getirilemedi."
    return sonuc


# --------------------------------------------------------------------------- CLI


class JsonParser(argparse.ArgumentParser):
    def error(self, mesaj):
        cikti({"hata": "Geçersiz argüman: %s" % kisalt(mesaj, 200)})
        sys.exit(2)


def cikti(nesne):
    sys.stdout.write(json.dumps(nesne, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def parser_yap():
    p = JsonParser(prog="ultron_arac")
    alt = p.add_subparsers(dest="komut", required=True, parser_class=JsonParser)

    a = alt.add_parser("projeler")
    a.add_argument("--ara")
    a.set_defaults(f=cmd_projeler)

    a = alt.add_parser("oturumlar")
    a.add_argument("proje")
    a.add_argument("--ara")
    a.add_argument("--limit", type=int, default=5)
    a.set_defaults(f=cmd_oturumlar)

    a = alt.add_parser("ac")
    a.add_argument("proje")
    g = a.add_mutually_exclusive_group()
    g.add_argument("--oturum")
    g.add_argument("--ara")
    g.add_argument("--yeni", action="store_true")
    a.add_argument("--ekran", choices=EKRANLAR)
    a.add_argument("--konum", choices=KONUMLAR)
    a.add_argument("--zorla", action="store_true")
    a.set_defaults(f=cmd_ac)

    alt.add_parser("pencereler").set_defaults(f=cmd_pencereler)

    def hedef(a, yaz=False):
        g = a.add_mutually_exclusive_group(required=True)
        g.add_argument("--baslik")
        g.add_argument("--konum-bul", dest="konum_bul")
        if not yaz:
            g.add_argument("--hwnd", type=int)
        a.add_argument("--zorla", action="store_true")

    a = alt.add_parser("yerlestir")
    hedef(a)
    a.add_argument("--ekran", choices=EKRANLAR, required=True)
    a.add_argument("--konum", choices=KONUMLAR)
    a.set_defaults(f=cmd_yerlestir)

    a = alt.add_parser("odakla")
    hedef(a)
    a.set_defaults(f=cmd_odakla)

    a = alt.add_parser("yaz")
    hedef(a, yaz=True)
    a.add_argument("--dosya", required=True)
    a.add_argument("--gonder", action="store_true")
    a.set_defaults(f=cmd_yaz)
    return p


def main(argv=None):
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    args = parser_yap().parse_args(argv)
    if os.name == "nt":
        DPI_DURUMU.update(dpi_ayarla())
    try:
        cikti(args.f(args))
        return 0
    except Hata as e:
        d = {"hata": e.mesaj}
        d.update(e.ek)
        cikti(d)
        return 2 if "tam_ekran" in e.ek else 1
    except Exception as e:
        cikti({"hata": "Beklenmeyen hata: %s" % type(e).__name__})
        return 1
    finally:
        onbellek_kaydet()


if __name__ == "__main__":
    sys.exit(main())
