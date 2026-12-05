//! Telegram hafıza önerisi onay/ret düğmeleri. Araç onayı (`a:`/`d:`) ve seçim (`sel:`)
//! ad alanlarından ayrı `mem:` öneki kullanır; kapasiteler yalnız RAM'dedir (restart eskitir).
//!
//! Her düğme tek kullanımlık nonce'tır ve kullanıcı, özel sohbet, mesaj kimliği, öneri kimliği,
//! aday hash'i ve son kullanma zamanına bağlıdır. Karar masaüstüyle aynı CAS yolundan
//! (`MemoryTelegramPort::resolve_memory_suggestion`) geçer; Telegram yalnız yeni not ekleyen adayı
//! çözebilir. Bildirim ve yanıtlar aday içeriğini TAŞIMAZ; hiçbir ham değer loglanmaz.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use ultron_core::config::TelegramConfig;
use ultron_core::ipc::TelegramErrorCode;
use ultron_core::memory::{DecisionSource, MemoryId, Sha256Hash, SuggestionStatus};

use crate::memory_contracts::{MemoryError, MemoryTelegramPort, TelegramCaller};
use super::commands::memory_error_text;
use super::contracts::{
    Clock, EditMessageText, GatewayError, InlineKeyboardButton, InlineKeyboardMarkup, SendMessage,
    TelegramCallbackQuery, TelegramTransport,
};

pub const MEMORY_PREFIX: &str = "mem:";
/// Düğme ömrü; sonrasında öneri masaüstünden çözülür.
pub const SUGGESTION_TTL: Duration = Duration::from_secs(30 * 60);
pub const MAX_SUGGESTION_NONCES: usize = 64;
const MAX_PROMPTS_PER_PASS: usize = 3;
const MAX_PROMPTED: usize = 1024;
/// Kesin gönderim hatasında bir öneri için otomatik yeniden deneme sınırı.
pub const MAX_PROMPT_ATTEMPTS: u8 = 3;

/// `prompt_pending` hatası: hız sınırı çağırana bekleme süresini taşır.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptError {
    Gateway(GatewayError),
    RateLimited(Duration),
}

impl From<GatewayError> for PromptError {
    fn from(error: GatewayError) -> Self { Self::Gateway(error) }
}

pub const PROMPT_TEXT: &str = "Yeni bir hafıza önerisi bekliyor. Onaylarsanız yeni not olarak kaydedilir; içeriği masaüstünde inceleyebilirsiniz.";
pub const STALE_TEXT: &str = "Düğme eskidi veya geçersiz. Öneriyi masaüstünden çözün.";
pub const EXPIRED_TEXT: &str = "Düğmenin süresi doldu. Öneriyi masaüstünden çözün.";

struct Capability {
    user_id: i64,
    chat_id: i64,
    message_id: Option<i64>,
    suggestion: MemoryId,
    candidate_hash: Sha256Hash,
    accept: bool,
    group: String,
    deadline: Instant,
}

impl Capability {
    fn duplicate(&self) -> Capability {
        Capability {
            user_id: self.user_id,
            chat_id: self.chat_id,
            message_id: self.message_id,
            suggestion: self.suggestion.clone(),
            candidate_hash: self.candidate_hash.clone(),
            accept: self.accept,
            group: self.group.clone(),
            deadline: self.deadline,
        }
    }
}

pub struct MemoryCallbacks {
    port: Arc<dyn MemoryTelegramPort>,
    transport: Arc<dyn TelegramTransport>,
    settings: Arc<RwLock<TelegramConfig>>,
    clock: Arc<dyn Clock>,
    nonces: Mutex<HashMap<String, Capability>>,
    prompted: Mutex<HashSet<(i64, String, String)>>,
    attempts: Mutex<HashMap<(i64, String, String), u8>>,
    uncertain: std::sync::atomic::AtomicUsize,
}

/// Callback verisi bu ad alanına ait mi (araç onayı/seçimden ayrım).
pub fn is_memory_callback(query: &TelegramCallbackQuery) -> bool {
    query.data.as_deref().is_some_and(|data| data.starts_with(MEMORY_PREFIX))
}

fn random_hex(bytes16: usize) -> String {
    let mut out = String::new();
    for _ in 0..bytes16 { out.push_str(&uuid::Uuid::new_v4().simple().to_string()); }
    out
}

impl MemoryCallbacks {
    pub fn new(
        port: Arc<dyn MemoryTelegramPort>,
        transport: Arc<dyn TelegramTransport>,
        settings: Arc<RwLock<TelegramConfig>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { port, transport, settings, clock, nonces: Mutex::new(HashMap::new()), prompted: Mutex::new(HashSet::new()),
            attempts: Mutex::new(HashMap::new()), uncertain: std::sync::atomic::AtomicUsize::new(0) }
    }

    fn authorized(&self, user_id: i64, chat_id: i64) -> Result<(), GatewayError> {
        let settings = self.settings.read().map_err(|_| GatewayError::Unavailable)?;
        if user_id <= 0 || user_id != chat_id || settings.validate().is_err() || !settings.allowed_user_ids.contains(&user_id) {
            return Err(GatewayError::Unauthorized);
        }
        Ok(())
    }

    pub fn prune_expired(&self) -> Result<(), GatewayError> {
        let now = self.clock.now_monotonic();
        self.nonces.lock().map_err(|_| GatewayError::Unavailable)?.retain(|_, c| c.deadline > now);
        Ok(())
    }

    pub fn clear(&self) -> Result<(), GatewayError> {
        self.nonces.lock().map_err(|_| GatewayError::Unavailable)?.clear();
        Ok(())
    }

    /// Bekleyen yeniden deneme sayaçlarının sayısı (başarı/tükenmede temizlenir, sınırlıdır).
    pub fn tracked_attempts(&self) -> usize { self.attempts.lock().map_or(0, |a| a.len()) }

    /// Teslimi belirsiz kalan (mesaj gitmiş olabilir) istem sayısı; bunlar yeniden gönderilmez.
    pub fn uncertain_prompts(&self) -> usize { self.uncertain.load(std::sync::atomic::Ordering::Relaxed) }

    /// Bekleyen yeni-not önerileri için tek seferlik, içeriksiz onay istemi gönderir. Aynı
    /// (kullanıcı, öneri, hash) bu nesne ömrü boyunca bir kez istenir: kesin hata en çok
    /// `MAX_PROMPT_ATTEMPTS` kez denenir, teslimi belirsiz (`DeliveryUncertain`) istem yeniden
    /// gönderilmez (ölü düğmeli çift mesaj olmasın; öneri masaüstünden çözülür). Gönderilen istem
    /// sayısı döner.
    pub async fn prompt_pending(&self, user_id: i64) -> Result<usize, PromptError> {
        self.authorized(user_id, user_id)?;
        self.prune_expired()?;
        let exclude: Vec<MemoryId> = {
            let prompted = self.prompted.lock().map_err(|_| GatewayError::Unavailable)?;
            prompted.iter().filter(|(u, _, _)| *u == user_id).filter_map(|(_, id, _)| MemoryId::parse(id).ok()).take(MAX_PROMPTED).collect()
        };
        let pending = self.port.pending_suggestions(TelegramCaller::private(user_id), exclude).await.map_err(|_| GatewayError::Unavailable)?;
        self.make_room(user_id).await?;
        let mut sent = 0;
        for item in pending {
            if sent >= MAX_PROMPTS_PER_PASS { break; }
            let marker = (user_id, item.id.as_str().to_string(), item.candidate_hash.prefixed());
            if self.prompted.lock().map_err(|_| GatewayError::Unavailable)?.contains(&marker) { continue; }
            // Her gönderimden önce izin canlı yeniden denetlenir (allowlist'ten çıkarılan kullanıcı).
            self.authorized(user_id, user_id)?;
            let group = random_hex(1)[..24].to_string();
            let deadline = self.clock.now_monotonic() + SUGGESTION_TTL;
            let keys = {
                let mut nonces = self.nonces.lock().map_err(|_| GatewayError::Unavailable)?;
                if nonces.len() + 2 > MAX_SUGGESTION_NONCES { break; }
                let mut keys = Vec::with_capacity(2);
                for accept in [true, false] {
                    let key = loop {
                        let key = format!("{MEMORY_PREFIX}{}:{}", if accept { "a" } else { "d" }, &random_hex(2)[..48]);
                        if !nonces.contains_key(&key) { break key; }
                    };
                    nonces.insert(key.clone(), Capability {
                        user_id, chat_id: user_id, message_id: None, suggestion: item.id.clone(),
                        candidate_hash: item.candidate_hash.clone(), accept, group: group.clone(), deadline,
                    });
                    keys.push(key);
                }
                keys
            };
            let result = self.transport.send_message(SendMessage {
                chat_id: user_id,
                text: PROMPT_TEXT.into(),
                disable_notification: false,
                reply_markup: Some(InlineKeyboardMarkup { inline_keyboard: vec![vec![
                    InlineKeyboardButton { text: "Onayla".into(), callback_data: keys[0].clone() },
                    InlineKeyboardButton { text: "Reddet".into(), callback_data: keys[1].clone() },
                ]] }),
            }).await;
            let mut nonces = self.nonces.lock().map_err(|_| GatewayError::Unavailable)?;
            match result {
                Ok(message) if message.message_id > 0 => {
                    for key in &keys {
                        if let Some(c) = nonces.get_mut(key) { c.message_id = Some(message.message_id); }
                    }
                    self.attempts.lock().map_err(|_| GatewayError::Unavailable)?.remove(&marker);
                    self.mark_prompted(marker)?;
                    sent += 1;
                }
                Err(error) if error.code == TelegramErrorCode::DeliveryUncertain => {
                    // Mesaj kimliği bilinmiyor: düğmeler bağlanamaz, nonce'lar atılır; tekrar gönderilmez.
                    for key in &keys { nonces.remove(key); }
                    drop(nonces);
                    self.uncertain.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.mark_prompted(marker)?;
                    break;
                }
                other => {
                    for key in &keys { nonces.remove(key); }
                    drop(nonces);
                    let mut attempts = self.attempts.lock().map_err(|_| GatewayError::Unavailable)?;
                    if attempts.len() >= MAX_PROMPTED && !attempts.contains_key(&marker) { attempts.clear(); }
                    let count = attempts.entry(marker.clone()).or_insert(0);
                    *count = count.saturating_add(1);
                    let exhausted = *count >= MAX_PROMPT_ATTEMPTS;
                    if exhausted { attempts.remove(&marker); }
                    drop(attempts);
                    if exhausted { self.mark_prompted(marker)?; }
                    return Err(match other {
                        Err(e) if e.code == TelegramErrorCode::RateLimited => {
                            PromptError::RateLimited(Duration::from_secs(u64::from(e.retry_after_seconds.unwrap_or(2)).clamp(1, 3600)))
                        }
                        _ => PromptError::Gateway(GatewayError::Unavailable),
                    });
                }
            }
        }
        Ok(sent)
    }

    /// Tablo doluyken YALNIZ süresi dolmuş, allowlist dışı kullanıcıya ait veya servisin artık
    /// bekleyen olmadığını DOĞRULADIĞI önerilerin nonce'larını atar. Hâlâ dolu ise canlı düğmeler
    /// atılmaz; bu turda yeni istem gönderilmez (çağıran döngü `break` eder).
    async fn make_room(&self, user_id: i64) -> Result<(), GatewayError> {
        let ids: Vec<MemoryId> = {
            let mut nonces = self.nonces.lock().map_err(|_| GatewayError::Unavailable)?;
            if nonces.len() + 2 <= MAX_SUGGESTION_NONCES { return Ok(()); }
            let users = self.settings.read().map_err(|_| GatewayError::Unavailable)?.allowed_user_ids.clone();
            let now = self.clock.now_monotonic();
            nonces.retain(|_, c| c.deadline > now && users.contains(&c.user_id));
            if nonces.len() + 2 <= MAX_SUGGESTION_NONCES { return Ok(()); }
            let mut seen = HashSet::new();
            nonces.values().filter(|c| seen.insert(c.suggestion.as_str().to_string())).map(|c| c.suggestion.clone()).collect()
        };
        // Servis doğrulaması başarısızsa hiçbir canlı düğme atılmaz.
        // Bekleme sırasında eklenen (sorgulanmamış) nonce'lar korunur: yalnız sorgulanan VE yanıtta
        // bulunmayan öneriler atılır.
        let queried: HashSet<String> = ids.iter().map(|id| id.as_str().to_string()).collect();
        let Ok(still) = self.port.confirm_pending(TelegramCaller::private(user_id), ids).await else { return Ok(()); };
        let still: HashSet<String> = still.iter().map(|id| id.as_str().to_string()).collect();
        self.nonces.lock().map_err(|_| GatewayError::Unavailable)?
            .retain(|_, c| !queried.contains(c.suggestion.as_str()) || still.contains(c.suggestion.as_str()));
        Ok(())
    }

    fn mark_prompted(&self, marker: (i64, String, String)) -> Result<(), GatewayError> {
        let mut prompted = self.prompted.lock().map_err(|_| GatewayError::Unavailable)?;
        if prompted.len() >= MAX_PROMPTED { prompted.clear(); }
        prompted.insert(marker);
        Ok(())
    }

    /// Üçlü kimlik burada tekrar doğrulanır. Dönen metin callback yanıtıdır; ham veri loglanmaz.
    pub async fn handle_callback(&self, query: &TelegramCallbackQuery) -> Result<String, GatewayError> {
        if query.from.is_bot || query.inline_message_id.is_some() || query.id.is_empty() || query.id.len() > 256 {
            return Err(GatewayError::Unauthorized);
        }
        let message = query.message.as_ref().ok_or(GatewayError::Unauthorized)?;
        if message.chat.kind != "private" || message.message_id <= 0 { return Err(GatewayError::Unauthorized); }
        self.authorized(query.from.id, message.chat.id)?;
        let Some(key) = query.data.as_deref().filter(|d| d.len() <= 64 && d.starts_with(MEMORY_PREFIX)) else {
            return Ok(STALE_TEXT.into());
        };
        // Atomik tüketim: eşleşen düğme ve kardeşi aynı kilitte kaldırılır (tek kullanım).
        let (capability, siblings) = {
            let mut nonces = self.nonces.lock().map_err(|_| GatewayError::Unavailable)?;
            let Some(found) = nonces.get(key) else { return Ok(STALE_TEXT.into()); };
            if found.user_id != query.from.id || found.chat_id != message.chat.id || found.message_id != Some(message.message_id) {
                // Geçerli nonce'ın başka kullanıcı/sohbet/mesajla denenmesi bilinmeyen nonce ile
                // aynı yanıtı verir (varlık oracle'ı yok) ve nonce'ı tüketmez.
                return Ok(STALE_TEXT.into());
            }
            let group = found.group.clone();
            let keys: Vec<String> = nonces.iter().filter(|(_, c)| c.group == group).map(|(k, _)| k.clone()).collect();
            let mut removed: Vec<(String, Capability)> = keys.into_iter().filter_map(|k| nonces.remove(&k).map(|c| (k, c))).collect();
            let position = removed.iter().position(|(k, _)| k == key).ok_or(GatewayError::InvalidInput)?;
            let (_, capability) = removed.swap_remove(position);
            (capability, removed)
        };
        if capability.deadline <= self.clock.now_monotonic() {
            self.edit(message.chat.id, message.message_id, EXPIRED_TEXT).await;
            return Ok(EXPIRED_TEXT.into());
        }
        let request_id = format!("tgs-{}-{}", capability.group, if capability.accept { "a" } else { "d" });
        let result = self.port.resolve_memory_suggestion(
            TelegramCaller { user_id: query.from.id, private_chat_id: message.chat.id }, request_id, capability.suggestion.clone(), capability.accept, capability.candidate_hash.clone(),
        ).await;
        let text = match result {
            Ok(suggestion) => match (suggestion.status, suggestion.decided_by) {
                (SuggestionStatus::Accepted, Some(DecisionSource::Desktop)) => "Öneri masaüstünde zaten onaylanmıştı.",
                (SuggestionStatus::Accepted, _) => "Not kaydedildi.",
                (SuggestionStatus::Rejected, Some(DecisionSource::Desktop)) => "Öneri masaüstünde zaten reddedilmişti.",
                (SuggestionStatus::Rejected, _) => "Öneri reddedildi.",
                (SuggestionStatus::Conflict, _) => "Öneri çakışma durumunda; masaüstünden kontrol edin.",
                (SuggestionStatus::Pending, _) => return self.restore(key, capability, siblings, "Öneri işlenemedi; düğmeyi yeniden deneyin."),
            },
            Err(MemoryError::Conflict) => "Öneri değişmiş veya masaüstünde çözülmüş; masaüstünden kontrol edin.",
            Err(MemoryError::NotFound) => "Öneri artık yok.",
            Err(error @ (MemoryError::Unavailable | MemoryError::IndexUnavailable)) => {
                return self.restore(key, capability, siblings, memory_error_text(error));
            }
            Err(error) => memory_error_text(error),
        };
        self.edit(message.chat.id, message.message_id, text).await;
        Ok(text.into())
    }

    /// Geçici hatada düğmeler geri konur; yeniden denenebilir.
    fn restore(&self, key: &str, capability: Capability, siblings: Vec<(String, Capability)>, text: &str) -> Result<String, GatewayError> {
        let mut nonces = self.nonces.lock().map_err(|_| GatewayError::Unavailable)?;
        nonces.insert(key.to_string(), capability.duplicate());
        for (k, c) in siblings { nonces.insert(k, c); }
        Ok(text.into())
    }

    async fn edit(&self, chat_id: i64, message_id: i64, text: &str) {
        let _ = self.transport.edit_message_text(EditMessageText {
            chat_id, message_id, text: text.into(),
            reply_markup: InlineKeyboardMarkup { inline_keyboard: vec![] },
        }).await;
    }
}
