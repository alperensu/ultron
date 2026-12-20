#!/usr/bin/env python3
"""Not kasasındaki (ör. Obsidian benzeri bir klasör) proje adlarını Fısıltı kişisel sözlüğüne (sozluk.txt) aktarır.

İsteğe bağlı bir yardımcıdır; Fısıltı bunsuz da çalışır. Kasa yolu zorunludur (--kasa ya da ULTRON_KASA).
Yalnız klasör adları ve değişiklik zamanları okunur; not içerikleri okunmaz.
Yönetilen blok her zaman dosyanın sonuna yazılır; blok dışındaki kullanıcı satırları
baytı baytına korunur.
"""
import argparse
import os
import re
import sys
import tempfile
import unicodedata

BLOK_BASI = "# --- Not kasasından otomatik (elle düzenleme; her çalıştırmada yenilenir) ---"
BLOK_SONU = "# --- Not kasası bloğu sonu ---"
PROJE_KLASORU = "Projeler"  # kasa içinde proje klasörlerinin bulunduğu alt klasör (--proje-klasoru ile değişir)
EN_FAZLA_ISIM = 25
EN_FAZLA_KELIME = 3
GEZINTI_SINIRI = 2000        # proje başına
TOPLAM_GEZINTI_SINIRI = 20000  # tüm projelerde
PROJE_SINIRI = 300
BOM = "\ufeff"
ATLANACAK_KELIMELER = {"kapalı", "arşiv", "arşivlendi"}

_PARANTEZ = re.compile(r"\s*\(([^)]*)\)\s*$")
_SATIR = re.compile(r"[^\n]*\n|[^\n]+")
_KELIME = re.compile(r"\w+", re.UNICODE)


class DosyaDegisti(Exception):
    pass


def tr_anahtar(s):
    """Büyük/küçük harf duyarsız, Türkçe farkındalıklı karşılaştırma anahtarı."""
    s = unicodedata.normalize("NFC", s).strip()
    s = s.replace("İ", "i").replace("I", "ı")
    return s.lower()


def isim_temizle(klasor_adi):
    """Klasör adından aday ismi çıkarır; uygun değilse None döner."""
    ad = klasor_adi.strip()
    if not ad or ad[0] in "._":
        return None
    m = _PARANTEZ.search(ad)
    if m:
        ic = tr_anahtar(m.group(1))
        if ic in ATLANACAK_KELIMELER or any(k in ATLANACAK_KELIMELER for k in _KELIME.findall(ic)):
            return None
        ad = ad[: m.start()].strip()
    kelimeler = ad.split()
    if not kelimeler or len(kelimeler) > EN_FAZLA_KELIME:
        return None
    for k in kelimeler:
        if not (k[0].isupper() or k[0].isdigit()):
            return None
    return " ".join(kelimeler)


def baglanti_mi(yol):
    """Sembolik bağ veya junction / yeniden çözümleme noktası mı (izlenmez)."""
    try:
        if os.path.islink(yol):
            return True
        if hasattr(os.path, "isjunction") and os.path.isjunction(yol):
            return True
        st = os.lstat(yol)
    except OSError:
        return True  # okunamayanı güvensiz say
    return bool(getattr(st, "st_file_attributes", 0) & 0x400)


def _altinda(yol, kok):
    try:
        a = os.path.normcase(os.path.realpath(yol))
        k = os.path.normcase(os.path.realpath(kok))
        return os.path.commonpath([a, k]) == k
    except (ValueError, OSError):
        return False


class Butce:
    def __init__(self):
        self.kalan = TOPLAM_GEZINTI_SINIRI


def son_degisim(klasor, butce=None, sinir=None):
    """Klasörün ve içindeki dosyaların en yeni mtime değeri; bağlara girilmez."""
    butce = butce or Butce()
    sinir = GEZINTI_SINIRI if sinir is None else sinir
    en_yeni = 0.0
    try:
        en_yeni = os.lstat(klasor).st_mtime
    except OSError:
        pass
    sayac = 0
    yigin = [klasor]
    while yigin:
        d = yigin.pop()
        try:
            it = os.scandir(d)
        except OSError:
            continue
        with it:
            for e in it:
                if sayac >= sinir or butce.kalan <= 0:
                    return en_yeni
                sayac += 1
                butce.kalan -= 1
                try:
                    st = e.stat(follow_symlinks=False)
                except OSError:
                    continue
                if getattr(st, "st_file_attributes", 0) & 0x400 or e.is_symlink():
                    continue
                if st.st_mtime > en_yeni:
                    en_yeni = st.st_mtime
                try:
                    if e.is_dir(follow_symlinks=False):
                        yigin.append(e.path)
                except OSError:
                    pass
    return en_yeni


def adaylar(vault, sinir=EN_FAZLA_ISIM, proje_klasoru=None):
    """Proje adlarını en yeniden eskiye sıralı döndürür."""
    kok = os.path.join(vault, proje_klasoru or PROJE_KLASORU)
    if not os.path.isdir(kok):
        raise FileNotFoundError("Proje klasörü bulunamadı")
    if baglanti_mi(kok):
        raise ValueError("Proje klasörü bağlantı")
    bulunan = {}
    butce = Butce()
    gorulen = 0
    with os.scandir(kok) as it:
        for e in it:
            if gorulen >= PROJE_SINIRI:
                break
            gorulen += 1
            yol = e.path
            try:
                if not e.is_dir(follow_symlinks=False):
                    continue
            except OSError:
                continue
            if baglanti_mi(yol) or not _altinda(yol, kok):
                continue
            isim = isim_temizle(e.name)
            if isim is None:
                continue
            t = son_degisim(yol, butce)
            anahtar = tr_anahtar(isim)
            if anahtar not in bulunan or t > bulunan[anahtar][0]:
                bulunan[anahtar] = (t, isim)
    sirali = sorted(bulunan.values(), key=lambda x: (-x[0], x[1]))
    return [isim for _, isim in sirali[:sinir]]


def kullanici_anahtarlari(metin):
    """Kullanıcı bölümündeki ifadeler ve kuralların sağ tarafı (src/dict.rs ile aynı)."""
    kume = set()
    for satir in metin.split("\n"):
        s = unicodedata.normalize("NFC", satir.strip())
        if not s or s.startswith("#"):
            continue
        if "=>" in s:
            a, b = s.split("=>", 1)
            a, b = a.strip(), b.strip()
            if a and b:  # eksik kural uygulamada yok sayılır
                kume.add(tr_anahtar(b))
        else:
            kume.add(tr_anahtar(s))
    return kume


def parcala(metin):
    return _SATIR.findall(metin)


def bul_blok(parcalar):
    """(baş, son) indeksleri; blok yoksa None. Belirsizse ValueError."""
    baslar = [i for i, p in enumerate(parcalar) if p.rstrip() == BLOK_BASI]
    sonlar = [i for i, p in enumerate(parcalar) if p.rstrip() == BLOK_SONU]
    if not baslar and not sonlar:
        return None
    if len(baslar) != 1 or len(sonlar) != 1 or baslar[0] > sonlar[0]:
        raise ValueError("Belirsiz blok işaretleri")
    return baslar[0], sonlar[0]


def yeni_icerik(metin, isimler):
    """BOM'suz metin ve aday isimlerden yeni metni üretir. (yeni_metin, yazilan_isimler)."""
    eol = "\r\n" if "\r\n" in metin else "\n"
    parcalar = parcala(metin)
    konum = bul_blok(parcalar)
    if konum:
        bas, son = konum
        onceki, sonraki = parcalar[:bas], parcalar[son + 1:]
    else:
        onceki, sonraki = parcalar, []
    var = kullanici_anahtarlari("".join(onceki + sonraki))
    yazilacak = []
    for isim in isimler:
        k = tr_anahtar(isim)
        if k in var:
            continue
        var.add(k)
        yazilacak.append(isim)
    if not konum and not yazilacak:
        return metin, yazilacak
    blok = eol.join([BLOK_BASI] + yazilacak + [BLOK_SONU]) + eol
    if konum and not sonraki:
        # Blok zaten sonda: önündeki baytlar aynen kalır.
        return "".join(onceki) + blok, yazilacak
    taban = "".join(onceki + sonraki)
    if taban and not taban.endswith("\n"):
        taban += eol
    if taban and parcala(taban)[-1].strip() != "":
        taban += eol
    return taban + blok, yazilacak


def _oku(yol):
    with open(yol, "rb") as f:
        return f.read()


def atomik_yaz(yol, veri):
    klasor = os.path.dirname(os.path.abspath(yol))
    fd, gecici = tempfile.mkstemp(prefix=".sozluk-", suffix=".tmp", dir=klasor)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(veri)
        os.replace(gecici, yol)
    except BaseException:
        try:
            os.unlink(gecici)
        except OSError:
            pass
        raise


def _hesapla(ham, isimler):
    bom = ham.startswith(b"\xef\xbb\xbf")
    metin = (ham[3:] if bom else ham).decode("utf-8")
    yeni, yazilan = yeni_icerik(metin, isimler)
    yeni_ham = (BOM if bom else "").encode("utf-8") + yeni.encode("utf-8")
    return yeni_ham, yazilan


def esitle(vault, sozluk, kuru=False, proje_klasoru=None):
    """Çıktı: (durum, isim_sayisi, blok_satirlari).
    durum: yok | degismedi | yazildi | kuru | degisti (eşzamanlı düzenleme, yazılmadı)."""
    if not os.path.isfile(sozluk):
        return "yok", 0, []
    ham = _oku(sozluk)
    isimler = adaylar(vault, proje_klasoru=proje_klasoru)
    for _ in range(2):
        yeni_ham, yazilan = _hesapla(ham, isimler)
        blok = [BLOK_BASI] + yazilan + [BLOK_SONU]
        if yeni_ham == ham:
            return "degismedi", len(yazilan), blok
        if kuru:
            return "kuru", len(yazilan), blok
        taze = _oku(sozluk)
        if taze != ham:
            ham = taze  # bir kez yeniden hesapla
            continue
        atomik_yaz(sozluk, yeni_ham)
        return "yazildi", len(yazilan), blok
    return "degisti", 0, []


def varsayilan_sozluk():
    return os.path.join(os.environ.get("APPDATA", ""), "Fisilti", "sozluk.txt")


def main(argv=None):
    ap = argparse.ArgumentParser(description="Not kasasındaki proje klasör adlarını Fısıltı sözlüğüne aktarır.")
    ap.add_argument("--kasa", default=os.environ.get("ULTRON_KASA"),
                    help="not kasasının klasörü (zorunlu; ya da ULTRON_KASA ortam değişkeni)")
    ap.add_argument("--proje-klasoru", default=PROJE_KLASORU, dest="proje_klasoru",
                    help="kasa içinde proje klasörlerinin bulunduğu alt klasör (varsayılan: %s)" % PROJE_KLASORU)
    ap.add_argument("--sozluk", default=None, help="sozluk.txt yolu (varsayılan: %%APPDATA%%\\Fisilti\\sozluk.txt)")
    ap.add_argument("--dry-run", action="store_true", dest="kuru")
    a = ap.parse_args(argv)
    if not a.kasa:
        ap.error("kasa yolu gerekli: --kasa <klasör> ya da ULTRON_KASA ortam değişkeni")
    sozluk = a.sozluk or varsayilan_sozluk()
    try:
        durum, n, blok = esitle(a.kasa, sozluk, a.kuru, a.proje_klasoru)
    except Exception as e:  # dosya içeriği değil yalnız hata türü yazılır
        print("Hata: %s" % type(e).__name__, file=sys.stderr)
        return 1
    if durum == "yok":
        print("Sözlük dosyası yok; uygulama oluşturunca çalışır. Bir şey yapılmadı.")
        return 0
    if durum == "degisti":
        print("Sözlük dosyası değişti, sonra denenecek. Yazılmadı.")
        return 0
    if a.kuru:
        print("\n".join(blok))
    etiket = {"yazildi": "yazıldı", "degismedi": "değişmedi", "kuru": "deneme (yazılmadı)"}[durum]
    print("Kasa sözlüğü: %d isim, %s." % (n, etiket))
    return 0


if __name__ == "__main__":
    sys.exit(main())
