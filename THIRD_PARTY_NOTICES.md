# Üçüncü taraf bildirimleri

Bu belge yalnız bu depodaki kod ve yorumlardan doğrulanabilen bilgileri içerir. Doğrulanamayanlar
"kaynak doğrulanmalı" olarak işaretlidir. Yayımlamadan önce asıl kaynaklardan teyit edilmelidir.

## Depoyla birlikte gelen model dosyaları (`assets/`)

| Dosya | Kullanım | Köken / lisans |
|---|---|---|
| `assets/melspectrogram.onnx` | "Hey Ultron" hattında ses → mel özelliği (`src/wake.rs` içinde `include_bytes!`) | openWakeWord özellik modeli (kodda: "openWakeWord özellik modelleri (mel + gömme)"). Lisans: openWakeWord kodu Apache-2.0 (bu depodaki README'ye göre). Dosyanın birebir kaynağı ve lisansı: **kaynak doğrulanmalı**. |
| `assets/embedding_model.onnx` | mel özelliği → 96 boyutlu gömme | Google `speech_embedding` modeli (openWakeWord ile dağıtılan sürüm); bu depodaki README'ye göre Apache-2.0. Birebir kaynak: **kaynak doğrulanmalı**. |
| `assets/hey_ultron.onnx` | "Hey Ultron" küçük sınıflandırıcısı | Bu projede `wakeword/` betikleriyle eğitildi (sentetik Piper sesleri + FLEURS konuşma kırpıkları + ACAV100M önceden hesaplanmış özellikleri). README'ye göre ACAV100M özellikleri/doğrulama verisi (openwakeword_features) CC BY-NC-SA 4.0'dır; bu yüzden bu model dosyası **ticari olmayan / benzer paylaşım** koşullarıyla ele alınmalıdır. **Kaynak doğrulanmalı** (MIT lisansı bu dosya için geçerli olmayabilir). |

Not: openWakeWord'ün hazır `hey_jarvis` modeli CC BY-NC-SA 4.0'dır ve bu depoya **dahil edilmemiştir**.

## Çalışma anında indirilen model

- `ggml-large-v3-turbo.bin` (Whisper large-v3-turbo, whisper.cpp biçimi): ilk açılışta Hugging Face'ten
  (`ggerganov/whisper.cpp`, sabit commit `5359861c739e955e79d9a303bcbc70fb988958b1`, bkz. `src/config.rs`) kullanıcının
  makinesine indirilir; boyut ve SHA-256 doğrulanır. Depoda **bulunmaz**. Modelin lisansı: **kaynak doğrulanmalı**
  (Whisper modelleri OpenAI tarafından yayımlanmıştır; indirme sayfasındaki lisans bilgisine bakın).

## Eğitim betikleri (`wakeword/`) tarafından kullanılan dış bileşenler

Bunlar depoyla dağıtılmaz; yalnız kendi modelinizi eğitirken siz edinirsiniz.
- openWakeWord (özellik çıkarımı, onnxruntime ile) — Apache-2.0 (README'ye göre).
- piper-sample-generator (`gen_piper.py` içinde anılır) — MIT (betik açıklamasına göre).
- FLEURS konuşma verisi — CC-BY (README'ye göre).
- ACAV100M özellikleri / openwakeword_features doğrulama verisi — CC BY-NC-SA 4.0 (README'ye göre).

## Rust bağımlılıkları

Bağımlılıklar `Cargo.toml` / `Cargo.lock` içinde listelidir ve kendi lisanslarıyla dağıtılır
(ör. `whisper-rs`, `tract-onnx`, `cpal`, `windows`, `tiny-skia`, `ureq`). Tam lisans listesi için
`cargo license` ya da `cargo about` gibi bir araç kullanılabilir (bu depoda üretilmemiştir).
whisper-rs'in bağladığı whisper.cpp kütüphanesinin lisansı: **kaynak doğrulanmalı**.
