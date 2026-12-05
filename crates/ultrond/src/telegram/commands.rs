//! Dar komut sözlüğü; hiçbir komut shell/IPC vekili değildir.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use ultron_core::Db;
use ultron_core::ipc::PolicyArg;
use ultron_core::memory::{MAX_CAPTURE_TEXT_BYTES, MemorySearchHit, validate_query};
use ultron_core::text_guard::sanitize_untrusted;
use crate::memory_contracts::{MemoryError, MemoryTelegramPort, TelegramCaller, TelegramCaptureRequest, VerifiedTelegramUpdate};
use super::contracts::*;
use super::notifications::{Outbound, reply, format_limit, format_status};

pub const HELP: &str = "Komutlar: /yeni, /sohbetler, /durum, /limit, /onay, /not <metin>, /hafiza <sorgu>. Metin göndererek normal bir tur başlatabilirsiniz.";
pub const NOTE_HELP: &str = "Kullanım: /not <metin>. Metin hafızaya not olarak kaydedilir (varsayılan: yalnız masaüstünde görünür).";
pub const RECALL_HELP: &str = "Kullanım: /hafiza <sorgu>. Yalnız uzaktan paylaşıma açık notlar aranır.";
/// `/hafiza` en çok bu kadar sonuç gösterir (yanıt 4096 UTF-16 birimini aşmaz).
pub const RECALL_LIMIT: u32 = 5;
const RECALL_TITLE_CHARS: usize = 100;
const RECALL_SNIPPET_CHARS: usize = 300;
pub const BUSY: &str = "Tur sürüyor; tamamlandıktan sonra yeniden gönderin.";
pub const SELECTION_PREFIX: &str = "sel:";
const SELECTION_TTL: Duration = Duration::from_secs(300);
const MAX_SELECTIONS: usize = 128;
const LIMIT_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(PartialEq, Eq)]
pub enum Command<'a> { New, Chats, Status, Limit, Approvals, Help, Note(&'a str), Recall(&'a str), Text(&'a str) }

/// `/komut` veya `/komut <argüman>`; `/komutXYZ` ve `/komut@bot` eşleşmez.
fn with_argument<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(name)?;
    if rest.is_empty() { Some("") } else if rest.starts_with(char::is_whitespace) { Some(rest.trim()) } else { None }
}

pub fn parse_command(text: &str) -> Command<'_> {
    let text = text.trim();
    if !text.starts_with('/') { return Command::Text(text); }
    // Yalnız /not ve /hafiza argüman alır; bilinmeyen slash modele gitmez.
    if let Some(argument) = with_argument(text, "/not") { return Command::Note(argument); }
    if let Some(argument) = with_argument(text, "/hafiza") { return Command::Recall(argument); }
    match text {
        "/yeni" => Command::New, "/sohbetler" => Command::Chats,
        "/durum" => Command::Status, "/limit" => Command::Limit,
        "/onay" => Command::Approvals, _ => Command::Help,
    }
}

pub fn supported_text(message: &TelegramMessage) -> bool {
    // Telegram'ın zararsız taşıma alanları dışında her ek alan fail-closed'dur.
    message.text.is_some() && message.extra.keys().all(|key| matches!(key.as_str(), "date" | "entities"))
}

enum Choice { Chat(String), Project { id: Option<String>, text: String } }
struct Selection { user: i64, chat: i64, expires: Instant, choice: Choice }

#[derive(Default)]
pub struct CommandResult {
    pub outbound: Vec<Outbound>,
    pub accepted: Option<AcceptedTurn>,
    pub show_approvals: bool,
}

pub struct CommandProcessor {
    db: Arc<Db>,
    app: Arc<dyn GatewayApplication>,
    clock: Arc<dyn Clock>,
    memory: Option<Arc<dyn MemoryTelegramPort>>,
    selections: HashMap<String, Selection>,
    limit_until: HashMap<i64, Instant>,
}

impl CommandProcessor {
    pub fn new(db: Arc<Db>, app: Arc<dyn GatewayApplication>, clock: Arc<dyn Clock>) -> Self {
        Self { db, app, clock, memory: None, selections: HashMap::new(), limit_until: HashMap::new() }
    }

    /// `/not` ve `/hafiza` için dar hafıza girişi; yoksa iki komut da "kullanılamıyor" yanıtlar.
    #[must_use]
    pub fn with_memory(mut self, memory: Option<Arc<dyn MemoryTelegramPort>>) -> Self {
        self.memory = memory;
        self
    }

    fn clear_choices(&mut self, user: i64) { self.selections.retain(|_, choice| choice.user != user); }

    fn accept_command(&self, bot: i64, update: i64, user: i64) -> Result<bool, GatewayError> {
        let first = self.db.accept_telegram_update(bot, update, user).map_err(|_| GatewayError::Unavailable)?;
        if first { self.db.start_telegram_inbox(bot, update).map_err(|_| GatewayError::Unavailable)?; }
        Ok(first)
    }

    fn finish_command(&self, bot: i64, update: i64) -> Result<(), GatewayError> {
        self.db.complete_telegram_update(bot, update).map_err(|_| GatewayError::Unavailable)?;
        Ok(())
    }

    pub async fn message(&mut self, bot: i64, update: i64, message: &TelegramMessage, busy: bool) -> Result<CommandResult, GatewayError> {
        let from = message.from.as_ref().ok_or(GatewayError::Unauthorized)?;
        let user = from.id;
        let chat = message.chat.id;
        // Savunma derinliği: ağ geçidi süzgecinden bağımsız. Yan etkisiz ve sessiz düşer.
        if from.is_bot || message.chat.kind != "private" || user <= 0 || chat != user {
            return Ok(CommandResult::default());
        }
        if self.db.telegram_inbox_entry(bot, update).map_err(|_| GatewayError::Unavailable)?.is_some()
            || self.db.telegram_next_update_id(bot).map_err(|_| GatewayError::Unavailable)?.is_some_and(|next| update < next) {
            return Ok(CommandResult::default());
        }
        let command = if supported_text(message) { parse_command(message.text.as_deref().unwrap_or_default()) } else { Command::Help };
        if let Command::Text(text) = command && !text.is_empty() && !busy {
            self.clear_choices(user);
            let binding = self.app.get_binding(user).await?;
            if let Some(id) = binding {
                return self.submit(bot, update, user, Some(id), None, text.to_string()).await;
            }
            let last = self.db.last_active_project().map_err(|_| GatewayError::Unavailable)?;
            let route = self.app.route(text, last.as_deref()).await?;
            if route.confidence >= 0.6 || route.alternatives.is_empty() {
                return self.submit(bot, update, user, None, route.project_id, text.to_string()).await;
            }
            if !self.accept_command(bot, update, user)? { return Ok(CommandResult::default()); }
            let mut options = Vec::new();
            let mut projects = route.alternatives;
            if let Some(id) = route.project_id { projects.insert(0, id); }
            let mut seen = std::collections::HashSet::new();
            for id in projects.into_iter().filter(|id| seen.insert(id.clone())).take(10) {
                if let Some(project) = self.db.get_project(&id).map_err(|_| GatewayError::Unavailable)? {
                    options.push((project.name, Choice::Project { id: Some(id), text: text.to_string() }));
                }
            }
            options.push(("Projesiz".into(), Choice::Project { id: None, text: text.to_string() }));
            let result = self.choices(user, chat, "Hangi projede devam edilsin?", options);
            self.finish_command(bot, update)?;
            return Ok(result);
        }
        // `/not`: önce idempotent yakalama (işlem kimliği tg-<update_id>), sonra kalıcı kabul. Kabul
        // ve poll ofseti yakalamadan SONRA yazıldığı için çökme penceresinde update yeniden teslim
        // edilir ve aynı not kimliğiyle sonlanır; not kaybolmaz, çoğalmaz.
        if let Command::Note(argument) = command && !argument.is_empty() && supported_text(message) && self.memory.is_some() {
            let text = self.note(user, chat, update, argument).await;
            if !self.accept_command(bot, update, user)? { return Ok(CommandResult::default()); }
            self.finish_command(bot, update)?;
            return Ok(single(chat, text));
        }
        if !self.accept_command(bot, update, user)? { return Ok(CommandResult::default()); }
        let result = async {
            if !supported_text(message) {
                return Ok(single(chat, "Bu içerik desteklenmiyor. Yalnız düz metin gönderin."));
            }
            match command {
                Command::New => {
                    self.clear_choices(user);
                    self.app.set_binding(user, None).await?;
                    Ok(single(chat, "Bağlama temizlendi. Sonraki metin yeni sohbet açacak."))
                }
                Command::Chats => {
                    self.clear_choices(user);
                    let mut chats = self.app.list_chats().await?;
                    chats.retain(|c| !c.archived);
                    chats.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                    let options = chats.into_iter().take(10).map(|c| (c.title, Choice::Chat(c.id))).collect::<Vec<_>>();
                    if options.is_empty() { Ok(single(chat, "Arşivlenmemiş sohbet yok.")) }
                    else { Ok(self.choices(user, chat, "Bir sohbet seçin:", options)) }
                }
                Command::Status => Ok(single(chat, format_status(&self.app.status_snapshot().await?))),
                Command::Limit => {
                    let now = self.clock.now_monotonic();
                    self.limit_until.retain(|_, until| *until > now);
                    if let std::collections::hash_map::Entry::Vacant(entry) = self.limit_until.entry(user) {
                        entry.insert(now + LIMIT_COOLDOWN);
                        Ok(single(chat, format_limit(&self.app.quota_report().await?)))
                    } else {
                        Ok(single(chat, "Kota sorgusunu yinelemek için lütfen bekleyin."))
                    }
                }
                Command::Approvals => Ok(CommandResult { show_approvals: true, ..Default::default() }),
                Command::Text(_) => Ok(single(chat, if busy { BUSY } else { "Boş metin gönderilemez." })),
                Command::Note(argument) => Ok(single(chat, self.note(user, chat, update, argument).await)),
                Command::Recall(argument) => Ok(single(chat, self.recall(user, chat, argument).await)),
                Command::Help => Ok(single(chat, HELP)),
            }
        }.await;
        self.finish_command(bot, update)?;
        Ok(result.unwrap_or_else(|error| single(chat, error_text(error))))
    }

    /// `/not`: motor/LLM başlatmaz. Yanıt "kaydedildi" yalnız servis başarı döndürürse verilir.
    async fn note(&self, user: i64, chat: i64, update: i64, argument: &str) -> String {
        if argument.is_empty() { return NOTE_HELP.into(); }
        let Some(memory) = &self.memory else { return MEMORY_UNAVAILABLE.into(); };
        if argument.len() > MAX_CAPTURE_TEXT_BYTES { return "Not çok uzun; kısaltıp yeniden gönderin.".into(); }
        let request = TelegramCaptureRequest {
            request_id: format!("tg-{update}"),
            text: argument.to_string(),
            update: VerifiedTelegramUpdate { update_id: update },
        };
        if request.validate().is_err() { return "Not geçersiz; metni kontrol edip yeniden gönderin.".into(); }
        match memory.capture_memory(TelegramCaller { user_id: user, private_chat_id: chat }, request).await {
            Ok(_) => "Not kaydedildi.".into(),
            Err(error) => format!("Not kaydedilemedi. {}", memory_error_text(error)),
        }
    }

    /// `/hafiza`: yalnız Telegram kitlesine açık (özel olmayan VE remote_allowed) notlar.
    async fn recall(&self, user: i64, chat: i64, argument: &str) -> String {
        if argument.is_empty() { return RECALL_HELP.into(); }
        let Some(memory) = &self.memory else { return MEMORY_UNAVAILABLE.into(); };
        if validate_query(argument).is_err() { return "Sorgu geçersiz: tek satır ve en çok 256 karakter olmalı.".into(); }
        match memory.search_memory(TelegramCaller { user_id: user, private_chat_id: chat }, argument.to_string(), Some(RECALL_LIMIT)).await {
            Ok(hits) => format_recall(&hits),
            Err(error) => memory_error_text(error).into(),
        }
    }

    fn choices(&mut self, user: i64, chat: i64, title: &str, options: Vec<(String, Choice)>) -> CommandResult {
        let now = self.clock.now_monotonic();
        self.selections.retain(|_, choice| choice.expires > now);
        if self.selections.len() + options.len() > MAX_SELECTIONS { return single(chat, "Seçim kapasitesi dolu; biraz sonra yeniden deneyin."); }
        let mut rows = Vec::new();
        for (label, choice) in options {
            let nonce = random_nonce();
            self.selections.insert(nonce.clone(), Selection { user, chat, expires: now + SELECTION_TTL, choice });
            rows.push(vec![InlineKeyboardButton { text: super::notifications::bounded_text(&label).chars().take(80).collect(), callback_data: format!("{SELECTION_PREFIX}{nonce}") }]);
        }
        let mut message = reply(chat, title);
        message.message.reply_markup = Some(InlineKeyboardMarkup { inline_keyboard: rows });
        CommandResult { outbound: vec![message], ..Default::default() }
    }

    /// None, callback'in araç onayı namespace'ine ait olabileceğini belirtir.
    pub async fn selection(&mut self, bot: i64, update: i64, callback: &TelegramCallbackQuery, busy: bool)
        -> Result<Option<CommandResult>, GatewayError> {
        let Some(nonce) = callback.data.as_deref().and_then(|data| data.strip_prefix(SELECTION_PREFIX)) else { return Ok(None); };
        let user = callback.from.id;
        let chat = callback.message.as_ref().ok_or(GatewayError::Unauthorized)?.chat.id;
        let valid = self.selections.get(nonce).is_some_and(|s| s.user == user && s.chat == chat && s.expires > self.clock.now_monotonic());
        if !valid {
            if self.accept_command(bot, update, user)? { self.finish_command(bot, update)?; }
            return Ok(Some(single(chat, "Seçim eskidi. Komutu veya metni yeniden gönderin.")));
        }
        let choice = self.selections.remove(nonce).ok_or(GatewayError::InvalidInput)?.choice;
        self.clear_choices(user);
        if let Choice::Project { id, text } = choice {
            if busy {
                if self.accept_command(bot, update, user)? { self.finish_command(bot, update)?; }
                return Ok(Some(single(chat, BUSY)));
            }
            if let Some(id) = &id && self.db.get_project(id).map_err(|_| GatewayError::Unavailable)?.is_none() {
                if self.accept_command(bot, update, user)? { self.finish_command(bot, update)?; }
                return Ok(Some(single(chat, "Proje artık yok; metni yeniden gönderin.")));
            }
            return self.submit(bot, update, user, None, id, text).await.map(Some);
        }
        if !self.accept_command(bot, update, user)? { return Ok(Some(CommandResult::default())); }
        let Choice::Chat(id) = choice else { unreachable!() };
        let result = self.app.set_binding(user, Some(&id)).await;
        self.finish_command(bot, update)?;
        Ok(Some(single(chat, if result.is_ok() { "Sohbet bağlandı." } else { "Sohbet artık kullanılamıyor; /sohbetler ile yeniden seçin." })))
    }

    async fn submit(&self, bot: i64, update: i64, user: i64, chat_id: Option<String>, project_id: Option<String>, text: String) -> Result<CommandResult, GatewayError> {
        let request = SubmitUserMessage { chat_id, project_id, cwd: PathBuf::new(), engine: None, text,
            policy: PolicyArg::Workspace, elevated: false, origin: TurnOrigin::Telegram { user_id: user, private_chat_id: user, update_id: update } };
        match self.app.submit_user_message(request).await {
            Ok(accepted) => Ok(CommandResult { accepted: Some(accepted), ..Default::default() }),
            Err(GatewayError::StaleGeneration) => Ok(CommandResult::default()),
            Err(error) => {
                if !self.accept_command(bot, update, user)? { return Ok(CommandResult::default()); }
                self.finish_command(bot, update)?;
                Ok(single(user, error_text(error)))
            }
        }
    }
}

pub const MEMORY_UNAVAILABLE: &str = "Hafıza şu anda kullanılamıyor.";

/// Kapalı hata kümesinden dar Türkçe metin; ham hata/içerik taşımaz.
pub fn memory_error_text(error: MemoryError) -> &'static str {
    use ultron_core::memory::AuthzDenied;
    match error {
        MemoryError::Unauthorized(AuthzDenied::UseDesktop) => "Bu işlem yalnız masaüstünden yapılabilir.",
        MemoryError::Unauthorized(_) => "Bu işlem Telegram'dan yapılamaz.",
        MemoryError::InvalidRequest => "İstek geçersiz.",
        MemoryError::NotFound => "Kayıt bulunamadı.",
        MemoryError::Conflict => "Kayıt değişmiş; masaüstünden kontrol edin.",
        _ => "Hafıza şu anda kullanılamıyor; yeniden deneyin.",
    }
}

fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize_untrusted(&joined, max).0
}

/// Görünmeyen kayıtlar için ipucu, sayı veya "gizli sonuç var" ifadesi yoktur: boş sonuç ile
/// eşleşmeyen sorgu aynı metni verir. Kaynak atfı yalnız gerçek makbuz sayısıdır.
fn format_recall(hits: &[MemorySearchHit]) -> String {
    if hits.is_empty() { return "Eşleşen paylaşılabilir not bulunamadı.".into(); }
    let mut out = String::from("Bulunan notlar:");
    for (index, hit) in hits.iter().take(RECALL_LIMIT as usize).enumerate() {
        let title = one_line(&hit.item.title, RECALL_TITLE_CHARS);
        let snippet = one_line(&hit.snippet, RECALL_SNIPPET_CHARS);
        out.push_str(&format!("\n{}. {}", index + 1, if title.is_empty() { "(başlıksız)" } else { &title }));
        if !snippet.is_empty() { out.push_str(&format!("\n   {snippet}")); }
        if hit.item.receipt_count > 0 { out.push_str(&format!("\n   kaynak: {} makbuz", hit.item.receipt_count)); }
    }
    out
}

fn single(chat: i64, text: impl Into<String>) -> CommandResult { CommandResult { outbound: vec![reply(chat, text)], ..Default::default() } }
pub fn error_text(error: GatewayError) -> &'static str {
    match error { GatewayError::Busy => BUSY, GatewayError::NotFound => "Sohbet veya proje bulunamadı.",
        GatewayError::NeedsAttention => "İşlem dikkat bekliyor; masaüstünden kontrol edin.",
        _ => "İşlem şu anda tamamlanamıyor; yeniden deneyin." }
}

/// İki bağımsız UUID'nin sabit version/variant bitleri dışındaki 64'er rastgele
/// biti seçilir: 128 bit CSPRNG, ham sohbet/proje kimliği taşımaz.
fn random_nonce() -> String {
    let mut output = String::with_capacity(32);
    for uuid in [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()] {
        for byte in uuid.as_bytes()[..6].iter().chain(&uuid.as_bytes()[14..]) {
            use std::fmt::Write;
            let _ = write!(output, "{byte:02x}");
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slash_arguments_and_unknown_commands_never_reach_model() {
        for text in ["/sil x", "/yeni && echo x", "/durum@other", "/onay abc", "/full"] { assert!(parse_command(text) == Command::Help); }
        assert!(parse_command("normal metin") == Command::Text("normal metin"));
        let a = random_nonce(); let b = random_nonce();
        assert_eq!(a.len(), 32); assert_ne!(a, b);
    }
    #[test]
    fn note_and_recall_take_arguments_but_admin_commands_do_not_exist() {
        assert!(parse_command("/not süt al") == Command::Note("süt al"));
        assert!(parse_command("/hafiza İstanbul") == Command::Recall("İstanbul"));
        assert!(parse_command("/not") == Command::Note(""));
        for text in ["/notlar", "/not@x y", "/sil 1", "/duzenle 1", "/geri 1", "/purge", "/restore 1"] { assert!(parse_command(text) == Command::Help, "{text}"); }
    }
    #[test]
    fn recall_formatting_has_no_hidden_hints_and_is_bounded() {
        assert_eq!(format_recall(&[]), "Eşleşen paylaşılabilir not bulunamadı.");
        assert!(!memory_error_text(MemoryError::Unauthorized(ultron_core::memory::AuthzDenied::UseDesktop)).is_empty());
        assert!(reply(1, "😀".repeat(5000)).message.text.encode_utf16().count() <= 4096);
    }
    #[test]
    fn captions_attachments_and_forwarded_text_are_not_commands() {
        for extra in [serde_json::json!({"photo": [], "caption": "/yeni"}), serde_json::json!({"voice": {}}), serde_json::json!({"document": {}}), serde_json::json!({"forward_origin": {}})] {
            let mut value = serde_json::json!({"message_id": 1, "from": {"id": 101, "is_bot": false}, "chat": {"id":101,"type":"private"}, "text":"/yeni"});
            value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            assert!(!supported_text(&serde_json::from_value(value).unwrap()));
        }
    }
}
