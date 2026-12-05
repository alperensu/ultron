# Aşama 5a (İkinci Beyin) Kabul Raporu
Tarih: 2026-12-05

## 1. Özet
- Aşama 5a'nın sentetik yerel işlevsel kabulü yeşil: birleşik kabul testleri, workspace kapıları, masaüstü kapıları ve son birleşik incelemenin bulguları kapandı.
- Son birleşik inceleme 5c022e8 üzerinde yapıldı; sonrasında G12 düzeltmeleri uygulandı ve ilgili kapılar yeniden koşuldu.
- Canlı Claude hafıza araç turu GEÇTİ; canlı Codex turu ilk koşuda başarısız oldu, düzeltme sonrası GEÇTİ. Canlı Telegram ve gerçek webview elle kontrolü **Not run**.
- Release `ultrond` ve `ultron` nihai çalışma ağacından yeniden derlendi (13:46); kullanıcının daemon'u bu sürümle yeniden başlatıldı. `ultron status`: "ultrond çalışıyor", çalışan tur 0, varsayılan motor claude.
- Bu rapor, G12 kabul testleri ve son inceleme düzeltmeleriyle birlikte `test(memory): aşama 5a birleşik kabulünü doğrula` commit'inde yer alır.

## 2. Revizyon ve kapsam
| Alan | Değer |
|---|---|
| Plan | cc99cf2 (`docs/superpowers/plans/2026-11-18-asama5a-ikinci-beyin.md`) |
| Karar kayıtları | da2f56a |
| İncelenen revizyon | 5c022e8 (son birleşik inceleme) + G12 düzeltmeleri (bu kabul commit'inde) |
| Kabul testi dosyası | `crates/ultrond/tests/memory_acceptance.rs` (7 test; `test-hooks` ile 9), `crates/ultrond/tests/live_memory_acceptance.rs` (2 `#[ignore]` canlı test) |

Commit zinciri (origin/main):

| Commit | Kapsam |
|---|---|
| f177322 | G1 |
| e8c8f71 | Dalga B (G2, G3, G4, G7) |
| cdad66d | Dalga C (G5, G6, text_guard) |
| 6d8a88f | G9 |
| 735719c | G8 (komut ayrıştırıcı) |
| fa6cd39 | G10 + G11 |
| c3c7c2c, f4118a9, c9f58d8, 3944ed5, 3d79d36, 5c022e8 | README ve son düzeltmeler |

### 5b sınırı (kapsam dışı, yapılmadı)
- Yerel embedding, günlük defter, ChatGPT içe aktarma.
- İşletim sistemi genel kısayolu.
- Dosya ve ekran görüntüsü yakalama.

Bu maddeler 5a raporunda "yapıldı" olarak gösterilmez. Kısayol 5a'da yalnız uygulama içi kısayol ve komut paleti olarak kabul edildi.

### Kasa yolu kararı
- Kasa yolu yapılandırılabilir `~/harness-brain/` olarak belirlendi (spec'e uygun, Obsidian gibi editörlerle açılabilir).
- Otomatik Git ve push yok.
- Özel `vault_path` durum dizini (`paths.root`) altında kabul edilmez; kasa, kasa içi veya kasa üstü cwd/proje yolları reddedilir.
- Oluşturulan kasa boş.

## 3. Otomatik kapılar
Final çalışma ağacında koordinatör tarafından koşuldu.

| Kontrol | Sonuç |
|---|---|
| `cargo clippy -j 4 --workspace --all-targets -- -D warnings` | Passed (0 uyarı) |
| `cargo test -j 4 --workspace` | Passed (82 test paketi "ok") |
| `cargo test -j 4 -p ultrond --features test-hooks` | Passed (koordinatör, yük yokken tek başına: çıkış 0, 27 paket, 369 test, 0 hata). Not: eşzamanlı yük altındaki bir koşuda `telegram::client::tests::timeout_connection_refused_and_uncertain_delivery` düştü (186/187; 50 ms zaman aşımı/150 ms gecikme ile retry sayımı); yalnız bu test tek başına 3 kez koşulunca 2'si geçti. Dosya 2026-11-17'den beri değişmedi (Aşama 4): önceden var olan zamanlama kararsızlığı, 5a regresyonu değil; ayrı iş olarak deterministik hale getirilmeli. |
| `cargo test -j 4 -p ultrond --test memory_acceptance` | Passed (7) |
| `cargo test -j 4 -p ultrond --features test-hooks --test memory_acceptance` | Passed (9) |
| `cargo test -p ultron-desktop --test bridge --test security_contract` | Passed (bridge testi gerçek daemon ve geçici kasa ile) |
| `cargo build -j 4 -p ultron-core --bin ultron-fake-cli` | Passed |
| Masaüstü `tsc --noEmit`, `eslint` | Passed |
| Masaüstü `vitest` | Passed (122/122) |
| Masaüstü `e2e` (memory.spec, 390 px ve masaüstü) | Passed (36/36, fake bridge) |
| `live_memory_acceptance` (`#[ignore]`) | Ayrıca bölümde (sentetik değil, kullanıcı onayıyla) |

Ayrı not: `cargo test -j 4 --workspace` çalıştırmalarında eşzamanlı yük altında geçici zaman aşımı ve derleme hataları görüldü; tekrar koşularında geçti. Bu geçici hatalar başka düzenlemelerle çakıştı; yeni hata olarak sınıflandırılmadı.

## 4. Sentetik kabul testleri (kabul maddesi -> test)
Bu testler geçici `ULTRON_HOME`, geçici kasa, fake motorlar ve fake Telegram/Ollaya ile koşuldu. Gerçek kullanıcı kasası, veritabanı veya mesajı kullanılmadı.

| Kabul maddesi | Test | Sonuç |
|---|---|---|
| Masaüstü capture, `/not` -> makbuz -> disk -> FTS -> dar motor aracı -> prompt bütçesi ve çiti | `capture_to_engine_tool_and_prompt_respects_audience_and_budget` | Passed |
| Tur -> bekleyen öneri -> masaüstü/Telegram karar; yavaş özetleyici turu bloklamaz | `with_hooks::slow_summarizer_never_blocks_the_turn_and_suggestions_resolve_once_per_channel` | Passed |
| Kaynaksız öneri yok; Telegram onayı idempotent, masaüstü ile çakışmada tek not | `unsourced_suggestions_never_exist_and_telegram_approval_is_idempotent_with_desktop` | Passed |
| Dış düzenleme, taşıma, silme ve indeks yeniden kurma uzlaştırması | `external_edit_move_delete_and_index_rebuild_reconcile` | Passed |
| Dosya ile indeks commit arası çökme; daemon restart ile kurtarma, ikinci dosya yok | `crash_between_file_and_index_commit_is_recovered_by_daemon_restart` | Passed |
| Sorun listesi: karantina dosyası listelenir, düzeltilince temizlenir | `problems_list_a_quarantined_file_and_clear_after_it_is_fixed` | Passed |
| Çöp ve geri yükleme; arama ve motor aracı tutarlı | `trash_and_restore_keep_search_and_engine_tool_consistent` | Passed |
| Ask + %100 gölge skoru hâlâ insan kararı bekler; hatalı model sessiz atlanır | `with_hooks::ask_with_perfect_shadow_score_still_waits_for_a_human_and_unavailable_model_is_skipped` | Passed |
| Kasa okuma: shell cat/type/Get-Content, Read/Grep, sahte memory araçları ve FileWrite/FileDelete reddedilir | `full_access_and_fake_tool_attempts_to_read_the_vault_are_denied` | Passed |
| Yalnız görünür notlar daemon, Telegram ve motor kapsamında | `memory_acceptance.rs` içindeki görünürlük testleri | Passed |
| Restart sonrası masaüstü onay/ret ikinci not üretmez | `unsourced_suggestions_never_exist_and_telegram_approval_is_idempotent_with_desktop` | Passed |
| Kanıt onarımı: makbuz bağlantısı düşünce yeniden kurulur | `unchanged_upsert_restores_dropped_receipt_link_and_evidence`, `refresh_heals_evidence_after_receipt_source_is_restored_without_note_edit` | Passed |
| Eski makbuz, sonradan eklenen olaylardan etkilenmez | `old_turn_receipt_is_stable_after_many_newer_events`, `delayed_job_after_many_newer_events_still_stores_suggestion` | Passed |
| Yavaş özetleyici final mesajı beklettirmez | Yukarıdaki `slow_summarizer_never_blocks_the_turn...` ilk yarısı (Send tamamlanır) | Passed (yalnız Send; Telegram ağ geçidi bu testte yok) |

Kapsanmayanlar (neden):
- Telegram "final" mesajının yavaş özetleyiciyi beklememesi: daemon içi Telegram ağ geçidi bot belirteci ve ağ gerektirdiği için yalnız Send tamamlanması test edildi.
- "Eski generation yeni turu ezmez": birim düzeyinde kapsanıyor, bu kabul testinde yok.
- Tam motor politikası gerçek Claude hook'u üzerinden sınanmadı; policy katmanı (`PolicyCheck`/`evaluate`) sınandı.

## 5. Güvenlik ve sınır düzeltmeleri (kanıt)
Son güvenlik düzeltmeleri tek tek test edildi; ilgili testler yalnız geçici dizin kullanır.
- Kasa atası, kasa içi ve kasa üstü cwd/proje yolları: Send, resume, proje kaydı ve katalog içe aktarmada reddedilir.
- ImportCatalog onaylayıcı ister; requester proje kapsamını aşamaz. Masaüstü chat_id'li Send'ler onaylayıcı bağlantısıyla gider.
- UNC, aygıt ve göreli yollar, NTFS akım yolları (`kasa:evil`), sondaki nokta ve sürücüsüz yollar fail-closed reddedilir.
- Proje kapsamı tur kabulü kilidi altında dondurulur; hazırlıkta yeniden okunmaz.
- Özetleyici cwd'si `paths.root\summarizer-work` (boş, çalışma dışı) ve çit içinde gönderilir; sır maskelemesi klips öncesi yapılır.
- Hafıza istemi kapısı: kasa açılamazsa hafıza istemi kapanır.
- agy için bağlam sığmazsa hafıza bloku bütünüyle atılır; çit bölünmez.

Sınır: sır maskeleme best-effort'tur. Gerçek sınırlar görünürlük, `sanitize_untrusted` ve ortak `has_secret`/`mask_for_storage` kontrolüdür.

## 6. Canlı testler (kullanıcı onayıyla, 2026-12-05)
Bu testler kota harcar ve yalnız kullanıcı onayıyla koşuldu. Rastgele işaretli tek shared+remote not kullanıldı; gerçek kasa notu kullanılmadı.

| Test | Sonuç | Kanıt |
|---|---|---|
| `live_claude_memory_tool_roundtrip` | Passed (8,9 sn) | Claude `mcp__ultron_memory__memory_search` çağırdı; cevapta rastgele işaret var; tur belirteci olay günlüğünde ve cevapta yok; kasa dosyası ve dosya sayısı değişmedi. `${ULTRON_TURN_TOKEN}` `--mcp-config` açılımı canlı doğrulandı. |
| `live_codex_memory_tool_roundtrip` | İlk koşu Findings (başarısız), düzeltme sonrası Passed (14,6 sn) | İlk koşuda araç çağrıldı ama MCP alt süreci `ULTRON_PIPE_NAME` almadığı için yanlış daemon'a bağlandı; araç "kullanılamıyor" döndü. Düzeltme: `tools.rs` Codex `env_vars` = `ULTRON_TURN_TOKEN`, `ULTRON_HOME`, `ULTRON_PIPE_NAME`. Yeniden koşuda aynı 4 doğrulama geçti. |

Nihai kod üzerinde yeniden koşu: `cargo test -p ultrond --test live_memory_acceptance -- --ignored --test-threads=1` ile 2 test geçti (`live_claude_memory_tool_roundtrip`, `live_codex_memory_tool_roundtrip`), toplam 24,8 sn.

Ek bulgu: ilk koşuda test `ultron.exe`'yi bulamadığında sessizce "ok" dönüyordu (cargo build-dir düzeni). Düzeltildi; artık eksik `ultron.exe` panik ile başarısız olur.

Kabul şartı: canlı testler `#[ignore]` ile varsayılan koşuda çalışmaz.

## 7. Masaüstü ve dar pencere kanıtı
- Masaüstü e2e (`memory.spec`) hem 390 px dar pencerede hem masaüstü boyutunda geçti (36/36, fake bridge).
- Hafıza ekranı, açıkken 3 sn'de bir onaylayıcıya özel `MemoryChangesSince` yoklaması yapar; sekme gizliyken atlanır, hata sessizdir. Yeni öneri, sayfa yenilenmeden görünür (e2e `background_suggestion_appears_without_manual_refresh`).
- Gerçek daemon bridge testi (`bridge`, `security_contract`) yeşil.
- **Not run:** gerçek webview ile elle Hafıza ekranı denemesi. Masaüstü uygulaması kapalıydı; görsel kontrol yapılmadı.

Bilinen sınır: sorun listesi (periyodik tarama) için ayrı değişim kaydı yok; sorunlar diğer yenilemelerde veya odakta okunur.

## 8. Bağımsız incelemeler
Yazar: Claude Sonnet/Haiku işçileri. İncelemeciler yazıcı işçilerden bağımsız ve salt okunurdu.

| Alan | İnceleyici | Tur | Bulgular ve sonuç |
|---|---|---|---|
| Doğruluk (son birleşik, 5c022e8) | Codex `gpt-6.1-sol` high | 1 | 4 P2: C1 eski öneri makbuz penceresi, C2 kasa yokken prompt notu, C3 kanıt zinciri iyileşmiyor, C4 masaüstü değişim akışı bağlı değil. Hepsi kapandı; C4'ün ilk yoklama penceresi ayrıca kapandı. |
| Güvenlik (son birleşik) | Gemini `Neon` high | 1 | 3 P1: kasa atası cwd ile Codex/agy kasaya erişimi; requester'ın proje sohbeti veya ImportCatalog ile proje hafıza kapsamını aşması; agy kırpmasının hafıza çitini kesmesi. Ayrıca 3 P2. Üç düzeltme turu. |
| Güvenlik (doğrulama) | Gemini `Neon` high | 2 | 2 yeni P1 (UNC yolları, özel karakterli yollarda fail-open) ve 4 P2 (NTFS ADS, nokta bileşenleri, sürücüsüz yollar, proje okuma penceresi). Hepsi kapandı. |
| Güvenlik (son doğrulama) | Gemini `Neon` high | 3 | P0/P1 yok. |

Bağımsızlık notu: Doğruluk ve güvenlik incelemeleri farklı model aileleriyle yapıldı. Plan Sol high öngörüyordu; güvenlik incelemesi Neon high ile koşuldu. Güvenlik incelemesinde Codex yerine Neon kullanılması bir sapmadır; bulgular bağımsızdır ancak plan ile birebir örtüşmez.

Kapanmayan bulgu: yok. Kabul edilen kalıntılar bölüm 10'da.

## 9. Kanıt tanımları
- **Passed:** Bu raporda komut veya test çıktısıyla gösterilen sonuç.
- **Findings:** Bulgu olarak kaydedilen ve düzeltilen ya da kabul edilen sorun.
- **Not run:** Bu kabulde koşulmayan kontrol.
- **Not applicable:** Kapsam dışı (5b) ya da bu sürümde geçerli olmayan madde.

## 10. Kalan riskler (kabul edildi, belgelendi)
| Önem | Açıklama |
|---|---|
| Sınır | Sır maskeleme best-effort. Gerçek sınırlar görünürlük, `sanitize_untrusted` ve ortak maskeleme. |
| Sınır | Codex ve agy için önleyici kasa okuma kancası yok; kasa NTFS ACL'lerini miras alır (P2-2). Sınır cwd/proje reddi ve Claude hook'udur. |
| Sınır | Hafıza kapsamı proje adıyla çözülüyor (kararlı kimlik değil); ad değişikliği yalnız onaylayıcıdan yapılabilir. Takip: şema/göç işi. |
| Sınır | Kota devamında proje dondurulmuyor (yalnız onaylayıcı tetikleyebilir); dar yarış penceresi kalır. TOCTOU penceresi: hazırlık kontrolü ile SessionManager okuması arasında çok dar pencere. |
| Sınır | Kabukta sonu noktalı kasa adı Deny yerine Ask. |
| Sınır | G8 ayrıştırıcı artıkları: ToolCall göreli yolları politika tabanına göre; bash/PowerShell ayrımı yok; tokenizer bazı kabuk yorumlarını kaçırabilir; `ledger.record` zamanlaması; "harness-brain" geçen zararsız komutlar Ask. |
| Sınır | Olay süreçleri için Job Object yok; planted-exe sabitleme yok; FTS rowid için VACUUM (rebuild olmadan VACUUM yapılmaz); TOCTOU pencereleri; 8.3 adları. |
| Sınır | Telegram nonce'ları RAM'de; restart sonrası eski düğmeler bayat olur. |
| Açık kabul engeli | agy için hafıza MCP aracı yok (çalışma başına MCP bayrağı yok). |
| Bilgi | Projesiz sohbet cwd'si kalıcı değil; restart sonrası NeedsAttention (kabul edilen sınır). |
| Bilgi | `%LOCALAPPDATA%\ultron\run` altında Kasım'dan kalma birikmiş `prompt-*.md` dosyaları var. Temizlik yapılmadı; kullanıcı onayı olmadan silinmedi. |
| Sınır | Periyodik tarama sorunları için değişim kaydı yok; "Bekliyor/Bayat" not durumları kalıcılaştırılmadığı için listelenmiyor. |

## 11. Davranış değişiklikleri (kullanıcıya bildirilecek)
- `ultron chat --chat <id>` projeye bağlı sohbette artık Türkçe hata verir: "mesajı yalnız masaüstü uygulaması (onaylayıcı) gönderebilir". Projesiz sohbetler etkilenmez.
- ImportCatalog onaylayıcı ister. Masaüstü chat_id'li Send'leri onaylayıcı bağlantısıyla gönderir.
- Kasa, kasa içi veya kasa üstü cwd/proje yolları reddedilir; kasayı kapsayan katalog girdileri sessizce atlanır.
- agy kapalıyken özetleyici her turda Claude Haiku çağırır (önceden bildirildi). agy özetleyici cwd'si `paths.root\summarizer-work`.
- Hafıza ekranı açıkken 3 sn'de bir onaylayıcıya özel değişim yoklaması çalışır.

## 12. Açık engeller ve sonraki adımlar
- **Not run:** Canlı Telegram kabulü (onay butonu dahil).
- **Not run:** Gerçek webview ile elle Hafıza ekranı kontrolü.
- Release `ultrond` ve `ultron` nihai çalışma ağacından derlendi (13:46) ve daemon bu sürümle yeniden başlatıldı; ek yeniden derleme gerekmiyor.
- Kabul commit'i (`test(memory): aşama 5a birleşik kabulünü doğrula`) bu raporu G12 kabul testleri ve son düzeltmelerle birlikte içerir.
- Takip işleri: proje kapsamının kararlı kimlikle çözülmesi (şema/göç), `telegram::client` zamanlama testinin deterministik hale getirilmesi, `memory_changes` için sorun kaydı.
- Aşama 5b: yerel embedding, günlük defter, ChatGPT içe aktarma, OS genel kısayolu, dosya ve ekran görüntüsü yakalama.
