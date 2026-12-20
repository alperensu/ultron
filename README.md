# Ultron

**English summary:** Ultron is a local, offline-first Turkish dictation tool for Windows 11, written in Rust. Press
**Alt+Space**, speak, and the text is typed into the focused window (Whisper large-v3-turbo via whisper.cpp, Vulkan GPU).
An experimental "Hey Ultron" wake word (openWakeWord-style feature models run with `tract`) can also open a
[Claude Code](https://claude.com/claude-code) session as a voice assistant. The dictation engine and the binary are
called **Fısıltı** (`fisilti`). The only network use is the one-time model download; there is no telemetry.
"Ultron" is just the wake-word name; this project is not affiliated with Marvel or Disney.

---

Ultron, Windows 11 için Rust ile yazılmış, tarayıcısız (WebView yok), tamamen yerel bir Türkçe dikte aracıdır.
**Alt+Space** ile konuşursun, metin odaktaki pencereye yazılır. İsteğe bağlı ve deneysel olarak "Hey Ultron"
diyerek bir Claude Code oturumunu sesli asistan olarak açabilirsin.

> **Adlandırma:** Proje "Ultron" adıyla yayımlanır; dikte motoru ve çalıştırılabilir dosya **Fısıltı**'dır
> (crate/ikili ad `fisilti`, yapılandırma `%APPDATA%\Fisilti`). "Ultron" yalnızca uyandırma kelimesinin adıdır;
> proje Marvel/Disney ile ilişkili değildir.

## Özellikler

- Bas-konuş ve bas-bırak dikte (Alt+Space), otomatik bitiş (sessizlik algılama), Esc ile iptal.
- Tamamen yerel çeviri: whisper.cpp (Vulkan ile GPU), Türkçe odaklı; Whisper ayrı bir süreçte çalışır ve boşta kapanır.
- Pano korumalı yapıştırma (önceki pano içeriği geri konur, dikte metni pano geçmişine düşmez).
- Kişisel sözlük (Whisper'a ipucu + `yanlış => doğru` düzeltme kuralları), sesli "gönder/enter'a bas" komutu.
- Oyun modu (tam ekran/oyun algılanınca her şeyi kapatır), kayıt göstergesi katmanı (4 tema).
- "Hey Ultron" uyandırma kelimesi (deneysel, varsayılan kapalı) ve uyandırınca Claude Code oturumu başlatma.
- `araclar/ultron_arac.py`: Claude Code oturumlarını açan, pencereleri ekranlara dizen ve pencerelere yazan yardımcı araç.
- `asistan/CLAUDE.md.ornek`: sesli asistan oturumu için kural şablonu.

## Gereksinimler

- **Windows 11** (Win32 kancaları, Windows Terminal/konsol, WASAPI kullanılır).
- **Derlemek için:** Rust (edition 2024 destekleyen güncel sürüm), MSVC Build Tools 2022, CMake, LLVM (libclang) ve **Vulkan SDK**
  (`whisper-rs` `vulkan` özelliğiyle derlenir).
- **Çalıştırmak için:** mikrofon, Vulkan destekli bir GPU (kod modeli GPU ile yükler; CPU yedeği bu depoda doğrulanmadı) ve
  ilk açılış için internet (~1,6 GB model).
- **Yalnız asistan kısmı için:** [Claude Code](https://claude.com/claude-code) (`claude.exe`) kurulu ve oturum açılmış olmalı;
  Windows Terminal (`wt.exe`) varsa pencere onda açılır, yoksa yeni bir konsol penceresi açılır. Python 3 (yalnız standart
  kütüphane) `araclar/` betikleri için gerekir. Dikte için Claude ya da Python **gerekmez**.

## Derleme

```powershell
git clone https://github.com/alperensu/ultron
cd ultron
. .\scripts\derleme-ortami.ps1      # isteğe bağlı: LIBCLANG_PATH, CARGO_TARGET_DIR gibi ortamı hazırlar
cargo build --release
cargo test --release
```

Çıktı: `<hedef dizin>\release\fisilti.exe`. Ayrıntılı notlar ve Vulkan `glslc` uyarısı aşağıda "Derleme notları" bölümündedir.

## İlk çalıştırma

`fisilti.exe`'yi çalıştır; tepsiye bir simge (camgöbeği daire) gelir. İlk açılışta `ggml-large-v3-turbo.bin` (~1,6 GB)
`%LOCALAPPDATA%\Fisilti\models\` altına indirilir. İndirme Hugging Face'in sabit bir commit'inden (HTTPS zorunlu)
yapılır; boyut ve SHA-256 doğrulanır, doğrulanmayan `.part` silinir.

## Yapılandırma

- Dosya: `%APPDATA%\Fisilti\config.toml` (ayarlar penceresi ya da tepsi menüsünden de değiştirilir).
  Anahtarlar `src/config.rs` içindedir (ör. `language`, `model`, `auto_end`, `silence_secs`, `auto_send`, `game_mode`,
  `wake_word_enabled`, `wake_sensitivity`, `wake_launch_claude`, `claude_path`, `claude_start_dir`, `hud_theme`).
- Kişisel sözlük: `%APPDATA%\Fisilti\sozluk.txt`.
- Günlük: `%LOCALAPPDATA%\Fisilti\fisilti.log` (dikte metni yazılmaz).
- İsteğe bağlı ortam değişkenleri (yardımcı araçlar): `ULTRON_KATALOG` (proje kataloğu dosyası), `ULTRON_PROJE_KOKLERI`
  (`;` ile ayrılmış, kullanıcı klasörüne göre ek proje kökleri; varsayılan `Documents;Desktop`), `ULTRON_KASA` (not kasası klasörü),
  `FISILTI_INSTANCE` (ayrı yapılandırma/kilit ile ikinci örnek).

## "Hey Ultron" uyandırma kelimesi

Mikrofon akışı sürekli 16 kHz'e çevrilir ve 80 ms'lik çerçevelerle işlenir: mel + gömme modelleri ve küçük bir sınıflandırıcı
(`assets/*.onnx`) saf Rust `tract` ile çalışır (Python/DLL yok); sessiz ortamda enerji kapısı gömme/sınıflandırıcıyı çalıştırmaz.
Ham ses ve metin hiçbir yere yazılmaz; günlüğe yalnız skor ve zaman düşer. Ayarlardan açılır (varsayılan **kapalı**), duyarlılık
`wake_sensitivity` ile (`dusuk | orta | yuksek`) seçilir.

**Durum: deneysel.** Sınıflandırıcı yalnız sentetik seslerle eğitildi ve ölçüldü; doğruluk hedefleri henüz tutmuyor, yanlış tetik
yüksek olabilir. Açmadan önce bunu bil.

Uyandırma "Hey Ultron" ile başlayan kayıtta (ayar `wake_launch_claude` açıksa) bir Claude Code oturumu başlatır (aşağıya bakın).
Alt+Space hiçbir koşulda Claude başlatmaz.

### Kendi uyandırma kelimeni eğitmek

`wakeword/` klasörü modeli üretmek için kullanılan betikleri içerir (bunlar derleme için gerekmez). Genel akış:

1. `phrases.py`: pozitif ("hey ultron" ve telaffuz varyantları) ve negatif ifade listeleri. Kendi kelimen için burayı değiştir.
2. Örnek ses üretimi: `gen_piper.py` (+ `gen_all_piper.sh`, `gen_test_piper.sh`; piper-sample-generator ve bir Piper modeli gerekir)
   ve/veya `win_tts.ps1` / `gen_win_jobs*.py` (Windows TTS).
3. `build_features.py`: sesleri artırır (gürültü/yankı/hız) ve openWakeWord özelliklerini çıkarır (onnxruntime).
4. `train.py <özellik_klasörü> <çıktı.onnx>`: sınıflandırıcıyı eğitir ve ONNX'e aktarır (PyTorch ve CUDA kullanır; ACAV100M özellik
   penceresi ile doğrulama özelliklerini `wakeword/data/` altında bekler).
5. `eval_build.py` / `eval_score.py` ve `smoke.ps1` / `e2e.ps1`: ölçüm ve uçtan uca duman testleri.
6. Çıkan `.onnx` dosyasını `assets/hey_ultron.onnx` olarak koyup yeniden derle (model `include_bytes!` ile gömülür).

Çalışma klasörü `WW_DIR` ortam değişkeniyle (varsayılan `%USERPROFILE%\ww`) ayarlanır; openWakeWord modellerinin yolu için `OWW_MODELS`,
piper-sample-generator için `PSG` değişkenleri kullanılır. Betikler araştırma kalitesindedir; kendi ortamına göre uyarlaman gerekebilir.

## Sesli asistan (Claude Code) kurulumu

1. Boş bir klasör aç (ör. `Belgeler\asistan`) ve `asistan/CLAUDE.md.ornek` dosyasını oraya `CLAUDE.md` olarak kopyala; `<...>` yerlerini düzenle.
2. `config.toml` içinde `claude_start_dir` değerini bu klasöre ayarla (boşsa `%USERPROFILE%\Documents` kullanılır).
3. Şablondaki `<ultron-deposu>` yolunu bu deponun klonuna çevir; asistan pencere işlerini `araclar/ultron_arac.py` ile yapar
   (`python araclar\ultron_arac.py --help`).
4. "Hey Ultron, …" de: açık bir Ultron penceresi yoksa Claude Code başlatılır ve söylediğin metin oraya yazılır.

`araclar/kasa_sozluk.py` isteğe bağlıdır: bir not kasasındaki (klasör yapısı) proje klasör adlarını kişisel sözlüğe ekler.
Kullanım: `python araclar\kasa_sozluk.py --kasa <klasör> [--proje-klasoru Projeler] [--dry-run]` (ya da `ULTRON_KASA`).
Yalnız klasör adları ve değişiklik zamanları okunur; not içerikleri okunmaz. Testler: `python -m unittest discover -s araclar -p "test_*.py"`.

## Gizlilik

- Dikte tamamen yerelde çalışır; ses ve metin ağa gönderilmez. Kodda ağ erişimi yalnız ilk açılıştaki model indirmesidir (`src/stt.rs`);
  telemetri yoktur.
- Dikte metni günlüğe yazılmaz; uyandırma günlüğüne yalnız skor ve zaman düşer.
- Claude Code asistanını kullanırsan, oturuma yazılan metin Claude Code'un kendi koşullarına göre işlenir; bu Ultron'un dışındadır.

## Kullanım

- **Basılı tut (≥ 300 ms)**: bırakınca kayıt biter ve yazılır (bas-konuş).
- **Kısa bas**: kayıt açık kalır; bir sonraki Alt+Space kaydı bitirir ve yazar.
- **Esc**: kayıt ya da çeviri sırasında iptal eder.
- Tepsi simgesi (camgöbeği daire): Ayarlar…, Windows ile başlat, Günlüğü aç, Çıkış.
- İlk açılışta `ggml-large-v3-turbo.bin` (~1,6 GB) `%LOCALAPPDATA%\Fisilti\models\` altına indirilir. İndirme
  Hugging Face'in **sabit bir commit'inden** (HTTPS zorunlu) yapılır; boyut ve SHA-256 doğrulanır, doğrulanmayan
  `.part` silinir. Dosya boyutu beklenenden farklıysa bir sonraki kullanımda yeniden indirilir.

## Mimari (kısaca)

- `hotkey.rs`: `WH_KEYBOARD_LL` kancası, Alt+Space'i yutar (sistem menüsü açılmaz). Kanca geri çağrısı kilitsiz ve
  hafiftir (eşleştirici yalnız kanca iş parçacığında, sahte tuş/olay aktarımı ayrı iş parçacığında); kısa/uzun basış
  kararı kancadaki zaman damgalarıyla verilir. Saf durum makinesi birim testli.
- `audio.rs`: cpal ile yalnız kayıt sırasında mikrofon açılır (~50 ms), rubato ile 16 kHz mono, 16 kovalı seviye ölçümü.
- `stt.rs`: whisper.cpp (Vulkan, GPU). Whisper **ayrı süreçte** (`fisilti.exe --stt-worker`) çalışır; boşta bekleme
  süresi dolunca süreç kapanır, ana süreç birkaç MB'ta kalır. Sonraki kayıtta yeniden yüklenir.
- `paste.rs`: pano + Ctrl+V. Önceki pano **bütün biçimleriyle** (metin, görüntü, HTML, dosya listesi, kayıtlı
  biçimler; GDI tutamaklı biçimler hariç) ham Win32 ile saklanıp 350 ms sonra geri konur. Dikte metni pano
  geçmişine/buluta/izleyicilere düşmez (üç dışlama işareti). Pano bu sürede başkası tarafından değiştirildiyse
  (ör. parola yöneticisi temizledi) geri yükleme yapılmaz. Kayıt bitince odaktaki pencere kaydedilir; yapıştırmadan
  önce değiştiyse metin yazılmaz ("Pencere değişti, metin yazılmadı"). Alt/Ctrl/Shift/Win 2,5 sn içinde bırakılmazsa
  yazılmaz. Yedek alınamazsa (çok büyük/okunamayan pano) metin doğrudan Unicode girişiyle yazılır.
- `settings.rs`: yerel Win32 denetimleriyle ayar penceresi; `overlay/`: kayıt katmanı.
- Yapılandırma: `%APPDATA%\Fisilti\config.toml`. Günlük: `%LOCALAPPDATA%\Fisilti\fisilti.log` (dikte metni yazılmaz).

## Gizli bayraklar (test)

- `--transcribe-wav <dosya> [--model <yol>] [--out <dosya>]`: WAV'ı çevirir, süre/bellek raporunu dosyaya yazar.
- `--fake-audio <dosya>`: mikrofon yerine WAV'ı kayıt olarak kullanır.
- `--open-settings`: açılışta ayar penceresini açar.

## Otomatik bitiş, Enter, sözlük, oyun modu, "Hey Ultron" ayrıntıları

- **Otomatik bitiş:** kısa basışla başlayan kayıt, konuşma bittikten sonra sessizlik süresi dolunca (varsayılan 1,2 sn; ayar 0,8–3 sn) kendiliğinden biter ve yazılır. 5 sn hiç konuşma olmazsa sessizce iptal, en çok 30 sn. Alt+Space'e tekrar basmak/Esc yine çalışır. Basılı tutma kipi değişmez.
- **Otomatik gönder (Enter):** yapıştırmadan sonra Enter gönderir. **Varsayılan kapalı**; ayarlar ve tepsiden açılır.
- **Kişisel sözlük:** `%APPDATA%\Fisilti\sozluk.txt` (ayarlar/tepside "Sözlüğü düzenle"). Satır başına bir ifade Whisper'a ipucu olarak verilir; `yanlış => doğru` satırları çeviri sonrası kelime sınırına duyarlı, harf duyarsız (Türkçe İ/ı) uygulanır; `#` yorumdur. İçerik günlüğe yazılmaz.
- **Oyun modu** (Otomatik / Her zaman açık / Kapalı; varsayılan **kapalı**): tam ekran/oyun süreci algılanınca (5 sn yoklama) model, mikrofon, klavye kancası ve katman kapatılır; koşul 10 sn yoksa geri gelir. Ölçüm: CPU ≈ %0, çalışma kümesi < 1–3 MB.
- **"Hey Ultron" (deneysel, varsayılan kapalı):** openWakeWord hattı (mel + gömme + küçük sınıflandırıcı) `tract-onnx` ile Rust'ta çalışır; Python yalnız eğitimde (`wakeword/`). **Doğruluk hedefleri henüz tutmuyor** (ölçüm raporu bu depoda yer almaz): yalnız sentetik seslerle eğitildi/ölçüldü, yanlış tetik yüksek; açmadan önce bunu bilin.
- **Gizli bayraklar:** `--fake-stream <wav>`, `--auto-press-ms <n>`, `--dry-paste`, `--no-hook`, `--force-game-secs <n>`, `--wake-eval <wav> [--out f]`; ortam değişkeni `FISILTI_INSTANCE=ad` (kurulu kopyadan ayrı yapılandırma/kilit).
- **Lisanslar:** openWakeWord kodu ve gömme modeli (Google speech_embedding) Apache-2.0. Hazır `hey_jarvis` modeli CC BY-NC-SA 4.0'dır ve **gönderilmez**. Eğitimde kullanılan ACAV100M özellikleri/doğrulama verisi (openwakeword_features) CC BY-NC-SA 4.0 olduğundan `assets/hey_ultron.onnx` ticari olmayan/benzer paylaşım olarak ele alınmalıdır. Piper örnek üreteci MIT, FLEURS CC-BY.

## Derleme notları

- Derleme dizini yolu uzunsa MSBuild MAX_PATH'e takılır; kısa bir yol kullanın (ör. `CARGO_TARGET_DIR=C:\ft`).
- Vulkan SDK 1.4.370'in `glslc` aracı, `*_rte` gölgelendiricilerinde `-O` ile "RoundingModeRTE" hatası verir.
  Çözüm: `glslc.exe` yerine, `-DRTE16=1` içeren çağrılardan `-O` bayrağını çıkarıp gerçek glslc'yi çağıran küçük bir
  sarmalayıcı koyun ve `VULKAN_SDK`'yı `Bin\glslc.exe` (sarmalayıcı), `Include` ve `Lib` (gerçek SDK'ya bağlantı)
  içeren bir dizine yöneltin.
- Kalite kontrol: `cargo clippy --release -- -D warnings`.

## Hey Ultron sonrası Claude Code, sesli gönder, sözlük ipucu

- **Claude Code başlatma** (`wake_launch_claude`, varsayılan açık; `claude_path`, `claude_start_dir`): yalnız "Hey Ultron" ile başlayan kayıtta, Fısıltı'nın kendi başlattığı açık bir Ultron penceresi yoksa `wt.exe` ile yeni pencerede başlatılır (başka "Ultron" başlıklı pencereler hedef olmaz). Alt+Space hiçbir koşulda başlatmaz.
- **Sesli gönder** (`voice_send`, varsayılan açık): metin sonunda "enter'a bas", "mesajı gönder" vb. varsa Enter basılır. Tek kelime "gönder"/"yolla" yalnız ayrı söz olarak (metnin tamamı ya da öncesinde noktalama; "dosyayı bana gönder" tetiklemez).
- **Sözlük** (`dict_hint`, `dict_rules`, varsayılan açık): ipucu ~200 Whisper jetonuna kadar doldurulur; düzeltme kuralları ayrıca kapatılabilir.
- Ayarlar penceresi sekmelidir: Dikte / Uyandırma / Oyun modu / Genel; tepsiden "Dikte seçenekleri" alt menüsü.

## Gösterge görünümü (Ayarlar → Görünüm)

Tema (JARVIS / Ultron / Minimal / Neon), "Hey Ultron" tetiklemesinde Ultron teması, boyut (0,8/1,0/1,25), saydamlık (%60–100), sessizlik geri sayım halkası, ses efektleri (kapalı; oyun modunda çalmaz) ve animasyon yoğunluğu (Sade/Normal/Canlı). Config: `hud_theme`, `wake_ultron_theme`, `hud_size`, `hud_opacity`, `countdown_ring`, `sound_effects`, `hud_density`.

## Lisans

Kod [MIT](LICENSE) lisansıyla yayımlanır (c) 2026 alperensu. Üçüncü taraf bileşenler ve model dosyaları için
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) dosyasına bakın; özellikle `assets/hey_ultron.onnx` için ticari olmayan koşullar
söz konusu olabilir.

Depo: https://github.com/alperensu/ultron
