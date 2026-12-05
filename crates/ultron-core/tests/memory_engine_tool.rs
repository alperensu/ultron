//! Motor komut sözleşmeleri: yalnız harness hafıza sunucusu bildirilir (Aşama 5a, Görev 9).
//! Sentetik komut kurulumları; gerçek Claude/Codex/agy çalıştırılmaz, kota harcanmaz.

use std::path::{Path, PathBuf};

use serde_json::Value;
use ultron_core::config::{EngineConfig, EngineId};
use ultron_core::engine::{AgyEngine, ClaudeEngine, CodexEngine, Engine, ToolPolicy, TurnRequest};
use ultron_core::memory::tools::{
    HOME_ENV, PIPE_NAME_ENV, SERVER_NAME, SUBCOMMAND, TURN_TOKEN_ENV, claude_tool_names, codex_overrides,
    memory_binary_beside,
};

/// Geçerli (var olan, düzenli, .exe) sentetik harness ikilisi; doğrulama gerçek dosyaya bakar.
fn fake_exe() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("ultron.exe");
    std::fs::write(&exe, b"sentetik").unwrap();
    (dir, exe)
}

fn cfg(id: EngineId, binary: &str) -> EngineConfig {
    EngineConfig { id, enabled: true, binary: binary.into(), model: None, effort: None, extra_args: Vec::new() }
}

fn request(policy: ToolPolicy) -> TurnRequest {
    TurnRequest {
        chat_id: "c1".into(),
        cwd: PathBuf::from("C:/proj"),
        prompt: "Sadece TAMAM yaz.".into(),
        resume_native_id: None,
        tool_policy: policy,
    }
}

fn value_after<'a>(args: &'a [String], flag: &str) -> &'a str {
    let at = args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("{flag} yok"));
    &args[at + 1]
}

#[test]
fn claude_declares_only_the_harness_server_under_strict_mcp() {
    let (_dir, exe) = fake_exe();
    let engine = ClaudeEngine::new(cfg(EngineId::Claude, "claude")).with_memory_tool(exe.clone());
    for policy in [ToolPolicy::ReadOnly, ToolPolicy::Workspace, ToolPolicy::Full] {
        let spec = engine.command(&request(policy));
        assert!(spec.args.contains(&"--strict-mcp-config".into()), "{policy:?}");
        let config: Value = serde_json::from_str(value_after(&spec.args, "--mcp-config")).unwrap();
        let servers = config["mcpServers"].as_object().unwrap();
        assert_eq!(servers.keys().collect::<Vec<_>>(), [SERVER_NAME]);
        let server = &servers[SERVER_NAME];
        assert_eq!(server["command"], exe.to_str().unwrap());
        assert_eq!(server["args"], serde_json::json!([SUBCOMMAND]));
        // Ortamdan yalnız belirteç yer tutucusu; değer, URL veya başka kimlik bilgisi yok.
        assert_eq!(server["env"].as_object().unwrap().len(), 1);
        assert_eq!(server["env"][TURN_TOKEN_ENV], format!("${{{TURN_TOKEN_ENV}}}"));
        assert!(server.get("url").is_none() && server.get("headers").is_none());
        // Tek --mcp-config bayrağı vardır; ek yapılandırma dosyası/kullanıcı kaynağı eklenmez.
        assert_eq!(spec.args.iter().filter(|a| *a == "--mcp-config").count(), 1);
        assert_eq!(value_after(&spec.args, "--setting-sources"), "user");
    }
    // Yalnız iki araç önceden izinli; salt okunur turda başka araç eklenmez.
    let ro = engine.command(&request(ToolPolicy::ReadOnly));
    let allowed: Vec<&str> = value_after(&ro.args, "--allowedTools").split(',').collect();
    assert_eq!(allowed, claude_tool_names().iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(value_after(&ro.args, "--tools"), "Read,Grep,Glob");
    let ws = engine.command(&request(ToolPolicy::Workspace));
    let allowed = value_after(&ws.args, "--allowedTools");
    assert!(allowed.starts_with("Bash(ultron trash:*),") && allowed.contains("memory_search") && allowed.contains("memory_get"));
    assert!(!allowed.contains('*') || allowed.matches('*').count() == 1);
    assert!(!engine.command(&request(ToolPolicy::Full)).args.contains(&"--allowedTools".into()));
}

#[test]
fn claude_without_a_resolvable_absolute_binary_declares_no_server_at_all() {
    // Göreli yol yok sayılır; yanında ultron.exe olmayan test ikilisi: sessiz fallback yok, boş sunucu listesi.
    let engine = ClaudeEngine::new(cfg(EngineId::Claude, "claude")).with_memory_tool(PathBuf::from("ultron.exe"));
    let spec = engine.command(&request(ToolPolicy::ReadOnly));
    assert!(spec.args.contains(&"--strict-mcp-config".into()));
    let config: Value = serde_json::from_str(value_after(&spec.args, "--mcp-config")).unwrap();
    assert!(config["mcpServers"].as_object().unwrap().is_empty());
    assert!(!spec.args.contains(&"--allowedTools".into()));
    assert!(memory_binary_beside(Path::new("ultron.exe")).is_none());
}

#[test]
fn agy_has_no_per_run_mcp_declaration_and_nothing_is_added() {
    // agy: desteklenmiyor (açık kabul engeli). `agy --help` (1.5.24) çalışma başına MCP bayrağı
    // sunmaz; `agy mcp add` kalıcı genel durum değiştirir. Sürücü hiçbir MCP/ayar bildirmez.
    let engine = AgyEngine::new(cfg(EngineId::Agy, "agy"));
    for policy in [ToolPolicy::ReadOnly, ToolPolicy::Workspace, ToolPolicy::Full] {
        let spec = engine.command(&request(policy));
        let joined = spec.args.join(" ");
        assert!(!joined.to_lowercase().contains("mcp") && !joined.contains(SERVER_NAME) && !joined.contains(SUBCOMMAND), "{joined}");
        assert!(!spec.args.contains(&"--settings".into()));
    }
}

#[test]
fn codex_command_keeps_inherited_mcp_disabled_and_declares_nothing_before_preparation() {
    let (_dir, exe) = fake_exe();
    let engine = CodexEngine::new(cfg(EngineId::Codex, "codex")).with_memory_tool(exe);
    let spec = engine.command(&request(ToolPolicy::Workspace));
    assert!(spec.args.contains(&"mcp_servers={}".into()));
    assert!(spec.args.contains(&"orchestrator.mcp.enabled=false".into()));
    assert!(!spec.args.iter().any(|a| a.contains(SERVER_NAME)), "sunucu yalnız doğrulanmış hazırlıkta eklenir");
}

#[cfg(windows)]
mod codex_prepare {
    use super::*;

    /// Sentetik Codex: yardım/liste/sandbox ön kontrollerine dosyalardan yanıt veren .cmd.
    fn fake_codex(dir: &Path, list: &str, add_help: Option<&str>) -> String {
        std::fs::write(dir.join("exec-help.txt"), "--ignore-user-config --strict-config\n").unwrap();
        std::fs::write(dir.join("list.json"), list).unwrap();
        if let Some(help) = add_help {
            std::fs::write(dir.join("add-help.txt"), help).unwrap();
        }
        let script = dir.join("fake-codex.cmd");
        std::fs::write(
            &script,
            "@echo off\r\nif \"%1\"==\"exec\" (type \"%~dp0exec-help.txt\" & exit /b 0)\r\n\
             if \"%1\"==\"mcp\" if \"%2\"==\"list\" (type \"%~dp0list.json\" & exit /b 0)\r\n\
             if \"%1\"==\"mcp\" if \"%2\"==\"add\" (type \"%~dp0add-help.txt\" & exit /b 0)\r\n\
             if \"%1\"==\"sandbox\" exit /b 0\r\nexit /b 1\r\n",
        )
        .unwrap();
        script.to_string_lossy().into_owned()
    }

    fn prepared_args(binary: &str, cwd: &Path) -> anyhow::Result<Vec<String>> {
        let (_dir, exe) = fake_exe();
        prepared_args_with(binary, cwd, &exe)
    }

    fn prepared_args_with(binary: &str, cwd: &Path, exe: &Path) -> anyhow::Result<Vec<String>> {
        let exe = exe.to_path_buf();
        let engine = CodexEngine::new(cfg(EngineId::Codex, binary)).with_memory_tool(exe);
        let mut req = request(ToolPolicy::Workspace);
        req.cwd = cwd.into();
        let spec = engine.command(&req);
        let mut cmd = tokio::process::Command::new(spec.program);
        cmd.args(spec.args);
        engine.prepare_command(&req, &mut cmd)?;
        Ok(cmd.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect())
    }

    const ADD_HELP: &str = "Usage: codex mcp add [OPTIONS] <NAME> (--url <URL> | -- <COMMAND>...)\n--env <KEY=VALUE>\n-c, --config <key=value>\n";

    #[test]
    fn declares_only_the_harness_server_and_keeps_inherited_servers_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let list = r#"[{"name":"miras","transport":{"type":"stdio","command":"gizli-komut","env":{"SIR":"deger"}}},
            {"name":"uzak","transport":{"type":"streamable_http","url":"https://ornek.invalid/mcp"}}]"#;
        let bin = fake_codex(tmp.path(), list, Some(ADD_HELP));
        let (_exe_dir, exe_path) = fake_exe();
        let args = prepared_args_with(&bin, tmp.path(), &exe_path).unwrap();
        let ours: Vec<&String> = args.iter().filter(|a| a.starts_with(&format!("mcp_servers.{SERVER_NAME}."))).collect();
        assert_eq!(ours.iter().map(|a| a.as_str()).collect::<Vec<_>>(), codex_overrides(&exe_path).iter().map(String::as_str).collect::<Vec<_>>());
        // Her `mcp_servers.` geçersiz kılması yalnız bizim sunucumuzu adlandırır; miras sunucular
        // etkisiz hedefle kapatılır, komut/URL/ortam argv'ye kopyalanmaz.
        let disabled = args.iter().rfind(|a| a.starts_with("mcp_servers=")).unwrap();
        let table: toml::Table = disabled.parse().unwrap();
        assert_eq!(table["mcp_servers"]["miras"]["enabled"].as_bool(), Some(false));
        assert_eq!(table["mcp_servers"]["uzak"]["enabled"].as_bool(), Some(false));
        let all = args.join(" ");
        for leaked in ["gizli-komut", "deger", "ornek.invalid/mcp\"", "SIR"] {
            assert!(!all.contains(leaked), "{leaked} argv'ye sızdı");
        }
        assert!(all.contains(&format!(
            "env_vars=[\"{TURN_TOKEN_ENV}\", \"{HOME_ENV}\", \"{PIPE_NAME_ENV}\"]"
        )));
        assert!(!all.contains("danger-full-access") && !all.contains("bypass"));
        // Sunucu yalnız ad-değeri geçersiz kılmalarla eklenir; hiçbir ikinci sunucu adı yok.
        let names: std::collections::BTreeSet<&str> = args
            .iter()
            .filter_map(|a| a.strip_prefix("mcp_servers."))
            .filter_map(|a| a.split('.').next())
            .collect();
        assert_eq!(names.into_iter().collect::<Vec<_>>(), [SERVER_NAME]);
    }

    #[test]
    fn unsupported_cli_fails_closed_without_loosening_protection() {
        let tmp = tempfile::tempdir().unwrap();
        for add_help in [None, Some("Usage: codex mcp add <NAME>\n")] {
            let bin = fake_codex(tmp.path(), "[]", add_help);
            if add_help.is_none() {
                let _ = std::fs::remove_file(tmp.path().join("add-help.txt"));
            }
            let args = prepared_args(&bin, tmp.path()).unwrap();
            assert!(!args.iter().any(|a| a.contains(SERVER_NAME)), "desteklenmeyen CLI'da sunucu bildirilmez");
            assert!(args.contains(&"mcp_servers={}".into()));
            assert!(args.contains(&"orchestrator.mcp.enabled=false".into()));
            assert!(args.contains(&"approval_policy=\"never\"".into()));
        }
    }

    #[test]
    fn reserved_server_name_in_inherited_config_refuses_the_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let list = format!(r#"[{{"name":"{SERVER_NAME}","transport":{{"type":"stdio","command":"x"}}}}]"#);
        let bin = fake_codex(tmp.path(), &list, Some(ADD_HELP));
        assert!(prepared_args(&bin, tmp.path()).is_err());
    }
}

fn claude_prepare_rejects(extra: &[&str]) -> bool {
    let mut config = cfg(EngineId::Claude, "claude");
    config.extra_args = extra.iter().map(|a| (*a).to_owned()).collect();
    let engine = ClaudeEngine::new(config);
    let mut cmd = tokio::process::Command::new("not-started");
    engine.prepare_command(&request(ToolPolicy::Workspace), &mut cmd).is_err()
}

#[test]
fn claude_extra_args_are_a_strict_allowlist() {
    // Tüm bilinen atlatma girdileri: terminatör, sarkan değer bayrağı, yasak/eksik bayraklar.
    for bad in [
        vec!["--", "--mcp-config", "x"],
        vec!["--"],
        vec!["--model"],
        vec!["--fallback-model"],
        vec!["--verbose", "--model"],
        vec!["--model", "--strict-mcp-config"],
        vec!["--model", "-x"],
        vec!["--model", ""],
        vec!["--model", "a b"],
        vec!["--model", "x/../y"],
        vec!["--model=opus"],
        vec!["--plugin-dir", "C:/p"],
        vec!["--permission-prompt-tool", "mcp__x"],
        vec!["--agents", "{}"],
        vec!["--add-dir", "C:/extra"],
        vec!["--mcp-config", "x"],
        vec!["--strict-mcp-config"],
        vec!["--allowedTools", "Bash"],
        vec!["--allowed-tools=Bash"],
        vec!["--disallowedTools", "x"],
        vec!["--tools", "Bash"],
        vec!["--MCP-CONFIG", "x"],
        vec!["-p"],
        vec!["serbest-konumsal"],
    ] {
        assert!(claude_prepare_rejects(&bad), "{bad:?} reddedilmeliydi");
    }
    let long = "a".repeat(65);
    assert!(claude_prepare_rejects(&["--model", long.as_str()]));
    // command() doğrulanmamış ek argümanı hiç eklemez (fail-closed).
    let mut config = cfg(EngineId::Claude, "claude");
    config.extra_args = vec!["--".into(), "--mcp-config".into(), "x".into()];
    let spec = ClaudeEngine::new(config).command(&request(ToolPolicy::Workspace));
    assert!(!spec.args.contains(&"--".into()));
}

#[test]
fn claude_allowed_extra_args_precede_restriction_flags() {
    let (_dir, exe) = fake_exe();
    let mut config = cfg(EngineId::Claude, "claude");
    config.extra_args = vec!["--verbose".into(), "--model".into(), "claude-astra-1".into(), "--fallback-model".into(), "claude-haiku-4-5".into()];
    let engine = ClaudeEngine::new(config).with_memory_tool(exe);
    let mut cmd = tokio::process::Command::new("not-started");
    // Yalnız doğrulama kısmı: prepare_command'in ek argüman kapısı geçer (ayar dosyası kısmı ortamdan bağımsız değil).
    let _ = engine.prepare_command(&request(ToolPolicy::Workspace), &mut cmd);
    let spec = engine.command(&request(ToolPolicy::Workspace));
    let extra_at = spec.args.iter().position(|a| a == "--fallback-model").unwrap();
    assert_eq!(spec.args[extra_at + 1], "claude-haiku-4-5");
    for flag in ["--mcp-config", "--strict-mcp-config", "--allowedTools", "--disallowedTools"] {
        assert!(extra_at < spec.args.iter().position(|a| a == flag).unwrap(), "{flag}");
    }
}

#[test]
fn explicitly_configured_invalid_binary_never_falls_back_to_the_default() {
    // Varsayılan çözümleme geçerli bir ikili bulsa bile açıkça verilen geçersiz yol "sunucu yok" demektir.
    let (_dir, exe) = fake_exe();
    let bad = exe.with_file_name("ultron.exe:ads");
    for engine_bad in [bad.clone(), PathBuf::from("ultron.exe")] {
        let engine = ClaudeEngine::new(cfg(EngineId::Claude, "claude")).with_memory_tool(engine_bad);
        let spec = engine.command(&request(ToolPolicy::ReadOnly));
        let config: Value = serde_json::from_str(value_after(&spec.args, "--mcp-config")).unwrap();
        assert!(config["mcpServers"].as_object().unwrap().is_empty());
    }
}

#[cfg(windows)]
#[test]
fn junction_ancestor_and_ads_are_rejected_by_binary_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("gercek");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("ultron.exe"), b"x").unwrap();
    assert!(ultron_core::memory::tools::validate_memory_binary(&real.join("ultron.exe")));
    // Alternatif veri akışı.
    let ads = format!("{}:ads", real.join("ultron.exe").display());
    assert!(!ultron_core::memory::tools::validate_memory_binary(Path::new(&ads)));
    // Üst dizin junction'ı (mklink /J yönetici hakkı gerektirmez).
    let link = tmp.path().join("kisayol");
    let status = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&real)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "junction oluşturulamadı");
    assert!(real.join("ultron.exe").is_file() && link.join("ultron.exe").is_file());
    assert!(!ultron_core::memory::tools::validate_memory_binary(&link.join("ultron.exe")));
    let engine = ClaudeEngine::new(cfg(EngineId::Claude, "claude")).with_memory_tool(link.join("ultron.exe"));
    let spec = engine.command(&request(ToolPolicy::ReadOnly));
    let config: Value = serde_json::from_str(value_after(&spec.args, "--mcp-config")).unwrap();
    assert!(config["mcpServers"].as_object().unwrap().is_empty());
}

#[test]
fn codex_extra_args_cannot_declare_or_override_mcp_servers() {
    for extra in [
        vec!["-c", "mcp_servers.evil.command=\"x\""],
        vec!["--config", "mcp_servers={}"],
        vec!["-c", "orchestrator.mcp.enabled=true"],
        vec!["--config=mcp_servers.x.url=\"https://x\""],
    ] {
        let mut config = cfg(EngineId::Codex, "codex");
        config.extra_args = extra.into_iter().map(str::to_owned).collect();
        let engine = CodexEngine::new(config);
        let mut cmd = tokio::process::Command::new("not-started");
        assert!(engine.prepare_command(&request(ToolPolicy::Workspace), &mut cmd).is_err());
    }
}

#[test]
fn unsafe_harness_binaries_declare_no_server_in_any_engine() {
    let dir = tempfile::tempdir().unwrap();
    let dollar = dir.path().join("${HOME}");
    std::fs::create_dir(&dollar).unwrap();
    std::fs::write(dollar.join("ultron.exe"), b"x").unwrap();
    let cmd_script = dir.path().join("ultron.cmd");
    std::fs::write(&cmd_script, b"x").unwrap();
    for bad in [dollar.join("ultron.exe"), cmd_script, dir.path().join("yok.exe"), PathBuf::from("ultron.exe")] {
        let engine = ClaudeEngine::new(cfg(EngineId::Claude, "claude")).with_memory_tool(bad.clone());
        let spec = engine.command(&request(ToolPolicy::ReadOnly));
        assert!(spec.args.contains(&"--strict-mcp-config".into()));
        let config: Value = serde_json::from_str(value_after(&spec.args, "--mcp-config")).unwrap();
        assert!(config["mcpServers"].as_object().unwrap().is_empty(), "{bad:?}");
        assert!(!spec.args.contains(&"--allowedTools".into()));
    }
}
