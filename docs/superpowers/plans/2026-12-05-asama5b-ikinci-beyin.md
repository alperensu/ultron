# Ultron Aşama 5b — İkinci Beyin (Anlamsal Arama, Günlük Defter, Ev Envanteri, Bugün): Uygulama Planı

> **For agentic workers:** Bu plan dış koordinatör tarafından görev görev yürütülür. Her worker yalnız OWNS alanını yazar; alt ajan başlatmaz, kendi kod/güvenlik incelemesini yürütmez. Bağımsız doğruluk ve güvenlik incelemelerini koordinatör düzenler (Görev 26). Adımlar checkbox (`- [ ]`) ile izlenir. Bu planı yazmak uygulamayı veya kabul kapılarını çalıştırmış olmak değildir.

**Goal:** 5a'nın Markdown kasası, makbuzları ve FTS5 aramasının üzerine (1) isteğe bağlı yerel anlamsal arama (embedding + BM25, RRF birleşimi) ve sohbet geçmişinde anlamsal arama; (2) harness'in kendisinin yazdığı günlük iş defteri ve gün sonu özeti; (3) `home/` cihaz envanteri, form ve küçük varlık/yetenek indeksi; (4) bu verilerle yeniden kurulan Bugün ekranı; (5) ChatGPT dışa aktarımı içe alma; (6) genel kısayol, dosya ve ekran görüntüsü yakalama eklemek. Beş 5a artığını (telegram test kararsızlığı, kota devamında proje dondurma, sondaki nokta kasa adı) küçük görevlerle kapatmak.

**Architecture:** 5a ilkeleri aynen sürer: doğruluk kaynağı Markdown dosyaları, SQLite yeniden üretilebilir indeks; daemon tek kasa yazıcısı; audience/proje süzgeçleri sıralamadan ve snippet'ten ÖNCE SQL'de. Vektörler yalnız yeniden üretilebilir bir SQLite tablosudur (model kimliği + sürüm + parça hash'i ile damgalı); model dosyaları kasada veya repoda değil `%LOCALAPPDATA%\ultron\models` altındadır. Günlük defter not değildir: `daily/` altında harness'in yazdığı olgusal bir günlüktür, `memory_items`/FTS/prompt getirme hattının DIŞINDADIR (yapı gereği motora gitmez), DB'deki idempotent satırlar dosyaya tek yazıcıyla eklenir. Gömme (embedding) çalışma zamanı bir `Embedder` trait'inin arkasındadır; ONNX/candle seçimi tek dosyalık bir değişikliktir.

**Tech Stack:** Mevcut Rust/Tokio/rusqlite bundled FTS5, serde, Tauri 2/React/TypeScript. Önerilen yeni bağımlılıklar (her biri tam sürüme sabitlenir, sahibi görevde belirtilir, lisans doğrulanır): `fastembed` (varsayılan özellikler kapalı) + `tokenizers` (Görev 8; Görev 1 kararına bağlı, yedek: `candle-*`), `zip` (Görev 11), `rfd` veya yalnız Rust tarafında kullanılan Tauri dialog (Görev 20), `tauri-plugin-global-shortcut` (Görev 20), `png` + `windows-sys` GDI özellikleri (Görev 20). Hiçbiri başka görevde eklenmez.

**Spec / Baseline:** `docs/superpowers/specs/2026-11-15-harness-design.md` §6.4 (hibrit arama hattı, günlük iş defteri, uzun vadeli hatırlama, varlık/yetenek indeksi, hızlı yakalama), §6.5, §6.9, §7 Aşama 5; biçim örneği `2026-11-18-asama5a-ikinci-beyin.md`. İncelenen HEAD **c63f565** (5a tamam; kabul raporu `docs/reports/2026-12-05-asama5a-kabul.md`). **Mevcut DB şema sürümü: v14** (`crates/ultron-core/src/db/migrations.rs` `MIGRATIONS` 14 girişli; son giriş 5a hafıza şeması). Yeni tür, tablo, dosya ve IPC adları aşağıda **önerilen sözleşmedir**, mevcut API diye sunulmaz. Spec bu görevde değiştirilmez.

## Global Constraints

- Bu belge worker'ının tek yazma alanı bu plan dosyasıdır. Uygulama görevleri yalnız kendi OWNS listesine yazar; ortak dosya ihtiyacı (özellikle `server.rs`, `ipc.rs`, `migrations.rs`, `db/mod.rs`, `memory_service.rs`, `bridge.ts`) sahibine talep olarak döner.
- `.env`, credential dosyaları, gerçek kullanıcı config'i/kasası/DB'si/sohbeti okunmaz. Gerçek not, mesaj, ChatGPT dışa aktarımı, ekran görüntüsü, mutlak kullanıcı yolu, model girdisi veya sır fixture/rapor/repoya girmez. Bütün testler sentetik veri, geçici `ULTRON_HOME`, açık geçici kasa yolu ve sahte (fake) gömme motoruyla çalışır; testler gerçek model indirmez.
- Canlı Claude/Codex/agy testleri ve gerçek Telegram gönderimi otomatik kapılarda yoktur; `--ignored` topluca çalıştırılmaz. `cargo ... -j 4` kullanılır. Toolchain, izin atlama bayrakları ve motor sandbox/MCP korumaları değiştirilmez.
- **5a değişmezleri korunur:** kasa/makbuz kökü motorlara korumalıdır (Full onayı kaldırmaz); audience/proje/visibility süzgeci snippet, sıralama ve sayımdan önce; `sanitize_untrusted` ve rastgele çit; yazımdan önce maskeleme (`text_guard::mask_for_storage`, `import::mask_secrets`); approver ve requester ayrımı (`require_approver`); Telegram hafıza düzenleyemez/silemez; silme yalnız Ultron çöpüne taşıma; **sessiz hafıza yazımı yok.** 5b'nin tek planlı istisnası günlük defterdir (aşağıdaki karar) ve notları değil `daily/` dosyalarını yazar.
- Model yalnız aday/özet üretebilir; `verified` atayamaz. Model çıktısı (gün sonu özeti, ajan özet satırı) kasada "ajan üretimi, doğrulanmadı" etiketiyle durur.
- Ağ taraması ve cihazlara aktif sorgu yoktur. Envanter yalnız kullanıcının yazdığını saklar.
- Yeni şema = görev başına yeni migration sürümü, eski migration metni değiştirilmez. Numaralar **önerilir** (v15…v19); sahibi göreve başlarken `MIGRATIONS.len()` değerini okur, başka migration birleşmişse yeniden numaralandırır. Migration ekleyen görevler birbirine karşı SERİDİR (aşağıdaki şerit).
- Bağımlılık eklemeden önce `cargo info <crate>` ile sürüm/lisans/MSRV doğrulanır, tam sürüm (`=x.y.z`) sabitlenir, `Cargo.lock` aynı görevde güncellenir; `cargo tree -d` yinelenenleri raporlanır. Bu plan bağımlılık eklemedi.
- Her görev: Goal, OWNS, DO NOT TOUCH, checkbox adımları, `-j 4` ile tam komutlar, kabul. Kabul edilmeyen madde "tamamlandı" işaretlenmez; sahte buton/"yakında" ekranı bırakılmaz (masaüstü AGENTS kuralı).
- **İskele istisnası (yalnız Görev 5):** Görev 5, sonraki görevlerin dosyalarını modül kaydı için "İSKELE" başlıklı, yalnız tür/trait sözleşmesi taşıyan dosyalar olarak oluşturur; sahibi dosyayı baştan yazar ve işareti kaldırır. Görev 26 `İSKELE (aşama 5b` aramasının sıfır sonuç verdiğini ve hiçbir 5b isteğinin "henüz bağlı değil" döndürmediğini doğrular; aksi halde kapsam tamamlanmış sayılmaz.

## Koordinatör Kararları ve Faz Sınırı

Önceki karar (2026-11-18, korunur): süreç içi ONNX, `fastembed`, sabit sürümlü `multilingual-e5-small`, ilk kullanım indirmesi + SHA-256, indirme yoksa FTS5 ve "anlamsal arama kapalı"; Ollama/Ollaya embedding için kullanılmaz. Ek kararlar (2026-12-05):

1. **Anlamsal arama varsayılan KAPALI.** Kullanıcı Ayarlar'da açar; indirme boyutu gösterilir; açık tıklama indirmeyi başlatır; indirme sürdürülebilir (Range) ve iptal edilebilir; kullanılmadan önce hash ile doğrulanır; `%LOCALAPPDATA%\ultron\models` altında durur, kasa/repo içine girmez. Başarısız/indirilmemiş/doğrulanamamış model = yalnız FTS5 ve arayüzde "anlamsal arama kapalı".
2. **Günlük iş defteri** harness üretimi olgusal bir kayıttır, hafıza önerisi DEĞİLDİR; otomatik yazılır; maskelenir; `visibility=private`, `remote_allowed=false`; motor prompt getirmesinin dışında; tek daemon yazıcı; çökmeye dayanıklı ekleme; tur başına idempotent. Model yazımı metin "ajan üretimi" işaretlidir. Gün sonu özeti arka planda üretilir, turları bloklamaz, Bugün'de gösterilir, belirgin işaretli otomatik bölüme eklenir; **varsayılan KAPALIDIR** ve Ayarlar'da açık izinle açılır (aşağıdaki karar 5).
3. **Ev envanteri:** `home/` cihaz şablonu, form ile ekleme/düzenleme (açık kullanıcı eylemi = yakalama yetkisi), küçük yapılandırılmış varlık/yetenek indeksi, istem/arayüzde en çok TEK satırlık ipucu. Ağ taraması/aktif yoklama yok.
4. **Kapsam sınırı:** 5b'de olmayanlar: ağ keşfi, OCR, otomatik pano okuma, sistem tepsisi/otomatik başlatma (genel kısayol yalnız uygulama çalışırken geçerlidir), sohbet geçmişi için motor aracı (`history_search` yalnız masaüstü onaylayıcıdır), ChatGPT'den otomatik hafıza önerisi çıkarma, canlı model/Telegram kabulü.
5. **Gün sonu özeti varsayılan KAPALI (2026-12-05):** `[ledger] day_summary=false`. Açmak Ayarlar'da açık bir izindir ve metni şunu söyler: "Günün iş defteri satırları seçili özetleyici motora (agy veya Claude Haiku) gönderilir; kota harcar." İzin kapalıyken hiçbir motora çağrı yapılmaz; kota yedeğine (fallback) düşme dahil. Defter satırları izinden bağımsız yazılır ve motor getirmesinin dışında kalır.
6. **Spec §6.4 sapmaları (tarihli, 2026-12-05; spec metni değiştirilmez):** (a) "yerel küçük modelle yeniden sıralama" (reranking) 5b'de YAPILMAZ; 5b sonrası, önce kalite/gecikme ölçülerek ayrı kararla ele alınır; 5b hattı BM25 + embedding RRF + tekrar ayıklama + bölüm kesme + bütçedir. (b) Motor tarafı "ilk arama boşsa `history_search` ile tüm geçmişte ara" geri düşüşü yapılmaz; `history_search` yalnız masaüstü onaylayıcıdır. (c) "Hafızaya gerek var mı" kapısı 5a'daki basit sorgu/bağlam kapısıdır; yönlendirici model kapısı 5b'de yok.
7. **Model artefaktı ölçümle seçilir:** FP32 `onnx/model.onnx` ile resmi INT8 varyantı Görev 1'de kalite/CPU gereksinimiyle karşılaştırılır; Ayarlar'da gösterilen indirme boyutu seçilen artefakt tablosundan okunur.

## Gömme Çalışma Zamanı Kararı (kanıtlı)

Kanıt 2026-12-05'te `cargo info`, crate kaynak dosyaları (`ort-sys` `build/`, `fastembed` `Cargo.toml`/`src`) ve model sağlayıcısının API/başlık yanıtlarıyla toplandı. Hiçbir bağımlılık bu repoya eklenmedi; `cargo info` yalnız kullanıcı cargo önbelleğine indirdi.

| Bulgu | Kanıt |
| --- | --- |
| `fastembed 7.8.0` Apache-2.0, MSRV 1.88; `MultilingualE5Small` birinci sınıf model (384 boyut, `onnx/model.onnx`, ortalama havuzlama) | `cargo info fastembed`; `src/models/text_embedding.rs`, `src/text_embedding/impl.rs` |
| `ort =2.0.0-rc.15` (sürüm adayı, kararlı değil) MIT OR Apache-2.0, MSRV 1.92; `fastembed` buna `=` ile sabit | `cargo info ort`; `fastembed/Cargo.toml` |
| `fastembed` varsayılanı `ort-download-binaries-native-tls` + `hf-hub-native-tls` + `image-models` + `onig`. `default-features=false` ile `onnx`, `ort-download-binaries-*` veya `ort-load-dynamic` ayrı seçilir; `try_new_from_user_defined` model/tokenizer baytlarını dışarıdan alır, yani indirme bizim kodumuzda (hash'li) yapılabilir | `cargo info fastembed` özellik listesi; `text_embedding/impl.rs:92` |
| **Yapı sırasında indirme VAR:** `ort-sys` `build.rs` önceden derlenmiş ONNX Runtime'ı `https://cdn.pyke.io/0/pyke:ort-rs/ms@1.31.0/<hedef>+<özellikler>.tar.lzma2` adresinden (üçüncü taraf CDN) indirir; crate içindeki `build/download/dist.tsv` her arşiv için SHA-256 taşır ve `build/main.rs` doğrulamazsa derlemeyi durdurur; önbellek kullanıcı cache dizinindeki `dfbin/<hedef>/<hash>` altındadır. Çevrimdışı/özel yol: `ORT_LIB_LOCATION`/`ORT_LIB_PATH`, `ORT_SKIP_DOWNLOAD`/`CARGO_NET_OFFLINE` | `ort-sys/build/main.rs:120-160`, `build/vars.rs`, `dist.tsv` |
| Windows MSVC: `x86_64-pc-windows-msvc` desteklenir, statik bağlanır (`rustc-link-lib=static=onnxruntime`); ANCAK `dist.tsv`'de bu hedef için yalnız `directml`, `webgpu`, `openvino`, `nvrtx,directml`, `cuda13,...` varyantları var, **yalnız-CPU varyantı yok**; özelliksiz istekte `resolve_dist` ilk adayı (directml) seçer. DirectML varyantının yürütülebilir dosyayı ek bir DLL'e bağımlı kılıp kılmadığı kaynak okumayla **doğrulanamadı** (`copy-dylibs` varsayılan açık: yanına .dll kopyalar) | `build/download/resolve.rs:115-130`, `dist.tsv` satır 11-15, `main.rs:177-183`, `dynamic_link.rs` |
| İkili boyutu: indirilen arşiv `x86_64-pc-windows-msvc+directml` = 32.457.673 bayt (sıkıştırılmış); açılmış statik kitaplığın yürütülebilire etkisi **ölçülmedi** | `curl -I` Content-Length |
| Model: `intfloat/multilingual-e5-small`, MIT, `BertModel`, 384 boyut, 512 token; revizyon `614241f622f53c4eeff9890bdc4f31cfecc418b3`; `onnx/model.onnx` = 470.268.510 bayt, SHA-256 `ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665` (LFS `X-Linked-ETag`); `onnx/tokenizer.json` = 17.082.730 bayt, SHA-256 `0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39`; küçük dosyalar: `onnx/config.json` (653 B) `bbb7c133…a6b6`, `onnx/special_tokens_map.json` (167 B) `d05497f1…07a7`, `onnx/tokenizer_config.json` (443 B) `a1d6bc87…5b` (tam değerler Görev 1'de yeniden doğrulanıp kaynağa yazılır). **Toplam indirme 487.352.503 bayt ≈ 464,8 MiB.** Alternatif ağırlık `model.safetensors` = 470.641.600 bayt (aynı revizyon) | HF `api/models/.../tree/<rev>`, `resolve/<rev>/...` başlıkları |
| Aynı revizyondaki diğer varyantlar: `onnx/model_qint8_avx512_vnni.onnx` = 118.346.824 B, SHA-256 `dd476dd0c2514e9b9be83aeb3853fac0763e0bdf4a71645407587d77c48a2d88` (adı AVX512-VNNI hedefler; her CPU'da çalışacağı/hızlı olacağı **varsayılmaz**, doğrulanmadı); `onnx/model_O4.onnx` = 235.052.531 B, SHA-256 `4654c156f3e4171abc9c716cdb771bf9116455d15ac1aab364aeeede0e3205b0` (O4 = GPU odaklı optimizasyon; **CPU varsayılanı değil**); `model.safetensors` SHA-256 `1a55775f53449dac10a2bcbc312469fac40b96d53198c407081a831f81c98477`. Başka resmi INT8 varyantı bu revizyonda YOK. INT8 seçilirse toplam indirme 135.430.817 B ≈ 129,2 MiB | HF `tree/<rev>` + `X-Linked-ETag` başlıkları |
| Yedek yol `candle-core/-nn/-transformers 0.11.1` MIT OR Apache-2.0 (saf Rust, yapı sırasında indirme yok, DLL yok); model `BertModel` mimarisi olduğundan `candle-transformers` BERT ile yüklenir; `tokenizers` aynı `tokenizer.json`'u okur; ortalama havuzlama + L2 normalize + `query: `/`passage: ` önekleri elle yazılır; CPU'da ONNX'tan yavaş olması beklenir (**ölçülmedi**) | `cargo info candle-*`, `config.json` |
| Resmi Microsoft ikilisi: `https://api.github.com/repos/microsoft/onnxruntime/releases` sorgusu 404 döndü; resmi Microsoft `onnxruntime.dll` yüklemeli (`ort-load-dynamic`) yolunun sürüm/hash'i **doğrulanamadı** | curl çıktısı |

**Karar kuralı (ölçümle, sonuç önceden verilmez):** Çalışma zamanı ve model artefaktı Görev 1'in ölçümüyle seçilir.

- **ORT/`fastembed` birincil adaydır ve YALNIZ şunların hepsi geçerse seçilir:** (a) yürütülebilir ek DLL olmadan ve DLL aramadan (temiz PATH) başlıyor; (b) çevrimdışı yapı tekrarlanabilir: `ORT_LIB_LOCATION`/`ORT_SKIP_DOWNLOAD` yolu belgelenmiş ve denenmiş, önbellekteki `dfbin/<hedef>/<hash>` arşivi hash'iyle sabitlenmiş (CDN'e canlı bağımlılık yok); (c) kaynak ölçütleri: yürütülebilir boyut artışı ≤ 60 MiB, model yükleme ≤ 15 sn, yerleşik bellek ≤ 1,2 GiB, tek sorgu medyanı ≤ 60 ms, 16 parçalık toplu ≤ 1,5 sn (ölçülen donanım türüyle, kişisel bilgi olmadan); (d) yeni lisans uyuşmazlığı yok (MIT/Apache/BSD/ISC/Zlib/Unicode dışı = engel). Bu yapılandırma `default-features=false` ile `onnx` + `ort-download-binaries-native-tls` + `fancy-regex`, `hf-hub` KAPALI.
- **Aksi halde `candle` + `tokenizers` seçilir** (aynı `Embedder` trait'i, tek dosya; `model.safetensors` FP32; INT8 yok). Candle, ONNX ile aynı 5 sentetik cümlede kosinüs ≥ 0,99 vermelidir.
- **Artefakt:** FP32 varsayılandır. INT8 yalnız (i) Türkçe kalite kapısını geçer, (ii) FP32'ye kosinüs ≥ 0,98 ve aynı ilk sonuç, (iii) çalışma zamanında CPU özelliği (`avx512vnni`) algılanır ve ölçülen gecikme FP32'den iyi ise sunulur; CPU desteklemiyorsa INT8 teklif edilmez. `model_O4` CPU varsayılanı olamaz (ölçülür, seçilemez). Seçilen artefaktların commit + tam SHA-256 + boyut değerleri kaynaktaki tek tabloya (`model_store::ARTIFACTS`) yazılır.
- **Türkçe anlamsal kalite kapısı (gerçek model, Görev 1):** ≥ 24 sentetik Türkçe sorgu/parça çifti; 8'i ilgisiz olumsuz, 8'i yakın-yanlış (benzer sözcük/zıt anlam). Geçiş: olumlu ilk-3 isabet ≥ %85 ve olumlu ortalama kosinüs − olumsuz ortalama kosinüs ≥ 0,10. Rapor, vektör adaylarını eleyen `min_cosine` tabanını (olumsuzların üst yüzdeliğine göre) önerir; kapı geçilmezse anlamsal arama sunulmaz ve plan koordinatöre döner.

Hangisi seçilirse seçilsin: yeni bağımlılıklar yalnız `semantic` Cargo özelliği arkasındadır (`ultron-core` özelliği, `ultrond` varsayılan açık); özellik kapalı derleme saf FTS5'tir. Testler `FakeEmbedder` (içerik hash'inden deterministik 384 boyutlu vektör) kullanır, gerçek model/ort gerektirmez.

## Mevcut Koddan Başlangıç Noktaları

Aşağıdaki semboller HEAD c63f565'te doğrulandı.

| Doğrulanan dosya / sembol | Planın bağlanacağı gerçek sınır |
| --- | --- |
| `crates/ultron-core/src/db/migrations.rs`: `MIGRATIONS` (14 giriş; v14 = `memory_items`, `memory_receipts`, `memory_item_receipts`, `memory_suggestions`, `memory_jobs`, `memory_operations`, `memory_changes`, `memory_fts`, `approval_shadow_scores`) | Yeni sürümler listenin sonuna eklenir. `memory_items.memory_type` CHECK kümesi `user/project/home/tool/person/rule/decision` olduğundan günlük defter `memory_items`'a GİREMEZ (tablo yeniden kurulmadan genişletilemez); bu, defterin ayrı tabloda olma gerekçesidir. `memory_changes.kind` CHECK de sabittir: yeni tür eklenmez, durum yoklanır. |
| `crates/ultron-core/src/db/memory.rs`: `Db::{memory_upsert_item, memory_deactivate_item, memory_rebuild_index, memory_search, memory_search_any, search_impl}`, `SEARCH_RESPONSE_BYTES` | BM25 yolu ve kitle SQL süzgeci burada; vektör aramasının aynı süzgeci yeniden kullanması gerekir (Görev 7/12). |
| `db/memory_read.rs`: `Db::{memory_known_inventory, memory_changes_head, memory_pending_new_suggestion_ids}` | Okuma yardımcıları; gelen kutusu listesi buraya eklenir (Görev 9). |
| `memory/search.rs`: `fold_text`, `fts_query`, `fts_query_any`, `distinctive_tokens` | Türkçe katlama; sorgu ve parça metni aynı katlamayı kullanır. |
| `memory/retrieval.rs`: `retrieve`, `retrieve_with`, `retrieve_engine`, `retrieve_for_session`, `InjectionLedger`, `EngineMemoryContext`, `default_audience() = Engine` | İstem getirme hattı; hibrit sıralama ve varlık ipucu bu bütçe/çit hattının içine girer. |
| `memory/contracts.rs`: `Audience::admits`, `MemorySearchHit { item, snippet }`, `MAX_*` sabitleri, `FRAME_BUDGET_BYTES`, `MemoryType::Home` | Kitle kuralı değişmez; `MemorySearchHit`'e yalnız geriye uyumlu `via` alanı eklenebilir (`Eq` türetildiği için `f32` skor konmaz). |
| `memory/vault.rs`: `Vault::{open, create_note, update_note, delete_to_trash, restore_from_trash, sweep_temps}`, `NOTE_DIRS` (daily yok), `ALLOWED_TOPS` (özel; `daily/` 5b notu), `TEMP_SUFFIX`, Windows reparse/final-path yardımcıları | Yeni ekleme/dosya ilkelleri buraya (Görev 6). |
| `memory/reconcile.rs`: `Vault::scan`, `ScanLimits`, `Delta` (NOTE_DIRS gezer) | `daily/` taranmaz; `inbox/attachments/` ikili dosyaları taramadan hariç tutulur (Görev 6). |
| `memory/background.rs`: `MemoryBackground::{enqueue, start}`, `DigestProcessor`, `MemoryWorkerHandle::shutdown` ; `session.rs`: `finish_turn_summary` (satır ~212), `start_memory_worker`, `resume_quota_step` (~430), `frozen_project` (~122-353) | Tur sonu özet/aday hattı; defter girişi bu noktaya takılır (Görev 13). Kota devamında proje dondurma boşluğu `resume_quota_step`'te (Görev 4). |
| `crates/ultron-core/src/events.rs`: `EngineEvent::{Usage{input_tokens,output_tokens,cached_tokens}, TurnCompleted}`; `workstate.rs`: `WorkState{goal,done,...,summary_engine,summary_status}`; `summarizer.rs`: `Summarizer`, `SummaryPatch`, `AutoSummarizer`; `server.rs`: `select_summarizer` | Defter alanlarının (motor, kota/token, özet) gerçek kaynakları. "Kota tüketimi" = tur içi `Usage` olaylarının token toplamıdır; yüzde uydurulmaz. |
| `crates/ultron-core/src/text_guard.rs`: `has_secret`, `mask_for_storage`, `sanitize_untrusted`, `normalize`; `import::mask_secrets` | Sır koruması ve çit; envanter formu sır görünümlü değeri maskelemez, REDDEDER. |
| `import/{mod,claude_history,secrets,safe_fs}.rs`: `import_claude_history`, `ImportState`, `ImportReport`, `MAX_LINE_BYTES`; `db/mod.rs`: `Db::{append_event, insert_event, search_messages, imported_chat_ids, delete_imported_chats}`, `IMPORTED_CHAT_PREDICATE` (`claude-%`), `fts_match_expr`; tablolar `events`, `messages_fts`, `import_state` | ChatGPT içe aktarma aynı olay/FTS hattını, `chatgpt-` önekli sohbet kimliğini ve deterministik olay kimliklerini kullanır (Görev 11). |
| `crates/ultrond/src/server.rs`: `require_approver`, `reject_remote_path`, `reject_vault_file`, `ConnectionAuth`, `Request::ImportClaudeHistory` kolu (`import_lock`, `spawn_blocking`), `Request::HistorySearch` | Yeni isteklerin yetki/kilit modeli; ortak giriş Görev 19'dadır. |
| `crates/ultrond/src/{memory_service,memory_contracts}.rs`: `MemoryService`, `MemoryApplication`, `update_fingerprint`, `capture_fingerprint`, `recover_on_startup`, `rebuild_index` | Tek kasa yazıcısı; envanter ve ek yakalama bu servisin parçasıdır (Görev 15, 18). |
| `crates/ultron-core/src/policy/rules.rs`: `protect_vault_root`, `vault_shell_verdict`, `VaultVerdict`, `path_is_vault_or_related` | Kasa koruması; sondaki nokta kararı (Görev 3) ve staging dizini koruması (Görev 19). |
| `crates/ultrond/src/telegram/client.rs`: test `timeout_connection_refused_and_uncertain_delivery` (`MockServer::start(..., Duration::from_millis(150))`, istemci zaman aşımı 50 ms) | Yük altında kararsızlaşan zamanlama testi (Görev 2). |
| `crates/ultron-core/src/config.rs`: `Config`, `MemoryConfig` (`deny_unknown_fields`), `Config::load`; `paths.rs`: `Paths::{resolve, from_root, ensure}` | Yeni `[semantic]`/`[ledger]` bölümleri ve `models` dizini. |
| `apps/desktop/src/screens/Today.tsx` (`Today`, `summaryLine`, `TodayApprovals`, `AwayTurns`, `QuotaStrip`), `features/memory/QuickCapture.tsx` (`isShortcut` = uygulama içi Ctrl+Shift+N, `MAX_CAPTURE_BYTES`, `useQuickCapture`), `features/memory/{SuggestionList,MemoryBoard}.tsx`, `screens/Settings.tsx`, `features/sidebar/SidebarSearch.tsx` (tek `historySearch` tüketicisi), `state/router.ts` (`Route`: today/chat/memory/settings), `lib/bridge.ts` | Mevcut ekranlar ve köprü; Bugün'ün uyarlanacağı gerçek bileşenler. |
| `apps/desktop/src-tauri/`: `tauri.conf.json` (tek pencere `main`, sıkı CSP), `capabilities/default.json` (yalnız `allow-*` bridge komutları + `core:*` pencere), `permissions/autogenerated/*.toml`, `src/{lib,commands,bridge}.rs` (`run`, `invoke_handler`) | Genel kısayol, ikinci pencere ve yeni komutlar; fs/shell/http/dialog eklentisi webview'e verilmez (masaüstü AGENTS). |

## Davranış ve Sözleşme Kararları

### Anlamsal arama

- **Parçalama:** Not gövdesi Markdown başlıklarına göre bölüm düzeyinde parçalanır (`memory::chunking`); bölüm 2.000 karakteri aşarsa paragraf sınırında bölünür; not başına en çok 64 parça. Parça metni = maskelenmiş başlık yolu + bölüm gövdesi; `chunk_hash` = SHA-256(maskelenmiş parça). Gömme metni e5 kuralına göre `passage: ` ile, sorgu `query: ` ile öneklenir (öneklerin tek yeri `Embedder` sarmalayıcısı).
- **Depolama:** `memory_embeddings(item_id, chunk_idx, revision, chunk_hash, model_id, model_version, dim, vec BLOB[f32 little-endian], created_at)`, PK `(item_id, chunk_idx, model_id)`; `item_id` FK `memory_items` ON DELETE CASCADE. Tamamen yeniden üretilebilir. **Açık davranış:** mevcut `memory_rebuild_index` `DELETE FROM memory_items` yaptığından vektörler (FK CASCADE) ve varlık satırları silinir; rebuild sonrası gömme kuyruğu TÜM aktif notları yeniden kuyruğa alır (Görev 12) ve anlamsal durum bitene kadar `indexing` olur, o sürede arama FTS5'e düşer (sessiz eksik sonuç yok). Vektörleri `chunk_hash` ile korumak bilinçli olarak YAPILMAZ. Ayrı `SemanticReindex` yalnız vektörleri yeniler. Önce/sonra regresyon testi Görev 7 ve 12'dedir. Model kimliği/sürümü/boyut uyuşmazsa vektör arama dışı sayılır ve yeniden kuyruğa girer. Vektör metin içermez; sonuç snippet'i, güncel `memory_items.body` yeniden parçalanarak üretilir ve `chunk_hash` uyuşmazsa isabet düşer (bayat vektör içerik sızdıramaz).
- **Arama:** Kitle/proje/visibility/durum süzgeci vektör satırlarına SQL'de uygulanır (BM25 yolundaki aynı SQL parçası ortaklaştırılır; çift kopya yok), sonra süzülmüş küme üzerinde kaba kuvvet kosinüs (vektörler birim normalize; nokta çarpımı). **Ölçek sınırı:** en çok 50.000 aktif vektör (≈ 73 MiB ham); aşılırsa anlamsal arama durumu `limit_asildi` olur ve FTS5'e düşer (sessiz yavaşlama yok). Her liste en çok 50 aday verir; vektör adayları `min_cosine` tabanının (Görev 1 ölçümü) altındaysa elenir (ilgisiz notlara zorla en yakın komşu dönmez); **RRF** `skor = Σ 1/(60 + sıra)` BM25 ve vektör listeleri üzerinde; eşitlikte `updated_at` azalan, sonra `id`. Aynı nottan birden çok parça isabet ederse not başına en iyi parça tutulur. Kitle süzgeci RRF'den önce olduğundan gizli kayıt ne sırayı ne sayımı etkiler.
- **Sözleşmeler:** `memory_search` (IPC ve motor aracı) ve `retrieve*` imzaları/çıktı biçimi korunur; araç metni değişmez. `MemorySearchHit`'e `via: Option<SearchVia>` (`lexical|semantic|both`, `#[serde(default, skip_serializing_if = "Option::is_none")]`) eklenir; eski istemciler etkilenmez. Durum ayrı `SemanticStatus` isteğindedir: `off | downloading{bytes,total} | verifying | ready | failed{code} | limit_asildi`. **Motor istem yolunda** hibrit yalnız model zaten bellekteyse ve gömme 150 ms bütçeyle bitiyorsa kullanılır; yükleme/indirme asla tur yolunda tetiklenmez, aksi halde FTS5.
- **İndirme:** Tek bağlantı, `Range` ile sürdürme, `*.part` + son hash doğrulaması + atomik yeniden adlandırma; sunucunun bildirdiği toplam boyut sabit boyutla eşleşmezse reddedilir; boş disk ≥ 1,2 × toplam boyut kontrolü; iptal `.part`'ı korur (sürdürülebilir) veya kullanıcı isterse siler; SHA-256 uyuşmazlığında dosya silinir, durum `failed{hash}`. URL revizyon sabitidir (`resolve/<commit>/...`), yönlendirmelerde yalnız `https` ve izinli sunucu adları; özgün host dışına kimlik bilgisi/çerez gönderilmez (hiç gönderilmez).
- **Gömme işleme:** Tek işçi iş parçacığı, 2 ORT iş parçacığı, 16'lık toplu; indeksleme yalnız tur çalışmıyorken ve kuyruk sınırlıyken (`semantic_queue_limit`) ilerler; duraklat/sürdür; 10 dk boşta bellekten bırakma. Model yüklenemezse/çökerse (Rust `catch_unwind` + hata kodu) daemon sürer, durum `failed`. Yerel (`ort`) yerel-kod çökmesi süreci düşürebilir: kabul edilen kalıntı risk, rapora yazılır.
- **Sohbet geçmişi (ayrı görev):** `history_embeddings(event_id PK, chat_id, text_hash, model_id, model_version, dim, vec)`; yalnız kullanıcı/asistan metni 20–2.000 karakter arası ve en yeni 100.000 mesaj; sınırlı arka plan doldurma (64'lük gruplar, boşta ve duraklatılabilir). `history_search` yalnız masaüstü onaylayıcı içindir; isteğe `mode` (`auto|lexical`, varsayılan `auto` = hazırsa hibrit) eklenir. İçe aktarılan sohbetler de dahildir (zaten maskelidir).

### Günlük iş defteri

- **Dosya:** `daily/YYYY-MM-DD.md` (yerel saat günü; saklama UTC, gösterim Europe/Istanbul). İlk yazımda create-new + başlık: YAML ön madde `schema_version: 1, type: ledger, date, visibility: private, remote_allowed: false, generated_by: ultron` ve "Bu dosya Ultron tarafından otomatik yazılır" satırı. `daily/` tarama (`NOTE_DIRS`) ve `memory_items`/FTS/embedding dışındadır; motorlar kasaya zaten politika ile erişemez; ayrıca `retrieve*` yalnız `memory_items` okur, yani "istemden varsayılan hariç" yapı gereğidir ve bunu bozacak bir bayrak EKLENMEZ.
- **Satır biçimi** (tek satır, ≤ 400 karakter): `- 14:32 | proje: <ad|(projesiz)> | klasör: <projeye göreli|(proje dışı)> | motor: <id> | <özet> | kota: <N> token <!-- ult:<tur-anahtarı> -->`. Mutlak kullanıcı yolu asla yazılmaz (cwd proje yolunun altındaysa göreli, değilse "(proje dışı)"). Özet ≤ 160 karakter, maskelenmiş, tek satır, kontrol/çit karakteri temizlenmiş; kaynağı modelse satırda `[ajan, doğrulanmadı]` etiketi; model yoksa deterministik özet = kullanıcının tur hedefinin ilk cümlesi `[kullanıcı isteği]` etiketiyle ya da `özet: yok`. `kota` = tur içindeki `Usage` toplamı; veri yoksa `kota: bilinmiyor` (uydurma yok).
- **Yazım hattı (tek yazıcı):** Tur tamamlanınca çekirdek, DB'ye `daily_ledger_entries` satırını (UNIQUE `(chat_id, logical_turn_id)`; INSERT OR IGNORE; maskeli alanlar; durum `waiting_summary`) senkron ekler ve çıkar; tur hiçbir şey beklemez. Özet işi (mevcut `DigestProcessor`) bitince/başarısız olunca/10 dk zaman aşımında satır `ready` olur. Daemon `LedgerWriter` görevi (tek örnek) `ready` satırları sırayla dosyaya ekler: önce günün dosyasını güvenli açar (Vault ilkelleri: reparse güvenli), yarım kuyruk (son bayt `\n` değil) varsa son `\n`'e kadar keser, bugünkü dosyada `ult:<anahtar>` imzası varsa yeniden eklemez (idempotent), satırı tek `write_all` + `sync_all` ile ekler, sonra satırı `written` yapar. Yeniden başlatmada `ready` satırlar aynı yolla tamamlanır. Günlük dosya üst sınırı 2 MiB/2.000 satır; aşılırsa yazım durur, DB satırı korunur, durum görünür (sessiz kayıp yok).
- **Gün sonu özeti (VARSAYILAN KAPALI):** `[ledger] day_summary=false`; açma izni Ayarlar'dadır (karar 5, metin birebir). İzin kapalıyken özetleyiciye ve yedeğine HİÇ çağrı yapılmaz. Açıkken: yerel gün dönünce (ve "şimdi özetle" isteğiyle) arka plan işi, günün defter satırlarını (güvenilmeyen veri çiti içinde, `sanitize_untrusted`) `select_summarizer` motoruna verir; motor yoksa atlanır ve durum görünür. Çıktı tek paragraf ≤ 600 karakter, maskeli, başlık/çit karakterleri temizli. **Idempotent yazım:** `daily_summaries` durum makinesi `pending → generating → generated → written` (+ `failed`, `disabled`); model sonucu (maskeli paragraf) dosyaya yazılmadan ÖNCE DB'de kalıcılaşır. Bölüm tek `write_all` ile `<!-- ult:summary-begin:<gün> -->` … `<!-- ult:summary-end:<gün> -->` sınırlarıyla eklenir ve başlığı `## Gün sonu özeti (otomatik, ajan üretimi, doğrulanmadı)` olur. Çökme noktaları: (1) başlık yazıldı/paragraf yazılmadı → açılışta bitiş işareti olmayan yarım bölüm kesilir ve DB'deki paragraftan yeniden yazılır; (2) dosya tamam/DB `written` değil → bitiş işareti görülür, yalnız DB düzeltilir; (3) model sonucu kalıcılaşmış (`generated`) → ikinci model çağrısı yok. İkinci bölüm veya ikinci çağrı hiçbir yeniden başlatmada oluşmaz; yalnız sonuç hiç kalıcılaşmadan çökülmüşse (`generating`) sınırlı (≤ 3) yeniden deneme olur. Kota harcar; bu bir kullanıcı kararıdır (bkz. Açık sorular).
- **Yeniden üretilebilirlik:** Dosya doğruluk kaynağıdır; `daily_ledger_entries` tablosu boşsa daemon `daily/` dosyalarını `ult:` imzalarından ayrıştırıp ısı haritası için yeniden kurar (bozuk satırlar atlanır, sayılır).

### Ev envanteri ve varlık/yetenek indeksi

- **Şablon:** `home/` altında `type: home` notu. `facts` anahtarları sabit ASCII: `model, cpu, ram, os, ip, mac, servisler, durum, erisim, ne_ise_yarar` (değerler kısa dize/dize listesi; ip/mac isteğe bağlı). `durum` ∈ `aktif|bosta|arizali|satildi`. Gövde serbest metin. Şablon yalnız olgu içindir: parola, anahtar, token alanı YOKTUR; her değer `has_secret`/`mask_for_storage` kontrolünden geçer ve sır görünümlü değer **maskelenmez, form reddedilir** ("gizli bilgi gibi görünüyor, kaydedilmedi"). Varsayılan `visibility=private`, `remote_allowed=false`; "motorlarla paylaş" açıkça açılırsa `visibility=shared, remote_allowed=true` (yalnız `ip`/`mac`/`erisim` alanları paylaşılan sürümde bulunmaz; bunlar indeks ipucuna ve motor görünümüne HİÇ girmez).
- **Form:** Masaüstü formu mevcut hafıza servisi üzerinden `HomeDeviceUpsert` ile not oluşturur/günceller (açık kullanıcı eylemi = `user_authored` makbuz, `expected_revision` CAS, `request_id` idempotent). Sohbet metninden otomatik cihaz notu yazılmaz (öneri hattı 5a'daki gibidir). Silme = Ultron çöpü.
- **Varlık/yetenek indeksi:** `memory_entities(item_id, kind[device|tool|person], name, capabilities_json, status, updated_at)` `home/tools/people` notlarının `ne_ise_yarar`, `aliases`, `durum` alanlarından yeniden üretilir (aynı transaction'da upsert/deactivate/trash/restore izler). İpucu üretimi: sorgu belirteçleri (katlanmış) yetenek ifadeleriyle eşleşir ve `durum ∈ {bosta, aktif}` ise tek satır (≤ 160 karakter, ör. "Evde boşta duran bir cihaz var: <ad> (home/<id>)") bellek bloğuna eklenir; **yalnız o kitleye kabul edilen notlar** (`Audience::admits`, süzgeç önce); en çok 1 satır; bütçeyi tüketir; aynı `(id, revision)` native resume'da yinelenmez. Proaktif hatırlatma budur: motor ipucunu görür ve kullanıcıya kendisi söyleyebilir; arayüzde istenmeyen bildirim yoktur, yalnız envanter ekranındaki "ihtiyacını yaz" kutusu aynı indeksi masaüstü kitlesiyle sorgular. Varsayılan private notlar motor ipucuna girmez; bu bilinçli bir sonuçtur ve UI'da açıklanır.

### Bugün ekranı

Mevcut `Today` bileşenleri (onay gelen kutusu, "Sen yokken", kota şeridi) korunur; eklenenler: **Bugün biten işler** (defter satırları, ajan etiketli), **Gün sonu özeti** (varsa; "ajan üretimi, doğrulanmadı"), **Bekleyen öneriler** (sayı + hızlı kabul/ret; yalnız yeni-not adayı hızlı kabul edilir, düzenleme adayları Hafıza ekranına gider), **Gelen kutusu kartları** (son 5 `inbox/` kartı), **Zaman/proje ısı haritası** (son 28 gün, en çok 12 proje + "diğer", CSS ızgara + erişilebilir tablo eşdeğeri, grafik kütüphanesi yok). Boş durumlar gerçek ("henüz kayıt yok"); sahte örnek veri yalnız testlerde. Masaüstü ve 390 px dar yerleşim, `prefers-reduced-motion`, Türkçe.

### ChatGPT dışa aktarma

Kullanıcı Ayarlar'da dosyayı **yerel iletişim kutusuyla seçer** (webview yol vermez); Tauri Rust tarafı yolu doğrudan daemon'a `ImportChatgpt{path}` (yalnız onaylayıcı) ile iletir. Kabul: `conversations.json`, `conversations-NNN.json` veya resmi `.zip` (içindeki bu adlı girdiler; başka girdi okunmaz, diske çıkarılmaz). **Sınırlar:** girdi ≤ 1 GiB; **zip için ayrı bütçeler:** girdi sayısı ≤ 10.000, merkezî dizin boyutu ≤ 8 MiB, ad uzunluğu ≤ 256, bildirilen açılmış toplam ≤ 1 GiB (okuma ÖNCESİ kontrol) VE okuma sırasında gerçek bayt sayacı ≤ 1 GiB (başlık değerine güvenilmez), sıkıştırma oranı ≤ 100:1; tek konuşma öğesi ≤ 32 MiB, JSON iç içelik ≤ 64, en çok 20.000 konuşma, konuşma başına ≤ 10.000 düğüm, mesaj metni ≤ 128 KiB (fazlası kesilir ve sayılır). **Akış:** üst düzey dizi elle ayrıştırılan sınır tarayıcısıyla (derinlik/dize/kaçış izleme) öğe öğe okunur; her öğe `serde_json` ile ayrı ayrıştırılır (tüm dosya belleğe alınmaz); geçersiz UTF-8 öğe başına `from_utf8_lossy` ile onarılır ve sayılır; ayrıştırılamayan/derin/büyük öğe atlanır ve sayılır, içe aktarma çökmez. **Eşleme:** yalnız `user`/`assistant` rolleri ve gizli olmayan düğümler; `current_node`'dan köke giden dal doğrusallaştırılır (ziyaret edilmiş düğüm kümesi, adım sınırı ≤ düğüm sayısı; eksik `parent`, eksik/olmayan `current_node`, döngü ve düğüm anahtarı ile `id` uyuşmazlığı = konuşma `bozuk_graf` sayılıp atlanır); yalnız metin parçaları (`text`, `code`); görsel/araç parçaları atlanır ve sayılır. **Kimlikler/idempotans:** sohbet `chatgpt-<temizlenmiş konuşma kimliği>`, olay `imp-chatgpt-<hash(konuşma, düğüm)>`; yeniden içe aktarma yeni düğümleri sona ekler, var olanı tekrarlamaz, dal ayrışması varsa o konuşma "ayrıştı" olarak atlanır (yeniden yazma yok). Her mesaj `mask_secrets`'tan geçer. İçe aktarma kaynağı `chat_imports(source_hash, importer, imported_at, files, chats, messages, skipped, masked)` makbuz satırıdır. Salt okunur: `chatgpt-` sohbetlerine `Send` reddedilir (Görev 19). Otomatik hafıza notu/öneri üretilmez. Sentetik fixture yalnız.

### Yakalama genişletmesi

- **Genel kısayol:** Rust tarafında `tauri-plugin-global-shortcut` ile kaydedilir; webview'e `global-shortcut:*` izni VERİLMEZ. Ayar `desktop-settings.json` (kök dizin, atomik yazım; daemon config'i değil) içindedir: `{enabled, accelerator}`. Varsayılan: **kapalı**; önerilen değer `Ctrl+Shift+F9` (Açık sorular). Doğrulama: en az bir `Ctrl`/`Alt`/`Win` değiştirici, bir tuş; `Ctrl+Alt+<harf/rakam>` ve Win tek başına reddedilir (Türkçe Q klavyede `Ctrl+Alt` = AltGr; `Ctrl+Alt+Q` "@" yazar); bilinen sistem kısayolları reddedilir. Kayıt başarısızlığı (meşgul/geçersiz) **görünür durum** olarak Ayarlar'da gösterilir, uygulama çökmez, uygulama içi `Ctrl+Shift+N` (5a) çalışmaya devam eder. Kısayol yalnız uygulama çalışırken geçerlidir (sistem tepsisi yok; kısıt arayüzde yazılı).
- **Yakalama penceresi:** ikinci Tauri penceresi (`capture`; küçük, `always_on_top`, görev çubuğunda yok, tek örnek, Escape kapatır, odak geri verilir). Kendi capability dosyası (`capture.json`, yalnız `capture` penceresi) vardır ve YALNIZ şu yedi komutu içerir: `memory_capture` (metin/link), `capture_pick_file` (Rust'ta yerel seçici), `capture_attachment` (belirteçle), `stage_pasted_image`, `capture_screenshot`, `capture_take_drop_tokens` (sürükle-bırak belirteçlerini dönüş değeriyle teslim eder), `capture_close` (pencereyi gizler, odağı geri verir; `core:window:allow-close/hide` VERİLMEZ). Ana pencere izin kümesi (`default.json`) capture penceresine verilmez. **`memory_capture` ana pencerede de `default.json`'da KALIR** (5a uygulama içi QuickCapture çalışmaya devam eder); yalnız capture'a özgü altı komut (`capture_pick_file`, `capture_attachment`, `stage_pasted_image`, `capture_screenshot`, `capture_take_drop_tokens`, `capture_close`) `default.json`'da YOKTUR ve yalnız capture penceresine açıktır. Belirteçler komut dönüş değeriyle taşınır (aşağıda). Gerçek `capture` etiketli pencere üzerinden test: yedi komut çalışır, yalnız-ana-pencere komutları (`resolve_approval`, `memory_update`, `import_*` vb.) reddedilir (Görev 20.3).
- **Dosya yakalama:** seçici (Rust tarafında yerel iletişim kutusu) veya sürükle-bırak. Sürüklenen yollar webview'e DEĞİL Rust tarafı olay işleyicisine gelir; Rust tek kullanımlık, 60 sn ömürlü **belirteç** üretir, webview yalnız belirteci geri verir (webview keyfi yol veremez). Daemon `MemoryCaptureFile{request_id, path}` (yalnız onaylayıcı) ile dosyayı doğrular: normal dosya (reparse/UNC/aygıt yok), uzantı izinli listede (`png jpg jpeg webp gif pdf txt md csv`), **sihirli bayt uzantıyla uyuşur**, boyut ≤ 20 MiB (config), metin türlerinde ≤ 1 MiB ve `has_secret` taraması (sır görünümlüyse REDDEDİLİR; ikili dosyalar taranamaz ve arayüz bunu açıkça yazar). Hedef: `inbox/attachments/<sha256>.<uzantı>` (create-new, temp+atomik yeniden adlandırma; ad hash'ten türer, kullanıcı adı yalnız temizlenmiş görünen ad olarak karta yazılır), önce maskeli **meta anlık görüntüsü** `receipts/sources/<id>.md` (ad, tür, boyut, ikili SHA-256, zaman; içerik yok) yazılır, sonra `inbox/` altında özel `user` kartı + `File` makbuzu (`locator` = o anlık görüntü, `content_hash` = anlık görüntü hash'i; kartın `facts.attachment_sha256`/`attachment_path` alanları ikiliye bağlar). Okuma/yenileme/açılışta ikilinin SHA-256'sı yeniden hesaplanıp `facts.attachment_sha256` ile karşılaştırılır; uyuşmazlık veya eksik ikili = kart `MemoryProblems` altında "ek dosya değişmiş/eksik" sorunu olur ve içerik/özet servis edilmez. İçerik FTS/embedding/prompt'a GİRMEZ (yalnız kart metni). Varsayılan `private`, `remote_allowed=false`. Dosya içeriği okunmaz, OCR yoktur.
- **Ekran görüntüsü:** yalnız açık düğme; akış: yakalama penceresi gizlenir, 250 ms beklenir, ana monitör GDI ile alınır, `png` ile kodlanır, 20 MiB'ı aşarsa hata (sessiz küçültme yok), Rust staging dizinine (`<kök>\capture-staging`, kullanıcıya özel, politika ile motorlara korumalı) yazılır ve `kind=screenshot` ile dosya yakalama hattına girer; saklama `private`, `remote_allowed=false`. Ctrl+V ile görüntü yapıştırma yalnız yakalama penceresinde ve yalnız kullanıcı tuşuyla (paste olayı) kabul edilir: baytlar `stage_pasted_image` ile Rust staging'e yazılır, belirteç döner. Otomatik pano okuma YOKTUR. Staging dosyası işlem sonunda (başarı/hata) silinir; 10 dk TTL süpürücü yarım kalanları temizler.

### 5a artıkları

Telegram testi sabit uyku/zaman aşımı yerine kontrollü senkronizasyonla deterministik yapılır; kota devamı yolu proje kapsamını kabul anında dondurur (5a `frozen_project` mekanizmasının `resume_quota_step` yolunda uygulanması); sondaki noktalı kasa adı kabukta `Ask` yerine `Deny` olur.

## DB migration planı (önerilen; mevcut v14)

| Sürüm | Görev | İçerik |
| --- | --- | --- |
| v15 | 7 | `memory_embeddings` (+ indeks `(model_id, item_id)`); yalnız vektör tablosu (model/indirme durumu dosya sistemi + bellek içindedir, DB'de değil); FK CASCADE nedeniyle `memory_rebuild_index` vektörleri siler (açık davranış) |
| v16 | 10 | `daily_ledger_entries` (`id`, `chat_id`, `logical_turn_id`, `day`, `ts`, `project`, `folder`, `engine`, `summary`, `summary_source[agent|user_request|none]`, `tokens`, `state[waiting_summary|ready|written|failed]`, `attempts`, `created_at`; UNIQUE `(chat_id, logical_turn_id)`), `daily_summaries` (`day` PK, `state[pending|generating|generated|written|failed|disabled]`, `paragraph` maskeli, `attempts`, `written_at`) |
| v17 | 11 | `chat_imports` (içe aktarma makbuzları) + `chat_import_chats(chat_id PK, import_id, conversation_id, node_count)` |
| v18 | 15 | `memory_entities` |
| v19 | 16 | `history_embeddings`, `history_backfill_state(model_id PK, last_event_rowid, paused)` |

**Şerit kuralı:** v15→v19 yazıcıları sıralıdır (7 → 10 → 11 → 15 → 16, gerçek sırayı koordinatör kaydeder); her sahip kendi sürümünü kendi görevinde ekler, sıra değişirse numara yeniden verilir, eski metin ve başka görevin migration'ı değiştirilmez. Her görev v(N-1) → v(N) yükseltme, boş DB, tekrar açma, hata rollback ve eski tabloların dokunulmazlığını sınar.

## Review Focus

1. Vektör aramasında gizli/private/projesi farklı not, bayat `chunk_hash` veya kaldırılmış not içerik, sıra veya sayı sızdırıyor mu; RRF süzgeçten sonra mı çalışıyor?
2. Model indirme: hash/boyut doğrulanmadan model yükleniyor mu; yönlendirme/host kısıtı, `.part` sürdürme, disk dolu, iptal yarışı; yüklenemeyen model daemon'u düşürüyor mu; tur yolunda indirme/yükleme tetikleniyor mu?
3. Günlük defter: aynı tur iki kez yazılıyor mu (retry/restart/çökme), yarım satır kalıyor mu, mutlak yol/sır sızıyor mu, `daily/` motor getirmesine/FTS'e girebiliyor mu, ajan metni "doğrulanmış" gibi görünüyor mu, model özeti turu bloklayabiliyor mu; gün sonu özeti izni kapalıyken uzak motora (yedek dahil) çağrı oluyor mu, restart'ta ikinci özet çağrısı/bölümü oluşuyor mu?
4. Envanter: sır görünümlü değer kasaya yazılıyor mu; ip/mac/erişim motor ipucuna sızıyor mu; ipucu kitle süzgecini atlıyor mu; ağ yoklaması var mı?
5. ChatGPT: zip bombası, derin iç içelik, dev dize, geçersiz UTF-8, yol geçişi; webview yol verebiliyor mu; yeniden içe aktarma çoğaltıyor/üzerine yazıyor mu; sır maskelemesi; `Send` reddi.
6. Yakalama: webview keyfi dosya yolu verip kasaya kopyalatabiliyor mu; belirteç tekrar/süre; uzantı-sihirli bayt uyuşmazlığı; ek ikilisi değişince/silinince kart servis ediliyor mu; sembolik bağ/UNC; staging temizliği; pano otomatik okunuyor mu; kısayol kaydı başarısızlığında çökme; capture penceresi ana pencere izinlerini alıyor mu.
7. Bugün: boş/hata durumları sahte başarı gösteriyor mu; hızlı kabul düzenleme adayını Telegram/vekil yoluyla aşıyor mu; ısı haritası tablo eşdeğeri, 390 px, reduced motion.
8. 5a değişmezleri: audience süzgeçleri, `require_approver`, politika korumaları ve Ultron çöpü yeni yollarda korunuyor mu; yeni IPC'lerde istemci yetki/sahiplik/yol seçebiliyor mu?

## Sıralama ve Paralellik

| Dalga | Görevler | Başlama kapısı / not |
| --- | --- | --- |
| A | 1 ∥ 2 ∥ 3 ∥ 4 ∥ 5 | Dosyalar ayrıdır. 5 (sözleşmeler) ve 1 (karar raporu) sonraki dalgaları açar; 2/3/4 bağımsız küçük işlerdir. |
| B | 6 ∥ 7 ∥ 8 ∥ 9 | 6: Görev 5 sonrası (vault.rs sahibi). 7: Görev 5 sonrası (v15). 8: Görev 1 kararı + 5 sonrası (8.1 model_store → kontrol noktası → 8.2 Cargo+runtime; Cargo şeridi 8 → 11 → 20). 9: Görev 5 sonrası. Dosyaları ayrıdır; yalnız 7 migration ekler. |
| C | 10 ∥ 12 ∥ 11 | 10: Görev 6, 7 sonrası (v16). 12: Görev 7, 8 sonrası. 11: 11.1 (ayrıştırıcı, Cargo/migration yok) bağımsız başlar; 11.2 (zip + Cargo + v17) Görev 8 ve 10'un birleşmesinden SONRA. |
| D | 13 ∥ 14 ∥ 15 | 13: Görev 4, 10 sonrası (`session.rs`/`background.rs` sahibi). 14: Görev 10 sonrası. 15: Görev 11 sonrası (v18; `memory_service.rs` şeridi başlar). |
| E | 16 ∥ 18 → 17 | 16: Görev 12 + sıralı migration (v19). 18: Görev 6, 15 sonrası (`memory_service.rs` şeridi: 15 → 18). 17: Görev 12, 15 sonrası (`retrieval.rs` sahibi; 12'den sonra). |
| F | 19 | Seri entegrasyon; Görev 2–18 kabulü sonrası. Ortak dosyalar (server.rs, policy/rules.rs, turn_service.rs, lib/main kayıtları) tek yazıcı. |
| G | 20 ∥ 21 | Görev 19 sonrası; Rust (`src-tauri`) ve TS köprüsü ayrı dosyalardır. |
| H | 22 ∥ 23 ∥ 24 ∥ 25 | Görev 20, 21 sonrası; her biri ayrı ekran/özellik klasörü (Shell/Sidebar yalnız 24'te, Settings/SidebarSearch yalnız 23'te, `main.tsx` yalnız 25'te). |
| I | 26 | Koordinatör: birleşik kabul, iki bağımsız inceleme, rapor. |

**Seri şeritler:** migration (7 → 10 → 11.2 → 15 → 16); **`Cargo.toml`/`Cargo.lock` (8.2 → 11.2 → 20.1 → 20.2 → 20.3)**, her biri öncekinin birleşmesini bekler; `db/memory.rs` (7 [yalnız kitle SQL yardımcısı çıkarımı] → 12 → 15); `memory_service.rs` (15 → 18); `retrieval.rs` (12 → 17); `session.rs` (4 → 13); `vault.rs`/`reconcile.rs`/`receipts.rs` yalnız Görev 6; `server.rs`/`policy/rules.rs` (3 → 19); `crates/ultron/src/commands.rs` (5 mekanik → 19); `KitchenSink.tsx` ve `e2e/ui.spec.ts` yalnız Görev 22; `memory/mod.rs`, `db/mod.rs` modül kayıtları, `ultrond/src/lib.rs` ve `import/mod.rs` kayıtları yalnız Görev 5 (iskele). Dört slot varsa koordinatör dahil en çok üç worker aynı anda başlar; aynı dosyada iki writer yoktur. Numaralar iş kimliğidir.

---

### Task 1: Gömme çalışma zamanı ve artefakt kararı (ölçüm ve kanıt raporu)

**Scope / Owner:** `P5b-embed-spike` — Dalga A, bağımlılık yok. Koordinatör onayıyla model dosyalarını TEK SEFER geçici dizine indirir (FP32 ≈ 465 MiB, INT8 ≈ 129 MiB; bu, planın kullanıcı indirme onayı değildir, yalnız geliştirici ölçümüdür).

**OWNS / Files:** Create `docs/reports/<tarih>-asama5b-gomme-karari.md`. Kod ve manifest bu repoda DEĞİŞMEZ; ölçüm repo dışında geçici bir cargo projesinde (ayrı hedef dizini) yapılır; repo `Cargo.toml`/`Cargo.lock` ve kullanıcı cargo yapılandırması değişmez.

**DO NOT TOUCH:** Repo kaynak/manifest, `.env`/credential, kullanıcı kasası/DB'si, `models` dizini, model dosyalarını repoya koymak.

**Steps:**
- [ ] Planın "Gömme Çalışma Zamanı Kararı" tablosundaki her bulguyu yeniden doğrula (sürüm/lisans, `dist.tsv`, model başlıkları); farkı raporla. Küçük dosyaların ve `tokenizer.json`'ın tam SHA-256'sını indirilen baytlardan hesapla; FP32 ve INT8 ağırlıklarının hash'ini indirmeden sonra LFS değeriyle karşılaştır; başka resmi INT8/CPU varyantı olup olmadığını revizyon ağacından yeniden listele.
- [ ] ORT yolu: `fastembed` (`default-features=false`, `onnx` + `ort-download-binaries-native-tls` + `fancy-regex`) ile geçici projeyi `cargo build -j 4 --release` derle; indirilen arşivin URL/hash'ini ve önbellek konumunu kaydet; **çevrimdışı yeniden derleme** (`ORT_LIB_LOCATION` veya önbellek + `ORT_SKIP_DOWNLOAD`) adımlarını denemeyle belgele; `.exe` içe aktarma bağımlılıkları (`dumpbin /dependents` veya eşdeğeri) ve temiz PATH ile DirectML/ek DLL ihtiyacı; boyut artışı.
- [ ] Candle yolu: `candle-transformers` BERT + `tokenizers` + `model.safetensors`; aynı ölçümler; ONNX ile kosinüs uyumu.
- [ ] Kaynak ölçümleri (yükleme süresi, yerleşik bellek, tek sorgu medyanı, 16'lık toplu) FP32 ve INT8 için; INT8 için CPU özelliği algılama (`avx512vnni`) ve desteklemeyen CPU'da davranış (hata/yavaşlık); O4 yalnız bilgi için.
- [ ] **Türkçe anlamsal kalite ölçümü (gerçek model):** ≥ 24 sentetik sorgu/parça çifti (8 ilgisiz olumsuz, 8 yakın-yanlış, kalan olumlu); ilk-3 isabet, olumlu/olumsuz ortalama kosinüs farkı, önerilen `min_cosine` tabanı; FP32 vs INT8 karşılaştırması.
- [ ] Planın karar kuralına göre tek **karar** yaz: çalışma zamanı (ORT yalnız tüm ölçütleri geçerse, değilse candle), artefakt (FP32/INT8), Görev 8 için tam Cargo özellik listesi/sürümler, `ARTIFACTS` tablosu için commit + tam SHA-256 + boyut; ölçülemeyen madde "ölçülmedi" yazılır.

**Acceptance / Checks:**
- [ ] Rapor: her ölçüt için sayı veya "ölçülmedi", seçilen yol ve gerekçe, yedek yol, sabitlenecek URL/hash tablosu, çevrimdışı yapı kanıtı, `cargo tree -d`, lisans tablosu, kalite kapısı sonuçları ve `min_cosine`.
- [ ] Repo ağacı değişmemiş (yalnız yeni rapor); indirilen dosyalar repo dışında ve iş sonunda silinmiş/bildirilmiş.

**Security Notes:** Üçüncü taraf CDN ve model sağlayıcısı yalnız okunur; kimlik bilgisi gönderilmez. Commit: `docs(embedding): gömme çalışma zamanı ve artefakt kararını ölçümle belgele`.

### Task 2: Telegram istemci testini deterministik yap (5a artığı)

**Scope / Owner:** `P5b-fu-telegram-test` — Dalga A.

**OWNS / Files:** Modify `crates/ultrond/src/telegram/client.rs` yalnız `#[cfg(test)]` modülü/yardımcıları (`MockServer`, `timeout_connection_refused_and_uncertain_delivery`).

**DO NOT TOUCH:** İstemci üretim kodu (zaman aşımı/retry davranışı), diğer Telegram dosyaları, test dışı API.

**Steps:**
- [ ] Testin 50 ms istemci zaman aşımı / 150 ms sunucu gecikmesi marjına bağımlılığını gider: sunucu yanıtını kontrollü kapı (barrier/oneshot) ile tutar, zaman aşımı sonrası bırakır; yeniden deneme sayımı zaman yerine olay sırasına bağlanır.
- [ ] `mock.count()` iddiaları (3 deneme / 1 teslimat belirsiz) korunur; davranış beklentisi değişmez.
- [ ] Yük altında kararlılık: testi eşzamanlı CPU yükü altında art arda koş.

**Acceptance / Checks:**
- [ ] `cargo test -j 4 -p ultrond --lib telegram::client` ve yalnız bu testi 20 kez art arda (`-- --exact ... ` döngüsü) geçer; çalışma tek başına ve `cargo test -j 4 -p ultrond --lib` yük altında 3 kez geçer.
- [ ] Üretim kodu diff'i boş.

**Security Notes:** Yalnız test. Commit: `test(telegram): zaman aşımı testini deterministik hale getir`.

### Task 3: Kabukta sondaki nokta kasa adı → Deny (5a artığı)

**Scope / Owner:** `P5b-fu-vault-dot` — Dalga A.

**OWNS / Files:** Modify `crates/ultron-core/src/policy/rules.rs` (`vault_shell_verdict`/`VaultVerdict` ilgili dal), Test `crates/ultron-core/tests/policy.rs`.

**DO NOT TOUCH:** Başka policy kuralları, `protect_vault_root` imzası, approvals, server.

**Steps:**
- [ ] Sonu noktalı kasa adı/bileşeni (`harness-brain.`, `harness-brain..\x`, boşluk+nokta) Windows'ta aynı dizine çözüldüğünden `VaultVerdict::Deny` döndürsün (şu an `Ask`); `Unknown` ayrıştırma hâlâ Ask.
- [ ] Zararsız kardeş adlar (`harness-brain-eski`) ve 5a'da Ask kalması kabul edilen "harness-brain geçen zararsız komutlar" davranışı değişmez; regresyon testleri.
- [ ] Doğrudan araç (`Read/Grep/FileWrite`) yollarında aynı normalizasyon uygulanıyorsa aynı karar (aksi halde farkı raporla, yeni yüzey açma).

**Acceptance / Checks:**
- [ ] `cargo test -j 4 -p ultron-core --test policy`; `cargo test -j 4 -p ultron-core policy`.
- [ ] Sentetik kasa kökü ile nokta/boşluk/`..`/büyük-küçük harf matrisi Deny; iyi niyetli komutlar etkilenmez.

**Security Notes:** Fail-closed; geniş politika refaktörü yok. Commit: `fix(policy): sonu noktalı kasa adını kabukta reddet`.

### Task 4: Kota devamında proje kapsamını dondur (5a artığı)

**Scope / Owner:** `P5b-fu-quota-freeze` — Dalga A; Görev 13'ten ÖNCE biter (`session.rs` şeridi).

**OWNS / Files:** Modify `crates/ultron-core/src/session.rs` (`resume_quota_step` ve ilgili kabul/hazırlık kodu), Create `crates/ultron-core/tests/quota_resume_scope.rs`.

**DO NOT TOUCH:** `turn_service.rs`/`server.rs`, 5a `frozen_project` mekanizmasının normal `Send` yolu, quota modülü, desktop.

**Steps:**
- [ ] `resume_quota_step` kabul anında projeyi (kimlik+ad) normal `Send` yolundaki gibi rezervasyona dondurur; hazırlıkta yeniden okunmaz. Dondurma ve yeniden okuma farkını gösteren kırmızı test önce yazılır.
- [ ] Kota beklerken proje yeniden adlandırılır/silinir/başka kasaya çözülürse devam eden tur ESKİ kapsamla çalışır veya güvenli hatayla durur (hangisi 5a davranışıyla tutarlıysa), yeni kapsama kaymaz.
- [ ] Mevcut kota devam/yeniden deneme akışı değişmez.

**Acceptance / Checks:**
- [ ] `cargo test -j 4 -p ultron-core --test quota_resume_scope`; `cargo test -j 4 -p ultron-core session`; `cargo test -j 4 -p ultrond --test restart`.
- [ ] Proje değişimi yarışı, silinmiş proje, kasa kök değişimi senaryoları; kasa-içi/üstü proje reddi (5a) bozulmaz.

**Security Notes:** Kapsam yetkisi tek yerde donar; hafıza proje kapsamı devam turunda sapamaz. Commit: `fix(session): kota devamında proje kapsamını dondur`.

### Task 5: Önce sözleşmeler ve derlenen çalışma ağacı (DTO, IPC, config, iskele modülleri, mekanik uyarlamalar)

**Scope / Owner:** `P5b-contracts` — Dalga A; sonraki dalgaların kapısı. **Kabul anında bütün workspace (test hedefleri dahil) derlenir ve mevcut testler geçer.**

**OWNS / Files:**
- Sözleşme: Modify `crates/ultron-core/src/{lib,config,paths,ipc}.rs`, `crates/ultron-core/src/memory/{mod,contracts}.rs`; Create `crates/ultron-core/src/memory/contracts_5b.rs`.
- **Mekanik uyarlama — AÇIK LİSTE** (Görev 5 bu dosyalara YALNIZ alan/kol uyarlaması için dokunabilir; başka hiçbir amaçla değil): (a) `MemorySearchHit.via` kurucuları: üretimde `crates/ultron-core/src/db/memory.rs:527` ve `crates/ultrond/src/memory_service.rs:2107`, `:2230`, ayrıca 7 `MemorySearchHit {` literalinin kalanı (testler dahil); (b) `SearchHit` kurucuları: `crates/ultron-core/src/db/mod.rs` (`search_messages`, ~1059) ve tüketicileri (`crates/ultron/src/commands.rs`, `apps/desktop/src-tauri/src/commands.rs`); (c) `Request::HistorySearch` için MEVCUT kapsamlı (exhaustive) eşleşmeler: `crates/ultrond/src/server.rs:1806–1810` deseni (yeni `mode` alanı), `crates/ultron/src/commands.rs` (~859) ve `apps/desktop/src-tauri/src/commands.rs` (~525) — sadece yeni alanı geçirme, davranış değişmez; (d) yeni `Request` varyantları için tek gruplanmış "5b henüz bağlı değil" kolu `server.rs`'te ve `crates/ultron/src/commands.rs`/`apps/desktop/src-tauri/src/{commands,bridge}.rs` içindeki exhaustive `match`'lerde; (e) `lib.rs`/`mod.rs` modül kayıtları (`crates/ultron-core/src/{lib,memory/mod,db/mod,import/mod}.rs`, `crates/ultrond/src/lib.rs`); (f) bu değişikliklerle derlenmeyen mevcut testler: `crates/ultron-core/tests/{memory_contracts,ipc,memory_search,memory_index,memory_retrieval,memory_prompt}.rs`, `crates/ultrond/tests/{ipc,api_v2,memory_api,memory_service,memory_recovery,memory_acceptance,telegram_memory}.rs`, `crates/ultron/tests/cli.rs`, `apps/desktop/src-tauri/tests/{bridge,security_contract}.rs`. **`MemoryItemRecord.entity` alanı ve onun kurucu geçişi (13 literal: `db/memory.rs`, `memory_service.rs:507`, `a5_final_secfix.rs:81`, `memory_index.rs`, `memory_prompt.rs`, `memory_retrieval.rs`, `memory_search.rs` ve derleyicinin göstereceği diğerleri) Görev 5'te DEĞİL, yalnız Görev 15'tedir.** Kural: Görev 5 listedeki dışında bir dosyaya, ya da alan/kol uyarlaması dışında bir değişiklik için dokunamaz; derleyici başka bir yer gösterirse koordinatöre talep eder.
- Test: `crates/ultron-core/tests/{contracts_5b,paths_config}.rs`.

**DO NOT TOUCH:** Migration/DB şeması, policy, vault/reconcile/receipts, desktop TS, eski IPC varyant adları/serde biçimleri, iş mantığı.

**Interfaces — Produces:**
- DTO/IPC (hepsi `Request::validate_*` sınırlı, 1 MiB çerçeve içinde, `Debug` içerik basmaz): `SemanticStatus/SemanticSetEnabled/SemanticDownloadStart/SemanticDownloadCancel/SemanticReindex` + `SemanticState` (`off|downloading|verifying|indexing|ready|failed|limit_asildi`, seçilen artefaktın boyutunu taşır); `SearchVia` ve `MemorySearchHit.via: Option<SearchVia>` (`#[serde(default, skip_serializing_if)]`); `SearchHit` genişletmesi: `source: HitSource` (`live|claude_import|chatgpt_import`, sohbet kimliği önekinden TEK yardımcıyla; `#[serde(default)]`) ve `via: Option<SearchVia>`; `HistorySearch.mode`; `LedgerDay/LedgerHeatmap/LedgerSummarizeDay/LedgerSetDaySummary{enabled}` + satır/ısı DTO'ları; `HomeDevice*`, `EntityLookup`, `InboxList`, `ImportChatgpt{path}` + rapor, `MemoryCaptureFile{request_id,path}` + izinli tür/sınır sabitleri; `Embedder` trait'i ve `ScriptedEmbedder`/`FakeEmbedder` imzaları.
- Config: `[semantic]` (`enabled=false`, `max_vectors=50000`, `queue_limit`), `[ledger]` (`enabled=true`, **`day_summary=false`**), `[memory] max_attachment_bytes=20 MiB`; `deny_unknown_fields`, doğrulamalı. `Paths::{models_dir, capture_staging_dir}`.
- **İskele modülleri** (modül kaydı burada, dosya sahibi görevde baştan yazılır; her dosya `//! İSKELE (aşama 5b, Görev N)` başlığı + yalnız tür/trait sözleşmesi taşır): core `memory/{chunking,hybrid}`, `memory/embed/{mod,fake,scripted,model_store,runtime}` (**`embed/mod.rs` Görev 5'te NİHAİ haline getirilir**: tüm alt modülleri bildirir ve trait/türleri yeniden dışa aktarır; Görev 7 ve 8 bu dosyayı DÜZENLEMEZ; çalışma zamanı seçimi `runtime.rs` içinde tek dosyadır, ayrı `onnx.rs`/`candle.rs` yoktur), `memory/{embed_index,ledger,home,entities,attachments,history_index}`, `db/{embeddings,ledger,entities,history_embeddings}`, `import/{chatgpt,chatgpt_scan,chatgpt_zip}`; ultrond `ledger_service`. Böylece Görev 14 gibi daemon görevlerinin entegrasyon testleri, `lib.rs` kaydı Görev 19'u beklemeden derlenir; hiçbir görev ortak `mod.rs`/`lib.rs` dosyasını düzenlemez.
- Yetki matrisi tablosu (hepsi `require_approver`; requester/engine/Telegram yok).

**Acceptance / Checks:**
- [ ] Serde roundtrip, eski JSON isteklerinin çözümlenmesi, bozuk/sınır dışı değerler, traversal/UNC yol reddi, 1 MiB sınırı; config eski dosyayla yüklenir, bilinmeyen anahtar reddedilir; yeni 5b isteği "henüz bağlı değil" tipli hata döner, panik yok.
- [ ] `cargo check -j 4 --workspace --all-targets`; `cargo test -j 4 -p ultron-core --test contracts_5b --test paths_config --test memory_contracts --test ipc`; `cargo test -j 4 -p ultrond --test ipc --test api_v2 --test memory_api`; `cargo test -j 4 -p ultron --test cli`; `cargo test -j 4 -p ultron-desktop --test bridge --test security_contract`; `cargo clippy -j 4 --workspace --all-targets -- -D warnings`. 5a davranışı değişmeden geçer.

**Security Notes:** Yol alan DTO'lar yalnız onaylayıcıdır; istemci audience/proje/sahiplik/makbuz kaynağı seçemez. "Bağlı değil" kolu geçicidir ve Görev 19'da kaldırılır (Görev 26 doğrular). Commit: `feat(memory): aşama 5b sözleşmelerini ve iskeleyi tanımla`.

### Task 6: Kasa ilkelleri: günlük ekleme, gün sonu bölümü, ek dosya ve ek makbuzu

**Scope / Owner:** `P5b-vault-prims` — Dalga B, Görev 5 sonrası; `vault.rs`/`reconcile.rs`/`receipts.rs` TEK sahibi.

**OWNS / Files:** Modify `crates/ultron-core/src/memory/{vault,reconcile,receipts}.rs`; Create `crates/ultron-core/tests/{memory_vault_5b,memory_receipts_5b}.rs`.

**DO NOT TOUCH:** DB/migration, `trash.rs`, policy, daemon, mevcut not yazım davranışı (5a testleri aynen geçer).

**Steps:**
- [ ] `Vault::open_daily_for_append(day)`: `daily/` dizinini reparse-güvenli oluştur, günün dosyasını create-new + ön madde başlığıyla aç (yarışta biri kazanır); yalnız `YYYY-MM-DD.md` kalıbı.
- [ ] `Vault::append_daily_line(day, line, marker)`: 2 MiB/2.000 satır sınırı; yarım kuyruğu (`\n` ile bitmeyen) son `\n`'e keser; `marker` varsa `AlreadyWritten`; tek `write_all` + `sync_all`; satır içi `\n`/kontrol karakteri reddi; `FaultPoint` enjeksiyonu.
- [ ] `Vault::append_daily_summary(day, paragraph)`: bölüm `<!-- ult:summary-begin:<gün> -->`…`<!-- ult:summary-end:<gün> -->` sınırlarıyla TEK `write_all`; bitiş işareti zaten varsa `AlreadyWritten` (ikinci bölüm yok); bitiş işareti olmayan yarım bölüm (başlık yazıldı/paragraf yazılmadı) bulunursa önce kesilir ve sonra yazılır; paragraf kontrol/çit karakteri reddi.
- [ ] `Vault::write_attachment(reader, ext)`: `inbox/attachments/<sha256>.<ext>` create-new (var ve hash eşleşirse idempotent), temp + atomik yeniden adlandırma, bayt sınırı, izinli uzantı, reparse güvenli; hash uyuşmayan mevcut dosya = hata.
- [ ] **Ek makbuzu (`receipts.rs`):** `write_attachment_snapshot(meta)` maskeli meta anlık görüntüsünü `receipts/sources/<id>.md` altına yazar (ad, tür, boyut, ikili SHA-256, zaman); `verify_attachment_binary(card_facts)` ikilinin SHA-256'sını yeniden hesaplar; `MemoryProblemCode`'a "ek dosya değişmiş" ve "ek dosya eksik" kodları eklenir ve `scan`/`refresh` bunları üretir; sorunlu kartın içeriği servis edilmez.
- [ ] `daily` not taramasına GİRMEZ; `inbox/attachments/` ikilileri `scan`'dan hariç (giriş sınırı tüketmez, karantina üretmez).

**Acceptance / Checks:**
- [ ] Günlük: yarım kuyruk, çift marker, disk dolu/izin hatası, symlink/junction/UNC/`..`/harf farkı. **Özet çökme noktaları:** başlık yazıldı/paragraf yok, bitiş işareti var ama çağıran "yazılmadı" sanıyor, çift çağrı; hiçbirinde ikinci bölüm oluşmaz.
- [ ] Ek: aynı içerik iki kez, hash uyuşmayan mevcut dosya; **yeniden başlatma/yenileme** sonrası makbuz bağı korunur; ikili dosya değiştirilince/silinince kart sorun olur ve servis edilmez; 5a kasa/makbuz testleri yeşil.
- [ ] `cargo test -j 4 -p ultron-core --test memory_vault_5b --test memory_receipts_5b --test memory_vault --test memory_reconcile --test memory_receipts`.

**Security Notes:** Günlük satırı/özet çağıran tarafından maskelenmiş gelir; ilkel kontrol karakterini yine reddeder. Ek dosyalar opaktır (maskelenemez); gizlilik ve motor koruması taşır. Commit: `feat(memory): günlük, gün sonu bölümü, ek dosya ve ek makbuzu ilkellerini ekle`.

### Task 7: Vektör deposu, parçalama, RRF çekirdeği ve kitle SQL yardımcısı

**Scope / Owner:** `P5b-embed-store` — Dalga B, Görev 5 sonrası; migration v15 sahibi; `db/memory.rs` şeridinin İLK ve yalnız-refaktör sahibi.

**OWNS / Files:** Modify `crates/ultron-core/src/db/{mod,migrations}.rs` (v15), `crates/ultron-core/src/db/memory.rs` (**yalnız** kitle/proje/durum SQL süzgecini `search_impl`'ten ortak yardımcıya çıkarma; davranış değişmez); replace iskeleler `db/embeddings.rs`, `memory/{chunking,hybrid}.rs`, `memory/embed/{fake,scripted}.rs` (`embed/mod.rs`'e DOKUNMAZ; Görev 5'in nihai dosyasıdır); Test `crates/ultron-core/tests/{memory_chunking,memory_embeddings,memory_hybrid,memory_rebuild_vectors}.rs`.

**DO NOT TOUCH:** `db/memory.rs` arama/yazma davranışı (Görev 12), retrieval, runtime/indirme (Görev 8), eski migration metni.

**Steps:**
- [ ] v15: `memory_embeddings` (BLOB uzunluğu `dim*4` CHECK, hash/model kısıtları, FK `memory_items` ON DELETE CASCADE).
- [ ] Süzgeç çıkarımı: önce 5a testlerinin (`memory_search`, `memory_index`, `memory_state`, `memory_retrieval`) çıktısını sabitleyen golden test, sonra saf refaktör; yardımcı hem BM25 hem vektör yolunun kullandığı TEK kopyadır.
- [ ] `chunking`: başlık/paragraf bölümleme, 2.000 karakter/64 parça, maskeli parça + `chunk_hash`; deterministik; UTF-8 güvenli.
- [ ] `db/embeddings.rs`: yaz/sil/değiştir, model/sürüm uyuşmazlığı sorgusu, **kitle süzgeçli** aday okuma, sayım/limit.
- [ ] `hybrid`: birim normalize nokta çarpımı, `min_cosine` tabanı, üst-K, `RRF(k=60)`, not başına en iyi parça, eşitlik kuralı (saf fonksiyonlar).
- [ ] **Test gömücüleri:** `ScriptedEmbedder` (metin→önceden belirlenmiş vektör haritası; haritada olmayan metin hata verir, böylece her test vektörünü bildirir) hibrit/RRF/`min_cosine`/sıralama doğruluğu testlerinde kullanılır; `FakeEmbedder` (n-gram hash) yalnız kuyruk/model uyuşmazlığı/kapanış tesisatı içindir ve anlamsal kalite kanıtı sayılmaz.

**Acceptance / Checks:**
- [ ] v14→v15 yükseltme, boş DB, tekrar açma, rollback; eski tablolar/`memory_fts` değişmez; vektör olmadan arama 5a ile aynı.
- [ ] **`memory_rebuild_index` önce/sonra:** 5a çıktıları (eklenen sayı, FTS satırları, öneri/iş/operasyon tabloları) değişmez; **vektör satırları** CASCADE ile silinir ve yeniden kuyruğa alınır (kuyruk kısmı Görev 12 ile tamamlanır); varlık satırlarının kayıtlardan yeniden kurulması Görev 15'in ayrı testidir.
- [ ] Süzgeç matrisi vektör yolunda BM25 ile aynı; RRF eşitlik/boş/tek liste; `min_cosine` altı elenir; bayat `chunk_hash` elenir; 50.000 sınırı durum döndürür; panik yok.
- [ ] `cargo test -j 4 -p ultron-core --test memory_chunking --test memory_embeddings --test memory_hybrid --test memory_rebuild_vectors --test memory_migrations --test memory_search --test memory_index --test memory_state`.

**Security Notes:** Süzgeç vektör çekilmeden önce; sayı/sıra gizli kayıt sızdırmaz. Commit: `feat(memory): vektör deposu, rrf birleşimi ve ortak kitle süzgecini ekle`.

### Task 8: Gömme çalışma zamanı ve model indirme yöneticisi (iki alt teslim)

**Scope / Owner:** `P5b-embed-runtime` — Dalga B, Görev 1 kararı + Görev 5 sonrası; `Cargo.toml`/`Cargo.lock` şeridinin İLK sahibi (8.2). Alt teslimler SIRALIDIR; 8.1 kontrol noktası kabul edilmeden 8.2 başlamaz.

**DO NOT TOUCH (ortak):** `db/*`, retrieval, server.rs, kasa, kullanıcının gerçek `models` dizini, gerçek model indirmek.

#### 8.1 Model deposu (yeni bağımlılık YOK)

**OWNS:** replace iskele `crates/ultron-core/src/memory/embed/model_store.rs`, Test `crates/ultron-core/tests/embed_model_store.rs`, `crates/ultron-core/tests/fixtures/embed/**` (sentetik küçük sahte model dosyaları).

- [ ] `model_store::ARTIFACTS`: Görev 1 kararındaki artefakt(lar)ın tek tablosu (revizyonlu URL, dosya adı, boyut, tam SHA-256); toplam boyut `SemanticStatus`'a bu tablodan gelir.
- [ ] `status()`; `start_download()` (Range sürdürme, `.part`, toplam boyut doğrulama, disk alanı ≥ 1,2×, https-only + izinli host, yönlendirme sınırı, kimlik bilgisi/çerez gönderme YOK, `CancellationToken`, ilerleme); `verify()` (akışlı hash); atomik yerleştirme; bozuk/eksik = `failed{code}`; mevcut `reqwest` (rustls) ile, `hf-hub` yok.
- [ ] Yerel sahte HTTP sunucusuyla: Range, kesinti, yanlış hash, yanlış boyut, yönlendirme, iptal, disk dolu.
- **Kontrol noktası 8.1:** `cargo test -j 4 -p ultron-core --test embed_model_store`; `cargo build -j 4 --workspace` (manifest değişmedi).

#### 8.2 Manifest ve çalışma zamanı

**OWNS:** Modify `Cargo.toml`, `Cargo.lock`, `crates/ultron-core/Cargo.toml`, `crates/ultrond/Cargo.toml` (yalnız `semantic` özelliği/bağımlılıkları); replace iskele `memory/embed/runtime.rs` (Görev 1'in seçtiği yol bu tek dosyada; `embed/mod.rs`'e DOKUNMAZ); Test `crates/ultron-core/tests/embed_runtime.rs`.

- [ ] Görev 1 kararındaki tam sürümler/özellikler `semantic` arkasında; çevrimdışı yapı yolu (`ORT_LIB_LOCATION` vb.) repo belgesine ve rapora yazılır; lisans + `cargo tree -d`; `cargo build -j 4 -p ultron-core --no-default-features` yeşil.
- [ ] `runtime`: `Embedder` gerçeklemesi, tembel yükleme, tek iş parçacığı (2 iş parçacığı), `query:`/`passage:` önekleri (tek yer), boşta 10 dk bırakma, `catch_unwind` + hata kodu, "bellekte mi" bayrağı, 150 ms bütçeli sorgu gömme; INT8 seçildiyse çalışma zamanı CPU özelliği denetimi ve desteklenmiyorsa artefakt teklif edilmez. Gerçek model duman testi `#[ignore]`.
- [ ] `NullEmbedder` ("kapalı") ve trait testleri `ScriptedEmbedder` ile.
- **Kontrol noktası 8.2:** `cargo test -j 4 -p ultron-core --test embed_runtime`; `cargo build -j 4 --workspace`; `cargo build -j 4 -p ultron-core --no-default-features`; `cargo clippy -j 4 -p ultron-core --all-targets -- -D warnings`.

**Acceptance (toplam):** 8.1 + 8.2 kontrol noktaları geçer; hash uyuşmayan model hiç yüklenmez; kapanışta temiz iptal; `models` dışı yola yazım yok.

**Security Notes:** Doğrulanmamış baytlar yüklenmez; yeni bağımlılıkların yapı betikleri (ort-sys indirmesi) raporda belirtilir. Commit'ler: `feat(memory): model indirme yöneticisini ekle`, `feat(memory): yerel gömme çalışma zamanını ekle`.

### Task 9: Gelen kutusu kartları okuması

**Scope / Owner:** `P5b-inbox-read` — Dalga B, Görev 5 sonrası.

**OWNS / Files:** Modify `crates/ultron-core/src/db/memory_read.rs`; Create `crates/ultron-core/tests/memory_inbox.rs`.

**DO NOT TOUCH:** migration, `db/memory.rs`, vault, IPC kaydı (Görev 19).

**Steps:**
- [ ] `Db::memory_inbox_cards(audience, cursor, limit)`: `relative_path` `inbox/` önekli, aktif ve çöpte olmayan notlar; en yeni önce; bounded görünüm (başlık, özet, zaman, makbuz var mı, ek var mı); sayfalama; kitle süzgeci SQL'de (masaüstü hepsini görür).
- [ ] `inbox/attachments/` ikili dosyaları listeye girmez (yalnız kartlar).

**Acceptance / Checks:**
- [ ] Boş, tek, çok sayfa, silinmiş/karantina/pasif, Türkçe başlıklar, limit sıkıştırma; kitle matrisi.
- [ ] `cargo test -j 4 -p ultron-core --test memory_inbox`.

**Security Notes:** Salt okuma. Commit: `feat(memory): gelen kutusu kartı okumasını ekle`.

### Task 10: Günlük defter çekirdeği (şema, satır biçimi, DB deposu)

**Scope / Owner:** `P5b-ledger-core` — Dalga C, Görev 6, 7 sonrası; migration v16 sahibi.

**OWNS / Files:** Modify `crates/ultron-core/src/db/{mod,migrations}.rs` (v16 + kayıt); Create `crates/ultron-core/src/db/ledger.rs`, `crates/ultron-core/src/memory/ledger.rs`, Test `crates/ultron-core/tests/{ledger_store,ledger_format}.rs`.

**DO NOT TOUCH:** session/background (Görev 13), daemon (Görev 14), vault.rs (Görev 6'nın çıktısı kullanılır), `memory_items`/FTS, retrieval.

**Steps:**
- [ ] v16 tabloları (`daily_ledger_entries`, `daily_summaries`; planın tablosu).
- [ ] `memory::ledger`: satır üretimi/ayrıştırma (`ult:` imzası), cwd→göreli klasör/"(proje dışı)", proje adı, özet temizleme (maskeleme, çit/kontrol karakteri, 160 karakter), kaynak etiketi (`agent|user_request|none`), kota = `Usage` toplamı veya "bilinmiyor"; mutlak yol sızıntısı için savunma testi (Windows sürücü/UNC/`\\?\` biçimleri).
- [ ] `db/ledger.rs`: `record_turn` (INSERT OR IGNORE, maskeli), `mark_ready(agent_summary)`, `claim_ready` (tek yazıcı varsayımlı ama CAS'lı), `mark_written`, `mark_failed(attempts)`, zaman aşımı terfisi (`waiting_summary`→`ready`, 10 dk), gün/ısı haritası okumaları (28 gün, ≤ 12 proje + diğer), `daily_summaries` durum makinesi, dosyadan yeniden kurma yardımcısı (`ult:` ayrıştırma).

**Acceptance / Checks:**
- [ ] v15→v16 yükseltme/rollback/tekrar açma; aynı tur iki kez `record_turn` tek satır; çıkarma/yeniden deneme sınırları; maskeleme, ajan etiketi, çok satırlı özet, 160/400 karakter sınırları, Türkçe/emoji; ısı haritası toplamları doğru.
- [ ] Dosyadan yeniden kurma bozuk satırı atlar ve sayar.
- [ ] `cargo test -j 4 -p ultron-core --test ledger_store --test ledger_format --test memory_migrations`.

**Security Notes:** Kayıt `private`/`remote_allowed=false` gerçeğini DB'de değil dosya başlığında taşır; indeks/FTS'e hiçbir yoldan yazılmaz. Commit: `feat(ledger): günlük defter şeması ve satır biçimini ekle`.

### Task 11: ChatGPT dışa aktarma ayrıştırıcısı ve içe aktarma (iki alt teslim)

**Scope / Owner:** `P5b-chatgpt-import` — Dalga C. 11.1 bağımsız başlar; 11.2 `Cargo.toml`/`Cargo.lock` şeridinde Görev 8.2'den SONRA ve migration şeridinde Görev 10'dan SONRA birleşir (v17).

**DO NOT TOUCH (ortak):** `claude_history.rs`/`project_import.rs` davranışı, server/IPC (Görev 19), desktop, secrets.rs.

#### 11.1 Ayrıştırıcı ve eşleme (Cargo/migration YOK)

**OWNS:** replace iskeleler `crates/ultron-core/src/import/{chatgpt_scan,chatgpt}.rs`, Test `crates/ultron-core/tests/{import_chatgpt,import_chatgpt_hostile}.rs`, `crates/ultron-core/tests/fixtures/chatgpt/**` (yalnız sentetik).

- [ ] `chatgpt_scan`: üst düzey JSON dizisini öğe öğe okuyan sınır tarayıcısı (derinlik ≤ 64, dize/kaçış izleme, öğe ≤ 32 MiB, toplam ≤ 1 GiB, ≤ 20.000 öğe); `from_utf8_lossy` onarımı ve sayaçlar.
- [ ] `chatgpt`: **graf yürüyüşü** `current_node`'dan köke: ziyaret edilmiş kümesi, adım ≤ düğüm sayısı, eksik `parent`/`current_node`, döngü, düğüm anahtarı–`id` uyuşmazlığı → `bozuk_graf` olarak atlanır ve sayılır; rol/gizli düğüm süzme, metin/kod parçaları, mesaj ≤ 128 KiB kesme, `mask_secrets`; deterministik sohbet/olay kimlikleri; sona ekleme/ayrışma; mevcut olay/FTS API'si (`append_event`/`insert_event`) üzerinden yazım; rapor sayaçları (konuşma, mesaj, atlanan, kesilen, maskelenen, ayrışan, kötü UTF-8, `bozuk_graf`).
- **Kontrol noktası 11.1:** `cargo test -j 4 -p ultron-core --test import_chatgpt --test import_chatgpt_hostile`; düşmanca girdilerde bellek sınırı testle kanıtlı; hiç hafıza notu/öneri oluşmaz.

#### 11.2 Zip, makbuz tablosu ve predicate

**OWNS:** Modify `Cargo.toml`, `Cargo.lock`, `crates/ultron-core/Cargo.toml` (yalnız `zip`, tam sürüm, gereken özellikler), `crates/ultron-core/src/db/{mod,migrations}.rs` (v17 `chat_imports`/`chat_import_chats`, `IMPORTED_CHAT_PREDICATE`'e `chatgpt-%` ve `chatgpt-imported` kaynağı), replace iskele `import/chatgpt_zip.rs`, Test `crates/ultron-core/tests/import_chatgpt_zip.rs`.

- [ ] Yalnız `conversations.json`/`conversations-NNN.json` girdileri; diske çıkarmadan akış okuma; **girdi sayısı ≤ 10.000, merkezî dizin ≤ 8 MiB, ad ≤ 256, bildirilen açılmış toplam ve okuma sırasında gerçek bayt sayacı ≤ 1 GiB (ayrı bütçeler), oran ≤ 100:1**; şifreli/çok parçalı/yol geçişli ad reddi.
- [ ] `chat_imports` makbuz satırı (kaynak hash, sayaçlar); `delete_imported_chats`/`imported_chat_ids` `chatgpt-` sohbetlerini de kapsar, `claude-` davranışı aynı.
- **Kontrol noktası 11.2:** `cargo test -j 4 -p ultron-core --test import_chatgpt_zip --test import_chatgpt --test memory_migrations`; `cargo test -j 4 -p ultron-core import`; zip bombası, devasa girdi sayısı/merkezî dizin, çelişkili başlık boyutları, yol geçişli adlar, yeniden içe aktarma çoğaltmaz, dal ayrışması atlanır, sır maskeli, FTS'e maskeli metin girer.

**Security Notes:** Girdi güvenilmezdir; her sınır aşımı güvenli atlama + sayaç, panik/OOM yok. Commit'ler: `feat(import): chatgpt ayrıştırıcısını ekle`, `feat(import): chatgpt zip içe aktarmasını ekle`.

### Task 12: Hibrit aramanın bağlanması ve gömme indeksleyici

**Scope / Owner:** `P5b-embed-index` — Dalga C, Görev 7, 8 sonrası; `retrieval.rs`/`search.rs` şeridi başlar.

**OWNS / Files:** Modify `crates/ultron-core/src/db/memory.rs` (Görev 7'nin süzgeç yardımcısından sonra: arama yolu ve upsert/deactivate sonrası vektör kuyruğu), `crates/ultron-core/src/memory/{retrieval,search}.rs`; Create `crates/ultron-core/src/memory/embed_index.rs`, Test `crates/ultron-core/tests/{memory_hybrid_search,memory_embed_index,memory_retrieval_hybrid}.rs`.

**DO NOT TOUCH:** migration, `embeddings.rs` şeması, runtime/model_store, server.rs, 5a `memory_search` çıktı biçimi (yalnız ek `via`), `MemoryPage` şekli.

**Steps:**
- [ ] `memory_search`/`memory_search_any` hibrit modu: anlamsal hazırsa BM25 ∪ vektör RRF; kapalı/başarısızsa mevcut FTS5 yolu birebir. `via` alanı doldurulur; kitle/proje süzgeci her iki listede önce; sayfalama/imleç davranışı BM25-only sürümle uyumlu (hibritte imleç ofset tabanlı, sorgu/kitle ile bağlı).
- [ ] `embed_index`: not upsert/revision/trash/restore/model değişimi sonrası bounded kuyruk; toplu 16; yalnız tur çalışmıyor ve model hazırken; duraklat/sürdür; yeniden kurma (`SemanticReindex`) yalnız vektör tablosunu yeniler; `memory_rebuild_index` sonrası (vektör satırları CASCADE ile silinir) TÜM aktif notlar yeniden kuyruğa alınır ve durum `indexing` iken arama FTS5'e düşer; model kimliği/sürümü uyuşmayan vektörler yeniden kuyruğa girer; daemon kapanışında iptal+bekleme (`shutdown` API).
- [ ] `retrieval.rs`: istem yolu `retrieve_with` hibrit sorguyu yalnız model bellekteyse ve 150 ms içinde dener, aksi halde FTS5; bütçe/çit/`InjectionLedger` davranışı ve engine denetimleri değişmez.

**Acceptance / Checks:**
- [ ] **Rebuild önce/sonra:** 5a çıktıları değişmez; vektörler silinir, yeniden kuyruğa alınır, kuyruk bitince aynı isabetler döner; bu sürede sonuçlar FTS5 (sessiz eksik yok).
- [ ] `ScriptedEmbedder` (önceden belirlenmiş vektörler) ile anlamsal eşleşme (sözcük paylaşmayan eş anlamlı) bulunur, `min_cosine` altındaki ilgisiz not dönmez; kapalı modda sonuçlar 5a ile birebir aynı; gizli/private/proje matrisi hibritte sızdırmaz; bayat vektör, silinmiş not, model değişimi; kuyruk dolu/duraklat/iptal; istem yolunda yükleme tetiklenmez.
- [ ] `cargo test -j 4 -p ultron-core --test memory_hybrid_search --test memory_embed_index --test memory_retrieval_hybrid --test memory_search --test memory_retrieval --test memory_prompt`.

**Security Notes:** Hibrit hiçbir kitle kuralını gevşetmez; model indirme/yükleme yalnız kullanıcı eyleminden. Commit: `feat(memory): hibrit arama ve gömme indeksleyiciyi bağla`.

### Task 13: Tur sonu defter kaydı ve özet bağlantısı

**Scope / Owner:** `P5b-ledger-hook` — Dalga D, Görev 4, 10 sonrası (`session.rs` şeridi).

**OWNS / Files:** Modify `crates/ultron-core/src/session.rs` (`finish_turn_summary` ve tamamlanma yolu), `crates/ultron-core/src/memory/background.rs` (`DigestProcessor` tamamlanınca/başarısızlıkta `mark_ready`), Test `crates/ultron-core/tests/{ledger_turn_hook,memory_background}.rs`.

**DO NOT TOUCH:** `workstate.rs`/`summarizer.rs` davranışı, vault, daemon, kota devamı mantığı (Görev 4), migration.

**Steps:**
- [ ] Yalnız TAMAMLANAN tur (`TurnOutcome::Completed`): proje/cwd/motor/`Usage` toplamı turdan toplanır, `record_turn` senkron ve modeli beklemeden çağrılır; DB hatası turu etkilemez (güvenli durum, uyarı).
- [ ] Özet işi başarıyla bitince ajan özeti `mark_ready`; özetleyici yok/kapalı (`wants_model=false`) ise hemen `ready` (deterministik özet); iş başarısız/zaman aşımı → özetsiz `ready`; `Cancelled/Incomplete` tur satır oluşturmaz.
- [ ] Geç dönen özet, zaten `written` satırı değiştirmez (CAS).

**Acceptance / Checks:**
- [ ] Gate'te sonsuza bekleyen sahte özetleyiciye rağmen tur tamamlanır ve satır `waiting_summary`→zaman aşımı sonrası `ready` olur (kontrollü saat/barrier, sleep yok); tekrar `finish_turn_summary` çift satır üretmez; iptal/hatalı tur satırsız; kota fallback ve yeniden başlatma altında tek satır.
- [ ] `cargo test -j 4 -p ultron-core --test ledger_turn_hook --test memory_background`; `cargo test -j 4 -p ultron-core session`; `cargo test -j 4 -p ultron-core workstate`.

**Security Notes:** Modelden gelen özet güvenilmezdir; maskeleme/çit Görev 10'daki tek giriş noktasından geçer. Commit: `feat(ledger): tur sonu defter kaydını özetten bağımsız ekle`.

### Task 14: Defter yazıcısı ve gün sonu özeti (daemon)

**Scope / Owner:** `P5b-ledger-daemon` — Dalga D, Görev 10 sonrası (Görev 6 ilkelleri, Görev 5 iskelesi).

**OWNS / Files:** Modify `crates/ultron-core/src/summarizer.rs` (yalnız TOPLAMSAL `AutoSummarizer::with_gate(...)`: kota hatasından sonra YEDEĞİ çağırmadan hemen önce kapı kontrolü; mevcut `digest` davranışı kapı yokken aynıdır), replace iskele `crates/ultrond/src/ledger_service.rs`, Test `crates/ultron-core/tests/summarizer_gate.rs`, `crates/ultrond/tests/{ledger_service,ledger_recovery,ledger_summary_optin}.rs`. `lib.rs` modül kaydı Görev 5'te yapıldığından testler Görev 19'u beklemeden derlenir.

**DO NOT TOUCH:** `server.rs`/`lib.rs` (Görev 19'da yalnız başlatma bağlanır), session, memory_service.rs, vault.rs.

**Steps:**
- [ ] `LedgerWriter`: tek örnek görev; `ready` satırları sırayla `append_daily_line` ile ekler (imza kontrolü, yarım kuyruk onarımı), `written/failed` günceller; bounded backoff; dosya sınırı aşımında görünür durum; açılışta zaman aşımı terfisi ve yarım `ready` toparlama; tablo boşsa dosyalardan yeniden kurma; `shutdown().await`.
- [ ] Gün sonu özeti **yalnız `[ledger] day_summary=true` iken**: durum makinesi `pending → generating → generated → written` (karar bölümü), sonuç `generated` olarak DB'de kalıcılaştıktan sonra `append_daily_summary`; yerel gün dönümü veya `LedgerSummarizeDay`; çit/`sanitize_untrusted` girdi; çıktı ≤ 600 karakter, maskeli; eşzamanlılık 1; turları bloklamaz.
- [ ] **İzin yarım çağrıda geri alınırsa:** `AutoSummarizer::digest` birincil kota hatasından sonra yedeği DOĞRUDAN çağırıyor (`summarizer.rs:365–373`); bu yüzden gün sonu özeti `with_gate` ile kurulur ve kapı (izin bayrağı) yedek çağrısından hemen ÖNCE denetlenir; kapalıysa yedek çağrılmaz, durum `disabled`. Birincil çağrı o sırada tamamlanırsa sonuç atılır (DB'ye/dosyaya yazılmaz). `server.rs` bağlantısı (kapıyı canlı config'e bağlama) Görev 19'dadır.
- [ ] İzin kapalıyken: özetleyiciye ve kota yedeğine **hiç çağrı yok**; `LedgerSummarizeDay` tipli "kapalı" hatası döner; durum `disabled`. Defter satırları izinden bağımsız yazılır.

**Acceptance / Checks:**
- [ ] **"Birincil bekliyorken izni kapat → kota hatası → sıfır yedek çağrısı"** testi (`summarizer_gate.rs` ve `ledger_summary_optin.rs`); kapıya kadar izin açıkken normal yedek davranışı korunur.
- [ ] Kontrollü saat/sayaçlı sahte özetleyici (asıl + yedek) ile: **izin kapalı → iki özetleyicide de sıfır çağrı** (gün dönümü, "şimdi özetle", kota-hatası yedeği dahil); izin açık → bir çağrı.
- [ ] Aynı tur çift yazılmaz (yeniden deneme + yeniden başlatma + çökme sonrası yarım satır), sıra tur zamanını korur, başlık bir kez, 2 MiB sınırı, kasa kullanılamazsa hata durumu.
- [ ] **Özet çökme noktaları:** başlık yazıldı/paragraf yazılmadı → yeniden başlatmada DB paragrafından tamamlanır, ikinci model çağrısı yok; dosya tamam/DB `written` değil → yalnız DB düzelir, ikinci bölüm yok; `generating`'de çökme → sınırlı yeniden deneme; bozuk model çıktısı reddi.
- [ ] `cargo test -j 4 -p ultrond --test ledger_service --test ledger_recovery --test ledger_summary_optin`; `cargo test -j 4 -p ultron-core --test summarizer_gate`; `cargo test -j 4 -p ultron-core summarizer`.

**Security Notes:** Yazıcı tek örnektir ve yalnız `daily/` altında güvenli ilkellerle yazar; model çıktısı doğrulanmış bilgi olarak işaretlenmez; defter uzak motora yalnız açık izinle gider. Commit: `feat(ultrond): günlük defter yazıcısı ve gün sonu özetini ekle`.

### Task 15: Ev envanteri çekirdeği, varlık indeksi ve servis

**Scope / Owner:** `P5b-home-core` — Dalga D, Görev 11 ve 12 sonrası; migration v18 sahibi; `db/memory.rs` şeridinin üçüncü sahibi (7 → 12 → 15); `memory_service.rs` şeridi başlar.

**OWNS / Files:** Modify `crates/ultron-core/src/db/{mod,migrations}.rs` (v18), `crates/ultron-core/src/db/memory.rs` (`MemoryItemRecord`'a `entity` alanı ve upsert/deactivate/rebuild işlemlerinde varlık kancası), `crates/ultrond/src/{memory_service,memory_contracts}.rs` (`record_from` — `MemoryItemRecord` kuran TEK üretim yeri — ve `home_upsert/home_list`), `MemoryItemRecord` literal'i kuran TÜM yerler (kurucu geçişi YALNIZ bu görevde): `memory_service.rs:507`, `crates/ultron-core/tests/{a5_final_secfix:81,memory_index,memory_prompt,memory_retrieval,memory_search}.rs` ve `cargo check -j 4 --workspace --all-targets`'ın gösterdiği diğerleri; replace iskeleler `db/entities.rs`, `memory/{home,entities}.rs`; Test `crates/ultron-core/tests/{memory_home,memory_entities}.rs`, `crates/ultrond/tests/memory_home_service.rs`.

**DO NOT TOUCH:** retrieval.rs (Görev 17), vault.rs, policy, server.rs, desktop; ağ/cihaz yoklama kodu YAZILMAZ.

**Steps:**
- [ ] `memory::home`: cihaz DTO ↔ `FrontMatter.facts` eşlemesi (sabit ASCII anahtarlar, `durum` enum, değer sınırları), `has_secret`/`mask_for_storage` ile **reddetme**, şablon gövdesi, varsayılan `private/remote false`, paylaşım bileşimi (ip/mac/erişim paylaşılan sürümde yok).
- [ ] **Varlık hattı (sahip: bu görev):** `memory::entities::extract(front, memory_type)` `ne_ise_yarar`/`aliases`/`durum`/ad'dan `EntityRow` çıkarır (home/tools/people dışında `None`); `record_from` bunu `MemoryItemRecord.entity`'ye koyar; DB işlemi `upsert_item_tx` içinde `memory_entities`'i aynı transaction'da yazar/siler, `memory_deactivate_item` ve `memory_rebuild_index` (kayıtlardan yeniden) tutarlıdır. Dış düzenleme, `reconcile` ile içeri alma ve çöp/restore aynı `record_from` yolunu kullanır.
- [ ] `MemoryService`: `home_upsert` (`expected_revision` CAS, `request_id` idempotans, `user_authored` makbuz, tek kasa yazıcı kilidi), `home_list`; yalnız onaylayıcı; `EntityLookup` (masaüstü kitlesi) girişi.
- [ ] `entity_lookup(query, audience, project)` → en çok 1 aday (katlanmış belirteç eşleşmesi, `durum ∈ {bosta, aktif}`), kitle süzgeci SQL'de önce; ip/mac/erişim hiçbir çıktıda yok.

**Acceptance / Checks:**
- [ ] Form: oluştur/düzenle/stale revizyon çakışması/çift gönderim; sır görünümlü değer reddi; ip/mac özel notta kalır, indeks çıktısında yok; paylaşım açıkken yalnız izinli alanlar; kitle matrisi (private cihaz motor aramasında yok).
- [ ] **Varlık indeksi tutarlılığı:** dış düzenleme (`facts`/`aliases` değişimi), `memory_rebuild_index` (varlıklar kayıtlardan geri gelir), çöpe taşıma ve restore, pasifleştirme, v17→v18 yükseltme; yetim/eski varlık satırı kalmaz.
- [ ] `cargo test -j 4 -p ultron-core --test memory_home --test memory_entities --test memory_migrations --test memory_search --test memory_index`; `cargo test -j 4 -p ultrond --test memory_home_service --test memory_service --test memory_recovery`.

**Security Notes:** Açık kullanıcı eylemi = yakalama yetkisi; ağ yoklaması yok; ip/mac motor yüzeyine çıkmaz. Commit: `feat(memory): ev envanteri şablonu ve varlık indeksini ekle`.

### Task 16: Sohbet geçmişinde anlamsal arama

**Scope / Owner:** `P5b-history-semantic` — Dalga E, Görev 12 sonrası; migration v19 sahibi.

**OWNS / Files:** Modify `crates/ultron-core/src/db/{mod,migrations}.rs` (v19 + kayıt; `search_messages` hibrit sarmalayıcı eklenir, mevcut imza/davranış korunur); Create `crates/ultron-core/src/db/history_embeddings.rs`, `crates/ultron-core/src/memory/history_index.rs`, Test `crates/ultron-core/tests/{history_embeddings,history_search_hybrid}.rs`.

**DO NOT TOUCH:** `messages_fts` şeması, `import/*`, retrieval, server.rs, `memory_embeddings`.

**Steps:**
- [ ] v19 tabloları; vektör yazma/sorgu (kitle yok: yalnız masaüstü onaylayıcı), 100.000 sınırı (en yeni), metin filtresi (20–2.000 karakter, yalnız user/assistant olayları).
- [ ] `history_index`: sınırlı arka plan doldurma (64'lük gruplar, boşta + model hazır, duraklat/sürdür, kalıcı imleç), yeni mesaj akışı, model değişiminde yeniden kuyruk, kapanışta iptal+bekleme; tur çalışırken ilerlemez.
- [ ] `Db::search_messages_hybrid(chat_id, query, mode, limit, embedder)`: FTS5 ∪ vektör RRF; sonuç `SearchHit.source` (Görev 5'teki tek yardımcı) ve `via` alanlarını doldurur; `lexical` modu veya anlamsal kapalıyken mevcut FTS5 sonuçları birebir.

**Acceptance / Checks:**
- [ ] `ScriptedEmbedder` (önceden belirlenmiş vektörler) ile anlamsal eşleşme, içe aktarılan (`claude-`/`chatgpt-`) sohbetler dahil; sınır aşımı; duraklat/sürdür; yeniden başlatmada imleçten devam; silinen sohbet vektörleri temizlenir; boş/özel karakter sorgusu.
- [ ] `cargo test -j 4 -p ultron-core --test history_embeddings --test history_search_hybrid --test memory_migrations`.

**Security Notes:** Sohbet metni zaten maskelidir; vektörler yalnız yerel DB'de; motor erişimi yok. Commit: `feat(history): sohbet geçmişi için anlamsal arama ekle`.

### Task 17: Varlık ipucunun istem bağlamına eklenmesi

**Scope / Owner:** `P5b-retrieval-hints` — Dalga E, Görev 12, 15 sonrası (`retrieval.rs` şeridinin ikinci sahibi).

**OWNS / Files:** Modify `crates/ultron-core/src/memory/retrieval.rs`, Test `crates/ultron-core/tests/memory_entity_hint.rs`.

**DO NOT TOUCH:** `entities.rs` şeması/sorgusu, `db/*`, prompts/handoff, session, server.

**Steps:**
- [ ] `retrieve_with` çıktısına en çok TEK satır ipucu: `entity_lookup` (Engine/Telegram kitlesi `admits` ile; çekirdek/proje kartından sonra, bütçe ve çit içinde, ≤ 160 karakter, `sanitize_untrusted`); yoksa/bütçe yoksa eklenmez (`truncated`).
- [ ] `InjectionLedger`: aynı `(id, revision)` ipucu native resume'da yinelenmez; yeni motor/oturum kitleyi yeniden hesaplar.
- [ ] `MemoryContext` biçimi/araç metni geriye uyumlu (ipucu mevcut bir öğe türü veya alan olarak; motor aracı çıktısı 5a testleriyle uyumlu).

**Acceptance / Checks:**
- [ ] "bir sunucu lazım/7/24/test makinesi" benzeri sentetik ihtiyaç → boşta cihaz ipucu; private/remote=false cihaz motor kitlesine ipucu vermez; durum `arizali/satildi` ipucu vermez; en çok 1 satır; ip/mac asla; 0 bütçede yok; çit kapatma/talimat taklidi içeren cihaz adı temizlenir.
- [ ] `cargo test -j 4 -p ultron-core --test memory_entity_hint --test memory_retrieval --test memory_prompt`; `cargo test -j 4 -p ultron-core handoff`; `cargo test -j 4 -p ultron-core prompts`.

**Security Notes:** İpucu veri çitindedir ve yetki vermez. Commit: `feat(memory): bağlama tek satırlık varlık ipucu ekle`.

### Task 18: Dosya ve ekran görüntüsü yakalama (çekirdek + daemon servisi)

**Scope / Owner:** `P5b-attachments` — Dalga E, Görev 6, 15 sonrası (`memory_service.rs` şeridinin ikinci sahibi).

**OWNS / Files:** Modify `crates/ultrond/src/{memory_service,memory_contracts}.rs`; replace iskele `crates/ultron-core/src/memory/attachments.rs`, Test `crates/ultron-core/tests/memory_attachments.rs`, `crates/ultrond/tests/memory_attachment_service.rs`, `crates/ultron-core/tests/fixtures/attachments/**` (sentetik minik png/pdf/txt).

**DO NOT TOUCH:** `vault.rs`/`reconcile.rs`/`receipts.rs` (Görev 6 ilkelleri çağrılır), policy, server.rs, desktop, kullanıcının gerçek dosyaları.

**Steps:**
- [ ] `attachments`: yol doğrulama (normal dosya; reparse/UNC/aygıt/`\\?\`/akım yolu yok), uzantı izin listesi, sihirli bayt eşleşmesi (png/jpg/webp/gif/pdf; metin: UTF-8 + kontrol karakteri denetimi), boyut sınırı (20 MiB; metin 1 MiB), metin türünde `has_secret` (reddet), SHA-256, görünen ad temizliği.
- [ ] `MemoryService::capture_file(request_id, path)`: doğrula → `Vault::write_attachment` → `write_attachment_snapshot` (`receipts/sources/<id>.md`) → özel `user` kartı (`facts.attachment_sha256/attachment_path`, gövde yalnız meta) + `File` makbuzu (`claim_status=user_authored`, `locator`=anlık görüntü) → tek kasa yazıcı kilidi, `request_id` idempotans, `capture_fingerprint` çizgisi. Çökme: operasyon kaydıyla toparlama; yetim ek dosya yalnız raporlanır (silinmez).
- [ ] Kart okunurken/yenilenirken `verify_attachment_binary` çağrılır; sorunlu kart içerik servis etmez; içerik FTS/embedding/prompt'a girmez; kart `private`, `remote_allowed=false`.

**Acceptance / Checks:**
- [ ] Uzantı/sihirli bayt uyuşmazlığı, 0 bayt, büyük dosya, sembolik bağ/junction/UNC/ADS, sır içeren `txt`, izinsiz tür, aynı dosya iki kez, kart yazımında çökme + yeniden başlatma.
- [ ] **Makbuz:** meta anlık görüntü `receipts/sources` altında okunabilir ve hash'i makbuzla eşleşir; **yeniden başlatma/`MemoryRefresh` sonrası** bağ korunur; **ikili değiştirilir/silinir** → sorun listesinde görünür, kart içeriği servis edilmez, düzeltilince temizlenir; kitle matrisi (motor göremez).
- [ ] `cargo test -j 4 -p ultron-core --test memory_attachments`; `cargo test -j 4 -p ultrond --test memory_attachment_service --test memory_service --test memory_home_service`.

**Security Notes:** İkili dosya maskelenemez: gizlilik, motor koruması, bütünlük doğrulaması ve "asla getirilmez" ilkesi savunmadır; arayüzde açıkça yazılır. Commit: `feat(memory): dosya yakalama servisini ekle`.

### Task 19: Seri entegrasyon — daemon, politika, IPC, ChatGPT içe aktarma

**Scope / Owner:** `P5b-integration` — koordinatör; Dalga F; Görev 2–18 sonrası.

**OWNS / Files:** Modify `crates/ultrond/src/{server,lib,turn_service}.rs`, `crates/ultron-core/src/policy/{mod,rules}.rs`, `crates/ultron-core/src/{lib,ipc}.rs` (yalnız kayıt/uyarlama), `crates/ultron/src/{main,commands}.rs` (CLI'ya yalnız gerekli salt-okunur komutlar: `ultron semantic status`, `ultron ledger today`), Test `crates/ultrond/tests/{second_brain_api,ledger_integration,semantic_integration,chatgpt_import_api}.rs` ve ilgili mevcut `tests/{memory_api,approvals,send_ack,restart,policy_integration}.rs`, `crates/ultron/tests/cli.rs`.

**DO NOT TOUCH:** Desktop, Telegram komut davranışı, gerçek kullanıcı config/vault/credential, başka lane diff'ini geri alma.

**Interfaces — Produces:**
- `State` açılışta/kapanışta: `Embedder` (config `semantic.enabled` ve doğrulanmış model varsa), `ModelStore` durumu, gömme indeksleyici, geçmiş indeksleyici, `LedgerWriter`; hepsi `shutdown().await` ile iptal+bekleme, tek örnek, kasa açılamazsa özellik güvenli kapalı.
- Yeni `Request` kolları (hepsi `require_approver`, boyut/sınır doğrulamalı, `Debug` scrub): `Semantic*`, `Ledger*`, `HomeDevice*`, `EntityLookup`, `InboxList`, `ImportChatgpt` (`reject_remote_path` + kasa içi yol reddi + `import_lock`, `spawn_blocking`), `MemoryCaptureFile` (`reject_remote_path`, normal dosya), `HistorySearch.mode`. `SemanticSetEnabled` config'i daemon mutex + benzersiz geçici dosya ile yazar (mevcut `config.toml` deseni).
- `Send` hedef sohbeti `chatgpt-` önekliyse Türkçe hatayla reddedilir (5a `claude-` davranışı kontrol edilip fark raporlanır).
- Politika: `capture-staging` dizini korumalı çalışma zamanı yoludur (`protect_vault_root` deseni); `models` dizini engellenmez ama kasa/staging korumaları değişmez.
- `select_summarizer` sonucu gün sonu özetine YALNIZ `day_summary=true` iken bağlanır (kapalıyken özetleyici ve kota yedeği hiç çağrılmaz); `LedgerSetDaySummary` config'i daemon mutex + geçici dosya deseniyle yazar; motor yoksa "motor yok" durumu görünür.
- **CLI geçmiş araması:** `ultron history search` (`crates/ultron/src/commands.rs`) şu an `connect_or_start` (requester) kullanır; `HistorySearch` onaylayıcıya taşındığı/`mode` aldığı için `connect_approver()` bağlantısına alınır, `--mode auto|lexical` eklenir ve sonuçta kaynak/`via` rozeti yazdırılır.
- Görev 5'in geçici "5b henüz bağlı değil" kolu kaldırılır; her 5b isteği gerçek işleyiciye gider.

**Acceptance / Checks:**
- [ ] **Gerçek CLI regresyonu:** gerçek daemon ile `crates/ultron/tests/cli.rs` içinde `ultron history search` onaylayıcı bağlantısıyla çalışır (`auto` ve `lexical`), requester bağlantısı reddedilir; `five_b_requests_are_all_wired` testi hiçbir 5b isteğinin "bağlı değil" döndürmediğini doğrular.
- [ ] **Özet izni:** `day_summary=false` iken sayaçlı sahte asıl+yedek özetleyiciye sıfır çağrı (gün dönümü ve `LedgerSummarizeDay` dahil); açıldığında bir çağrı.
- [ ] Requester/approver/engine-token matrisi yeni isteklerde; istemci yol/audience/sahiplik seçemez; `ImportChatgpt`/`MemoryCaptureFile` kasa içi/UNC/uzak yolu reddeder; eşzamanlı içe aktarma kilidi; eski approval/Send/quota/memory davranışları aynen.
- [ ] Gerçek `server::start` + `ScriptedEmbedder` + sentetik kasa: semantik kapalı→FTS5 aynen; açma→indirme (sahte HTTP)→doğrulama→hibrit arama→kapatma; günlük defter tur→satır→dosya→yeniden başlatmada çift yok; gün sonu özeti; envanter formu→ipucu; ChatGPT sentetik zip→salt okunur sohbetler→`Send` reddi→yeniden içe aktarma çoğaltmaz; dosya yakalama→kart.
- [ ] `cargo build -j 4 -p ultron-core --bin ultron-fake-cli`; `cargo test -j 4 -p ultrond --test second_brain_api --test ledger_integration --test semantic_integration --test chatgpt_import_api`; `cargo test -j 4 -p ultrond --test memory_api --test approvals --test send_ack --test restart --test policy_integration`; `cargo test -j 4 -p ultron-core --test policy`; `cargo test -j 4 -p ultron --test cli`; `cargo test -j 4 -p ultrond --features test-hooks`.

**Security Notes:** Tüm yollar gerçek uygulamadan geçer; yalnız UI engeli yeterli sayılmaz. Commit: `feat(ultrond): aşama 5b servislerini güvenli akışa bağla`.

### Task 20: Masaüstü kabuğu — komutlar, genel kısayol, yakalama penceresi (üç alt teslim)

**Scope / Owner:** `P5b-desktop-shell` — Dalga G, Görev 19 sonrası; Görev 21 ile paralel. Alt teslimler SIRALIDIR (20.1 → 20.2 → 20.3), her biri kendi kontrol noktasını geçmeden sonraki başlamaz. `Cargo.toml`/`Cargo.lock` şeridinin SON sahibi (8.2 → 11.2 → 20.1 → 20.2 → 20.3); 20.2 ve 20.3 kendi bağımlılıkları için `Cargo.toml`/`Cargo.lock` ile `build.rs`/komut-manifest (`permissions/**`) uyarlamalarını da kendileri yapar.

**DO NOT TOUCH (ortak):** Webview TS dosyaları, core/daemon, CSP gevşetme, fs/shell/http eklentileri, kullanıcının gerçek ayarları.

#### 20.1 Komutlar, izinler, staging ve seçiciler

**OWNS:** Modify `Cargo.toml`, `Cargo.lock`, `apps/desktop/src-tauri/Cargo.toml` (`rfd` veya Rust-tarafı dialog; tam sürüm), `apps/desktop/src-tauri/build.rs`, `apps/desktop/src-tauri/src/{lib,commands,bridge}.rs`, `apps/desktop/src-tauri/capabilities/default.json`, `apps/desktop/src-tauri/permissions/**`, Create `apps/desktop/src-tauri/src/staging.rs`, Modify `apps/desktop/AGENTS.md` (tarihli not: dialog yalnız Rust tarafında, webview'e verilmez), Test `apps/desktop/src-tauri/tests/{bridge,security_contract}.rs`.

- [ ] Yeni bridge komutları yalnız onaylayıcı bağlantısıyla (admin `matches!` listesi): `semantic_*`, `ledger_*` (`ledger_set_day_summary` dahil), `home_device_*`, `entity_lookup`, `inbox_list`, `history_search` modu, `import_chatgpt_pick` (Rust'ta yerel iletişim kutusu → yol doğrudan daemon'a, webview'e dönmez), `capture_pick_file`, `capture_attachment(token)`, `stage_pasted_image(bytes)`.
- [ ] `staging`: `capture-staging` altında belirteç tablosu (tek kullanım, 60 sn, boyut/uzantı ön kontrolü), TTL süpürücü, işlem sonu silme; sürükle-bırak yolları yalnız Rust pencere olayında alınır.
- **Kontrol noktası 20.1:** `cargo test -j 4 -p ultron-desktop --test bridge --test security_contract` (requester mutasyon yapamaz; webview yol veremez; belirteç tekrar/süre/boyut testleri; komut/permission/capability manifestleri eşleşir); `cargo clippy -j 4 -p ultron-desktop --all-targets -- -D warnings`.

#### 20.2 Genel kısayol ve ayar dosyası

**OWNS:** Modify `Cargo.lock`, `apps/desktop/src-tauri/Cargo.toml` (`tauri-plugin-global-shortcut`), `apps/desktop/src-tauri/build.rs` ve `permissions/**` (kısayol komutları), `src/{lib,commands}.rs` (yalnız kısayol komutları), Create `apps/desktop/src-tauri/src/shortcut.rs`, Test `apps/desktop/src-tauri/tests/shortcut.rs`.

- [ ] `desktop-settings.json` (atomik, doğrulamalı): değiştirici zorunlu, `Ctrl+Alt+harf/rakam` ve çıplak Win reddi, bilinen sistem kısayol listesi; kayıt/kaldırma/yeniden kayıt; başarısızlık görünür `ShortcutStatus{state, reason}`; panik/çökme yok; uygulama içi `Ctrl+Shift+N` bağımsız; varsayılan KAPALI; webview'e `global-shortcut:*` izni verilmez.
- **Kontrol noktası 20.2:** `cargo test -j 4 -p ultron-desktop --test shortcut --test security_contract` (doğrulama matrisi, meşgul kısayol kaydı başarısızlığı çökertmez, ayar dosyası bozuk/eksik).

#### 20.3 Yakalama penceresi, capability ve ekran görüntüsü

**OWNS:** Modify `Cargo.lock`, `apps/desktop/src-tauri/Cargo.toml` (`png`, `windows-sys` GDI), `apps/desktop/src-tauri/build.rs`, `tauri.conf.json`, `src/{lib,commands}.rs` (yalnız capture komutları), `permissions/**` (yeni capture izinleri), Create `apps/desktop/src-tauri/capabilities/capture.json`, `apps/desktop/src-tauri/src/capture.rs`, Test `apps/desktop/src-tauri/tests/capture_window.rs`.

- [ ] İkinci pencere (`capture`; küçük, always-on-top, skip-taskbar, tek örnek, yerel `?pencere=yakala` URL). `capture.json` YALNIZ yedi komutu (+ aşağıdaki uyandırma olayı için dinleme izni) içerir: `memory_capture`, `capture_pick_file`, `capture_attachment`, `stage_pasted_image`, `capture_screenshot`, `capture_take_drop_tokens`, `capture_close`; pencere izinleri (`core:window:allow-close/hide`) verilmez, kapatma/gizleme `capture_close` komutuyla yapılır. **`memory_capture` ana pencerede `default.json`'da kalır** (mevcut QuickCapture bozulmaz); capture'a özgü altı komut `default.json`'a EKLENMEZ. **Sürükle-bırak belirteci teslimi:** belirteçler yalnız komut DÖNÜŞ DEĞERİYLE verilir (`capture_take_drop_tokens()` → `[{token, görünen_ad, boyut}]`, çağrı tek kullanımlık boşaltma). Rust, bırakma olayında yolları işleyip belirteçleri staging tablosuna koyar ve capture penceresine yalnız YÜKSÜZ (belirteç/yol taşımayan) bir uyandırma olayı yollar (`emit_to("capture", ...)`); bunun için `capture.json`'a yalnız olay dinleme izni eklenir ve ana pencere bu olayı almaz/dinleyemez (test).
- [ ] Ekran görüntüsü: pencere gizle → 250 ms → ana monitör GDI → `png` → staging (20 MiB aşımı hata, sessiz küçültme yok) → dosya yakalama hattı.
- **Kontrol noktası 20.3:** `capture_window.rs` testleri **gerçek `capture` etiketli pencere** (Tauri test çalışma zamanı) üzerinden: yedi komutun tamamı çalışır; `memory_capture` ana pencereden de çalışır, diğer altısı ana pencereden REDDEDİLİR; belirteç yalnız `capture_take_drop_tokens` dönüş değerinde bulunur (olay yükünde yok), ana pencere uyandırma olayını alamaz; ana-pencere-yalnız komutlar (`resolve_approval`, `memory_update`, `memory_delete`, `import_*`, `set_*_settings` vb.) REDDEDİLİR; capability dosyası komut kümesi tam eşleşir (ne eksik ne fazla); ana pencere `capture_*` komutlarını çağıramaz; `cargo test -j 4 -p ultron-desktop --test capture_window --test bridge --test security_contract`; `cargo build -j 4 -p ultron-desktop`; `cargo clippy -j 4 -p ultron-desktop --all-targets -- -D warnings`.

**Security Notes:** Webview'e dosya yolu, token, `global-shortcut:*` veya genel dialog izni verilmez. Commit'ler: `feat(desktop): komut, staging ve seçici köprüsünü ekle`, `feat(desktop): genel kısayol ayarını ekle`, `feat(desktop): yakalama penceresini ekle`.

### Task 21: Masaüstü TS köprüsü, durum ve rotalar

**Scope / Owner:** `P5b-desktop-bridge` — Dalga G, Görev 19 sonrası; Görev 20 ile paralel.

**OWNS / Files:** Modify `apps/desktop/src/lib/{bridge.ts,bridge.test.ts,securityBridge.test.ts}`, `apps/desktop/src/state/{router.ts,store.ts}` ve ilgili testleri; Create `apps/desktop/src/lib/bridge5b.ts` (yeni DTO tipleri, sahte köprü verisi yalnız testte).

**DO NOT TOUCH:** Ekran/özellik bileşenleri, `src-tauri`, `Shell.tsx`.

**Steps:**
- [ ] Görev 5/19 sözleşmelerinin TS tipleri ve `call(...)` sarmalayıcıları (`semantic*`, `ledger*`, `homeDevice*`, `entityLookup`, `inboxList`, `importChatgptPick`, `captureAttachment`, `stagePastedImage`, `captureScreenshot`, `shortcut*`), sahte köprü (`opts`) eşdeğerleri; hata metinleri Türkçe (`describeBridgeError`).
- [ ] Rota: `/ev` (Ev envanteri) `Route`'a eklenir; `parseRoute`/testler; `?pencere=yakala` ayrıştırması yardımcı olarak (sahibi Görev 25'tir, burada yalnız saf yardımcı).
- [ ] `SearchHit.source`/`via` TS tipleri ve geriye uyum (alan yoksa varsayılan `live`/yok); `ledgerSetDaySummary`.
- [ ] Köprü testleri: bilinmeyen alan, boyut sınırı, yol alan bileşenlerin webview'de yol göstermemesi.

**Acceptance / Checks:**
- [ ] `npm --prefix apps/desktop run typecheck`; `npm --prefix apps/desktop run lint`; `npm --prefix apps/desktop run test -- src/lib/bridge.test.ts src/lib/securityBridge.test.ts src/state`.

**Security Notes:** Webview yalnız Tauri komutlarıyla konuşur; token/yol yok. Commit: `feat(desktop): aşama 5b köprü tipleri ve rotası`.

### Task 22: Bugün ekranı uyarlaması

**Scope / Owner:** `P5b-desktop-today` — Dalga H, Görev 20, 21 sonrası.

**OWNS / Files:** Modify `apps/desktop/src/screens/Today.tsx`; Create `apps/desktop/src/features/today/**` (`LedgerToday.tsx`, `DaySummary.tsx`, `SuggestionsStrip.tsx`, `InboxCards.tsx`, `Heatmap.tsx`, `today.css`, testler), `apps/desktop/e2e/today5b.spec.ts`; **`apps/desktop/src/KitchenSink.tsx` ve `e2e/ui.spec.ts` TEK sahibi bu görevdir** (Görev 23–25 yalnız `src/ui/` altına yeni bileşen eklerse katalog girişini buraya talep eder; özellik klasörleri kataloğa girmez).

**DO NOT TOUCH:** Onay gelen kutusu/kota şeridi davranışı, `Shell.tsx`, bridge dosyaları, Settings, memory feature klasörü (yalnız mevcut `SuggestionList` eylemleri çağrılır/yeniden kullanılır).

**Steps:**
- [ ] Bölümler (planın "Bugün ekranı" kararı): Bugün biten işler (ajan etiketi görünür), Gün sonu özeti ("ajan üretimi, doğrulanmadı", yoksa "şimdi özetle" düğmesi yalnız gün sonu özeti izni AÇIKSA ve motor varsa; kapalıyken düğme yerine "Gün sonu özeti kapalı; Ayarlar'dan açılır" notu), Bekleyen öneriler (sayı + hızlı kabul/ret, düzenleme adayı Hafıza'ya yönlendirir), Gelen kutusu kartları (≤ 5), Isı haritası (28 gün, ≤ 12 proje + diğer, `table` eşdeğeri, tokenlı renk ölçeği, grafik kütüphanesi yok).
- [ ] Gerçek yükleme/boş/hata durumları (daemon yok, defter kapalı, özet motoru yok); sahte veri yok; geç yanıt yeni durumu ezmez; 3 sn yoklama yalnız sekme görünürken (Hafıza deseni).
- [ ] Masaüstü + 390 px, klavye/odak, `prefers-reduced-motion`, Türkçe metin; mevcut `summaryLine` testleri korunur.

**Acceptance / Checks:**
- [ ] `npm --prefix apps/desktop run typecheck`; `npm --prefix apps/desktop run lint`; `npm --prefix apps/desktop run test -- src/features/today src/screens`; `npm --prefix apps/desktop run build`; `npm --prefix apps/desktop run e2e -- today.spec.ts today5b.spec.ts`.
- [ ] E2E fake bridge masaüstü ve 390 px: defter/özet/öneri/gelen kutusu/ısı haritası; fake görüntüsü gerçek daemon kanıtı sayılmaz (Görev 26'da ayrıca doğrulanır).

**Security Notes:** Ajan metni her yerde etiketli; kullanıcı kodu çalıştırılmaz (HTML/`javascript:`). Commit: `feat(desktop): bugün ekranını defter ve hafızayla uyarla`.

### Task 23: Ayarlar — anlamsal arama, kısayol, ChatGPT içe aktarma, geçmiş arama

**Scope / Owner:** `P5b-desktop-settings` — Dalga H, Görev 20, 21 sonrası.

**OWNS / Files:** Modify `apps/desktop/src/screens/Settings.tsx`, `apps/desktop/src/features/sidebar/SidebarSearch.tsx` (+ test); Create `apps/desktop/src/features/semantic/**` (`SemanticSettings.tsx`, `ShortcutSettings.tsx`, `ChatgptImport.tsx`, testler), `apps/desktop/e2e/settings5b.spec.ts`.

**DO NOT TOUCH:** Bridge dosyaları, `Shell.tsx`, `src-tauri`, mevcut Telegram/politika/çöp ayar bileşenleri.

**Steps:**
- [ ] **Anlamsal arama:** durum (`kapalı/indiriliyor %/doğrulanıyor/hazır/başarısız/limit aşıldı`), toplam indirme boyutu (seçilen artefaktın tablosundan `SemanticStatus` ile gelir, kodda sabit yazılmaz) ve disk yeri, "Etkinleştir ve indir" açık tıklaması, iptal/sürdür, hata kodunun Türkçe karşılığı, "Anlamsal aramayı kapat"; kapalıyken Hafıza/geçmiş aramada "anlamsal arama kapalı" ibaresi.
- [ ] **Genel kısayol:** etkinleştirme anahtarı, tuş kaydı alanı, doğrulama mesajları, kayıt durumu (başarısız → gerekçe), "uygulama çalışırken geçerli" notu; varsayılan kapalı.
- [ ] **Gün sonu özeti izni:** varsayılan KAPALI anahtar; açılırken onay metni birebir "Günün iş defteri satırları seçili özetleyici motora (agy veya Claude Haiku) gönderilir; kota harcar."; açıkça onaylanmadan `LedgerSetDaySummary` gönderilmez; kapatma anında etkindir.
- [ ] **ChatGPT içe aktarma:** "ChatGPT dışa aktarımını seç…" düğmesi (yerel iletişim kutusu Rust'ta); sonuç raporu (konuşma/mesaj/atlanan/kesilen/maskelenen/ayrışan); eşzamanlı çalışma uyarısı; sahte ilerleme yok.
- [ ] `SidebarSearch`: `mode=auto` (hazırsa hibrit); her sonuçta kaynak rozeti (`source`: canlı / Claude içe aktarma / ChatGPT içe aktarma) ve `via` rozeti; anlamsal kapalıyken eski davranış ve "anlamsal arama kapalı" ibaresi.

**Acceptance / Checks:**
- [ ] `npm --prefix apps/desktop run typecheck`; `npm --prefix apps/desktop run lint`; `npm --prefix apps/desktop run test -- src/features/semantic src/features/sidebar src/screens`; `npm --prefix apps/desktop run build`; `npm --prefix apps/desktop run e2e -- settings5b.spec.ts quota-settings.spec.ts`.
- [ ] Masaüstü ve 390 px; çift tık/yarış (indirme başlat/iptal), geç yanıt ezmesi, hata durumları gerçek backend metniyle.

**Security Notes:** İndirme yalnız açık tıklamayla; dosya yolu webview'de görünmez. Commit: `feat(desktop): ayarlara anlamsal arama, kısayol ve chatgpt içe aktarma ekle`.

### Task 24: Ev envanteri ekranı

**Scope / Owner:** `P5b-desktop-home` — Dalga H, Görev 20, 21 sonrası.

**OWNS / Files:** Create `apps/desktop/src/screens/Home.tsx`, `apps/desktop/src/features/home/**` (liste, form, "ihtiyacını yaz" kutusu, testler), `apps/desktop/e2e/home.spec.ts`; Modify `apps/desktop/src/Shell.tsx`, `apps/desktop/src/features/sidebar/AppSidebar.tsx`.

**DO NOT TOUCH:** Bridge/router dosyaları (Görev 21), Settings, memory feature klasörü, `src-tauri`.

**Steps:**
- [ ] `/ev` ekranı: cihaz listesi (ad, durum, ne işe yarar), ekle/düzenle formu (sabit alanlar; `durum` seçimi; "motorlarla paylaş" varsayılan kapalı ve etkisi açıklanır: ip/mac/erişim paylaşılmaz; sır görünümlü değer için daemon reddi satır içi gösterilir), revizyonlu düzenleme (stale çakışma), Ultron çöpüne taşı (mevcut çöp arayüzü), "ihtiyacını yaz" → `EntityLookup` (masaüstü kitlesi, tek eşleşme).
- [ ] Not içeriği Markdown/HTML/`javascript:` çalıştırmaz; boş/loading/error/conflict gerçek backend sonucu.
- [ ] Kenar çubuğu girişi ve rota; masaüstü + 390 px, klavye/odak, reduced motion.

**Acceptance / Checks:**
- [ ] `npm --prefix apps/desktop run typecheck`; `npm --prefix apps/desktop run lint`; `npm --prefix apps/desktop run test -- src/features/home src/Shell`; `npm --prefix apps/desktop run build`; `npm --prefix apps/desktop run e2e -- home.spec.ts shell.spec.ts`.
- [ ] Form: oluştur/düzenle/çakışma/sır reddi/çift gönderim/silme hatası.

**Security Notes:** Ağ keşfi veya "tara" düğmesi YOKTUR. Commit: `feat(desktop): ev envanteri ekranını ekle`.

### Task 25: Yakalama penceresi arayüzü (metin, dosya, ekran görüntüsü, yapıştırma)

**Scope / Owner:** `P5b-desktop-capture-ui` — Dalga H, Görev 20, 21 sonrası.

**OWNS / Files:** Create `apps/desktop/src/screens/CaptureWindow.tsx`, `apps/desktop/src/features/capture/**` (testler dahil), `apps/desktop/e2e/capture.spec.ts`; Modify `apps/desktop/src/{main.tsx,App.tsx}` (yalnız `?pencere=yakala` dallanması).

**DO NOT TOUCH:** Bridge/router, Settings, Shell/Sidebar, `src-tauri`, mevcut `QuickCapture.tsx` uygulama içi diyaloğu (yeniden kullanılabilir mantık içe aktarılır, davranışı değişmez).

**Steps:**
- [ ] Küçük pencere: metin/link (5a `MAX_CAPTURE_BYTES` sınırı, Kaydet = açık eylem, Escape yazmaz), dosya seç (Rust diyalogu), sürükle-bırak (belirteç), ekran görüntüsü düğmesi (açık tıklama; durum "pencere gizleniyor"), Ctrl+V ile görüntü yapıştırma (yalnız paste olayı; otomatik pano okuma yok); önizleme küçük resim yalnız yerel `blob:`/`data:` (CSP `img-src 'self' data:`; gevşetme yok).
- [ ] Sonuç: kart oluşturuldu/hata gerçek yanıttan; ikili dosya için "içerik taranamaz, yalnız yerelde, özel" uyarısı; sır reddi mesajı; çift gönderim/yarış; kapanışta odak geri verilir.
- [ ] Erişilebilirlik: odak tuzağı, status/alert, reduced motion; 390 px görünüm.

**Acceptance / Checks:**
- [ ] `npm --prefix apps/desktop run typecheck`; `npm --prefix apps/desktop run lint`; `npm --prefix apps/desktop run test -- src/features/capture src/features/memory`; `npm --prefix apps/desktop run build`; `npm --prefix apps/desktop run e2e -- capture.spec.ts memory.spec.ts`.
- [ ] Fake köprü ile yakalama akışları; gerçek Tauri/daemon doğrulaması Görev 26'da sentetik kasa ile.

**Security Notes:** Webview yol/token üretmez; yapıştırma yalnız kullanıcı eylemiyle. Commit: `feat(desktop): yakalama penceresi arayüzünü ekle`.

### Task 26: Birleşik kabul, bağımsız incelemeler ve rapor

**Scope / Owner:** `P5b-acceptance` — koordinatör; Dalga I, tüm görevler sonrası. Bu plan worker'ı kod/güvenlik incelemesi, build veya canlı test yürütmez.

**OWNS / Files:** Create `crates/ultrond/tests/second_brain_acceptance.rs`, `docs/reports/<tarih>-asama5b-kabul.md`; checklist güncellemesi için bu plan; README Durum bölümü yalnız doğrulanan maddelerle (5a deseni). Kod bulguları sahibine geri gider.

**DO NOT TOUCH:** Gerçek kullanıcı kasası/DB/mesaj/credential, canlı model/Telegram, gerçek model indirme (ayrı, elle, kullanıcı onaylı), provider/deploy.

**Acceptance / Checks:**
- [ ] İzole `ULTRON_HOME` + açık geçici kasa + `ScriptedEmbedder` + sahte HTTP + fake motorlar ile birleşik senaryo: anlamsal kapalı→FTS5 5a ile aynı; açma/indirme/doğrulama/hibrit/kapatma; gizli not hibritte yok; defter tur→dosya→yeniden başlatmada tek satır; yavaş özetleyici turu bloklamaz; gün sonu özeti bir kez; envanter→ipucu (private = ipucu yok); ChatGPT sentetik zip→salt okunur→çoğalma yok; dosya yakalama kartı; kısayol doğrulama; 5a kabul testleri (`memory_acceptance`) yeşil.
- [ ] **Rebuild iki ayrı kontrol:** (i) Görev 7/12 testi: `memory_rebuild_index` sonrası vektörler silindi VE yeniden kuyruğa alındı, bitince aynı isabetler; (ii) Görev 15 testi: aynı kayıtlardan varlık satırları yeniden kuruldu. Birleşik kabul ikisini ayrı ayrı çalıştırır ve raporlar.
- [ ] Kapanış denetimleri: `İSKELE (aşama 5b` araması sıfır sonuç; hiçbir 5b isteği "bağlı değil" dönmez; gün sonu özeti izni kapalıyken uzak/yedek motora sıfır çağrı (birleşik testte); `ultron history search` gerçek CLI testi yeşil; ek makbuzu/ikili bütünlük ve ChatGPT zip/graf düşmanca testleri yeşil; Görev 1 raporundaki çalışma zamanı/artefakt kararı koda yansımış (`ARTIFACTS` tablosu ile rapor eşleşir).
- [ ] `cargo build -j 4 -p ultron-core --bin ultron-fake-cli`; `cargo test -j 4 --workspace`; `cargo clippy -j 4 --workspace --all-targets -- -D warnings`; `cargo test -j 4 -p ultrond --test second_brain_acceptance`; `cargo test -j 4 -p ultrond --features test-hooks`; `cargo build -j 4 -p ultron-core --no-default-features`; `cargo test -j 4 -p ultron-desktop --test bridge --test security_contract`; masaüstü `typecheck`, `lint`, `test`, `build`, `e2e` (today/today5b/settings5b/home/capture/memory/shell). Eşzamanlı yük altında geçici hata tek başına yeniden koşulup ayrı sınıflandırılır; yeni hata eski başarısızlıkla karıştırılmaz.
- [ ] Gerçek Tauri + gerçek daemon + sentetik kasa ile ekran doğrulaması (Bugün, Ev, Ayarlar, Yakalama penceresi; masaüstü ve 390 px; reduced motion; genel kısayol kayıt/başarısızlık). Yapılamazsa **Not run** yazılır, fake-bridge görüntüsü yerine geçmez.
- [ ] Gerçek model dosyalarıyla elle duman testi (kullanıcı onayı ve indirme kabulüyle, `#[ignore]` test) yalnız ayrı bölümde; yapılmadıysa **Not run**. Görev 1 ölçümleri rapora bağlanır.
- [ ] Koordinatör birleşik diff'i `git diff --no-ext-diff --no-textconv <kabul-edilen-başlangıç> -- <sahipli-yollar>`, `git diff --cached ...`, unstaged ve `git ls-files --others --exclude-standard` ile sunar; başlangıçtaki diğer writer/kullanıcı diff'leri ayrı.
- [ ] İki bağımsız **salt okunur** native inceleme aynı turda, uygun yüksek efor: biri doğruluk/regresyon/sözleşme, biri güvenlik/yetki/veri bütünlüğü (Review Focus kapsanır; yeni IPC, indirme, ChatGPT ayrıştırıcı, yakalama/staging, kısayol, defter yazıcısı, hibrit süzgeç). Reviewer dosya yazmaz, state değiştirmez. Geçerli P0/P1/P2 düzeltilir, ilgili test ve etkilenen inceleme yinelenir; bağımsız inceleme yoksa açık engel.
- [ ] `docs/reports/<tarih>-asama5b-kabul.md`: revizyon/kapsam, 5b sonrası kapsam dışı maddeler, gömme kararı ve ölçümler, komut/sonuçlar, sentetik/canlı ayrımı, masaüstü/dar pencere kanıtı, iki incelemenin bağımsızlığı ve bulguları, kaynak/maskeleme/çöp/kurtarma kanıtı, bilinen sınırlar; **Passed / Findings / Not run / Not applicable** doğru kullanılır (5a raporu biçimi). Kalan riskler: yerel-kod çökmesi (ort), sır maskeleme best-effort, ikili ekler maskelenemez, kısayol çakışmaları, OS izolasyonu/TOCTOU, 5a artıkları.
- [ ] Kapanmayan kapsam (ör. kısayol varsayılanı, motor aracı yetenek boşlukları, gerçek model duman testi) tamamlandı diye işaretlenmez. Commit: `test(memory): aşama 5b birleşik kabulünü doğrula`.

**Security Notes:** Rapor gerçek not/PII/dosya yolu/sır içermez; başarılı entegrasyon taklit edilmez.

## Açık Sorular / Kullanıcı Kararı Gerekenler

Yalnız kullanıcıya ait seçimler; her birinin önerilen varsayılanı plana işlenmiştir ve cevap gelene kadar o uygulanır.

1. **Model indirme kabulü:** Boyut Görev 1'in seçtiği artefakta bağlıdır: FP32 toplam 487.352.503 bayt ≈ **465 MiB**, (CPU destekliyor ve kalite kapısını geçerse) INT8 ≈ **129 MiB**; model yüklüyken bellek ölçülecek (tahmin 0,5-1 GiB). *Öneri:* kabul; varsayılan KAPALI, Ayarlar'da gerçek boyut gösterilir ve açık tıklamayla indirilir, dilediğinde silinebilir.
2. **Genel kısayol varsayılanı:** `Ctrl+Shift+N` Chrome gizli pencere/Explorer yeni klasör ile çakışır; `Ctrl+Alt+<harf>` Türkçe Q klavyede AltGr'dir (yazım bozulur); `Ctrl+Shift+Space` VS Code/Office'te kullanılır. *Öneri:* özellik varsayılan KAPALI; açılınca önerilen değer **`Ctrl+Shift+F9`** (klavye düzeninden bağımsız, AltGr yok; Visual Studio'da "tüm kesme noktalarını sil" olduğu için Visual Studio kullanıyorsan başka tuş seç; bu çakışma bilgisi doğrulanmadı). Çakışma garantisi verilmez; kayıt başarısızlığı görünür gösterilir.
3. **Gün sonu özeti (varsayılan KAPALI):** Açarsan günün defter satırları seçili özetleyici motora (agy/Claude Haiku) gönderilir ve kota harcanır (günde 1 çağrı). *Öneri:* kapalı kal; istersen Ayarlar'daki açık izinle aç. Kapalıyken defter satırları yine yazılır, yalnız gün sonu paragrafı üretilmez ve hiçbir motora çağrı yapılmaz.
