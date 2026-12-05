//! Hafıza servisi için ek salt okunur sorgular (Aşama 5a, Task 6 düzeltme turu).
//!
//! `Db` içindeki tek bağlantı kilidini kullanır; ikinci bir SQLite bağlantısı gerekmez. Bütün
//! sorgular parametrelidir. Bu API'ler gizli/çöpteki kayıtların üst verisini içerdiğinden yalnız
//! `Audience::Desktop` (daemon iç kullanımı) için çalışır; Engine/Telegram reddedilir. Tek yazma:
//! [`Db::memory_sync_receipt_evidence`] (kanıt durumunu çift yönlü senkronlar).

use anyhow::Result;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{OptionalExtension, params};

use super::{Db, parse_ts};
use crate::memory::{
    Audience, ContractError, MAX_SUGGESTION_PAGE_LIMIT, MemoryId, MemoryOperationState, Revision, Sha256Hash,
    SuggestionStatus,
};

fn require_desktop(audience: Audience) -> Result<()> {
    if audience == Audience::Desktop { Ok(()) } else { Err(anyhow::Error::from(ContractError::InvalidField)) }
}

/// `memory_items` satırının güvenli özeti (gövde yok).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryItemMeta {
    pub id: MemoryId,
    pub relative_path: String,
    pub revision: Revision,
    pub content_hash: Sha256Hash,
    /// `index_state = 'indexed'` ve çöpte değil.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryOperationLookup {
    pub request_hash: Sha256Hash,
    pub state: MemoryOperationState,
    pub target_id: Option<MemoryId>,
}

type MetaRow = (String, String, i64, String, String, bool);

fn meta_of(raw: MetaRow) -> Result<MemoryItemMeta> {
    let (id, path, rev, hash, state, trashed) = raw;
    Ok(MemoryItemMeta {
        id: MemoryId::parse(&id)?,
        relative_path: path,
        revision: Revision::new(u64::try_from(rev)?)?,
        content_hash: Sha256Hash::parse(&hash)?,
        active: state == "indexed" && !trashed,
    })
}

fn meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MetaRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
}

const META_COLS: &str =
    "id, relative_path, revision, content_hash, index_state, trashed_at IS NOT NULL";

impl Db {
    pub fn memory_item_meta(&self, audience: Audience, id: &MemoryId) -> Result<Option<MemoryItemMeta>> {
        require_desktop(audience)?;
        let conn = self.conn()?;
        let raw = conn
            .query_row(
                &format!("SELECT {META_COLS} FROM memory_items WHERE id = ?1"),
                [id.as_str()],
                meta_row,
            )
            .optional()?;
        raw.map(meta_of).transpose()
    }

    pub fn memory_item_meta_by_path(&self, audience: Audience, path: &str) -> Result<Option<MemoryItemMeta>> {
        require_desktop(audience)?;
        let conn = self.conn()?;
        let raw = conn
            .query_row(
                &format!("SELECT {META_COLS} FROM memory_items WHERE relative_path = ?1 COLLATE NOCASE"),
                [path],
                meta_row,
            )
            .optional()?;
        raw.map(meta_of).transpose()
    }

    /// Etkin (indekslenmiş, çöpte olmayan) satırların envanteri.
    pub fn memory_known_inventory(&self, audience: Audience) -> Result<Vec<MemoryItemMeta>> {
        require_desktop(audience)?;
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {META_COLS} FROM memory_items WHERE index_state = 'indexed' AND trashed_at IS NULL"
        ))?;
        let rows = stmt.query_map([], meta_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(meta_of).collect()
    }

    /// Etkin notların mevcut revizyonundaki makbuz bağlantıları ve kanıt durumu:
    /// `id -> [(hash, evidence_state == 'present')]` (bağlantısı olmayan not boş liste alır).
    pub fn memory_current_receipt_states(
        &self,
        audience: Audience,
    ) -> Result<std::collections::HashMap<String, Vec<(Sha256Hash, bool)>>> {
        require_desktop(audience)?;
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT i.id, m.hash, m.evidence_state
             FROM memory_items i
             LEFT JOIN memory_item_receipts r ON r.item_id = i.id AND r.revision = i.revision
             LEFT JOIN memory_receipts m ON m.hash = r.receipt_hash
             WHERE i.index_state = 'indexed' AND i.trashed_at IS NULL",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out: std::collections::HashMap<String, Vec<(Sha256Hash, bool)>> = std::collections::HashMap::new();
        for (id, hash, state) in rows {
            let entry = out.entry(id).or_default();
            if let (Some(hash), Some(state)) = (hash, state) {
                entry.push((Sha256Hash::parse(&hash)?, state == "present"));
            }
        }
        Ok(out)
    }

    /// Değişim günlüğünün güncel imleci (kayıt yoksa 0).
    pub fn memory_changes_head(&self, audience: Audience) -> Result<i64> {
        require_desktop(audience)?;
        let conn = self.conn()?;
        Ok(conn.query_row("SELECT COALESCE(MAX(cursor), 0) FROM memory_changes", [], |r| r.get(0))?)
    }

    pub fn memory_operation_lookup(&self, audience: Audience, request_id: &str) -> Result<Option<MemoryOperationLookup>> {
        require_desktop(audience)?;
        let conn = self.conn()?;
        let raw: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT request_hash, state, target_id FROM memory_operations WHERE request_id = ?1",
                [request_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((hash, state, target)) = raw else { return Ok(None) };
        let state = match state.as_str() {
            "pending" => MemoryOperationState::Pending,
            "file_committed" => MemoryOperationState::FileCommitted,
            "completed" => MemoryOperationState::Completed,
            "failed" => MemoryOperationState::Failed,
            _ => return Err(anyhow::Error::from(ContractError::InvalidField)),
        };
        Ok(Some(MemoryOperationLookup {
            request_hash: Sha256Hash::parse(&hash)?,
            state,
            target_id: target.as_deref().map(MemoryId::parse).transpose()?,
        }))
    }

    /// Öneri kimlikleri (`created_at` azalan, `id` artan). `after`: önceki sayfanın son
    /// `(created_at, id)` değeri; zaman damgası RFC 3339 olarak doğrulanır. Dönen metin,
    /// sonraki imleç için saklanan `created_at` değeridir.
    pub fn memory_list_suggestion_ids(
        &self,
        audience: Audience,
        status: Option<SuggestionStatus>,
        after: Option<(&str, &MemoryId)>,
        limit: usize,
    ) -> Result<Vec<(MemoryId, String)>> {
        require_desktop(audience)?;
        let limit = limit.clamp(1, MAX_SUGGESTION_PAGE_LIMIT as usize + 1);
        let status_wire = match status {
            None => None,
            Some(s) => match serde_json::to_value(s)? {
                serde_json::Value::String(w) => Some(w),
                _ => return Err(anyhow::Error::from(ContractError::InvalidField)),
            },
        };
        let (after_ts, after_id) = match after {
            Some((ts, id)) => {
                let parsed: DateTime<Utc> = parse_ts(ts).map_err(|_| ContractError::InvalidField)?;
                (Some(parsed.to_rfc3339_opts(SecondsFormat::Millis, true)), Some(id.as_str().to_string()))
            }
            None => (None, None),
        };
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, created_at FROM memory_suggestions
             WHERE (?1 IS NULL OR status = ?1)
               AND (?2 IS NULL OR created_at < ?2 OR (created_at = ?2 AND id > ?3))
             ORDER BY created_at DESC, id ASC LIMIT ?4",
        )?;
        let rows = stmt
            .query_map(params![status_wire, after_ts, after_id, i64::try_from(limit)?], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|(id, ts)| Ok((MemoryId::parse(&id)?, ts))).collect()
    }

    /// Bekleyen YALNIZ yeni-not önerisi kimlikleri (`created_at` azalan, `id` artan). Uygunluk
    /// (durum + yeni-not hedefi) ve `exclude` kümesi SQL'de, LIMIT'ten ÖNCE uygulanır: uygun
    /// olmayan çok sayıda satır uygun olanı aç bırakamaz. `exclude` en çok 1024 kimlik (JSON
    /// dizisi olarak tek parametre). Masaüstü ve Telegram; Engine reddedilir.
    pub fn memory_pending_new_suggestion_ids(&self, audience: Audience, exclude: &[MemoryId], limit: usize) -> Result<Vec<MemoryId>> {
        if audience == Audience::Engine {
            return Err(anyhow::Error::from(ContractError::InvalidField));
        }
        if exclude.len() > 1024 {
            return Err(anyhow::Error::from(ContractError::InvalidField));
        }
        let limit = limit.clamp(1, MAX_SUGGESTION_PAGE_LIMIT as usize);
        let excluded = serde_json::to_string(&exclude.iter().map(|id| id.as_str()).collect::<Vec<_>>())?;
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id FROM memory_suggestions
             WHERE status = 'pending' AND target_id IS NULL
               AND json_extract(candidate_json, '$.target.kind') = 'new'
               AND id NOT IN (SELECT value FROM json_each(?1))
             ORDER BY created_at DESC, id ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![excluded, i64::try_from(limit)?], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|id| Ok(MemoryId::parse(&id)?)).collect()
    }

    /// Verilen kimlikler arasından hâlâ `pending` olanlar (en çok 256 kimlik, tek JSON parametresi).
    /// Telegram nonce tablosu temizliği "artık bekleyen değil" kararını bununla doğrular.
    pub fn memory_pending_suggestion_ids_among(&self, audience: Audience, ids: &[MemoryId]) -> Result<Vec<MemoryId>> {
        if audience == Audience::Engine || ids.len() > 256 {
            return Err(anyhow::Error::from(ContractError::InvalidField));
        }
        let wanted = serde_json::to_string(&ids.iter().map(|id| id.as_str()).collect::<Vec<_>>())?;
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id FROM memory_suggestions WHERE status = 'pending' AND id IN (SELECT value FROM json_each(?1))",
        )?;
        let rows = stmt.query_map(params![wanted], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|id| Ok(MemoryId::parse(&id)?)).collect()
    }

    /// Aynı revizyon yeniden indekslenirken makbuz kanıt durumunu çift yönlü senkronlar:
    /// `present` listesindeki `(hash, kanıt_var)` için `evidence_state` yazılır (yükseltme VE
    /// düşürme); `dropped` makbuzları bu revizyonun bağlantılarından çıkarılır. Yalnız masaüstü.
    pub fn memory_sync_receipt_evidence(
        &self,
        audience: Audience,
        item_id: &MemoryId,
        revision: Revision,
        present: &[(Sha256Hash, bool)],
        dropped: &[Sha256Hash],
    ) -> Result<()> {
        require_desktop(audience)?;
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for (hash, available) in present {
            tx.execute(
                "UPDATE memory_receipts SET evidence_state = ?2 WHERE hash = ?1",
                params![hash.prefixed(), if *available { "present" } else { "missing" }],
            )?;
        }
        for hash in dropped {
            tx.execute(
                "DELETE FROM memory_item_receipts WHERE item_id = ?1 AND revision = ?2 AND receipt_hash = ?3",
                params![item_id.as_str(), i64::try_from(revision.get())?, hash.prefixed()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
