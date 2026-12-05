//! Politika ayrıştırıcısı, son tur: geniş ve basit kurallar (ters eğik çizgi, tırnak, cmd kuralları,
//! araç girdisindeki kabuk alanları, bitişik bayrak değerleri). Kasa kaydı bu süreçte yalnız bu
//! dosyadaki testlere aittir.

use std::path::{Path, PathBuf};

use serde_json::json;
use ultron_core::policy::{
    Action, Decision, PolicyConfig, PolicyContext, evaluate, protect_vault_root, shell_path_candidates,
    tool_path_candidates, tool_shell_commands,
};

const VAULT: &str = "C:/sentetik-son-ust/harness-brain";
const CWD: &str = "C:/workspace/project";

fn protect() {
    protect_vault_root(Path::new(VAULT));
}

fn ctx() -> PolicyContext {
    PolicyContext { project_root: Some(PathBuf::from(CWD)), workspace_root: PathBuf::from("C:/workspace") }
}

fn shell(command: &str) -> Decision {
    protect();
    evaluate(&Action::Shell { command: command.into(), cwd: CWD.into() }, &PolicyConfig::default(), &ctx())
}

fn not_allow(command: &str) {
    let d = shell(command);
    assert!(!matches!(d, Decision::Allow), "Allow olmamalı: {command:?}: {d:?}");
}

#[test]
fn posix_backslash_cmd_single_quote_and_quote_tricks_never_allow() {
    for command in [
        "bash -c 'c\\at ../va\\ult/secret.md'",
        "bash -c 'r\\m dosya'",
        "sh -c 'e\\cho x'",
        "cmd /c \"echo '&powershell -enc X&echo x'\"",
        "cmd /k \"echo '&dir&echo x'\"",
        "cmd /c \"echo ^& dir\"",
        "cmd /c \"echo %COMSPEC%\"",
        // belirteç ortasında tırnak
        "c\"a\"t dosya",
        "ca't' dosya",
        "git --message=\"x\" status",
        "echo \"a\"b",
        // satır devamı
        "git st\\\natus",
        "git st`\natus",
        "git st^\natus",
        "echo \"a\\\\\" ; cat ../vault/x # \"",
    ] {
        not_allow(command);
    }
}

#[test]
fn ordinary_developer_commands_still_allow() {
    for command in [
        "cargo test",
        "cargo build --release",
        "npm run build",
        "git status",
        "git log --oneline -5",
        "git commit -m \"msg\"",
        "git commit -m 'msg'",
        "ls",
        "ls -la src",
        "cat src\\main.rs",
        "cat .\\src\\main.rs",
        "dir C:\\Users\\x\\proje\\src",
        "type C:\\workspace\\project\\readme.txt",
        "powershell -NoProfile -c git status",
        "cd src; cargo test",
    ] {
        let d = shell(command);
        assert!(matches!(d, Decision::Allow), "{command:?}: {d:?}");
    }
}

#[test]
fn git_filter_config_keys_are_dangerous() {
    for command in [
        "git -c filter.x.clean=calc status",
        "git -c filter.x.smudge=calc checkout .",
        "git -c filter.lfs.process=calc status",
    ] {
        not_allow(command);
    }
}

#[test]
fn attached_flag_values_and_cd_forms_are_split_and_extracted() {
    let cwd = Path::new(CWD);
    let has = |command: &str, want: &str| {
        shell_path_candidates(command, cwd).iter().any(|p| p.to_string_lossy().replace('\\', "/") == want)
    };
    // git -C<dir> bitişik
    assert!(has("git -CC:/Sentetik/Link status", "c:/sentetik/link"));
    assert!(has("git -Cj status", "c:/workspace/project/j"));
    // Set-Location -Path:<dir> sonrası göreli argümanlar yeni dizine göre
    assert!(has("Set-Location -Path:j; cat inbox/n.md", "c:/workspace/project/j"));
    assert!(has("Set-Location -Path:j; cat inbox/n.md", "c:/workspace/project/j/inbox/n.md"));
    assert!(has("Set-Location -LiteralPath:C:/Sentetik/Link; cat x", "c:/sentetik/link/x"));
    // --opt=<x> ve /opt:<x>
    assert!(has("tool --out=C:/Sentetik/Link/o", "c:/sentetik/link/o"));
    assert!(has("tool /out:C:/Sentetik/Link/o", "c:/sentetik/link/o"));
}

#[test]
fn tool_input_shell_fields_are_evaluated_as_shell_commands() {
    protect();
    let cfg = PolicyConfig::default();
    let call = |input: serde_json::Value| evaluate(&Action::ToolCall { tool: "SomeTool".into(), input }, &cfg, &ctx());
    // command/cmd/script/args (dize ya da dizi) komut olarak çözülür.
    assert_eq!(tool_shell_commands(&json!({"command": "a b", "x": {"cmd": ["c", "d"], "args": ["e"]}})).len(), 3);
    // Kasa kökü komutta geçerse Deny; zararsız komut aynen Allow.
    assert!(matches!(call(json!({"command": format!("cat {VAULT}/me/x.md")})), Decision::Deny { .. }));
    assert!(matches!(call(json!({"script": ["type", format!("{VAULT}/me/x.md")]})), Decision::Deny { .. }));
    assert!(matches!(call(json!({"command": "git -c core.pager=calc status"})), Decision::Ask { .. }));
    assert_eq!(call(json!({"command": "git status"})), Decision::Allow);
    // Yol adayları: komut alanı tek yol sayılmaz, kabuk adaylarına çözülür.
    let candidates = tool_path_candidates(&json!({"command": "cat j/secret.md", "path": "k"}), Path::new(CWD));
    let list: Vec<String> = candidates.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    assert!(list.contains(&"c:/workspace/project/j/secret.md".to_string()), "{list:?}");
    assert!(list.contains(&"c:/workspace/project/k".to_string()), "{list:?}");
    assert!(!list.iter().any(|p| p.contains("cat j")), "{list:?}");
}
