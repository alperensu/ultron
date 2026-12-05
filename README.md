# Ultron

> Claude Code, Codex ve Antigravity (agy) CLI'larını kendi üyelikleriyle süren, ortak hafızası ve kayıpsız devir paketi olan kişisel bir AI harness'i.

**Ultron** is a personal AI harness for Windows that drives the Claude Code, Codex and Antigravity (agy) CLIs using the user's own subscriptions (no API keys by default). Every event is written to a durable log, conversations keep their state when the engine changes, and a handoff packet carries the decisions and next step to the new engine. Status: **Phases 1–4 are implemented (core, desktop app, safety & approvals, Telegram gateway); Phase 5 (second brain) is in progress.** Turkish is the primary language of this document.

[![Rust](https://img.shields.io/badge/Rust-stable-orange?logo=rust)](https://www.rust-lang.org/)
[![Windows](https://img.shields.io/badge/Windows-11-0078D6?logo=windows)](https://www.microsoft.com/windows)
[![Durum](https://img.shields.io/badge/durum-A%C5%9Fama%205%2F7-yellow)](#durum)
[![Lisans](https://img.shields.io/badge/lisans-MIT-blue)](LICENSE)

![Masaüstü uygulaması maketi](docs/assets/ultron-mockup.png)

*Masaüstü uygulaması maketi (Aşama 2, örnek veri)*

---

## Neden?

- Bir proje Claude ile başlar; kota bittiğinde Codex'e geçmek istendiğinde bağlam kaybolur, kararlar ve yarım kalan adımlar yeniden anlatılmak zorunda kalır.
- Kurallar, hafıza ve orkestrasyon bilgisi bugün tek bir motorun (Claude Code) içine dağılmış durumda; motordan bağımsız değil.
- Her geliştiricinin çalışma biçimi farklıdır. Ultron genel bir ürün değil; her kullanıcının kendi ihtiyacına göre şekillendirebileceği bir harness olmayı hedefler.

Temel ilke: **model gider, hafıza ve durum kalır.** Motorlar değiştirilebilir işçilerdir.

## Nasıl çalışır?

```mermaid
flowchart LR
  subgraph Kapilar["Kapılar"]
    DS["Masaüstü uygulaması<br/>(Aşama 2)"]
    TG["Telegram<br/>(Aşama 4)"]
    CLI["ultron CLI<br/>(bugün)"]
  end

  subgraph Daemon["ultrond (Rust arka plan servisi)"]
    SM["Oturum yöneticisi"]
    EL[("Olay günlüğü<br/>SQLite WAL")]
    HO["Devir paketi"]
    ME["Hafıza"]
    SG["Güvenlik kapısı"]
    QZ["Kota zamanlayıcı"]
  end

  subgraph Motorlar["Motorlar"]
    CC["Claude Code CLI"]
    CX["Codex CLI"]
    AG["agy CLI"]
    LM["Yerel modeller<br/>(planlı)"]
    API["API modelleri<br/>(isteğe bağlı, planlı)"]
  end

  DS --> SM
  TG --> SM
  CLI --> SM
  SM --> EL
  SM --> HO
  HO --> ME
  SM --> SG
  SM --> QZ
  SM --> CC
  SM --> CX
  SM --> AG
  SM -.-> LM
  SM -.-> API
```

Temel fikirler:

- **Model gider, hafıza kalır.** Tam döküm, çalışma durumu ve kararlar harness'te tutulur; motor oturumuna bağımlı kalınmaz.
- **Devir paketi.** Motor değişince sistem talimatı, proje talimatları, çalışma durumu ve son mesajlar bağlam bütçesine göre yeni motora verilir. Kesildiyse bu pakette açıkça yazar.
- **Sessiz geçiş yok.** Her motor değişimi olay günlüğüne `EngineSwitched` olarak yazılır.
- **Beyin / işçi ayrımı.** Planlanan orkestrasyonda bir motor plan yapar, diğerleri işi yapar; Tam, Dengeli ve Eko modları bütçeyi belirler.
- **Güvenlik daemon'da zorlanır, prompt'ta değil.** Sabit kurallar ve izin kontrolleri ajanların değiştiremeyeceği çekirdekte durur.
- **Token tasarrufu temel ilkedir.** Gereksiz bağlam gönderilmez, ucuz işler ucuz modellere verilir.

## Durum

| Aşama | Kapsam | Durum |
|---|---|---|
| 1. Çekirdek | Servis iskeleti, SQLite şeması, olay günlüğü, motor sürücüleri, devir paketi, yerel IPC, CLI | **Tamamlandı (canlı kabul kısmi)** |
| 2. Masaüstü v1 | Tauri arayüzü, projeler ve sohbetler, canlı ajan izleme, kota paneli | **Tamamlandı** ([kabul raporu](docs/reports/2026-11-17-asama2-kabul.md)); MSI paketleme henüz kapalı |
| 3. Güvenlik ve onay | Sabit kurallar arayüzü, çöp ve anlık görüntü, yerel onay modeli | **Tamamlandı (arka uç)** ([kabul raporu](docs/reports/2026-11-17-asama3-kabul.md)); yerel onay modeli gölge modda geliştiriliyor (yalnız puan kaydeder, onaylamaz); onay kartının elle kontrolü bekliyor |
| 4. Telegram kapısı | Emir, onay, bildirim, otomatik devam | **Tamamlandı** ([kabul raporu](docs/reports/2026-11-18-asama4-kabul.md)); onay düğmesinin canlı testi bekliyor |
| 5. İkinci beyin | Markdown kasası, kaynak makbuzları, hafıza önerileri, embedding araması | **Sürüyor.** 5a: sözleşmeler ve v14 şeması, Markdown kasa ve makbuzlar, FTS5 arama (Türkçe katlama), turu bekletmeyen arka plan özetleyici ve hafıza önerileri, kaynaklı hafıza getirme (sınırlı, veri çitli bağlam), ortak hafıza servisi ve gizli bilgi koruyucu, yerel onay modeli gölge ölçümü, daemon bağlantısı (kasa koruması ve onaylayıcı yetkili hafıza istekleri dahil) ve Claude/Codex için salt okunur `memory_search`/`memory_get` aracı, masaüstü "Hafıza" ekranı (hızlı not, dizine alınamayan dosyalar listesi, onay kartında gölge puan) ve Telegram `/not`/`/hafiza` tamam. **5a tamamlandı** ([kabul raporu](docs/reports/2026-12-05-asama5a-kabul.md), [plan](docs/superpowers/plans/2026-11-18-asama5a-ikinci-beyin.md)); canlı Claude/Codex hafıza aracı testleri geçti, canlı Telegram kabulü bekliyor. 5b (yerel embedding, günlük defter, ChatGPT içe alma) sonra |
| 6. Orkestrasyon v2 | Görsel yönlendirme, Tam/Dengeli/Eko modları, yerel ve API motorları, konsey | Planlandı |
| 7. Temsilci | Üçüncü kişilerle Telegram üzerinden görev yürütme | Planlandı |

**Şu an neler var:**

- `ultrond` servisi ve SQLite olay günlüğü (WAL); Claude Code, Codex ve agy sürücüleri; kayıpsız devir paketi.
- Masaüstü uygulaması (Tauri + React): projeler ve sohbetler, canlı ajan izleme, kota paneli, Ayarlar > Telegram.
- Güvenlik: sabit politika kuralları, riskli işlemler için onay kartı, Ultron çöp kutusu ve geri yükleme, proje ve geçmiş notu içe aktarma.
- Telegram kapısı: `/yeni`, `/sohbetler`, `/durum`, `/limit`, `/onay` komutları; serbest metin yeni tur başlatır; yalnız silme ve git geçmişi işlemleri için tek kullanımlık onay düğmeleri (çözümlenemeyen veya proje dışını hedefleyen komutlar yalnız masaüstünden onaylanır); bildirim modu her zaman / uzaktayken; kota dolunca bekleyip otomatik devam (varsayılan 45 dk), yalnız zamanlayıcı varken bilgisayarı uyanık tutma.

**Aşama 1 canlı kabul sonuçları** ([ölçüm raporu](docs/reports/2026-11-15-asama1-olcum.md)):

- Claude → agy devri: **geçti.** Claude'da verilen karar agy tarafından doğru özetlendi; motor değişimi olayı günlüğe yazıldı.
- Claude → Codex devri: **henüz çalıştırılmadı** (Codex kullanım kotası nedeniyle). Test kodu derleniyor ve `#[ignore]` ile tutuluyor; bu yönde doğrulama yapılmış sayılmaz.
- Araç kısıtlama ölçümü: salt okunur modda, iki motorda da sentetik bir dosya silinmedi. Bu tek denemeye dayanan bir ölçümdür, kabul kapısı değildir.
- Bilinen sınırlar: agy'nin araç çağrıları olay günlüğünde henüz ayrıntılı görünmüyor; akış ölçümü kısa cevaplarla alındığı için kesin değil.
- Aşama 4 canlı kabul: bağlantı, test mesajı, `/durum`, `/limit` ve serbest metin turu geçti (ayrıntı: [kabul raporu](docs/reports/2026-11-18-asama4-kabul.md)).

## Hızlı başlangıç (geliştirici)

**Gereksinimler**

- Windows 11
- Rust stable, MSVC toolchain (`stable-x86_64-pc-windows-msvc`) ve Visual Studio Build Tools (C++ masaüstü geliştirme bileşeni)
- `claude`, `codex` ve `agy` CLI'ları, her biri kullanıcının kendi hesabıyla giriş yapmış olmalı

**Derleme ve test**

```powershell
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

**Örnek kullanım**

```powershell
# Claude ile yeni bir sohbet başlat ve bir mesaj gönder
ultron chat --engine claude "Bu projede CSV biçimini kullanacağız."

# Aynı sohbeti agy motoruna devret (EngineSwitched olayı yazılır)
ultron switch --chat <sohbet-id> --to agy

# Devir paketi ile devam et
ultron chat --chat <sohbet-id> "Son kararı ve sıradaki adımı özetle."
```

**Canlı testler hakkında:** Gerçek `claude`, `codex` ve `agy` çağıran testler `#[ignore]` ile işaretlidir ve kota harcar. Bunları yalnızca bilerek, isimle çalıştırın:

```powershell
cargo test -p ultrond --test live_acceptance live_claude_to_agy_handoff -- --ignored
```

Testler geçici `ULTRON_HOME` ve `ULTRON_PIPE_NAME` değerleriyle çalışır; gerçek kullanıcı verisine ve zamanlanmış görevlere dokunmaz.

**Masaüstü uygulaması** (`apps/desktop` içinde):

```powershell
npm install
npm run dev        # Vite geliştirme sunucusu
npm run build      # tsc --noEmit + vite build
npm test           # Vitest
npm run e2e        # Playwright
npx tauri build    # Tauri derlemesi (paketleme henüz kapalı)
```

**Telegram kurulumu:**

- Bot belirteci `ultron telegram set-token` ile Windows Credential Manager'a kaydedilir; belirteç standart girdiden okunur.
- İzinli kullanıcı kimlikleri `%LOCALAPPDATA%\ultron\config.toml` dosyasındaki `[telegram] allowed_user_ids` listesine yazılır.
- Durum: `ultron telegram status`; deneme mesajı: `ultron telegram test`.

## Güvenlik

- Yerel IPC, kullanıcı SID'ine bağlı adlandırılmış boru üzerinden çalışır; boru yalnızca o kullanıcıya izinlidir ve uzak istemciler reddedilir.
- Her başlangıçta üretilen rastgele belirteç yalnızca kullanıcıya izinli bir dosyada tutulur; el sıkışma `Hello` ile başlar ve belirteç sabit zamanlı karşılaştırılır.
- Çerçeve boyutu 1 MiB ile sınırlıdır; motor satırları ve tur çıktısı için de limitler vardır.
- Motor alt süreçleri izin atlama bayraklarıyla (`--dangerously-skip-permissions`, `bypassPermissions`, `danger-full-access`) başlatılmaz.
- Git çağrılarında fsmonitor, hooks, ext-diff ve filtreler devre dışıdır; `GIT_*` ortam değişkenleri temizlenir.
- Depoda sır, belirteç, kişisel veri veya mutlak kullanıcı yolu bulunmaz. Test fikstürleri sentetiktir; gerçek yakalamalar depo dışında tutulur.
- Telegram'da her güncelleme üçlü kimlik süzgecinden geçer: izinli kullanıcı, özel sohbet ve sohbet = kullanıcı.
- Bot belirteci yalnız Windows Credential Manager'da tutulur.
- Giden Telegram mesajlarında biçimlendirme ve bağlantı önizlemesi kapalıdır.
- Telegram onayları tek kullanımlıktır; ilk karar geçerlidir ve onay özeti maskelenir.

**Güvenlik açığı bildirimi:** Lütfen açığı herkese açık bir issue olarak paylaşmayın. Repo'nun **Security** sekmesinden **Report a vulnerability** ile özel bir security advisory açın.

## Proje yapısı

```
crates/
  ultron-core/   Çekirdek kütüphane: yapılandırma, DB şeması, olaylar, motor sürücüleri,
                 çalışma durumu, devir paketi, IPC tipleri
  ultrond/       Arka plan servisi: adlandırılmış boru, belirteç, oturum yaşam döngüsü, canlı testler
  ultron/        Terminal istemcisi: chat, switch, events, history, import, trash, telegram,
                 status, service komutları
apps/
  desktop/       Masaüstü uygulaması (Tauri + React)
docs/
  superpowers/specs/   Tasarım belgesi (Türkçe, onaylı kararlar)
  superpowers/plans/   Aşama uygulama planları
  reports/             Ölçüm ve kabul raporları
  design/mockups/      Arayüz maketleri (HTML)
  assets/              README görselleri
AGENTS.md              Proje ve kod kuralları; crate düzeyinde AGENTS.md dosyaları ayrıntıyı verir
```

Tasarım belgesi: [docs/superpowers/specs/2026-11-15-harness-design.md](docs/superpowers/specs/2026-11-15-harness-design.md)

"Ultron" projenin çalışma adıdır; Marvel veya başka bir markayla bağlantısı yoktur.

## Lisans

Bu proje [MIT Lisansı](LICENSE) altında lisanslanmıştır. Ayrıntılar için [LICENSE](LICENSE) dosyasına bakın.
