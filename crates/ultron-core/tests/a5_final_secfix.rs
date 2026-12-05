//! Aşama 5a son güvenlik düzeltmeleri: kasa-atası cwd, agy çit kırpması, hafıza istemi kapısı,
//! proje kaydı ve canlı maske. Bütün veri sentetiktir; testler geçici dizin kullanır.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ultron_core::db::memory::{MemoryItemRecord, ReceiptRecord};
use ultron_core::engine::{Capabilities, CommandSpec, Engine, FakeEngine, ToolPolicy, TurnOutcome, TurnRequest};
use ultron_core::events::EngineEvent;
use ultron_core::ipc::ProjectInfo;
use ultron_core::memory::{
    ClaimStatus, IndexState, MemoryId, MemoryType, Receipt, Revision, Sensitivity, Sha256Hash, SourceRef, Visibility,
};
use ultron_core::{Config, Db, EngineId, EventLog, Paths, SessionManager};

struct RecEngine {
    id: EngineId,
    inner: FakeEngine,
    reqs: Arc<Mutex<Vec<TurnRequest>>>,
}

impl Engine for RecEngine {
    fn id(&self) -> EngineId {
        self.id
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn command(&self, req: &TurnRequest) -> CommandSpec {
        self.reqs.lock().unwrap().push(req.clone());
        self.inner.command(req)
    }
    fn parse_line(&self, line: &str) -> Vec<EngineEvent> {
        self.inner.parse_line(line)
    }
}

struct Env {
    tmp: tempfile::TempDir,
    db: Arc<Db>,
    mgr: Arc<SessionManager>,
    reqs: Arc<Mutex<Vec<TurnRequest>>>,
    cwd: PathBuf,
}

const STARTED: &str = r#"{"type":"session_started","native_session_id":"nat-1"}"#;
const DONE: &str = r#"{"type":"turn_completed"}"#;
const QUOTA: &str = r#"{"type":"quota_exhausted","message":"quota reached","resets_at":"2026-11-17T13:00:00Z"}"#;

fn env(engine: EngineId, lines: &[&str]) -> Env {
    // SAFETY: testler yalnızca bu değişkeni aynı değerle yazar.
    unsafe { std::env::set_var("ULTRON_FAKE_CLI", env!("CARGO_BIN_EXE_ultron-fake-cli")) };
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_root(tmp.path().join("ultron"));
    paths.ensure().unwrap();
    let db = Arc::new(Db::open(&paths.db).unwrap());
    let log = Arc::new(EventLog::new(db.clone(), paths));
    let cwd = tmp.path().join("proje");
    std::fs::create_dir_all(&cwd).unwrap();
    let fixture = tmp.path().join("f.jsonl");
    std::fs::write(&fixture, lines.join("\n") + "\n").unwrap();
    let reqs: Arc<Mutex<Vec<TurnRequest>>> = Arc::default();
    let engines: HashMap<EngineId, Arc<dyn Engine>> = HashMap::from([(
        engine,
        Arc::new(RecEngine { id: engine, inner: FakeEngine::from_fixture(&fixture), reqs: reqs.clone() }) as Arc<dyn Engine>,
    )]);
    let mgr = Arc::new(SessionManager::new(db.clone(), log, Config::default(), engines));
    Env { tmp, db, mgr, reqs, cwd }
}

fn at() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-18T09:00:00Z").unwrap().with_timezone(&Utc)
}

fn put(db: &Db, title: &str, body: &str) {
    let id = MemoryId::new();
    let path = format!("me/{}.md", id.as_str());
    let hash = Sha256Hash::of(path.as_bytes());
    db.memory_upsert_item(&MemoryItemRecord {
        id,
        relative_path: path.clone(),
        memory_type: MemoryType::User,
        project: None,
        visibility: Visibility::Shared,
        remote_allowed: true,
        sensitivity: Sensitivity::Normal,
        title: title.into(),
        summary: "ozetanahtar".into(),
        body: body.into(),
        tags: vec![],
        revision: Revision::new(1).unwrap(),
        content_hash: Sha256Hash::of(format!("{path}{title}{body}").as_bytes()),
        created_at: at(),
        updated_at: at(),
        review_at: None,
        index_state: IndexState::Indexed,
        trashed_at: None,
        receipts: vec![ReceiptRecord {
            relative_path: Receipt::relative_path(&hash),
            hash,
            source: SourceRef::Event { chat_id: "chat-1".into(), seq_from: 1, seq_to: 2 },
            claim_status: ClaimStatus::UserAuthored,
            excerpt: "Sentetik".into(),
            captured_at: at(),
            evidence_available: true,
        }],
    })
    .unwrap();
}

fn vault_under(root: &Path) -> PathBuf {
    let vault = root.join("a").join("b").join("brain");
    std::fs::create_dir_all(&vault).unwrap();
    ultron_core::policy::protect_vault_root(&vault);
    vault
}

#[test]
fn vault_relation_covers_ancestors_for_raw_and_canonical_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_under(tmp.path());
    let related = ultron_core::policy::path_is_vault_or_related;
    // C:\Users tarzı üst dizinler (vault = tmp/a/b/brain; üst = tmp/a ve tmp/a/b).
    assert!(related(&tmp.path().join("a")));
    assert!(related(&tmp.path().join("a").join("b")));
    assert!(related(&vault) && related(&vault.join("not.md")));
    assert!(related(&std::fs::canonicalize(tmp.path().join("a")).unwrap()));
    // Büyük/küçük harf farkı (Windows) ve ".\" biçimi.
    assert!(related(Path::new(&tmp.path().join("A").to_string_lossy().to_uppercase())));
    // Kardeş dizin ilişkisiz.
    std::fs::create_dir_all(tmp.path().join("baska")).unwrap();
    assert!(!related(&tmp.path().join("baska")));
}

#[test]
fn project_registration_rejects_vault_related_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_under(tmp.path());
    let db = Db::open(&tmp.path().join("u.db")).unwrap();
    let info = |id: &str, path: &Path| ProjectInfo {
        id: id.into(), name: id.into(), path: path.to_string_lossy().into_owned(),
        aliases: vec![], description: None, last_active_at: None,
    };
    for (id, path) in [("ata", tmp.path().join("a")), ("kasa", vault.clone()), ("ic", vault.join("x"))] {
        let err = db.upsert_project(&info(id, &path)).unwrap_err().to_string();
        assert!(err.contains("hafıza kasası"), "{err}");
    }
    db.upsert_project(&info("iyi", &tmp.path().join("baska"))).unwrap();
    // Katalog içe aktarımı da kasa-ilişkili yolları kaydetmez (gerçek katalog biçimi).
    let md = format!(
        "- **Ata** — `{}` — kasayı kapsar\n- **İyi proje** — `{}` — normal\n",
        tmp.path().join("a").display(), tmp.path().join("baska2").display()
    );
    let report = ultron_core::projects::import_catalog(&db, &md).unwrap();
    assert_eq!((report.imported, report.updated), (1, 0), "{report:?}");
    let names: Vec<String> = db.list_projects().unwrap().into_iter().map(|p| p.name).collect();
    assert!(names.contains(&"İyi proje".to_string()) && !names.contains(&"Ata".to_string()), "{names:?}");
}

#[tokio::test]
async fn send_and_resume_reject_vault_ancestor_cwd() {
    use ultron_core::db::quota_wait::{NewQuotaWait, ResumePolicy};
    let e = env(EngineId::Claude, &[STARTED, QUOTA]);
    assert_eq!(
        e.mgr.send("kota", &e.cwd, EngineId::Claude, "dosyayı düzenle", ToolPolicy::Workspace).await.unwrap(),
        TurnOutcome::QuotaExhausted
    );
    // Kasa, proje dizininin içinde kurulduktan SONRA proje dizini kasanın atası olur.
    let vault = e.cwd.join("brain");
    std::fs::create_dir_all(&vault).unwrap();
    ultron_core::policy::protect_vault_root(&vault);
    let err = e.mgr.send("yeni", &e.cwd, EngineId::Claude, "merhaba", ToolPolicy::Workspace).await.unwrap_err();
    assert!(err.to_string().contains("hafıza kasası"), "{err}");
    let err = e.mgr.send("yeni", &vault, EngineId::Claude, "merhaba", ToolPolicy::Workspace).await.unwrap_err();
    assert!(err.to_string().contains("hafıza kasası"), "{err}");
    // Kota devamı: kayıtlı cwd artık kasa atası.
    let session = e.db.latest_session("kota").unwrap().unwrap();
    let events = e.db.events_for_chat("kota", None).unwrap();
    let wait = e.db.create_quota_wait(&NewQuotaWait {
        id: "wait-kota".into(), logical_turn_id: "job-kota".into(), chat_id: "kota".into(),
        source_session_id: session.id, engine: session.engine,
        user_event_seq: events.iter().find(|ev| ev.kind == "user_text").unwrap().seq,
        checkpoint_seq: events.last().unwrap().seq, cwd: e.cwd.clone(), policy: ResumePolicy::Workspace,
        reset_at: None, next_attempt_at: None,
    }, Utc::now()).unwrap();
    let claimed = e.db.claim_quota_wait(&wait.id, wait.generation, Utc::now()).unwrap().unwrap();
    let reservation = e.mgr.reserve_turn("kota", EngineId::Claude).unwrap();
    let err = e.mgr.resume_quota_step(reservation, &wait.id, claimed.generation, EngineId::Claude).await.unwrap_err();
    assert!(err.to_string().contains("hafıza kasası"), "{err}");
    drop(e.tmp);
}

#[tokio::test]
async fn memory_prompt_is_gated_by_vault_availability() {
    let e = env(EngineId::Claude, &[STARTED, DONE]);
    put(&e.db, "Kart", "ozetanahtar gövde");
    assert_eq!(
        e.mgr.send("acik", &e.cwd, EngineId::Claude, "ozetanahtar nedir", ToolPolicy::ReadOnly).await.unwrap(),
        TurnOutcome::Completed
    );
    assert!(e.reqs.lock().unwrap()[0].prompt.contains("## HAFIZA"), "kasa açıkken not girmeli");
    // Kasa açılamadı: DB'deki eski dizinden prompt'a not girmez.
    e.mgr.set_memory_prompt_enabled(false);
    assert_eq!(
        e.mgr.send("kapali", &e.cwd, EngineId::Claude, "ozetanahtar nedir", ToolPolicy::ReadOnly).await.unwrap(),
        TurnOutcome::Completed
    );
    assert!(!e.reqs.lock().unwrap()[1].prompt.contains("HAFIZA"));
}

#[tokio::test]
async fn agy_memory_block_is_whole_or_absent_with_long_instructions() {
    let e = env(EngineId::Agy, &[STARTED, DONE]);
    for n in 0..5 {
        put(&e.db, &format!("Kart {n}"), &format!("ozetanahtar {}", "uzun gövde ".repeat(300)));
    }
    // Çok uzun proje notu: talimat öneki komut satırı sınırına yaklaşır.
    e.db.upsert_project(&ProjectInfo {
        id: "p1".into(), name: "Sentetik".into(), path: e.cwd.to_string_lossy().into_owned(),
        aliases: vec![], description: None, last_active_at: None,
    }).unwrap();
    e.db.put_project_note("p1", &ultron_core::db::ProjectNote {
        markdown: "not satırı ".repeat(6000), updated_at: "2026-11-18T09:00:00Z".into(),
        source_stamp: 1, claude_sessions: 1, codex_sessions: 0, summarizer: "null".into(),
    }).unwrap();
    e.db.insert_chat("agy1", None, "", Utc::now()).unwrap();
    e.db.bind_chat_project("agy1", "p1").unwrap();
    let text = "ozetanahtar kullanıcı mesajı";
    e.mgr.send("agy1", &e.cwd, EngineId::Agy, text, ToolPolicy::ReadOnly).await.unwrap();
    let prompt = e.reqs.lock().unwrap()[0].prompt.clone();
    assert!(prompt.contains(text), "kullanıcı mesajı korunmalı");
    // Blok ya bütün (başlık + açılış + kapanış çiti) ya hiç: yarım blok asla.
    let opened = prompt.contains("## HAFIZA (GÜVENİLMEYEN VERİ)") && prompt.contains("BAŞLANGIÇ>>>");
    assert_eq!(opened, prompt.contains("BİTİŞ>>>"), "yarım hafıza bloğu");
}

#[test]
fn static_daemon_secrets_are_masked_with_live_tokens() {
    let secret = format!("{}{}", "sentetikdaemon", "0123456789abcdef0123456789abcdef");
    ultron_core::turn_grant::protect_static_secret(&secret);
    let masked = ultron_core::turn_grant::mask_live(&format!("başlık {secret} son"));
    assert!(!masked.contains(&secret) && masked.contains("[MASKED]"), "{masked}");
    assert!(ultron_core::turn_grant::live_tokens().contains(&secret));
    // Kısa değerler yok sayılır (aşırı maskeleme olmasın).
    ultron_core::turn_grant::protect_static_secret("kisa");
    assert!(!ultron_core::turn_grant::live_tokens().contains(&"kisa".to_string()));
}

fn info(id: &str, path: &Path) -> ProjectInfo {
    ProjectInfo { id: id.into(), name: id.into(), path: path.to_string_lossy().into_owned(), aliases: vec![], description: None, last_active_at: None }
}

#[test]
fn unc_device_and_relative_paths_are_not_plain_local() {
    use ultron_core::policy::{is_plain_local_path, workspace_path_forbidden};
    for bad in [r"\\localhost\C$\x", r"\\127.0.0.1\share", r"\\?\UNC\host\share\x", r"\\.\pipe\x", r"\\.\C:\x", r"rel\dir", r"C:rel", r"C:\a\..\b"] {
        assert!(!is_plain_local_path(Path::new(bad)), "{bad}");
        assert!(workspace_path_forbidden(Path::new(bad)), "{bad}");
    }
    for good in [r"C:\work\proje", r"\\?\C:\work\proje"] {
        assert!(is_plain_local_path(Path::new(good)), "{good}");
    }
    // Kayıt yolları da aynı biçim kapısından geçer.
    let tmp = tempfile::tempdir().unwrap();
    let db = Db::open(&tmp.path().join("u.db")).unwrap();
    assert!(db.upsert_project(&info("unc", Path::new(r"\\localhost\C$\x"))).is_err());
    assert!(db.find_or_insert_project(&info("unc2", Path::new(r"\\?\UNC\h\s"))).is_err());
}

#[test]
fn vault_ancestor_with_legal_special_characters_is_detected() {
    let tmp = tempfile::tempdir().unwrap();
    for (n, ch) in ['\'', '~', '[', ']', '$', '%', '{', '}', '^', '`', '&'].into_iter().enumerate() {
        let parent = tmp.path().join(format!("O{ch}Brien{n}"));
        let vault = parent.join("brain");
        std::fs::create_dir_all(&vault).unwrap();
        ultron_core::policy::protect_vault_root(&vault);
        assert!(ultron_core::policy::path_is_vault_or_related(&parent), "{ch}");
        assert!(ultron_core::policy::workspace_path_forbidden(&parent), "{ch}");
        assert!(ultron_core::policy::workspace_path_forbidden(&vault.join("yeni")), "{ch} (kasanın var olmayan çocuğu)");
        let db = Db::open(&tmp.path().join(format!("u{n}.db"))).unwrap();
        assert!(db.upsert_project(&info("p", &parent)).is_err(), "{ch}");
        assert!(db.find_or_insert_project(&info("q", &parent)).is_err(), "{ch}");
    }
}

#[test]
fn trailing_dot_ancestor_and_unresolvable_paths_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("ata").join("brain");
    std::fs::create_dir_all(&vault).unwrap();
    ultron_core::policy::protect_vault_root(&vault);
    let dotted = PathBuf::from(format!("{}.", tmp.path().join("ata").display()));
    assert!(ultron_core::policy::workspace_path_forbidden(&dotted));
    // Hiçbir atası çözülemeyen (var olmayan sürücü) yol: fail-closed.
    if let Some(letter) = ('Q'..='Z').find(|l| !Path::new(&format!("{l}:\\")).exists()) {
        assert!(ultron_core::policy::workspace_path_forbidden(Path::new(&format!(r"{letter}:\yok\x"))));
    }
}

#[cfg(windows)]
#[test]
fn nonexistent_child_of_junction_to_vault_is_forbidden() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("gercek").join("brain");
    std::fs::create_dir_all(&vault).unwrap();
    ultron_core::policy::protect_vault_root(&std::fs::canonicalize(&vault).unwrap());
    let link = tmp.path().join("baglanti");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"]).arg(&link).arg(&vault).output().unwrap();
    assert!(status.status.success(), "junction oluşturulamadı");
    // Ham yol kasayla ilişkisiz görünür; kanonik biçim kasa içine düşer.
    let child = link.join("henuz-yok").join("alt");
    assert!(ultron_core::policy::workspace_path_forbidden(&child));
    assert!(ultron_core::policy::workspace_path_forbidden(&link));
    let _ = std::process::Command::new("cmd").args(["/C", "rmdir"]).arg(&link).output();
}

#[test]
fn project_discovery_skips_vault_related_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_under(tmp.path());
    let filters = ultron_core::import::discovery::Filters { home: tmp.path().join("home"), temp_dirs: vec![] };
    let ancestor = tmp.path().join("a");
    assert!(!ultron_core::import::discovery::is_project_dir(&ancestor.to_string_lossy(), &filters));
    assert!(!ultron_core::import::discovery::is_project_dir(&vault.to_string_lossy(), &filters));
    let ok = tmp.path().join("normal");
    std::fs::create_dir_all(&ok).unwrap();
    assert!(ultron_core::import::discovery::is_project_dir(&ok.to_string_lossy(), &filters));
}

#[test]
fn ntfs_alternate_data_streams_cannot_hide_vault_relation() {
    use ultron_core::policy::{is_plain_local_path, path_is_vault_or_related, workspace_path_forbidden};
    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_under(tmp.path());
    let v = vault.to_string_lossy().into_owned();
    for stream in [format!("{v}:evil"), format!("{v}::$DATA"), format!("{v}\\notlar.md:gizli"), format!("{v}:evil:$DATA")] {
        assert!(path_is_vault_or_related(Path::new(&stream)), "{stream}");
        assert!(workspace_path_forbidden(Path::new(&stream)), "{stream}");
        assert!(!is_plain_local_path(Path::new(&stream)), "{stream}");
    }
    // Atanın akım biçimi de ata sayılır.
    let ancestor = format!("{}:x", tmp.path().join("a").display());
    assert!(path_is_vault_or_related(Path::new(&ancestor)), "{ancestor}");
    // Kayıt yolları akım içeren yolu kabul etmez.
    let db = Db::open(&tmp.path().join("u.db")).unwrap();
    assert!(db.upsert_project(&info("ads", Path::new(&format!("{v}:stream")))).is_err());
    assert!(db.find_or_insert_project(&info("ads2", Path::new(&format!("{v}::$DATA")))).is_err());
    assert!(ultron_core::db::project_path_hits_vault(&format!("{}\\proje:akim", tmp.path().display())));
}

#[test]
fn dot_and_space_only_components_do_not_break_normalization() {
    use ultron_core::policy::{is_plain_local_path, path_is_vault_or_related, workspace_path_forbidden};
    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_under(tmp.path());
    let ata = tmp.path().join("a");
    let ata = ata.to_string_lossy().into_owned();
    // `C:\...\a\. \. \. ` = a (kasanın atası); `a\b\...\brain` = kasanın kendisi.
    let spaced = format!("{ata}\\. \\. \\. ");
    let dotted = format!("{}\\...\\brain", tmp.path().join("a").join("b").display());
    for p in [&spaced, &dotted, &format!("{}\\.. ", vault.display())] {
        assert!(path_is_vault_or_related(Path::new(p)), "{p}");
        assert!(workspace_path_forbidden(Path::new(p)), "{p}");
        assert!(!is_plain_local_path(Path::new(p)), "{p}");
    }
}

#[test]
fn drive_less_rooted_and_parent_relative_project_paths_are_rejected() {
    use ultron_core::db::{catalog_path_hits_vault, project_path_hits_vault};
    let tmp = tempfile::tempdir().unwrap();
    let db = Db::open(&tmp.path().join("u.db")).unwrap();
    for bad in ["\\Users\\x\\harness-brain", "/Users/x/harness-brain", "..\\x", "workspace\\..\\..\\x", "rel\\dir", "C:rel"] {
        assert!(project_path_hits_vault(bad), "{bad}");
        if bad != "rel\\dir" {
            // Göreli düz yol yalnız katalog kuralıyla (upsert) kabul; find_or_insert katı kalır.
            assert!(db.upsert_project(&info("p", Path::new(bad))).is_err(), "{bad}");
        }
        assert!(db.find_or_insert_project(&info("q", Path::new(bad))).is_err(), "{bad}");
    }
    for bad in ["\\Users\\x", "/Users/x", "..\\x", "workspace\\..\\x", "C:rel", "a:b", "\\\\host\\s"] {
        assert!(catalog_path_hits_vault(bad), "{bad}");
    }
    // Katalog fikstürlerindeki göreli yol hâlâ kabul.
    assert!(!catalog_path_hits_vault("workspace/odeme"));
    // Yönlendirme, kayıtlı (eski) kirli satırlar olsa bile çökmeden çalışır.
    assert!(ultron_core::routing::route(&db, "merhaba", None).is_ok());
}

#[tokio::test]
async fn turn_project_scope_is_frozen_at_reservation_and_not_reread() {
    let e = env(EngineId::Claude, &[STARTED, DONE]);
    e.db.upsert_project(&info("p1", &e.cwd)).unwrap();
    e.db.put_project_note("p1", &ultron_core::db::ProjectNote {
        markdown: "sentetik gecmis notu".into(), updated_at: "2026-11-18T09:00:00Z".into(),
        source_stamp: 1, claude_sessions: 1, codex_sessions: 0, summarizer: "null".into(),
    }).unwrap();
    // Dondurma yok: tur arasında bağlanan proje okunur (kontrol grubu).
    e.db.insert_chat("kontrol", None, "", Utc::now()).unwrap();
    let reservation = e.mgr.reserve_turn("kontrol", EngineId::Claude).unwrap();
    e.db.bind_chat_project("kontrol", "p1").unwrap();
    e.mgr.send_reserved(reservation, "kontrol", &e.cwd, EngineId::Claude, "merhaba", ToolPolicy::ReadOnly).await.unwrap();
    assert!(e.reqs.lock().unwrap().len() == 1);
    // Dondurulmuş projesiz kapsam: UpdateChat araya girse de proje kapsamı tura sızmaz.
    e.db.insert_chat("donuk", None, "", Utc::now()).unwrap();
    let mut reservation = e.mgr.reserve_turn("donuk", EngineId::Claude).unwrap();
    SessionManager::freeze_project(&mut reservation, None);
    e.db.bind_chat_project("donuk", "p1").unwrap();
    e.mgr.send_reserved(reservation, "donuk", &e.cwd, EngineId::Claude, "merhaba", ToolPolicy::ReadOnly).await.unwrap();
    let prompt_file = |chat: &str| Paths::resolve().unwrap().run.join(format!("prompt-{chat}.md"));
    let free = std::fs::read_to_string(prompt_file("donuk")).unwrap();
    let control = std::fs::read_to_string(prompt_file("kontrol")).unwrap();
    assert!(control.contains("sentetik gecmis notu"), "kontrol grubu proje notunu içermeli");
    assert!(!free.contains("sentetik gecmis notu"), "dondurulmuş tur DB'den proje okumamalı");
}
