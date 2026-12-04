//! Hafıza getirme: bütçe (çit+atıf dahil), kitle matrisi, proje/devir, native resume tekrarı.
//! Bütün veri sentetiktir.

use chrono::{DateTime, Utc};
use ultron_core::Db;
use ultron_core::db::memory::{MemoryItemRecord, ReceiptRecord};
use ultron_core::memory::retrieval::{
    InjectionLedger, default_budget, retrieve, retrieve_engine, retrieve_for_session,
};
use ultron_core::memory::{
    Audience, ClaimStatus, IndexState, MemoryBudget, MemoryId, MemoryType, Receipt, Revision,
    Sensitivity, Sha256Hash, SourceRef, Visibility,
};

fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("memory.db")).unwrap();
    (dir, db)
}

fn at() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-18T09:00:00Z").unwrap().with_timezone(&Utc)
}

fn receipt(seed: &str) -> ReceiptRecord {
    let hash = Sha256Hash::of(seed.as_bytes());
    ReceiptRecord {
        relative_path: Receipt::relative_path(&hash),
        hash,
        source: SourceRef::Event { chat_id: "chat-1".into(), seq_from: 1, seq_to: 2 },
        claim_status: ClaimStatus::UserAuthored,
        excerpt: "Sentetik alıntı".into(),
        captured_at: at(),
        evidence_available: true,
    }
}

struct Spec<'a> {
    title: &'a str,
    summary: &'a str,
    body: &'a str,
    vis: Visibility,
    remote: bool,
    sens: Sensitivity,
    project: Option<&'a str>,
    kind: MemoryType,
    rev: u64,
}

fn spec<'a>(title: &'a str, summary: &'a str) -> Spec<'a> {
    Spec {
        title,
        summary,
        body: "",
        vis: Visibility::Shared,
        remote: true,
        sens: Sensitivity::Normal,
        project: None,
        kind: MemoryType::User,
        rev: 1,
    }
}

fn put(db: &Db, s: &Spec) -> MemoryId {
    let id = MemoryId::new();
    put_id(db, &id, s);
    id
}

fn put_id(db: &Db, id: &MemoryId, s: &Spec) {
    let path = format!("me/{}.md", id.as_str());
    let rec = MemoryItemRecord {
        id: id.clone(),
        relative_path: path.clone(),
        memory_type: s.kind,
        project: s.project.map(str::to_string),
        visibility: s.vis,
        remote_allowed: s.remote,
        sensitivity: s.sens,
        title: s.title.into(),
        summary: s.summary.into(),
        body: s.body.into(),
        tags: vec![],
        revision: Revision::new(s.rev).unwrap(),
        content_hash: Sha256Hash::of(format!("{path}{}{}{}{}", s.title, s.summary, s.body, s.rev).as_bytes()),
        created_at: at(),
        updated_at: at(),
        review_at: None,
        index_state: IndexState::Indexed,
        trashed_at: None,
        receipts: vec![receipt(&format!("{path}-{}", s.rev))],
    };
    db.memory_upsert_item(&rec).unwrap();
}

fn ids(ctx: &ultron_core::memory::MemoryContext) -> Vec<String> {
    ctx.items.iter().map(|i| i.item_id.as_str().to_string()).collect()
}

#[test]
fn budget_counts_whole_envelope_bytes() {
    let (_d, db) = open();
    for i in 0..8 {
        put(&db, &spec(&format!("Kahve notu {i}"), &"çay ve kahve tercihleri ".repeat(10)));
    }
    for max in [300u32, 700, 1200, 2000] {
        let b = MemoryBudget { max_tokens: max, max_chars: 100_000 };
        let ctx = retrieve_engine(&db, "kahve", Audience::Engine, None, 8, b).unwrap();
        let block = ctx.render();
        if let Some(block) = block {
            // Çit + atıf + metin dahil bütün bayt sayısı bütçeyi aşmaz.
            assert!(block.len() <= max as usize, "{} > {max}", block.len());
            assert!(ctx.token_upper_bound <= max);
            assert_eq!(ctx.token_upper_bound as usize, block.len());
        } else {
            assert!(ctx.items.is_empty());
        }
    }
    // Karakter sınırı ayrıca uygulanır.
    let b = MemoryBudget { max_tokens: 100_000, max_chars: 600 };
    let ctx = retrieve_engine(&db, "kahve", Audience::Engine, None, 8, b).unwrap();
    assert!(ctx.used_chars <= 600);
    assert!(ctx.truncated);
}

#[test]
fn zero_budget_and_empty_or_irrelevant_query_add_nothing() {
    let (_d, db) = open();
    put(&db, &spec("Kahve", "Sade kahve"));
    let zero = MemoryBudget { max_tokens: 0, max_chars: 6000 };
    assert!(retrieve_engine(&db, "kahve", Audience::Engine, None, 5, zero).unwrap().items.is_empty());
    let zero = MemoryBudget { max_tokens: 2000, max_chars: 0 };
    assert!(retrieve_engine(&db, "kahve", Audience::Engine, None, 5, zero).unwrap().items.is_empty());
    for q in ["", "   ", "\n\t", "!!!", "alakasızsözcük"] {
        let c = retrieve_engine(&db, q, Audience::Engine, None, 5, default_budget()).unwrap();
        assert!(c.items.is_empty() && !c.truncated, "sorgu {q:?}");
        assert!(c.render().is_none());
    }
}

#[test]
fn multiline_prompt_query_and_overlong_query_do_not_error() {
    let (_d, db) = open();
    put(&db, &spec("Kahve", "Sade kahve"));
    let q = format!("kahve\r\nsöyle\n{}", "x ".repeat(500));
    let c = retrieve_engine(&db, &q, Audience::Engine, None, 5, default_budget()).unwrap();
    assert!(c.items.len() <= 5);
}

#[test]
fn long_turkish_emoji_and_one_huge_note_stay_bounded() {
    let (_d, db) = open();
    let huge = "Çalışkan ığdır şeker 😀🚀 ".repeat(5000);
    let long_summary: String = huge.chars().take(480).collect();
    put(&db, &Spec { body: &huge, ..spec("Dev not", &long_summary) });
    let c = retrieve_engine(&db, "şeker", Audience::Engine, None, 5, default_budget()).unwrap();
    assert_eq!(c.items.len(), 1);
    assert!(c.truncated && c.items[0].truncated);
    let block = c.render().unwrap();
    assert!(block.len() <= 2000);
    assert!(block.contains("😀") || block.contains("Çalışkan"));
    assert!(String::from_utf8(block.into_bytes()).is_ok());
    // Çok küçük bütçe: kart sığmaz, hafıza atılır, truncated işaretlenir.
    let tiny = MemoryBudget { max_tokens: 200, max_chars: 200 };
    let c = retrieve_engine(&db, "şeker", Audience::Engine, None, 5, tiny).unwrap();
    assert!(c.items.is_empty() && c.truncated);
}

#[test]
fn audience_matrix_private_remote_allowed_finance() {
    let (_d, db) = open();
    let shared = put(&db, &spec("Matris açık", "matrisanahtar açık"));
    let private = put(&db, &Spec { vis: Visibility::Private, remote: false, ..spec("Matris özel", "matrisanahtar özel") });
    let no_remote = put(&db, &Spec { remote: false, ..spec("Matris yerel", "matrisanahtar yerel") });
    let finance = put(
        &db,
        &Spec { vis: Visibility::Private, remote: false, sens: Sensitivity::Finance, ..spec("Matris finans", "matrisanahtar finans") },
    );
    for aud in [Audience::Engine, Audience::Telegram] {
        let c = retrieve_engine(&db, "matrisanahtar", aud, None, 10, default_budget()).unwrap();
        assert_eq!(ids(&c), vec![shared.as_str().to_string()]);
        let block = c.render().unwrap();
        for hidden in ["özel", "yerel", "finans"] {
            assert!(!block.contains(hidden), "{aud:?} sızdırdı: {hidden}");
        }
        for h in [&private, &no_remote, &finance] {
            assert!(!block.contains(h.as_str()));
        }
    }
    let d = retrieve(&db, "matrisanahtar", Audience::Desktop, None, 10, default_budget()).unwrap();
    assert_eq!(d.items.len(), 4);
}

#[test]
fn forbidden_items_do_not_consume_budget() {
    let (_d, db) = open();
    for i in 0..5 {
        put(&db, &Spec { vis: Visibility::Private, remote: false, ..spec(&format!("Gizli {i}"), &"bütçeanahtar ".repeat(20)) });
    }
    let ok = put(&db, &spec("Açık", "bütçeanahtar kısa"));
    let b = MemoryBudget { max_tokens: 700, max_chars: 100_000 };
    let c = retrieve_engine(&db, "bütçeanahtar", Audience::Engine, None, 5, b).unwrap();
    assert_eq!(ids(&c), vec![ok.as_str().to_string()]);
    assert!(!c.truncated);
}

#[test]
fn project_switch_and_local_to_remote_handoff() {
    let (_d, db) = open();
    let a = put(&db, &Spec { vis: Visibility::Project, project: Some("proje-a"), ..spec("Alfa kart", "projeanahtar alfa") });
    let b = put(&db, &Spec { vis: Visibility::Project, project: Some("proje-b"), ..spec("Beta kart", "projeanahtar beta") });
    let loc = put(&db, &Spec { vis: Visibility::Private, remote: false, project: Some("proje-a"), ..spec("Alfa yerel", "projeanahtar yerel") });
    let pa = retrieve_engine(&db, "projeanahtar", Audience::Engine, Some("proje-a"), 10, default_budget()).unwrap();
    assert_eq!(ids(&pa), vec![a.as_str().to_string()]);
    let pb = retrieve_engine(&db, "projeanahtar", Audience::Engine, Some("proje-b"), 10, default_budget()).unwrap();
    assert_eq!(ids(&pb), vec![b.as_str().to_string()]);
    assert!(retrieve_engine(&db, "projeanahtar", Audience::Engine, None, 10, default_budget()).unwrap().items.is_empty());
    // Yerel (masaüstü) bağlam private öğeyi görür; remote motora devirde düşer.
    let local = retrieve(&db, "projeanahtar", Audience::Desktop, Some("proje-a"), 10, default_budget()).unwrap();
    assert!(ids(&local).contains(&loc.as_str().to_string()));
    let handed = retrieve_engine(&db, "projeanahtar", Audience::Engine, Some("proje-a"), 10, default_budget()).unwrap();
    assert!(!ids(&handed).contains(&loc.as_str().to_string()));
}

#[test]
fn core_project_card_comes_first() {
    let (_d, db) = open();
    let other = put(&db, &spec("Kahve tercihi", "kuyruk kahve"));
    let core = put(
        &db,
        &Spec { vis: Visibility::Project, project: Some("zeta"), kind: MemoryType::Project, ..spec("zeta proje kartı", "zeta genel bilgi") },
    );
    let _ = put(&db, &Spec { vis: Visibility::Project, project: Some("zeta"), ..spec("zeta kahve notu", "kuyruk zeta kahve") });
    let c = retrieve_engine(&db, "kuyruk kahve", Audience::Engine, Some("zeta"), 10, default_budget()).unwrap();
    assert_eq!(c.items[0].item_id, core);
    assert!(c.items[0].snippet.is_empty());
    assert!(ids(&c).contains(&other.as_str().to_string()));
}

#[test]
fn native_resume_dedupes_and_revision_refreshes() {
    let (_d, db) = open();
    let id = MemoryId::new();
    put_id(&db, &id, &spec("Resume kartı", "resumeanahtar bir"));
    let mut ledger = InjectionLedger::new();
    let get = |l: &mut InjectionLedger, s: &str, a: Audience| {
        retrieve_for_session(&db, l, s, "resumeanahtar", a, None, 5, default_budget()).unwrap()
    };
    let first = get(&mut ledger, "native-1", Audience::Engine);
    assert_eq!(first.items.len(), 1);
    ledger.record("native-1", &first);
    // Aynı revision tekrarlanmaz ve bütçe harcamaz.
    assert!(get(&mut ledger, "native-1", Audience::Engine).items.is_empty());
    // Kayıt edilmezse (blok prompta girmediyse) tekrar önerilir.
    assert_eq!(get(&mut ledger, "native-other", Audience::Engine).items.len(), 1);
    // Revision değişince yenilenir.
    put_id(&db, &id, &Spec { rev: 2, ..spec("Resume kartı", "resumeanahtar iki") });
    let again = get(&mut ledger, "native-1", Audience::Engine);
    assert_eq!(again.items.len(), 1);
    assert_eq!(again.items[0].revision.get(), 2);
    ledger.record("native-1", &again);
    assert!(get(&mut ledger, "native-1", Audience::Engine).items.is_empty());
    // Kitle değişimi (yeni motor/devir) kaydı sıfırlar ve yeniden hesaplar.
    assert_eq!(get(&mut ledger, "native-1", Audience::Telegram).items.len(), 1);
    ledger.record("native-1", &again);
    ledger.forget("native-1");
    assert_eq!(get(&mut ledger, "native-1", Audience::Engine).items.len(), 1);
}

#[test]
fn limit_zero_returns_empty() {
    let (_d, db) = open();
    put(&db, &spec("Kahve", "sade kahve"));
    let c = retrieve(&db, "kahve", Audience::Engine, None, 0, default_budget()).unwrap();
    assert!(c.items.is_empty());
}

#[test]
fn recorded_items_do_not_starve_new_ones_under_small_limit() {
    let (_d, db) = open();
    let a = put(&db, &spec("Kahve bir", "doymusanahtar kahve bir"));
    let b = put(&db, &spec("Kahve iki", "doymusanahtar kahve iki"));
    let mut ledger = InjectionLedger::new();
    let first = retrieve_for_session(&db, &mut ledger, "n1", "doymusanahtar", Audience::Engine, None, 1, default_budget()).unwrap();
    assert_eq!(first.items.len(), 1);
    ledger.record("n1", &first);
    let second = retrieve_for_session(&db, &mut ledger, "n1", "doymusanahtar", Audience::Engine, None, 1, default_budget()).unwrap();
    assert_eq!(second.items.len(), 1);
    assert_ne!(second.items[0].item_id, first.items[0].item_id);
    let _ = (a, b);
}

#[test]
fn natural_language_sentence_hits_with_or_tokens() {
    let (_d, db) = open();
    let id = put(&db, &spec("Çay tercihi", "demlik çay şekersiz"));
    let q = "Merhaba, bana bugün için demlik hakkında bir şeyler söyler misin lütfen? \u{FEFF}çay";
    let c = retrieve_engine(&db, q, Audience::Engine, None, 5, default_budget()).unwrap();
    assert_eq!(ids(&c), vec![id.as_str().to_string()]);
    // BOM/FFFE içeren sorgu hata vermez.
    assert!(retrieve(&db, "\u{FEFF}\u{FFFE}kahve\u{FFFF}", Audience::Engine, None, 5, default_budget()).is_ok());
}

#[test]
fn project_card_found_without_name_match_and_receipts_attached() {
    let (_d, db) = open();
    let core = put(
        &db,
        &Spec { vis: Visibility::Project, project: Some("proje-x"), kind: MemoryType::Project, ..spec("Genel çerçeve", "mimari özet") },
    );
    let _ = put(&db, &Spec { vis: Visibility::Project, project: Some("proje-x"), ..spec("Not", "sorguanahtar detay") });
    let c = retrieve_engine(&db, "sorguanahtar", Audience::Engine, Some("proje-x"), 5, default_budget()).unwrap();
    assert_eq!(c.items[0].item_id, core);
    // Projeli öğede makbuz karması bağlanır (proje kapsamlı tek-transaction okuma).
    assert!(c.items.iter().all(|i| !i.receipts.is_empty()));
    assert!(!c.render().unwrap().contains("bağlanamadı"));
}

#[test]
fn scoped_get_is_fail_closed_after_visibility_change() {
    let (_d, db) = open();
    let id = MemoryId::new();
    put_id(&db, &id, &Spec { vis: Visibility::Project, project: Some("proje-y"), ..spec("Not", "kapaliyanahtar bilgi") });
    assert!(db.memory_get_scoped(&id, Audience::Engine, Some("proje-y")).unwrap().is_some());
    assert!(db.memory_get_scoped(&id, Audience::Engine, Some("baska")).unwrap().is_none());
    assert!(db.memory_get_scoped(&id, Audience::Engine, None).unwrap().is_none());
    // Revizyon 2 özel olur: aynı kimlik artık motor için görünmez; getirme boş döner.
    put_id(&db, &id, &Spec { vis: Visibility::Private, remote: false, project: Some("proje-y"), rev: 2, ..spec("Not", "kapaliyanahtar bilgi") });
    assert!(db.memory_get_scoped(&id, Audience::Engine, Some("proje-y")).unwrap().is_none());
    let c = retrieve(&db, "kapaliyanahtar", Audience::Engine, Some("proje-y"), 5, default_budget()).unwrap();
    assert!(c.items.is_empty());
}
