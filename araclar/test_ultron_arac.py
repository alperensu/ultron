import json
import os
import sys
import tempfile
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ultron_arac as u  # noqa: E402


class SlugVeAd(unittest.TestCase):
    def test_slug(self):
        self.assertEqual(u.slug_yap(r"C:\Users\Ali\Documents\Projects\whatthebug"),
                         "C--Users-Ali-Documents-Projects-whatthebug")
        self.assertEqual(u.slug_yap("C:/Users/Ali/Documents/Projects/roblox 2"),
                         "C--Users-Ali-Documents-Projects-roblox-2")
        self.assertEqual(u.slug_yap(r"C:\Users\Ali\.local\bin"), "C--Users-Ali--local-bin")

    def test_kisa_ad(self):
        self.assertEqual(u.kisa_ad("WHAT THE BUG!", r"C:\x\whatthebug"), "WhatTheBug")
        self.assertEqual(u.kisa_ad("Telegrambot (eski finans botu)", r"C:\x\telegrambot"), "Telegrambot")
        self.assertEqual(u.kisa_ad("Echo / mikrofon uygulaması", r"C:\x\ses"), "Echo")
        self.assertEqual(u.kisa_ad("Okul Öğrenci Takip Sistemi", r"C:\x\sistemanaliz"), "Sistemanaliz")
        self.assertEqual(u.kisa_ad(None, r"C:\Users\A\Documents\pixely"), "Pixely")

    def test_baslik_guvenli(self):
        self.assertNotIn(";", u.baslik_temizle("a;b\"c'd"))
        self.assertFalse(u.baslik_temizle("--x").startswith("-"))


class Katalog(unittest.TestCase):
    def test_ayikla(self):
        metin = ("# Başlık\n- **WHAT THE BUG!** — `C:/Users/Ali/Documents/Projects/whatthebug` — açıklama\n"
                 "- **Eski** — açıklama klasörsüz\n- **Roblox 2** — `C:/a/roblox 2` — x\n")
        p = u.katalog_ayikla(metin)
        self.assertEqual(len(p), 2)
        self.assertEqual(p[0]["ad"], "WHAT THE BUG!")
        self.assertEqual(p[0]["klasor"], r"C:\Users\Ali\Documents\Projects\whatthebug")
        self.assertEqual(p[1]["klasor"], r"C:\a\roblox 2")


class Bulanik(unittest.TestCase):
    def test_sade_turkce(self):
        self.assertEqual(u.sade("İŞĞÜÖÇ ı!"), "isguoci")
        self.assertEqual(u.sade("What The Bug!"), "whatthebug")

    def test_dikte_hatasi(self):
        self.assertGreaterEqual(u.eslesme("vatdıbag", "whatthebug"), u.ESIK)
        self.assertGreaterEqual(u.eslesme("vat the bug", "WhatTheBug"), u.ESIK)
        self.assertGreaterEqual(u.eslesme("pixeli", "pixely"), u.ESIK)

    def test_icerme_ve_tam(self):
        self.assertEqual(u.eslesme("WhatTheBug", "whatthebug"), 1.0)
        self.assertGreater(u.eslesme("pixely", "pixely"), u.eslesme("pixely", "pixely-wt"))
        self.assertGreaterEqual(u.eslesme("pixely projesi", "pixely"), 0.95)

    def test_alakasiz(self):
        self.assertLess(u.eslesme("instagram", "whatthebug"), u.ESIK)
        self.assertEqual(u.eslesme("", "x"), 0.0)


class BaslikCikar(unittest.TestCase):
    def kullanici(self, metin, cwd="C:\\p", **ek):
        k = {"type": "user", "cwd": cwd, "message": {"role": "user", "content": metin}}
        k.update(ek)
        return k

    def test_oncelik(self):
        bas = [self.kullanici("<system-reminder>x</system-reminder>"), self.kullanici("İlk gerçek mesaj")]
        self.assertEqual(u.baslik_cikar(bas)[0], "İlk gerçek mesaj")
        self.assertEqual(u.baslik_cikar(bas, [{"type": "ai-title", "aiTitle": "Yapay başlık"}])[0], "Yapay başlık")
        son = [{"type": "ai-title", "aiTitle": "Yapay"}, {"type": "custom-title", "customTitle": "Özel"}]
        self.assertEqual(u.baslik_cikar(bas, son)[0], "Özel")
        self.assertEqual(u.baslik_cikar(bas, [{"type": "agent-name", "agentName": "Ajan"}])[0], "Ajan")

    def test_cwd_ve_blok_icerik(self):
        k = self.kullanici([{"type": "text", "text": "Blok mesaj"}], cwd="C:\\proje")
        self.assertEqual(u.baslik_cikar([k]), ("Blok mesaj", "C:\\proje"))

    def test_meta_atlanir_tam_baslik_korunur_gosterim_kisalir(self):
        bas = [self.kullanici("meta", isMeta=True), self.kullanici("x" * 200)]
        b, _ = u.baslik_cikar(bas)
        self.assertEqual(len(b), 200)
        g = u.kisalt(b)
        self.assertEqual(len(g), u.BASLIK_SINIRI)
        self.assertTrue(g.endswith("…"))

    def test_son_kayit_kazanir(self):
        son = [{"type": "custom-title", "customTitle": "Eski"}, {"type": "agent-name", "agentName": "Yeni"}]
        self.assertEqual(u.baslik_cikar([], son)[0], "Yeni")
        son = [{"type": "agent-name", "agentName": "Eski"}, {"type": "custom-title", "customTitle": "Yeni"},
               {"type": "ai-title", "aiTitle": "A1"}, {"type": "ai-title", "aiTitle": "A2"}]
        self.assertEqual(u.baslik_cikar([], son)[0], "Yeni")
        self.assertEqual(u.baslik_cikar([], son[2:])[0], "A2")

    def test_dosyadan(self):
        with tempfile.TemporaryDirectory() as d:
            yol = os.path.join(d, "a.jsonl")
            satirlar = [{"type": "attachment", "x": 1}, self.kullanici("Merhaba dünya"),
                        {"type": "custom-title", "customTitle": "Sonda"}]
            with open(yol, "w", encoding="utf-8") as f:
                f.write("\n".join(json.dumps(s, ensure_ascii=False) for s in satirlar) + "\n")
            self.assertEqual(u.dosya_tara(yol), ("Sonda", "C:\\p"))
            # büyük dosya: başlık yalnız kuyrukta
            yol2 = os.path.join(d, "b.jsonl")
            with open(yol2, "w", encoding="utf-8") as f:
                f.write(json.dumps(self.kullanici("İlk"), ensure_ascii=False) + "\n")
                f.write(("{\"type\":\"attachment\",\"pad\":\"" + "z" * 1000 + "\"}\n") * 1500)
                f.write(json.dumps({"type": "ai-title", "aiTitle": "Kuyruk"}) + "\n")
            self.assertGreater(os.path.getsize(yol2), 800000)
            self.assertEqual(u.dosya_tara(yol2)[0], "Kuyruk")
            # ortadaki özel başlık da bulunur; sonradan gelen ai-title özel başlığı ezmez
            yol3 = os.path.join(d, "c.jsonl")
            with open(yol3, "w", encoding="utf-8") as f:
                f.write(json.dumps(self.kullanici("İlk"), ensure_ascii=False) + "\n")
                f.write(("{\"type\":\"attachment\",\"pad\":\"" + "z" * 1000 + "\"}\n") * 1500)
                f.write(json.dumps({"type": "custom-title", "customTitle": "Ortada"}) + "\n")
                f.write(("{\"type\":\"attachment\",\"pad\":\"" + "z" * 1000 + "\"}\n") * 1500)
                f.write(json.dumps({"type": "ai-title", "aiTitle": "Sonda"}) + "\n")
            self.assertEqual(u.dosya_tara(yol3)[0], "Ortada")


class Bolgeler(unittest.TestCase):
    # DISPLAY1: 1920x1080, görev çubuğu altta 48 px; DISPLAY2: 1920x1080 sağda, çubuk yok
    SOL = (0, 0, 1920, 1032)
    SAG = (1920, 0, 3840, 1080)

    def test_tam_ve_yarim(self):
        self.assertEqual(u.bolge_rect(self.SOL, "tam"), self.SOL)
        self.assertEqual(u.bolge_rect(self.SOL, "sol"), (0, 0, 960, 1032))
        self.assertEqual(u.bolge_rect(self.SOL, "sag"), (960, 0, 1920, 1032))
        self.assertEqual(u.bolge_rect(self.SAG, "sag"), (2880, 0, 3840, 1080))
        self.assertEqual(u.bolge_rect(self.SOL, "ust"), (0, 0, 1920, 516))
        self.assertEqual(u.bolge_rect(self.SOL, "alt"), (0, 516, 1920, 1032))

    def test_ceyrekler(self):
        self.assertEqual(u.bolge_rect(self.SAG, "sol-ust"), (1920, 0, 2880, 540))
        self.assertEqual(u.bolge_rect(self.SAG, "sag-alt"), (2880, 540, 3840, 1080))
        self.assertEqual(u.bolge_rect(self.SOL, "sag-ust"), (960, 0, 1920, 516))
        self.assertEqual(u.bolge_rect(self.SOL, "sol-alt"), (0, 516, 960, 1032))

    def test_ceyrekler_kaplar_ve_cakismaz(self):
        for calisma in (self.SOL, self.SAG, (0, 0, 1921, 1033)):
            alan = 0
            for k in ("sol-ust", "sag-ust", "sol-alt", "sag-alt"):
                l, t, r, b = u.bolge_rect(calisma, k)
                alan += (r - l) * (b - t)
            self.assertEqual(alan, (calisma[2] - calisma[0]) * (calisma[3] - calisma[1]))

    def test_gecersiz(self):
        with self.assertRaises(u.Hata):
            u.bolge_rect(self.SOL, "orta")

    def test_konum_tahmin_gidis_donus(self):
        for calisma in (self.SOL, self.SAG):
            for k in u.KONUMLAR:
                self.assertEqual(u.konum_tahmin(u.bolge_rect(calisma, k), calisma), k)

    def test_konum_tahmin_gorunmez_kenar_ve_buyutulmus(self):
        self.assertEqual(u.konum_tahmin((-8, -8, 1928, 1040), self.SOL), "tam")
        self.assertEqual(u.konum_tahmin((2880, 0, 3840, 1080), self.SAG), "sag")

    def test_kenar_duzelt(self):
        pencere = (-7, 0, 967, 1039)       # gölge dahil
        gorunen = (0, 0, 960, 1032)
        self.assertEqual(u.kenar_duzelt((0, 0, 960, 1032), pencere, gorunen), (-7, 0, 967, 1039))
        self.assertEqual(u.kenar_duzelt((1920, 0, 2880, 1032), pencere, gorunen), (1913, 0, 2887, 1039))


class TamEkran(unittest.TestCase):
    MON = (0, 0, 1920, 1080)

    def test_matematik(self):
        self.assertTrue(u.tam_ekran_mi((0, 0, 1920, 1080), self.MON))
        self.assertTrue(u.tam_ekran_mi((-1, -1, 1921, 1081), self.MON))
        self.assertFalse(u.tam_ekran_mi((-8, -8, 1928, 1040), self.MON))   # büyütülmüş pencere, görev çubuğu görünür
        self.assertFalse(u.tam_ekran_mi((0, 0, 960, 1080), self.MON))

    def test_engel(self):
        tam, mon = (0, 0, 1920, 1080), self.MON
        exp = "C:\\Windows\\explorer.exe"
        k = "C:\\Windows"
        self.assertEqual(u.tam_ekran_engel("C:\\g\\oyun.exe", "Unreal", tam, mon, sistem_koku=k), "oyun.exe")
        self.assertEqual(u.tam_ekran_engel("C:\\p\\chrome.exe", "Chrome_WidgetWin_1", tam, mon), "chrome.exe")
        self.assertEqual(u.tam_ekran_engel("", "X", tam, mon), "bilinmiyor")
        self.assertIsNone(u.tam_ekran_engel("C:\\g\\oyun.exe", "U", (0, 0, 960, 1080), mon))   # tam ekran değil

    def test_masaustu_yalniz_dogrulanmis_explorer(self):
        tam, mon, k = (0, 0, 1920, 1080), self.MON, "C:\\Windows"
        exp = "C:\\Windows\\explorer.exe"
        self.assertIsNone(u.tam_ekran_engel(exp, "Progman", tam, mon, sistem_koku=k))
        self.assertIsNone(u.tam_ekran_engel(exp.lower(), "WorkerW", tam, mon, sistem_koku=k))
        # sınıf adı tek başına yetmez: sahte süreç Progman sınıfı taklidi
        self.assertEqual(u.tam_ekran_engel("C:\\x\\kotu.exe", "Progman", tam, mon, sistem_koku=k), "kotu.exe")
        self.assertEqual(u.tam_ekran_engel("", "Progman", tam, mon, sistem_koku=k), "bilinmiyor")
        self.assertEqual(u.tam_ekran_engel("C:\\Users\\x\\explorer.exe", "Progman", tam, mon, sistem_koku=k),
                         "explorer.exe")
        # sıradan (masaüstü sınıfı olmayan) explorer penceresi tam ekranda engel
        self.assertEqual(u.tam_ekran_engel(exp, "CabinetWClass", tam, mon, sistem_koku=k), "explorer.exe")

    def test_kayitli_pencere_yalniz_hedef_olarak_muaf(self):
        tam, mon = (0, 0, 1920, 1080), self.MON
        wt = "C:\\Program Files\\WindowsApps\\Microsoft.WindowsTerminal_1_x64__x\\WindowsTerminal.exe"
        self.assertEqual(u.tam_ekran_engel(wt, "CASCADIA", tam, mon, hedef_mi=False), "WindowsTerminal.exe")
        self.assertIsNone(u.tam_ekran_engel(wt, "CASCADIA", tam, mon, hedef_mi=True))


class GuvenilirTerminal(unittest.TestCase):
    def test_wt(self):
        yol = "C:\\Program Files\\WindowsApps\\Microsoft.WindowsTerminal_1.22.0.0_x64__8wekyb3d8bbwe\\WindowsTerminal.exe"
        self.assertTrue(u.guvenilir_terminal_yolu(yol))
        self.assertTrue(u.guvenilir_terminal_yolu(yol.replace("WindowsTerminal.exe", "OpenConsole.exe")))
        self.assertFalse(u.guvenilir_terminal_yolu(yol.replace("WindowsTerminal.exe", "evil.exe")))
        self.assertFalse(u.guvenilir_terminal_yolu(yol.replace("Microsoft.WindowsTerminal_", "Microsoft.WindowsTerminalX_")))
        self.assertFalse(u.guvenilir_terminal_yolu(yol.replace("Program Files", "Users\\x")))

    def test_conhost(self):
        self.assertTrue(u.guvenilir_terminal_yolu("C:\\Windows\\System32\\conhost.exe", "C:\\Windows"))
        self.assertFalse(u.guvenilir_terminal_yolu("C:\\Users\\x\\conhost.exe", "C:\\Windows"))
        self.assertFalse(u.guvenilir_terminal_yolu("", "C:\\Windows"))
        self.assertFalse(u.guvenilir_terminal_yolu("C:\\Windows\\System32\\cmd.exe", "C:\\Windows"))


class ArgumanDogrulama(unittest.TestCase):
    def test_reddedilenler(self):
        for kotu in ("a;b", 'a"b', "a'b", "a`b", "a\nb"):
            with self.assertRaises(u.Hata):
                u.arguman_dogrula("ok", kotu)
        self.assertEqual(u.arguman_dogrula("temiz yol", "x"), ("temiz yol", "x"))

    def test_wt_komutu(self):
        sid = "b82a37e7-f97d-4260-9fc1-e6cd93e8b05c"
        k = u.wt_komutu("C:\\wt.exe", "Pixely", "C:\\Users\\A\\pixely", "C:\\bin\\claude.exe", sid)
        self.assertEqual(k[:4], ["C:\\wt.exe", "-w", "new", "new-tab"])
        self.assertEqual(k[-2:], ["--resume", sid])
        self.assertIn("--suppressApplicationTitle", k)
        self.assertEqual(k[k.index("-d") + 1], "C:\\Users\\A\\pixely")
        yeni = u.wt_komutu("C:\\wt.exe", "Pixely 2", "C:\\f", "C:\\bin\\claude.exe", None)
        self.assertNotIn("--resume", yeni)
        for kotu in (("Ad; calc", "C:\\f", sid), ("Ad", "C:\\f\"x", sid), ("Ad", "C:\\f", "bozuk-id")):
            with self.assertRaises(u.Hata):
                u.wt_komutu("C:\\wt.exe", kotu[0], kotu[1], "C:\\c.exe", kotu[2])

    def test_metin_hazirla(self):
        m, b = u.metin_hazirla("\ufeffmerhaba\r\ndünya\n")
        self.assertEqual((m, b), ("merhaba dünya", True))
        self.assertEqual(u.metin_hazirla("a\tb\x07c")[0], "a b c")
        self.assertEqual(u.metin_hazirla("tek satır"), ("tek satır", False))
        with self.assertRaises(u.Hata):
            u.metin_hazirla("  \n ")
        with self.assertRaises(u.Hata):
            u.metin_hazirla("x" * (u.YAZ_SINIRI + 1))

    def test_cli_hata_json(self):
        import contextlib
        import io
        tampon = io.StringIO()
        with contextlib.redirect_stdout(tampon):
            with self.assertRaises(SystemExit) as c:
                u.main(["yerlestir", "--baslik", "x", "--ekran", "orta"])
        self.assertNotEqual(c.exception.code, 0)
        self.assertIn("hata", json.loads(tampon.getvalue()))


class OturumSecimi(unittest.TestCase):
    def test_siralama(self):
        o = [{"id": "1", "tarih": "2026-12-01T10:00:00", "baslik": "Giriş ekranı hatası"},
             {"id": "2", "tarih": "2026-12-03T10:00:00", "baslik": "Ödeme entegrasyonu"},
             {"id": "3", "tarih": "2026-12-02T10:00:00", "baslik": ""}]
        self.assertEqual([x["id"] for x in u.oturum_sec(o)], ["2", "3", "1"])
        self.assertEqual(u.oturum_sec(o, "odeme entegrasyonu")[0]["id"], "2")
        self.assertEqual(u.oturum_sec(o, "giriş ekranı")[0]["id"], "1")


def pen(hwnd, baslik, ekran, konum, terminal, ultron=True, oturum=None, olusturma=0):
    return {"hwnd": hwnd, "baslik": baslik, "_baslik_tam": baslik, "ekran": ekran, "konum": konum,
            "terminal": terminal, "ultron_penceresi": ultron, "_oturum_id": oturum, "_olusturma": olusturma}


class PencereSecimi(unittest.TestCase):
    P = [pen(1, "Pixely", "sol", "sol", True), pen(2, "Orbit", "sol", "sag", True),
         pen(3, "Pixely", "sag", "tam", False, False), pen(4, "Chrome", "sag", "sol", False, False),
         pen(5, "Sahte", "sag", "sag", True, False)]

    def test_sec(self):
        ultron = [p for p in self.P if p["ultron_penceresi"]]
        self.assertEqual(u._sec(ultron, baslik="Orbit")["hwnd"], 2)
        self.assertEqual(u._sec(ultron, baslik="orbit")["hwnd"], 2)
        self.assertEqual(u._sec(ultron, baslik="Pixely")["hwnd"], 1)   # kayıtsız Pixely (hwnd 3) hiç aday değil
        with self.assertRaises(u.Hata):
            u._sec(ultron, baslik="Sahte")                           # kayıtlı değil
        with self.assertRaises(u.Hata):
            u._sec(ultron, baslik="orbit", tam=True)                 # yazma: büyük/küçük harf farkı yok
        with self.assertRaises(u.Hata):
            u._sec(self.P, baslik="Pixely")                           # iki aday
        self.assertEqual(u._sec(self.P, hwnd=4)["hwnd"], 4)

    def test_konum_bul(self):
        self.assertEqual(u.konum_bul(self.P, "sol:sol")["hwnd"], 1)
        with self.assertRaises(u.Hata):
            u.konum_bul(self.P, "sag:sag")                           # Sahte: terminal ama Ultron değil
        with self.assertRaises(u.Hata):
            u.konum_bul(self.P, "sag:sol")                           # Chrome
        with self.assertRaises(u.Hata):
            u.konum_bul(self.P, "sol")
        with self.assertRaises(u.Hata):
            u.konum_bul(self.P, "orta:tam")


class DurumVeKilit(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.eski = u.DURUM_DIZINI
        u.DURUM_DIZINI = os.path.join(self.tmp.name, "Fisilti")

    def tearDown(self):
        u.DURUM_DIZINI = self.eski
        self.tmp.cleanup()

    def test_kayit_gecerli(self):
        k = u.yeni_kayit(10, "Pixely", None, "C:\\f", 77, simdi=5)
        self.assertEqual(k, {"hwnd": 10, "baslik": "Pixely", "oturum_id": None, "klasor": "C:\\f", "owner_pid": 77,
                             "created_at": 5, "proje_klasor": u.kanonik("C:\\f")})
        iyi = {"baslik": "Pixely", "terminal": True, "pid": 77}
        self.assertTrue(u.kayit_gecerli(k, iyi))
        self.assertFalse(u.kayit_gecerli(k, None))                                  # pencere ölü
        self.assertFalse(u.kayit_gecerli(k, dict(iyi, baslik="Pixely ")))            # başlık değişti
        self.assertFalse(u.kayit_gecerli(k, dict(iyi, terminal=False)))             # sahip güvenilmez
        self.assertFalse(u.kayit_gecerli(k, dict(iyi, pid=78)))                     # hwnd başka süreçte yeniden kullanıldı

    def test_durum_gidis_donus_ve_budama(self):
        self.assertEqual(u.durum_oku(), [])
        a = u.yeni_kayit(1, "A", None, "C:\\a", 1)
        b = u.yeni_kayit(2, "B", None, "C:\\b", 1)
        u.durum_degistir(lambda l: l + [a, b])
        self.assertEqual([k["hwnd"] for k in u.durum_oku()], [1, 2])
        u.durum_degistir(lambda l: [k for k in l if k["hwnd"] != 1])
        self.assertEqual([k["hwnd"] for k in u.durum_oku()], [2])
        self.assertFalse(os.path.exists(os.path.join(u.DURUM_DIZINI, "durum.lock")))

    def test_bozuk_durum_dosyasi(self):
        os.makedirs(u.DURUM_DIZINI)
        with open(os.path.join(u.DURUM_DIZINI, "ultron-pencereler.json"), "w") as f:
            f.write("{bozuk")
        self.assertEqual(u.durum_oku(), [])
        with open(os.path.join(u.DURUM_DIZINI, "ultron-pencereler.json"), "w") as f:
            json.dump([{"hwnd": "x"}, {"hwnd": 3}, 5], f)
        self.assertEqual([k["hwnd"] for k in u.durum_oku()], [3])

    def test_kilit(self):
        sid = "b82a37e7-f97d-4260-9fc1-e6cd93e8b05c"
        y = u.oturum_kilit_yolu(sid)
        self.assertTrue(u.kilit_al(y))
        self.assertFalse(u.kilit_al(y))                    # ikinci eşzamanlı ac reddedilir
        u.kilit_birak(y)
        self.assertTrue(u.kilit_al(y))
        old = time.time() - 500
        os.utime(y, (old, old))
        self.assertTrue(u.kilit_al(y, bayat_sn=60))        # bayat kilit kırılır
        u.kilit_birak(y)
        with self.assertRaises(u.Hata):
            u.oturum_kilit_yolu("../../x")

    def test_cwd_dogrula(self):
        kok = self.tmp.name
        proje = os.path.join(kok, "proje")
        os.makedirs(proje)
        self.assertEqual(os.path.normcase(u.cwd_dogrula(proje, kok)), os.path.normcase(os.path.normpath(proje)))
        with self.assertRaises(u.Hata):
            u.cwd_dogrula("proje", kok)                                   # göreli
        with self.assertRaises(u.Hata):
            u.cwd_dogrula(os.path.join(kok, "yok"), kok)                  # yok
        with self.assertRaises(u.Hata):
            u.cwd_dogrula(None, kok)
        diger = tempfile.TemporaryDirectory()
        try:
            with self.assertRaises(u.Hata):
                u.cwd_dogrula(diger.name, os.path.join(kok, "proje"))     # kök dışında
        finally:
            diger.cleanup()
        baglanti = os.path.join(kok, "baglanti")
        r = __import__("subprocess").run(["cmd", "/c", "mklink", "/J", baglanti, proje], capture_output=True)
        if r.returncode == 0:
            with self.assertRaises(u.Hata):
                u.cwd_dogrula(baglanti, kok)                              # junction reddedilir


class OturumAcikMi(unittest.TestCase):
    SID = "b82a37e7-f97d-4260-9fc1-e6cd93e8b05c"

    def test_belirsizlik_reddedilir(self):
        with self.assertRaises(u.Hata) as c:
            u.oturum_kapali_dogrula(self.SID, 0, None, 10 ** 9)
        self.assertIn("sorgulanamadı", c.exception.mesaj)

    def test_komut_satirinda(self):
        with self.assertRaises(u.Hata) as c:
            u.oturum_kapali_dogrula(self.SID.upper(), 0, {self.SID}, 10 ** 9)
        self.assertEqual(c.exception.mesaj, "Bu oturum zaten açık")

    def test_son_degisim(self):
        with self.assertRaises(u.Hata) as c:
            u.oturum_kapali_dogrula(self.SID, 1000, set(), 1000 + 599)
        self.assertEqual(c.exception.mesaj, "Bu oturum şu an açık görünüyor")
        self.assertIn("son_degisim", c.exception.ek)
        u.oturum_kapali_dogrula(self.SID, 1000, set(), 1000 + 601)   # 10 dakikadan eski + sorgu iyi: serbest


class BelirsizEslesme(unittest.TestCase):
    def test_belirsiz(self):
        self.assertTrue(u.belirsiz_mi([]))
        self.assertTrue(u.belirsiz_mi([{"skor": 0.55}]))
        self.assertTrue(u.belirsiz_mi([{"skor": 0.9}, {"skor": 0.85}]))
        self.assertFalse(u.belirsiz_mi([{"skor": 0.9}, {"skor": 0.8}]))
        self.assertFalse(u.belirsiz_mi([{"skor": 1.0}]))
        self.assertTrue(u.belirsiz_mi([{"skor": 1.0}, {"skor": 1.0}]))


class BaslikBenzersiz(unittest.TestCase):
    def test_benzersiz(self):
        self.assertEqual(u.benzersiz_baslik("WhatTheBug", set()), "WhatTheBug")
        self.assertEqual(u.benzersiz_baslik("WhatTheBug", {"WhatTheBug"}), "WhatTheBug 2")
        self.assertEqual(u.benzersiz_baslik("WhatTheBug", {"WhatTheBug", "WhatTheBug 2"}), "WhatTheBug 3")

    def test_proje_baslik_mi(self):
        self.assertTrue(u.proje_baslik_mi("Pixely", "Pixely"))
        self.assertTrue(u.proje_baslik_mi("Pixely 12", "Pixely"))
        self.assertFalse(u.proje_baslik_mi("Pixely x", "Pixely"))
        self.assertFalse(u.proje_baslik_mi("Pixely2", "Pixely"))
        self.assertFalse(u.proje_baslik_mi("My Pixely", "Pixely"))


class YazDongusu(unittest.TestCase):
    def test_parcala(self):
        self.assertEqual(u.parcala("abc", 2), [[97, 98], [99]])
        pa = u.parcala("a😀" * 40, 5)           # 😀 = 2 birim; vekil çiftleri bölünmemeli
        for parca in pa:
            self.assertFalse(0xD800 <= parca[-1] <= 0xDBFF)
        self.assertEqual(sum(len(x) for x in pa), 40 * 3)
        birim = [b for x in pa for b in x]
        self.assertEqual(bytes(b for v in birim for b in v.to_bytes(2, "little")).decode("utf-16-le"), "a😀" * 40)

    def test_basarili(self):
        gonderilen, sayac = [], {"t": 100}

        def gonder(p):
            gonderilen.append(p)
            sayac["t"] += 1                      # kendi girişimiz son giriş zamanını ilerletir

        enter = []
        n = u.yaz_calistir([[1, 2], [3]], lambda: True, gonder, lambda: sayac["t"], lambda: enter.append(1))
        self.assertEqual((n, gonderilen, enter), (3, [[1, 2], [3]], [1]))

    def test_odak_degisirse_durur(self):
        gonderilen, durum = [], {"ok": True, "t": 5}

        def gonder(p):
            gonderilen.append(p)
            durum["ok"] = len(gonderilen) < 2    # 2. parçadan sonra odak kaydı
        enter = []
        with self.assertRaises(u.Hata) as c:
            u.yaz_calistir([[1], [2], [3]], lambda: durum["ok"], gonder, lambda: 5, lambda: enter.append(1))
        self.assertEqual(len(gonderilen), 2)
        self.assertEqual(enter, [])
        self.assertEqual(c.exception.ek["yazilan_birim"], 2)

    def test_enter_oncesi_dogrulama(self):
        durum = {"ok": True}

        def gonder(p):
            durum["ok"] = False
        enter = []
        with self.assertRaises(u.Hata):
            u.yaz_calistir([[1]], lambda: durum["ok"], gonder, lambda: 5, lambda: enter.append(1))
        self.assertEqual(enter, [])

    def test_kullanici_girisi(self):
        t = {"v": 1}

        def gonder(p):
            t["v"] += 1

        sira = iter([1, 2, 9])                   # 1. parça sonrası tik=2; kontrol'de 9 görülür (kullanıcı basmış)
        with self.assertRaises(u.Hata) as c:
            u.yaz_calistir([[1], [2]], lambda: True, lambda p: None, lambda: next(sira))
        self.assertIn("Kullanıcı", c.exception.mesaj)


class Gosterim(unittest.TestCase):
    def test_kisalt(self):
        self.assertEqual(u.kisalt("a  b\n c"), "a b c")
        self.assertEqual(len(u.kisalt("x" * 500)), 80)
        self.assertEqual(u.kisalt(None), "")
        self.assertEqual(len(u.kisa_ad("W" * 200, "C:\\x\\" + "w" * 200)), 80)


class Tur3(unittest.TestCase):
    SID = "b82a37e7-f97d-4260-9fc1-e6cd93e8b05c"

    # D4/G3 kimliksiz çalışan claude.exe
    def test_kimliksiz_calisan(self):
        c = u.calisanlari_ayikla([{"CommandLine": "claude.exe --resume " + self.SID, "Basla": 5},
                                  {"CommandLine": "claude.exe", "Basla": 900}, {"CommandLine": None, "Basla": None}])
        self.assertEqual(set(c), {self.SID})
        self.assertEqual(sorted(c.kimliksiz), [0, 900])
        self.assertEqual(u.calisanlari_ayikla({"CommandLine": "claude.exe", "Basla": 7}).kimliksiz, (7,))
        simdi = 10 ** 7
        ts = simdi - 3600 * 2                                  # 2 saat önce değişti (10 dk'dan eski)
        c2 = u.calisanlari_ayikla({"CommandLine": "claude.exe", "Basla": ts - 100})   # dosyadan önce başlamış
        with self.assertRaises(u.Hata) as e:
            u.oturum_kapali_dogrula(self.SID, ts, c2, simdi)
        self.assertEqual(e.exception.mesaj, "Bu oturum açık olabilir")
        self.assertIn("aciklama", e.exception.ek)
        c3 = u.calisanlari_ayikla({"CommandLine": "claude.exe", "Basla": ts + 100})   # dosyadan sonra başlamış
        u.oturum_kapali_dogrula(self.SID, ts, c3, simdi)
        eski = simdi - 7 * 3600                                # 6 saatten eski: muaf
        u.oturum_kapali_dogrula(self.SID, eski, u.calisanlari_ayikla({"CommandLine": "claude.exe", "Basla": 1}), simdi)
        u.oturum_kapali_dogrula(self.SID, ts, u.Calisanlar(), simdi)              # hiç claude.exe yok

    # D9/G4
    def test_cwd_uygunlugu(self):
        proje = "C:\\Users\\Ali\\Documents\\pixely"
        doc = "C:\\Users\\Ali\\Documents"
        u.oturum_cwd_uygun(proje, proje, u.slug_yap(proje), doc)
        u.oturum_cwd_uygun(doc.upper(), proje, u.slug_yap(doc), doc)
        with self.assertRaises(u.Hata):
            u.oturum_cwd_uygun("C:\\Users\\Ali\\Documents\\baska", proje, u.slug_yap(proje), doc)
        with self.assertRaises(u.Hata):                                           # cwd uygun ama dizin başka
            u.oturum_cwd_uygun(doc, proje, u.slug_yap(proje), doc)

    def test_baslik_eslesmeli_otomatik_acilmaz(self):
        kendi = {"id": "1", "tarih": "2026-12-02T00:00:00", "eslesme": "klasor", "_baslik_tam": "a"}
        bas = {"id": "2", "tarih": "2026-12-09T00:00:00", "eslesme": "baslik", "_baslik_tam": "b"}
        self.assertEqual(u.varsayilan_oturum([kendi, bas])["id"], "1")             # en yeni olsa da başlık eşleşmesi seçilmez
        self.assertIsNone(u.varsayilan_oturum([]))
        with self.assertRaises(u.Hata) as e:
            u.varsayilan_oturum([bas])
        self.assertIn("adaylar", e.exception.ek)

    # New 5
    def test_ara_hedefi(self):
        def o(i, skor, eslesme="klasor", baslik="x"):
            return {"id": i, "tarih": "t", "skor": skor, "eslesme": eslesme, "_baslik_tam": baslik}
        self.assertEqual(u.ara_hedefi([o("1", 0.95), o("2", 0.6)])["id"], "1")
        with self.assertRaises(u.Hata) as e:                                       # aynı başlık, aynı skor
            u.ara_hedefi([o("1", 0.95, baslik="login"), o("2", 0.95, baslik="login")])
        self.assertIn("adaylar", e.exception.ek)
        with self.assertRaises(u.Hata):                                            # fark < 0.08
            u.ara_hedefi([o("1", 0.9), o("2", 0.85)])
        with self.assertRaises(u.Hata):
            u.ara_hedefi([o("1", 0.2)])
        with self.assertRaises(u.Hata) as e:                                       # başlık eşleşmesi: açık --oturum şart
            u.ara_hedefi([o("1", 0.95, eslesme="baslik")])
        self.assertIn("--oturum", e.exception.mesaj)
        with self.assertRaises(u.Hata):
            u.ara_hedefi([])

    # G1
    def test_tek_yeni_pencere(self):
        self.assertIsNone(u.yeni_pencere_sec([]))
        self.assertEqual(u.yeni_pencere_sec([{"hwnd": 1}])["hwnd"], 1)
        with self.assertRaises(u.Hata):
            u.yeni_pencere_sec([{"hwnd": 1}, {"hwnd": 2}])

    # New 2
    def test_mevcut_pencere_klasor_ve_baslik(self):
        def w(h, b, k):
            return {"hwnd": h, "_baslik_tam": b, "ultron_penceresi": True, "_proje_klasor": u.kanonik(k)}
        P = [w(1, "Pixely", "C:\\a\\pixely"), w(2, "Pixely", "C:\\b\\pixely"), w(3, "Pixely 2", "C:\\a\\pixely"),
             dict(w(4, "Pixely", "C:\\a\\pixely"), ultron_penceresi=False)]
        self.assertEqual([x["hwnd"] for x in u.mevcut_pencereler(P, "Pixely", "C:\\A\\Pixely")], [1, 3])
        self.assertEqual([x["hwnd"] for x in u.mevcut_pencereler(P, "Pixely", "C:\\b\\pixely\\")], [2])
        self.assertEqual(u.mevcut_pencereler(P, "Pixely", "C:\\c\\pixely"), [])

    # New 3
    def test_tik_bizim_gonderimden_hemen_sonra_alinir(self):
        t = {"v": 10}

        def gonder(p):
            t["v"] += 1

        def bekle():                       # bekleme sırasında kullanıcı yazdı
            t["v"] += 100
        with self.assertRaises(u.Hata) as e:
            u.yaz_calistir([[1], [2]], lambda: True, gonder, lambda: t["v"], None, bekle)
        self.assertIn("Kullanıcı", e.exception.mesaj)
        self.assertEqual(e.exception.ek["yazilan_birim"], 1)                         # ikinci parça gönderilmedi
        t["v"] = 10
        n = u.yaz_calistir([[1], [2]], lambda: True, gonder, lambda: t["v"], None, lambda: None)  # bekleme sessiz: tamam
        self.assertEqual(n, 2)

    # New 4
    def test_bosluklu_json_kullanici_kaydi(self):
        with tempfile.TemporaryDirectory() as d:
            y = os.path.join(d, "a.jsonl")
            with open(y, "w", encoding="utf-8") as f:
                f.write(json.dumps({"type": "attachment", "cwd": "C:\\p"}) + "\n")
                f.write('{"type" : "user", "message": {"role": "user", "content": "Boşluklu mesaj"}}\n')
            self.assertEqual(u.dosya_tara(y), ("Boşluklu mesaj", "C:\\p"))
            y2 = os.path.join(d, "b.jsonl")
            with open(y2, "w", encoding="utf-8") as f:                              # "type":"user" metni başka tür kayıtta
                f.write(json.dumps({"type": "attachment", "x": '"type":"user"'}) + "\n")
                f.write(json.dumps({"type": "user", "message": {"content": "Gerçek"}}) + "\n")
            self.assertEqual(u.dosya_tara(y2)[0], "Gerçek")

    # D12
    def test_dpi(self):
        self.assertEqual(u.dpi_ayarla([("a", lambda: False), ("b", lambda: True)]),
                         {"per_monitor": True, "yontem": "b"})
        r = u.dpi_ayarla([("a", lambda: False)], eski=lambda: True)
        self.assertFalse(r["per_monitor"])
        self.assertIn("SetProcessDPIAware", r["yontem"])
        r = u.dpi_ayarla([("a", lambda: (_ for _ in ()).throw(OSError()))], eski=lambda: False)
        self.assertEqual(r, {"per_monitor": False, "yontem": "kurulamadı"})


if __name__ == "__main__":
    unittest.main()
