import os
import sys
import tempfile
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import kasa_sozluk as b  # noqa: E402


def klasor_yap(vault, ad, yas=0):
    yol = os.path.join(vault, b.PROJE_KLASORU, ad)
    os.makedirs(yol, exist_ok=True)
    t = time.time() - yas
    os.utime(yol, (t, t))
    return yol


class Temel(unittest.TestCase):
    def setUp(self):
        self._t = tempfile.TemporaryDirectory()
        self.dir = self._t.name
        self.vault = os.path.join(self.dir, "vault")
        self.sozluk = os.path.join(self.dir, "sozluk.txt")
        os.makedirs(os.path.join(self.vault, b.PROJE_KLASORU))

    def tearDown(self):
        self._t.cleanup()

    def yaz(self, veri):
        with open(self.sozluk, "wb") as f:
            f.write(veri)

    def oku(self):
        with open(self.sozluk, "rb") as f:
            return f.read()


class IsimTesti(Temel):
    def test_filtre(self):
        for ad in ["WhatTheBug", "Space Garage (Roblox)", "Blue Jacket", "7 Gün Planı"]:
            self.assertIsNotNone(b.isim_temizle(ad), ad)
        self.assertEqual(b.isim_temizle("Space Garage (Roblox)"), "Space Garage")
        for ad in ["YouTube kanalı", "Affiliate otomasyonu", "ABD + BIST paper trading botu",
                   "Bir İki Üç Dört", ".gizli", "_taslak", ""]:
            self.assertIsNone(b.isim_temizle(ad), ad)

    def test_parantez_atla(self):
        self.assertIsNone(b.isim_temizle("Affiliate Otomasyonu (kapalı)"))
        self.assertIsNone(b.isim_temizle("Eski Proje (Arşiv)"))
        self.assertIsNone(b.isim_temizle("Eski Proje (KAPALI)"))

    def test_arsiv_kelime_eslesmesi(self):
        for ad in ["Eski Proje (arşivlendi)", "Eski Proje (Arşiv)", "X Y (artık kapalı)", "Eski Proje (ARŞİV)"]:
            self.assertIsNone(b.isim_temizle(ad), ad)
        self.assertEqual(b.isim_temizle("Arşivleme Modülü"), "Arşivleme Modülü")
        self.assertEqual(b.isim_temizle("Arşivleme Modülü (Roblox)"), "Arşivleme Modülü")
        self.assertEqual(b.isim_temizle("Proje (Arşivleme)"), "Proje")

    def _baglanti(self, hedef, yol):
        import subprocess
        r = subprocess.run(["cmd", "/c", "mklink", "/J", yol, hedef], capture_output=True)
        if r.returncode != 0:
            self.skipTest("junction oluşturulamadı")

    def test_junction_proje_atlanir(self):
        if os.name != "nt":
            self.skipTest("yalnız Windows")
        dis = os.path.join(self.dir, "dis")
        os.makedirs(dis)
        self._baglanti(dis, os.path.join(self.vault, b.PROJE_KLASORU, "Dis Proje"))
        klasor_yap(self.vault, "Gercek")
        self.assertEqual(b.adaylar(self.vault), ["Gercek"])

    def test_junction_icine_girilmez(self):
        if os.name != "nt":
            self.skipTest("yalnız Windows")
        dis = os.path.join(self.dir, "dis")
        os.makedirs(dis)
        t = time.time() + 99999
        with open(os.path.join(dis, "yeni.md"), "w") as f:
            f.write("x")
        os.utime(os.path.join(dis, "yeni.md"), (t, t))
        yol = klasor_yap(self.vault, "Gercek", yas=100)
        self._baglanti(dis, os.path.join(yol, "baglanti"))
        self.assertLess(b.son_degisim(yol), t - 1000)

    def test_kok_baglantiysa_reddedilir(self):
        if os.name != "nt":
            self.skipTest("yalnız Windows")
        vault2 = os.path.join(self.dir, "vault2")
        os.makedirs(vault2)
        self._baglanti(os.path.join(self.vault, b.PROJE_KLASORU), os.path.join(vault2, b.PROJE_KLASORU))
        self.yaz(b"a\n")
        self.assertEqual(b.main(["--kasa", vault2, "--sozluk", self.sozluk]), 1)
        self.assertEqual(self.oku(), b"a\n")

    def test_butceler(self):
        eski = (b.PROJE_SINIRI, b.GEZINTI_SINIRI, b.TOPLAM_GEZINTI_SINIRI)
        try:
            b.PROJE_SINIRI = 3
            for i in range(6):
                klasor_yap(self.vault, "P%d" % i)
            self.assertLessEqual(len(b.adaylar(self.vault)), 3)
            b.PROJE_SINIRI = 300
            # klasör başına sınır
            yol = klasor_yap(self.vault, "Dolu", yas=100)
            for i in range(10):
                with open(os.path.join(yol, "d%d" % i), "w") as f:
                    f.write("x")
            b.GEZINTI_SINIRI = 4
            b.son_degisim(yol)  # hata vermeden biter
            # genel sınır: bütçe bitince taramayı bırakır
            bt = b.Butce()
            bt.kalan = 2
            b.GEZINTI_SINIRI = 2000
            b.son_degisim(yol, bt)
            self.assertEqual(bt.kalan, 0)
        finally:
            b.PROJE_SINIRI, b.GEZINTI_SINIRI, b.TOPLAM_GEZINTI_SINIRI = eski

    def test_dosya_ve_gizli_atlanir(self):
        klasor_yap(self.vault, "Aktif")
        klasor_yap(self.vault, ".Gizli")
        with open(os.path.join(self.vault, b.PROJE_KLASORU, "Dosya"), "w") as f:
            f.write("x")
        self.assertEqual(b.adaylar(self.vault), ["Aktif"])

    def test_yenilik_sirasi(self):
        klasor_yap(self.vault, "Eski", yas=5000)
        klasor_yap(self.vault, "Yeni", yas=10)
        yol = klasor_yap(self.vault, "Orta", yas=3000)
        # içerideki dosya klasörden yeniyse o sayılır
        d = os.path.join(yol, "not.md")
        with open(d, "w") as f:
            f.write("x")
        t = time.time() - 1
        os.utime(d, (t, t))
        os.utime(yol, (time.time() - 3000,) * 2)
        self.assertEqual(b.adaylar(self.vault), ["Orta", "Yeni", "Eski"])

    def test_en_fazla_25(self):
        for i in range(30):
            klasor_yap(self.vault, "Proje%d" % i, yas=i)
        self.assertEqual(len(b.adaylar(self.vault)), 25)


class BlokTesti(Temel):
    def test_ekle_ve_dedupe(self):
        klasor_yap(self.vault, "Fısıltı")
        klasor_yap(self.vault, "Claude Code")
        klasor_yap(self.vault, "Ultron")
        klasor_yap(self.vault, "İstanbul Rehberi")
        self.yaz("# yorum\nFISILTI\nklod => claude code\nistanbul rehberi\n".encode())
        durum, n, _ = b.esitle(self.vault, self.sozluk)
        self.assertEqual((durum, n), ("yazildi", 1))
        metin = self.oku().decode()
        self.assertTrue(metin.startswith("# yorum\nFISILTI\nklod => claude code\nistanbul rehberi\n\n"))
        self.assertIn(b.BLOK_BASI + "\nUltron\n" + b.BLOK_SONU + "\n", metin)

    def test_turkce_buyuk_i(self):
        klasor_yap(self.vault, "Işık Projesi")
        self.yaz("ışık projesi\n".encode())
        self.assertEqual(b.esitle(self.vault, self.sozluk)[1], 0)

    def test_blok_degistirilir(self):
        klasor_yap(self.vault, "Yeni")
        eski = "Üst\n\n%s\nEskiİsim\n%s\nAlt satır\n" % (b.BLOK_BASI, b.BLOK_SONU)
        self.yaz(eski.encode())
        b.esitle(self.vault, self.sozluk)
        # Blok her zaman sona taşınır; kullanıcı satırları kendi sırasını korur.
        self.assertEqual(
            self.oku().decode(),
            "Üst\n\nAlt satır\n\n%s\nYeni\n%s\n" % (b.BLOK_BASI, b.BLOK_SONU))
        ilk = self.oku()
        self.assertEqual(b.esitle(self.vault, self.sozluk)[0], "degismedi")
        self.assertEqual(self.oku(), ilk)

    def test_blok_sonda_yerinde_kalir(self):
        klasor_yap(self.vault, "Yeni")
        eski = "Üst\n%s\nEski\n%s\n" % (b.BLOK_BASI, b.BLOK_SONU)
        self.yaz(eski.encode())
        b.esitle(self.vault, self.sozluk)
        self.assertEqual(self.oku().decode(), "Üst\n%s\nYeni\n%s\n" % (b.BLOK_BASI, b.BLOK_SONU))

    def test_isaretler_belirsizse_iptal(self):
        klasor_yap(self.vault, "Yeni")
        durumlar = [
            "a\n%s\n" % b.BLOK_SONU,
            "a\n%s\nb\n%s\n%s\n" % (b.BLOK_BASI, b.BLOK_SONU, b.BLOK_SONU),
            "%s\n%s\n%s\nx\n%s\n" % (b.BLOK_BASI, b.BLOK_SONU, b.BLOK_BASI, b.BLOK_SONU),
            "a\n%s\nb\n%s\n" % (b.BLOK_SONU, b.BLOK_BASI),  # ters sıra
        ]
        for d in durumlar:
            self.yaz(d.encode())
            self.assertEqual(b.main(["--kasa", self.vault, "--sozluk", self.sozluk]), 1)
            self.assertEqual(self.oku(), d.encode())

    def test_isaret_sonda_bosluk_eslesir_uzun_satir_degil(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(("a\n%s  \nEski\n%s \n" % (b.BLOK_BASI, b.BLOK_SONU)).encode())
        b.esitle(self.vault, self.sozluk)
        self.assertEqual(self.oku().decode(), "a\n%s\nYeni\n%s\n" % (b.BLOK_BASI, b.BLOK_SONU))
        # Uzun kullanıcı satırının içindeki metin işaret değildir.
        self.yaz(("not: %s burada\n" % b.BLOK_SONU).encode())
        self.assertEqual(b.main(["--kasa", self.vault, "--sozluk", self.sozluk]), 0)
        self.assertIn(b.BLOK_BASI.encode(), self.oku())

    def test_eksik_kural_sag_tarafi_sayilmaz(self):
        klasor_yap(self.vault, "Ultron")
        klasor_yap(self.vault, "Echo")
        self.yaz(" => Ultron\nEcho =>\n".encode())
        self.assertEqual(b.esitle(self.vault, self.sozluk, kuru=True)[1], 2)

    def test_eszamanli_duzenleme_bir_kez_yeniden_hesaplar(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(b"a\n")
        gercek = b._oku
        sayac = {"n": 0}

        def sahte(yol):
            sayac["n"] += 1
            if sayac["n"] == 2:  # yazmadan hemen önceki okuma
                with open(yol, "ab") as f:
                    f.write(b"kullanici\n")
            return gercek(yol)

        b._oku = sahte
        try:
            durum = b.esitle(self.vault, self.sozluk)[0]
        finally:
            b._oku = gercek
        self.assertEqual(durum, "yazildi")
        self.assertTrue(self.oku().startswith(b"a\nkullanici\n"))

    def test_eszamanli_ikinci_degisiklikte_yazilmaz(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(b"a\n")
        gercek = b._oku
        sayac = {"n": 0}

        def sahte(yol):
            sayac["n"] += 1
            if sayac["n"] in (2, 3):
                with open(yol, "ab") as f:
                    f.write(b"x\n")
            return gercek(yol)

        b._oku = sahte
        try:
            durum = b.esitle(self.vault, self.sozluk)[0]
            kod = None
        finally:
            b._oku = gercek
        self.assertEqual(durum, "degisti")
        self.assertEqual(self.oku(), b"a\nx\nx\n")
        self.assertNotIn(b.BLOK_BASI.encode(), self.oku())

    def test_crlf_ve_bom(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(b"\xef\xbb\xbf" + "Üst\r\nİkinci".encode())
        b.esitle(self.vault, self.sozluk)
        ham = self.oku()
        self.assertTrue(ham.startswith(b"\xef\xbb\xbf"))
        metin = ham[3:].decode()
        self.assertEqual(metin, "Üst\r\nİkinci\r\n\r\n%s\r\nYeni\r\n%s\r\n" % (b.BLOK_BASI, b.BLOK_SONU))
        self.assertNotIn("\n", metin.replace("\r\n", ""))

    def test_lf_korunur(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(b"a\nb\n")
        b.esitle(self.vault, self.sozluk)
        self.assertNotIn(b"\r", self.oku())

    def test_degismezse_yazilmaz(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(b"a\n")
        b.esitle(self.vault, self.sozluk)
        ilk = self.oku()
        mt = os.stat(self.sozluk).st_mtime_ns
        durum, _, _ = b.esitle(self.vault, self.sozluk)
        self.assertEqual(durum, "degismedi")
        self.assertEqual(self.oku(), ilk)
        self.assertEqual(os.stat(self.sozluk).st_mtime_ns, mt)

    def test_kuru_calisma_yazmaz(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(b"a\n")
        durum, n, blok = b.esitle(self.vault, self.sozluk, kuru=True)
        self.assertEqual((durum, n), ("kuru", 1))
        self.assertEqual(blok, [b.BLOK_BASI, "Yeni", b.BLOK_SONU])
        self.assertEqual(self.oku(), b"a\n")

    def test_dosya_yoksa_islem_yok(self):
        klasor_yap(self.vault, "Yeni")
        self.assertEqual(b.esitle(self.vault, self.sozluk)[0], "yok")
        self.assertFalse(os.path.exists(self.sozluk))
        self.assertEqual(b.main(["--kasa", self.vault, "--sozluk", self.sozluk]), 0)

    def test_yarim_blok_hata_dokunmaz(self):
        klasor_yap(self.vault, "Yeni")
        self.yaz(("a\n%s\nx\n" % b.BLOK_BASI).encode())
        ilk = self.oku()
        self.assertEqual(b.main(["--kasa", self.vault, "--sozluk", self.sozluk]), 1)
        self.assertEqual(self.oku(), ilk)

    def test_vault_yoksa_hata(self):
        self.yaz(b"a\n")
        self.assertEqual(b.main(["--kasa", os.path.join(self.dir, "yok"), "--sozluk", self.sozluk]), 1)
        self.assertEqual(self.oku(), b"a\n")


if __name__ == "__main__":
    unittest.main()
