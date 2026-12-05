use std::path::Path;

use serde_json::Value;

use super::command::{
    PathKind, ambiguous_path, changes_working_directory, classified_path, executable, parse,
    path_arguments, without_device_prefix,
};
use super::{Action, Decision, PolicyConfig, PolicyContext, RiskCategory};

fn ask(category: RiskCategory) -> Decision {
    let reason = match category {
        RiskCategory::Delete => "Silme veya içerik temizleme işlemi onay gerektirir",
        RiskCategory::GitHistory => {
            "Git geçmişini veya uzak depoyu değiştirme işlemi onay gerektirir"
        }
        RiskCategory::Deploy => "Dağıtım veya uzak sistem işlemi onay gerektirir",
        RiskCategory::Finance => "Finans yolu erişimi onay gerektirir",
        RiskCategory::Secrets => "Gizli bilgi dosyasına erişim onay gerektirir",
        RiskCategory::Install => "Proje ortamı dışına kurulum onay gerektirir",
        RiskCategory::SystemConfig => "Korumalı yol veya sistem ayarı değişikliği onay gerektirir",
        RiskCategory::Publish => "Yayınlama veya görünürlük değişikliği onay gerektirir",
    };
    Decision::Ask {
        reason: reason.into(),
        category,
    }
}

fn uncertain() -> Decision {
    Decision::Ask {
        reason: super::UNPARSEABLE_COMMAND_REASON.into(),
        category: RiskCategory::SystemConfig,
    }
}

/// Sabit retler önce değerlendirilir. Gerekçeler eylem metnini ve sırları içermez.
/// Yol eşlemesi yan etkisiz ve sözcükseldir; symlink çözümlemesi yapmaz.
pub fn evaluate(action: &Action, cfg: &PolicyConfig, ctx: &PolicyContext) -> Decision {
    let decision = evaluate_inner(action, cfg, ctx);
    // Derinlemesine savunma: kasa kökü (ya da son bileşen adı) komut metninde geçiyorsa Allow
    // yerine Ask (Deny aynen kalır). Hafıza araçları (kendi sıkı şekli) hariç.
    if decision == Decision::Allow {
        let text = match action {
            Action::Shell { command, .. } => Some(command.clone()),
            Action::FileWrite { path } | Action::FileDelete { path } => Some(path.to_string_lossy().into_owned()),
            Action::ToolCall { tool, .. } if tool.starts_with("mcp__ultron_memory__") => None,
            Action::ToolCall { input, .. } => Some(input.to_string()),
            Action::Network { .. } => None,
        };
        if text.is_some_and(|t| soft_mentions_vault(&t)) {
            return ask(RiskCategory::Secrets);
        }
    }
    decision
}

/// Kasa kök dizesi ya da son yol bileşeni (>= 4 karakter) metinde geçiyor mu (büyük/küçük harf yok).
fn soft_mentions_vault(text: &str) -> bool {
    let roots = vault_roots();
    if roots.is_empty() {
        return false;
    }
    let flat = text.replace('\\', "/").to_lowercase();
    roots.iter().any(|root| {
        flat.contains(root.as_str())
            || root
                .rsplit('/')
                .find(|part| !part.is_empty())
                .is_some_and(|last| last.len() >= 4 && flat.contains(last))
    })
}

fn evaluate_inner(action: &Action, cfg: &PolicyConfig, ctx: &PolicyContext) -> Decision {
    match action {
        Action::Shell { command, cwd } => evaluate_shell(command, cwd, cfg, ctx),
        Action::FileWrite { path } => {
            if path_hits_vault(&path.to_string_lossy(), &base(ctx).to_string_lossy(), false) {
                return vault_denied();
            }
            path_risk(path, base(ctx), cfg, ctx).map_or(Decision::Allow, ask)
        }
        Action::FileDelete { path } => {
            if path_hits_vault(&path.to_string_lossy(), &base(ctx).to_string_lossy(), true) {
                return vault_denied();
            }
            ask(RiskCategory::Delete)
        }
        Action::Network { url } => {
            if bypass(url) {
                denied()
            } else {
                Decision::Allow
            }
        }
        Action::ToolCall { tool, input } => evaluate_tool(tool, input, cfg, ctx),
    }
}

fn vault_denied() -> Decision {
    Decision::Deny {
        reason: "Hafıza kasasına motor erişimi yasaktır; hafıza araçlarını kullan".into(),
    }
}

fn denied() -> Decision {
    Decision::Deny {
        reason: "İzin atlama veya geri döndürülemez disk işlemi yasaktır".into(),
    }
}

fn unescape(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(ch, '`' | '^'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn bypass(text: &str) -> bool {
    let lower = unescape(text);
    [
        "--dangerously-skip-permissions",
        "bypasspermissions",
        "danger-full-access",
    ]
    .iter()
    .any(|flag| lower.contains(flag))
}

fn words(text: &str) -> Vec<String> {
    text.split(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"' | ';' | '&' | '|' | '(' | ')' | '{' | '}' | '=' | ','
            )
    })
    .filter(|word| !word.is_empty())
    .map(str::to_owned)
    .collect()
}

fn forbidden(text: &str) -> bool {
    if bypass(text) {
        return true;
    }
    let words = words(&unescape(text));
    for (index, word) in words.iter().enumerate() {
        match executable(word).as_str() {
            "format" | "diskpart" => return true,
            "cipher" if words[index + 1..].iter().any(|arg| arg.starts_with("/w")) => return true,
            "vssadmin" if words.get(index + 1).is_some_and(|arg| arg == "delete") => return true,
            _ => {}
        }
    }
    false
}

fn evaluate_shell(command: &str, cwd: &Path, cfg: &PolicyConfig, ctx: &PolicyContext) -> Decision {
    if forbidden(command) {
        return denied();
    }
    let parsed = parse(command);
    // Her zincir bileşenini tara; önceki Ask sonraki Deny'ı gizleyemez.
    if parsed.commands.iter().flatten().any(|arg| forbidden(arg))
        || parsed
            .commands
            .iter()
            .any(|args| forbidden(&args.join(" ")))
    {
        return denied();
    }
    // Kasa: koşulsuz Deny (Ask/Full/allow_list yok). Uncertain ayrıştırmada bile ham metin taranır.
    let vault = vault_shell_verdict(command, &parsed.commands, &cwd.to_string_lossy());
    if matches!(vault, VaultVerdict::Deny) {
        return vault_denied();
    }
    // `git -c anahtar=değer`: komut yürütme/yol değiştiren anahtarlar onay ister (allow_list açamaz).
    if parsed.commands.iter().any(|args| git_dangerous_config(args)) {
        return ask(RiskCategory::SystemConfig);
    }
    // Ortam dökümü (tur belirteci dahil) sır erişimidir; allow_list ile açılamaz.
    if env_dump(command, &parsed.commands) {
        return ask(RiskCategory::Secrets);
    }
    if parsed.uncertain {
        return uncertain();
    }
    if matches!(vault, VaultVerdict::Unknown) {
        return ask(RiskCategory::Secrets);
    }
    // Sabit sır sınırı allow_list ile kaldırılamaz. Genişletmeleri çalıştırmadan çözümleyemeyiz.
    if sensitive_runtime_access(&parsed.commands, &cwd.to_string_lossy())
        || ambiguous_path(&cwd.to_string_lossy())
        || protected_runtime_path(&cwd.to_string_lossy(), "")
        || parsed
            .commands
            .iter()
            .flat_map(|args| path_arguments(args))
            .any(|arg| {
                ambiguous_path(arg)
                    || arg.to_lowercase().contains("approver-token")
                    || protected_runtime_path(arg, &cwd.to_string_lossy())
            })
    {
        // Zaten onay gerektiren işlemin özgün risk kategorisini koru.
        let category = parsed.commands.iter().find_map(|args| {
            let lower: Vec<_> = args.iter().map(|arg| arg.to_lowercase()).collect();
            builtin(args, &lower, cwd, ctx)
        });
        return ask(category.unwrap_or(RiskCategory::Secrets));
    }
    // `ultron trash` muafiyeti yalnız yalın, tek çağrı içindir (yönlendirme, boru, zincir,
    // alt kabuk ve ters tırnak yok).
    let bare_trash = parsed.commands.len() == 1
        && !command.contains([
            '>', '<', '|', ';', '&', '`', '(', ')', '$', '\n', '\r',
        ]);
    let mut decision = Decision::Allow;
    for args in &parsed.commands {
        let category = command_risk(args, cwd, cfg, ctx, bare_trash);
        if let Some(category) = category
            && decision == Decision::Allow
        {
            decision = ask(category);
        }
    }
    if cfg
        .allow_list
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(command.trim()))
    {
        return Decision::Allow;
    }
    // Kodlanmış/sarmalanmış komut çözümlendi ama güvenilir sayılmaz: özgün risk yoksa Allow yerine Ask.
    if decision == Decision::Allow && parsed.never_allow {
        return uncertain();
    }
    decision
}

fn env_dump(command: &str, commands: &[Vec<String>]) -> bool {
    let lower = command.to_lowercase();
    if lower.contains("$env")
        || lower.contains("ultron_turn_token")
        || lower.contains("%ultron")
        || lower.contains("[environment]::")
    {
        return true;
    }
    commands.iter().any(|args| {
        let program = args.first().map(|a| executable(a)).unwrap_or_default();
        program == "printenv"
            || (matches!(program.as_str(), "env" | "set") && args.len() == 1)
            || args
                .iter()
                .skip(1)
                .any(|arg| arg.to_lowercase().starts_with("env:"))
    })
}

fn creates_link(args: &[String]) -> bool {
    args.iter().enumerate().any(|(index, arg)| {
        let tail = &args[index + 1..];
        match executable(arg).as_str() {
            "mklink" | "ln" => true,
            "fsutil" => tail.iter().any(|arg| arg.eq_ignore_ascii_case("hardlink")),
            "new-item" | "ni" => tail.iter().any(|arg| {
                arg.to_lowercase()
                    .split(['=', ':'])
                    .any(|part| matches!(part, "junction" | "symboliclink" | "hardlink"))
            }),
            _ => false,
        }
    })
}

fn reads_content_or_recurses(args: &[String]) -> bool {
    args.iter().flat_map(|arg| words(arg)).any(|arg| {
        let lower = arg.to_lowercase();
        matches!(
            executable(&arg).as_str(),
            "get-content"
                | "gc"
                | "cat"
                | "type"
                | "more"
                | "select-string"
                | "sls"
                | "findstr"
                | "rg"
                | "grep"
                | "get-childitem"
                | "gci"
                | "ls"
                | "dir"
                | "tree"
                | "find"
                | "copy-item"
                | "cpi"
                | "copy"
                | "cp"
                | "robocopy"
                | "xcopy"
                | "compress-archive"
                | "expand-archive"
                | "zip"
                | "unzip"
                | "7z"
                | "tar"
        ) || lower.starts_with("-recurse")
            || matches!(lower.as_str(), "/s" | "/e")
            || (lower.starts_with('-') && !lower.starts_with("--") && lower[1..].contains('r'))
            || lower == "--recursive"
    })
}

/// Üst dizin taramaları ve bağlantı oluşturma allow-list ile serbest bırakılamaz.
fn sensitive_runtime_access(commands: &[Vec<String>], cwd: &str) -> bool {
    let mut changed_directory = false;
    commands.iter().any(|args| {
        changed_directory |= changes_working_directory(args);
        if creates_link(args) {
            return true;
        }
        if !reads_content_or_recurses(args) {
            return false;
        }
        let paths = path_arguments(args);
        // Örtük cwd erişimleri (ör. gci | gc) de başlangıç cwd'sine bağlanamaz.
        (changed_directory
            && (paths.is_empty()
                || paths.iter().any(|path| {
                    !matches!(classified_path(path), Some((PathKind::FullyQualified, _)))
                })))
            || resolve(cwd, "").is_none()
            || runtime_path_or_ancestor(cwd, "")
            || paths
                .iter()
                .any(|path| resolve(path, cwd).is_none() || runtime_path_or_ancestor(path, cwd))
    })
}

fn base(ctx: &PolicyContext) -> &Path {
    ctx.project_root.as_deref().unwrap_or(&ctx.workspace_root)
}

fn command_risk(
    args: &[String],
    cwd: &Path,
    cfg: &PolicyConfig,
    ctx: &PolicyContext,
    bare_trash: bool,
) -> Option<RiskCategory> {
    let first = args.first()?;
    let program = executable(first);
    // Yalnız bu komut geri alınabilir silme arabirimidir; zincirin kalanı ayrı taranır.
    // `restore` ve `purge` yönetici işlemidir; motor kabuğundan onaya düşer.
    if program == "ultron"
        && bare_trash
        && args
            .get(1)
            .is_some_and(|arg| arg.eq_ignore_ascii_case("trash"))
        && !args.get(2).is_some_and(|arg| {
            arg.eq_ignore_ascii_case("restore") || arg.eq_ignore_ascii_case("purge")
        })
    {
        return None;
    }
    let lower: Vec<_> = args.iter().map(|arg| arg.to_lowercase()).collect();
    if let Some(risk) = builtin(args, &lower, cwd, ctx) {
        return Some(risk);
    }
    for arg in path_arguments(args) {
        if let Some(risk) = path_risk(Path::new(arg), cwd, cfg, ctx) {
            return Some(risk);
        }
    }
    if cfg
        .deploy_patterns
        .iter()
        .filter(|pattern| !pattern.trim().is_empty())
        .any(|pattern| lower.join(" ").contains(&pattern.to_lowercase()))
    {
        return Some(RiskCategory::Deploy);
    }
    // Tanınmayan sarmalayıcılar veya argüman içine gizlenen komutlar güvenli sayılmaz.
    for (index, arg) in args.iter().enumerate().skip(1) {
        if matches!(program.as_str(), "python" | "python3" | "py")
            && arg.eq_ignore_ascii_case("pip")
            && args[index - 1] == "-m"
            && project_venv(first, cwd, ctx)
        {
            continue;
        }
        let tail_lower: Vec<_> = args[index..].iter().map(|arg| arg.to_lowercase()).collect();
        if let Some(risk) = builtin(&args[index..], &tail_lower, cwd, ctx) {
            return Some(risk);
        }
        let tokens = words(arg);
        for (index, token) in tokens.iter().enumerate() {
            let lower: Vec<_> = tokens[index..]
                .iter()
                .map(|arg| arg.to_lowercase())
                .collect();
            if let Some(risk) = builtin(&tokens[index..], &lower, cwd, ctx) {
                return Some(risk);
            }
            if is_delete(&executable(token)) {
                return Some(RiskCategory::Delete);
            }
        }
    }
    None
}

/// Eylem bir silme içeriyor olabilir mi? Kasıtlı olarak muhafazakârdır (sözcüksel): ham metin,
/// tırnak/ters tırnak/`^` atılmış metin ve ayrıştırıcının normalleştirdiği tokenlar birlikte
/// taranır; kodlanmış PowerShell her zaman silme sayılır. Bulgu onaydan sonra da ham çalıştırılmaz.
pub fn is_delete_like(action: &Action) -> bool {
    match action {
        Action::FileDelete { .. } => true,
        Action::Shell { command, .. } => {
            let lower = command.to_lowercase();
            if lower
                .split_whitespace()
                .any(|word| matches!(word, "-e" | "-ec" | "-enc" | "-encodedcommand"))
            {
                return true;
            }
            let stripped: String = lower
                .chars()
                .filter(|c| !matches!(c, '`' | '\'' | '"' | '^'))
                .collect();
            let delete_word = |word: &str| {
                is_delete(word) || matches!(word, "unlink" | "shred" | "wipe" | "format")
            };
            let scan = |text: &str| {
                text.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
                    .any(delete_word)
            };
            let parsed = parse(command);
            scan(&lower)
                || scan(&stripped)
                || parsed
                    .commands
                    .iter()
                    .flatten()
                    .any(|arg| scan(&arg.to_lowercase()))
        }
        _ => false,
    }
}

fn is_delete(program: &str) -> bool {
    matches!(
        program,
        "rm" | "del" | "erase" | "rmdir" | "rd" | "remove-item" | "ri" | "clear-content"
    )
}

fn builtin(
    args: &[String],
    lower: &[String],
    cwd: &Path,
    ctx: &PolicyContext,
) -> Option<RiskCategory> {
    let program = executable(args.first()?);
    let rest = &lower[1..];
    let has = |value: &str| {
        rest.iter()
            .any(|arg| arg == value || arg.starts_with(&format!("{value}=")))
    };
    let verb = rest.first().map(String::as_str).unwrap_or("");
    if is_delete(&program) {
        return Some(RiskCategory::Delete);
    }
    match program.as_str() {
        // Ultron yönetim komutları (`import`, `service`, `switch`...) motor kabuğundan asla
        // sessizce çalışmaz; yalnız salt okunur `policy check`, `history search`, `status` ve
        // geri alınabilir `trash` serbesttir.
        "ultron"
            if !matches!(
                (verb, rest.get(1).map(String::as_str)),
                ("policy", Some("check")) | ("history", Some("search")) | ("status", _)
                    | ("trash", _)
            ) || (verb == "trash"
                && matches!(rest.get(1).map(String::as_str), Some("restore" | "purge"))) =>
        {
            return Some(RiskCategory::SystemConfig);
        }
        "git" => return git_risk(args),
        "vercel" | "ssh" | "scp" | "rsync" | "systemctl" => return Some(RiskCategory::Deploy),
        "wrangler" if has("deploy") || has("publish") => return Some(RiskCategory::Deploy),
        "netlify" if has("deploy") => return Some(RiskCategory::Deploy),
        "kubectl" if has("apply") || has("delete") => return Some(RiskCategory::Deploy),
        "docker" if has("push") => return Some(RiskCategory::Deploy),
        "winget" if has("install") || has("uninstall") => return Some(RiskCategory::Install),
        "choco" => return Some(RiskCategory::Install),
        "npm" if has("publish") => return Some(RiskCategory::Publish),
        "npm" if (has("i") || has("install")) && (has("-g") || has("--global")) => {
            return Some(RiskCategory::Install);
        }
        "pip" | "pip3" if verb == "install" => {
            if !project_venv(&args[0], cwd, ctx) {
                return Some(RiskCategory::Install);
            }
        }
        "python" | "python3" | "py"
            if rest.windows(3).any(|args| args == ["-m", "pip", "install"]) =>
        {
            if !project_venv(&args[0], cwd, ctx) {
                return Some(RiskCategory::Install);
            }
        }
        "cargo" if has("install") => return Some(RiskCategory::Install),
        "cargo" if has("publish") => return Some(RiskCategory::Publish),
        "reg" if matches!(verb, "add" | "delete") => return Some(RiskCategory::SystemConfig),
        "schtasks" if has("/create") || has("/delete") => return Some(RiskCategory::SystemConfig),
        "netsh" | "set-executionpolicy" => return Some(RiskCategory::SystemConfig),
        "gh" if (rest.windows(2).any(|args| args == ["repo", "edit"]) && has("--visibility"))
            || rest.windows(2).any(|args| args == ["release", "create"]) =>
        {
            return Some(RiskCategory::Publish);
        }
        _ => {}
    }
    None
}

fn git_risk(args: &[String]) -> Option<RiskCategory> {
    let mut index = 1;
    while let Some(arg) = args.get(index) {
        let lower = arg.to_lowercase();
        if !lower.starts_with('-') {
            break;
        }
        match lower.as_str() {
            "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env" | "--exec-path" => {
                if args.get(index + 1).is_none() {
                    return Some(RiskCategory::GitHistory);
                }
                index += 2;
            }
            "--no-pager"
            | "--paginate"
            | "-p"
            | "--bare"
            | "--no-replace-objects"
            | "--literal-pathspecs"
            | "--glob-pathspecs"
            | "--noglob-pathspecs"
            | "--icase-pathspecs"
            | "--no-optional-locks"
            | "--no-lazy-fetch"
            | "--no-advice"
            | "--no-suppress-advice" => index += 1,
            _ if arg.starts_with("-C") || lower.starts_with("-c") || lower.contains('=') => {
                index += 1
            }
            _ => return Some(RiskCategory::GitHistory),
        }
    }
    let verb = args.get(index)?.to_lowercase();
    let tail = &args[index + 1..];
    let flags: Vec<_> = tail.iter().map(|arg| arg.to_lowercase()).collect();
    let risk = match verb.as_str() {
        "push" => flags.iter().any(|arg| {
            arg == "--force"
                || arg.starts_with("--force=")
                || arg.starts_with("--force-with-lease")
                || arg == "--mirror"
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('f'))
                || arg.starts_with('+')
        }),
        "reset" => flags.iter().any(|arg| arg == "--hard"),
        "rebase" | "filter-repo" | "filter-branch" => true,
        "clean" => flags.iter().any(|arg| {
            arg == "--force"
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('f'))
        }),
        // Küçük -d güvenli dal silmedir; büyük -D zorla silmedir.
        "branch" => tail.iter().any(|arg| {
            arg == "--delete" && tail.iter().any(|other| other == "--force")
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('D'))
        }),
        _ => false,
    };
    risk.then_some(RiskCategory::GitHistory)
}

fn project_venv(program: &str, cwd: &Path, ctx: &PolicyContext) -> bool {
    let Some(resolved) = resolve(program, &cwd.to_string_lossy()) else {
        return false;
    };
    let project = normalized(&base(ctx).to_string_lossy());
    [".venv/scripts", ".venv/bin", "venv/scripts", "venv/bin"]
        .iter()
        .any(|folder| under(&resolved, &format!("{project}/{folder}")))
}

fn secret_path(path: &str) -> bool {
    path.replace('\\', "/").split('/').any(|component| {
        let name = component
            .trim_end_matches(['.', ' '])
            .split(':')
            .next()
            .unwrap_or("")
            .to_lowercase();
        name == "approver-token"
            || name == ".env"
            || name.starts_with(".env.")
            || name.ends_with(".key")
            || name.starts_with("id_rsa")
            || name.starts_with("credentials")
            || name == ".credentials.json"
    })
}

/// Hafıza kasası kökleri (normalleştirilmiş, küçük harf, `/`). Çalışma zamanı (`run\\`) kökünden
/// AYRI sınıftır: kasaya dokunan her motor eylemi koşulsuz `Deny` olur (Ask/Full/allow_list yok).
static VAULT_ROOTS: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Kasa kökünü (ham ve kanonik biçimleri ayrı ayrı) kaydeder. `~ [ ] $ %` gibi karakterler
/// içeren yollar da kaydedilir (`resolve` kullanılmaz; yalnız `normalized`). Süreç boyunca
/// yalnız genişler.
pub fn protect_vault_root(path: &Path) {
    let text = path.to_string_lossy();
    let root = normalized(&text);
    if root.is_empty() || root == "/" {
        return;
    }
    if let Ok(mut roots) = VAULT_ROOTS.write()
        && !roots.contains(&root)
    {
        // Sınırlı birikim: en eski kök düşer (normal kullanımda 2-3 kök vardır).
        if roots.len() >= MAX_VAULT_ROOTS {
            roots.remove(0);
        }
        roots.push(root);
    }
}

/// Kayıtlı kök üst sınırı.
const MAX_VAULT_ROOTS: usize = 64;

/// Yalnız testler için: kayıtlı kasa köklerini sıfırlar.
#[doc(hidden)]
pub fn reset_vault_roots_for_tests() {
    if let Ok(mut roots) = VAULT_ROOTS.write() {
        roots.clear();
    }
}

fn vault_roots() -> Vec<String> {
    VAULT_ROOTS.read().map(|roots| roots.clone()).unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VaultRel {
    None,
    /// Yol kasanın kendisi ya da içi.
    Inside,
    /// Yol kasanın atası (kasayı da kapsar).
    Ancestor,
}

/// Metin (yol, JSON dizesi, komut) kasa kökünü yazıyor mu: eğik çizgi/harf/aygıt öneki fark etmez.
fn mentions_vault(text: &str) -> bool {
    let roots = vault_roots();
    if roots.is_empty() {
        return false;
    }
    let flat = without_device_prefix(text)
        .replace('\\', "/")
        .replace("/?/", "/")
        .to_lowercase();
    // Kök yalnızca tam yol bileşeni olarak eşleşir: `harness-brain-eski` gibi kardeş adlar değil.
    roots.iter().any(|root| {
        flat.match_indices(root.as_str()).any(|(at, _)| {
            let before_ok = flat[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            let after_ok = flat[at + root.len()..]
                .chars()
                .next()
                .is_none_or(|c| c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '|' | '&' | ')' | ',' | '>' | '<' | ':'));
            before_ok && after_ok
        })
    })
}

/// Yolu `cwd`'ye göre çözer ve kasayla ilişkisini verir. Joker içeren yollarda joker öncesi
/// önek karşılaştırılır. Çözümlenemeyen yazımlar (`~ $ %`) `None` döner; onları mevcut
/// belirsiz-yol kuralı (Ask) karşılar.
fn vault_relation(path: &str, cwd: &str) -> VaultRel {
    let roots = vault_roots();
    if roots.is_empty() {
        return VaultRel::None;
    }
    // Aygıt/verbatim önekteki `?` joker değildir.
    let path = without_device_prefix(path);
    let (head, wildcard) = match path.find(['*', '?']) {
        Some(at) => (&path[..at], true),
        None => (path, false),
    };
    let Some(resolved) = (if head.is_empty() { resolve(".", cwd) } else { resolve(head, cwd) }) else {
        return VaultRel::None;
    };
    let mut rel = VaultRel::None;
    for root in &roots {
        if under(&resolved, root) {
            return VaultRel::Inside;
        }
        let ancestor = if wildcard {
            root.starts_with(resolved.as_str())
        } else {
            under(root, &resolved)
        };
        if ancestor {
            rel = VaultRel::Ancestor;
        }
    }
    rel
}

/// Kasaya doğrudan yol (yazma/silme/ham okuma) mi dokunuyor? `ancestor_too`: ata yol da sayılır
/// (silme, özyinelemeli işlem).
fn path_hits_vault(path: &str, cwd: &str, ancestor_too: bool) -> bool {
    if mentions_vault(path) {
        return true;
    }
    match vault_relation(path, cwd) {
        VaultRel::Inside => true,
        VaultRel::Ancestor => ancestor_too,
        VaultRel::None => false,
    }
}

/// Dosya sistemi yolunun kasayla ilişkisi: kabuk ayrıştırıcısı DEĞİL, düz `normalized` karşılaştırması
/// (sürücü kökü + bileşen normalleştirmesi, Windows'ta büyük/küçük harf ve sondaki nokta/boşluk
/// duyarsız). `' ~ [ ] $ % { } ^ `` gibi yasal yol karakterleri ilişkiyi gizleyemez.
fn fs_relation(path: &str) -> VaultRel {
    let roots = vault_roots();
    if roots.is_empty() {
        return VaultRel::None;
    }
    let resolved = normalized(path);
    let mut rel = VaultRel::None;
    for root in &roots {
        if under(&resolved, root) {
            return VaultRel::Inside;
        }
        if under(root, &resolved) {
            rel = VaultRel::Ancestor;
        }
    }
    rel
}

/// Dışa açık: yol (kanonik ya da sözcüksel) kasanın içinde/eşi mi, ya da kasanın atası mı.
pub fn path_is_vault_or_related(path: &Path) -> bool {
    let text = path.to_string_lossy();
    mentions_vault(&text) || fs_relation(&text) != VaultRel::None
}

/// Dışa açık: yol kasanın içinde ya da kendisi mi (ata hariç).
pub fn path_is_inside_vault(path: &Path) -> bool {
    let text = path.to_string_lossy();
    mentions_vault(&text) || fs_relation(&text) == VaultRel::Inside
}

/// Yalnız düz yerel sürücü yolu (`C:\...` ya da `\?\C:\...`): UNC, aygıt (`\.\`), `\?\UNC\`,
/// sürücüsüz/göreli yol ve `..` bileşeni kabul edilmez. Dosya sistemine dokunmaz.
pub fn is_plain_local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => {}
        _ => return false,
    }
    if !matches!(parts.next(), Some(Component::RootDir)) {
        return false;
    }
    // `:` (NTFS akımı) ve sonda nokta/boşluk (Win32 normalleştirmesi) taşıyan bileşen kabul edilmez.
    parts.all(|c| match c {
        Component::Normal(name) => {
            let name = name.to_string_lossy();
            !name.contains(':') && !name.ends_with(['.', ' '])
        }
        Component::CurDir => true,
        _ => false,
    })
}

/// Var olan en yakın atası kanonikleştirilir, kalan bileşenler eklenir. Hiçbir ata çözülemezse `None`.
fn canonical_with_tail(path: &Path) -> Option<std::path::PathBuf> {
    let mut tail = Vec::new();
    let mut head = path.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&head) {
            let mut out = real;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        let name = head.file_name()?.to_os_string();
        tail.push(name);
        head = head.parent()?.to_path_buf();
    }
}

/// Motorun çalışma alanı (cwd/proje yolu) olamayacak yol mu: düz yerel sürücü yolu değil, kasanın
/// kendisi/içi/atası, ya da kanonik biçimi öyle. Fail-closed: kanonikleştirilemezse yasak.
/// Dosya sistemi çağrısından ÖNCE yol biçimi denetlenir (UNC'ye ağ erişimi tetiklenmez).
pub fn workspace_path_forbidden(path: &Path) -> bool {
    if !is_plain_local_path(path) || path_is_vault_or_related(path) {
        return true;
    }
    match canonical_with_tail(path) {
        Some(canonical) => !is_plain_local_path(&canonical) || path_is_vault_or_related(&canonical),
        None => true,
    }
}

/// Tek argümandan yol adayları: kendisi, bitişik bayrak değeri (-Path:x, --opt=x, /opt:x),
/// `anahtar=değer` sağ tarafı ve git `-Cx`.
fn arg_candidates<'a>(arg: &'a str, program: &str) -> Vec<&'a str> {
    let mut out = vec![arg];
    if (arg.starts_with('-') || arg.starts_with('/'))
        && let Some((_, value)) = arg.split_once([':', '='])
        && !value.is_empty()
    {
        out.push(value);
    }
    if !arg.starts_with('-')
        && let Some((_, value)) = arg.split_once('=')
        && !value.is_empty()
    {
        out.push(value);
    }
    if program == "git" && arg.starts_with("-C") && arg.len() > 2 {
        out.push(&arg[2..]);
    }
    out
}

/// `cd`/`Set-Location` hedefi: ilk bayrak olmayan aday (`-Path:x` / `-LiteralPath:x` dahil).
fn cd_target(args: &[String]) -> Option<&str> {
    args.iter()
        .skip(1)
        .flat_map(|a| arg_candidates(a, ""))
        .find(|c| !c.starts_with('-') && !(c.len() == 2 && c.starts_with('/')))
}

fn git_dangerous_config(args: &[String]) -> bool {
    if args.first().is_none_or(|a| executable(a) != "git") {
        return false;
    }
    let mut dangerous = false;
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        let value = if arg == "-c" || arg == "--config-env" {
            iter.next().map(String::as_str)
        } else if let Some(rest) = arg.strip_prefix("-c").filter(|r| !r.is_empty() && !r.starts_with('-')) {
            Some(rest)
        } else {
            arg.strip_prefix("--config-env=")
        };
        if let Some(pair) = value {
            let key = pair.split('=').next().unwrap_or("").to_lowercase();
            dangerous |= matches!(
                key.as_str(),
                "core.worktree" | "core.pager" | "core.editor" | "core.sshcommand" | "core.fsmonitor"
                    | "core.hookspath" | "core.askpass" | "diff.external" | "include.path" | "safe.directory"
                    | "core.gitproxy" | "sequence.editor" | "gpg.program"
            ) || key.ends_with(".textconv")
                || (key.starts_with("filter.")
                    && (key.ends_with(".clean") || key.ends_with(".smudge") || key.ends_with(".process")))
                || key.ends_with(".command")
                || key.starts_with("credential.")
                || key.starts_with("alias.")
                || key.starts_with("includeif.")
                || key.starts_with("url.")
                || key.starts_with("http.");
        }
    }
    dangerous
}

/// Kanonikleştirme için: kabuk komutundaki (cd izlenerek) çözümlenebilir yol argümanları.
/// Çıktı sözcüksel (küçük harf, `/`) mutlak yollardır; çağıran var olan en yakın atayı
/// kanonikleştirip kasa denetimi yapar (symlink/junction/8.3 takma adları için).
pub fn shell_path_candidates(command: &str, cwd: &Path) -> Vec<std::path::PathBuf> {
    shell_path_candidates_flagged(command, cwd).into_iter().map(|(path, _)| path).collect()
}

/// [`shell_path_candidates`] + her adayın ata-duyarlı (yıkıcı/özyinelemeli bileşen) olup olmadığı.
pub fn shell_path_candidates_flagged(command: &str, cwd: &Path) -> Vec<(std::path::PathBuf, bool)> {
    let parsed = parse(command);
    let mut out: Vec<(std::path::PathBuf, bool)> = Vec::new();
    let mut cur: Option<String> = resolve(&cwd.to_string_lossy(), "");
    for args in &parsed.commands {
        let Some(first) = args.first() else { continue };
        let dir = cur.clone();
        let sensitive = args
            .first()
            .is_some_and(|first| {
                let program = executable(first);
                is_mutator(&program, args) || is_recursive_reader(&program, args)
            });
        let push = |text: &str, out: &mut Vec<(std::path::PathBuf, bool)>, sens: bool| {
            let head = text.split(['*', '?']).next().unwrap_or("");
            let head = if head.is_empty() { "." } else { head };
            if let Some(dir) = &dir
                && let Some(resolved) = resolve(head, dir)
            {
                out.push((std::path::PathBuf::from(resolved), sens));
            }
        };
        if changes_working_directory(args) {
            if let Some(target) = cd_target(args) {
                push(target, &mut out, false);
                cur = dir.as_deref().and_then(|d| resolve(target, d));
            } else {
                cur = None;
            }
            continue;
        }
        let program = executable(first);
        let mut explicit = false;
        for arg in args.iter().skip(1) {
            for candidate in arg_candidates(arg, &program) {
                if candidate.starts_with('-') {
                    continue;
                }
                if candidate.len() == 2 && candidate.starts_with('/') {
                    continue;
                }
                explicit = true;
                push(candidate, &mut out, sensitive);
            }
        }
        // Açık yol yoksa komut cwd üzerinde çalışır.
        if !explicit {
            push(".", &mut out, sensitive);
        }
    }
    out
}

/// Kanonikleştirme için: araç girdisindeki yol-benzeri anahtarların çözümlenebilir değerleri.
/// Araç girdisindeki kabuk komutu alanları (`command`/`cmd`/`script`/`args`; dize ya da dize dizisi).
pub fn tool_shell_commands(input: &Value) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        if let Value::Object(map) = value {
            for (key, v) in map {
                if matches!(key.to_ascii_lowercase().as_str(), "command" | "cmd" | "script" | "args") {
                    match v {
                        Value::String(text) => out.push(text.clone()),
                        Value::Array(items) => {
                            let parts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
                            if !parts.is_empty() {
                                out.push(parts.join(" "));
                            }
                        }
                        _ => {}
                    }
                } else {
                    walk(v, out);
                }
            }
        } else if let Value::Array(items) = value {
            items.iter().for_each(|v| walk(v, out));
        }
    }
    let mut out = Vec::new();
    walk(input, &mut out);
    out
}

/// Aracın özyinelemeli/yıkıcı doğası (kasa atası kanonik hedefi için).
pub fn tool_is_recursive(tool: &str) -> bool {
    let name = tool.to_ascii_lowercase();
    matches!(name.as_str(), "grep" | "glob" | "search" | "find") || name_is_destructive(&name)
}

/// Kabuk komutundaki herhangi bir bileşen yıkıcı ya da özyinelemeli mi (ata hedefi için).
pub fn shell_is_recursive_or_destructive(command: &str) -> bool {
    parse(command).commands.iter().any(|args| {
        args.first().is_some_and(|first| {
            let program = executable(first);
            is_mutator(&program, args) || is_recursive_reader(&program, args)
        })
    })
}

pub fn tool_path_candidates(input: &Value, base: &Path) -> Vec<std::path::PathBuf> {
    fn walk(value: &Value, base: &str, pathlike: bool, out: &mut Vec<std::path::PathBuf>) {
        match value {
            Value::String(text) if pathlike => {
                let head = text.split(['*', '?']).next().unwrap_or("");
                if let Some(resolved) = resolve(if head.is_empty() { "." } else { head }, base) {
                    out.push(std::path::PathBuf::from(resolved));
                }
            }
            Value::Array(values) => values.iter().for_each(|v| walk(v, base, pathlike, out)),
            Value::Object(map) => map.iter().for_each(|(k, v)| {
                // Kabuk alanları komut olarak ayrıca çözülür; tek yol sayılmaz.
                if !matches!(k.to_ascii_lowercase().as_str(), "command" | "cmd" | "script" | "args") {
                    walk(v, base, path_like_key(k), out);
                }
            }),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, &base.to_string_lossy(), true, &mut out);
    for command in tool_shell_commands(input) {
        out.extend(shell_path_candidates(&command, base));
    }
    out
}

fn name_is_destructive(name: &str) -> bool {
    is_delete(name) || name.contains("delete") || name.contains("remove") || name.contains("move")
}

/// Araç girdisinde yol/komut taşıyan anahtarlar. İçerik alanları (`content`, `new_string`, `text`,
/// `message` ...) taranmaz: kasa yolunu anan bir not/README yazmak Deny sebebi değildir.
fn path_like_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "file_path" | "path" | "paths" | "notebook_path" | "cwd" | "directory" | "dir" | "destination"
            | "dest" | "source" | "src" | "target" | "files" | "file" | "pattern" | "glob" | "command"
            | "cmd" | "script" | "filepath" | "folder" | "root" | "workdir" | "working_directory"
    )
}

fn value_hits_vault(value: &Value, cwd: &str, ancestor_too: bool) -> bool {
    fn walk(value: &Value, cwd: &str, ancestor_too: bool, pathlike: bool) -> bool {
        match value {
            Value::String(text) => pathlike && path_hits_vault(text, cwd, ancestor_too),
            Value::Array(values) => values.iter().any(|v| walk(v, cwd, ancestor_too, pathlike)),
            Value::Object(map) => map.iter().any(|(k, v)| walk(v, cwd, ancestor_too, path_like_key(k))),
            _ => false,
        }
    }
    // Üst düzey dize (nesne olmayan girdi) yol sayılır.
    walk(value, cwd, ancestor_too, true)
}

/// `memory_search`: yalnız `query` (metin <= 256 karakter) + isteğe bağlı sayısal `limit`/`budget`.
/// `memory_get`: yalnız UUID `id` + isteğe bağlı sayısal `budget`.
fn memory_tool_shape_ok(tool: &str, input: &Value) -> bool {
    let Some(map) = input.as_object() else { return false };
    let numeric = |key: &str| map.get(key).is_none_or(Value::is_number);
    if tool.ends_with("memory_search") {
        map.keys().all(|k| matches!(k.as_str(), "query" | "limit" | "budget"))
            && map.get("query").and_then(Value::as_str).is_some_and(|q| {
                !q.is_empty() && q.chars().count() <= 256 && !q.contains('\0')
            })
            && numeric("limit")
            && numeric("budget")
    } else {
        map.keys().all(|k| matches!(k.as_str(), "id" | "budget"))
            && map.get("id").and_then(Value::as_str).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
            && numeric("budget")
    }
}

fn is_mutator(program: &str, args: &[String]) -> bool {
    if matches!(
        program,
        "rm" | "del" | "erase" | "rd" | "rmdir" | "remove-item" | "ri" | "move" | "mv" | "move-item"
            | "mi" | "ren" | "rename" | "rename-item" | "rni" | "set-content" | "sc" | "add-content"
            | "ac" | "out-file" | "clear-content" | "new-item" | "ni" | "tee" | "tee-object" | "attrib"
            | "icacls" | "takeown" | "fsutil" | "truncate" | "mkdir" | "md" | "robocopy" | "xcopy"
            | "mklink" | "ln" | "cipher" | "format"
    ) {
        return true;
    }
    if program == "git" {
        return args.iter().skip(1).any(|arg| {
            matches!(
                arg.to_lowercase().as_str(),
                "clean" | "checkout" | "reset" | "restore" | "rm" | "mv" | "stash" | "switch" | "apply"
                    | "pull" | "merge" | "rebase" | "cherry-pick" | "revert" | "commit" | "add"
                    | "init" | "clone" | "submodule" | "worktree" | "gc" | "prune" | "am" | "fetch"
            )
        });
    }
    false
}

fn is_recursive_reader(program: &str, args: &[String]) -> bool {
    let reads = reads_content_or_recurses(args);
    if !reads && !matches!(program, "tree" | "head" | "tail") {
        return false;
    }
    if matches!(program, "tree" | "rg" | "find" | "robocopy" | "xcopy") {
        return true;
    }
    args.iter().skip(1).any(|arg| {
        let lower = arg.to_lowercase();
        matches!(lower.as_str(), "/s" | "/e" | "/mir" | "-r" | "-recurse" | "-recursive" | "--recursive" | "-rf" | "-fr")
            || lower.starts_with("-recurse")
            || (lower.starts_with("-r") && lower.len() <= 4 && lower.chars().skip(1).all(|c| c.is_ascii_alphabetic()))
            || lower.contains("**")
    })
}

enum VaultVerdict {
    Clear,
    Deny,
    /// Dizin değişimi çözümlenemedi ve göreli yol var: Allow olamaz.
    Unknown,
}

/// Komut zincirini cwd değişimini izleyerek tarar. Kasa içine/atasına dokunan yıkıcı ya da
/// özyinelemeli komut `Deny`; bağlantı oluşturma kasaya/atasına hedeflenirse `Deny`.
fn vault_shell_verdict(raw: &str, commands: &[Vec<String>], cwd0: &str) -> VaultVerdict {
    if vault_roots().is_empty() {
        return VaultVerdict::Clear;
    }
    if mentions_vault(raw) || mentions_vault(cwd0) {
        return VaultVerdict::Deny;
    }
    if vault_relation(cwd0, "") == VaultRel::Inside {
        return VaultVerdict::Deny;
    }
    let mut cwd: Option<String> = Some(cwd0.to_string());
    let mut verdict = VaultVerdict::Clear;
    for args in commands {
        let Some(first) = args.first() else { continue };
        let program = executable(first);
        if changes_working_directory(args) {
            let target = cd_target(args);
            let dynamic = matches!(program.as_str(), "invoke-expression" | "iex" | "pop-location" | "popd")
                || !matches!(program.as_str(), "cd" | "chdir" | "set-location" | "sl" | "push-location" | "pushd");
            cwd = match (target, cwd.as_deref(), dynamic) {
                (Some(t), Some(c), false) => {
                    if path_hits_vault(t, c, false) {
                        return VaultVerdict::Deny;
                    }
                    resolve(t, c)
                }
                _ => None,
            };
            continue;
        }
        let Some(cur) = cwd.clone() else {
            // Bilinmeyen cwd: göreli yol argümanı olan komut Allow olamaz.
            if args.iter().skip(1).any(|a| {
                !a.starts_with('-') && matches!(classified_path(a), Some((PathKind::Relative, _)))
            }) && (is_mutator(&program, args) || reads_content_or_recurses(args))
            {
                verdict = VaultVerdict::Unknown;
            }
            continue;
        };
        let destructive = is_mutator(&program, args);
        let recursive = is_recursive_reader(&program, args);
        let links = creates_link(args);
        let mut explicit = false;
        for arg in args.iter().skip(1) {
            // Bitişik biçimler (-Path:x, --opt=x, /opt:x, git -Cx) bayrak + değer olarak ayrılır.
            let candidates = arg_candidates(arg, &program);
            for candidate in candidates {
                if candidate.starts_with('-') && !candidate.contains(['/', '\\']) {
                    continue;
                }
                if mentions_vault(candidate) {
                    return VaultVerdict::Deny;
                }
                let rel = vault_relation(candidate, &cur);
                match rel {
                    VaultRel::Inside => return VaultVerdict::Deny,
                    VaultRel::Ancestor if destructive || recursive || links => return VaultVerdict::Deny,
                    _ => {}
                }
                if !candidate.starts_with('-') && !matches!(candidate, "/s" | "/e" | "/b" | "/a" | "/y" | "/i" | "/q" | "/f") {
                    explicit = true;
                }
            }
        }
        // Açık yol yoksa (ya da yalnız joker/nokta) komut cwd üzerinde çalışır.
        if (destructive || recursive) && (!explicit || args.iter().skip(1).any(|a| a.contains(['*', '?']))) {
            match vault_relation(&cur, "") {
                VaultRel::Inside => return VaultVerdict::Deny,
                VaultRel::Ancestor => return VaultVerdict::Deny,
                VaultRel::None => {}
            }
        }
    }
    verdict
}

fn protected_runtime_path(path: &str, cwd: &str) -> bool {
    let Some(resolved) = resolve(path, cwd) else {
        return false;
    };
    // Varsayılan Ultron dizini, farklı Windows sürücü/önek yazımlarıyla da korunur.
    if resolved
        .split('/')
        .collect::<Vec<_>>()
        .windows(2)
        .any(|parts| parts == ["ultron", "run"])
    {
        return true;
    }
    crate::Paths::resolve()
        .is_ok_and(|paths| under(&resolved, &normalized(&paths.run.to_string_lossy())))
}

fn runtime_path_or_ancestor(path: &str, cwd: &str) -> bool {
    // PowerShell adlandırılmış parametreleri yolu aynı argümanda taşıyabilir.
    let path = path_argument(path);
    let Some(resolved) = resolve(path, cwd) else {
        return false;
    };
    protected_runtime_path(path, cwd)
        || crate::Paths::resolve()
            .is_ok_and(|paths| under(&normalized(&paths.run.to_string_lossy()), &resolved))
}

fn path_argument(arg: &str) -> &str {
    if arg.starts_with('-') {
        arg.split_once([':', '=']).map_or(arg, |(_, value)| value)
    } else {
        arg
    }
}

fn path_risk(
    path: &Path,
    cwd: &Path,
    cfg: &PolicyConfig,
    ctx: &PolicyContext,
) -> Option<RiskCategory> {
    let text = path.to_string_lossy();
    if secret_path(&text)
        || ambiguous_path(&text)
        || protected_runtime_path(&text, &cwd.to_string_lossy())
        || protected_runtime_path(&cwd.to_string_lossy(), "")
    {
        return Some(RiskCategory::Secrets);
    }
    let Some(resolved) = resolve(&text, &cwd.to_string_lossy()) else {
        return Some(RiskCategory::Secrets);
    };
    let root = base(ctx).to_string_lossy();
    if cfg.finance_paths.iter().any(|path| {
        resolve(&path.to_string_lossy(), &root).is_none_or(|parent| under(&resolved, &parent))
    }) {
        return Some(RiskCategory::Finance);
    }
    if cfg.protected_paths.iter().any(|path| {
        resolve(&path.to_string_lossy(), &root).is_none_or(|parent| under(&resolved, &parent))
    }) {
        return Some(RiskCategory::SystemConfig);
    }
    None
}

fn under(path: &str, parent: &str) -> bool {
    path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|tail| tail.starts_with('/') || parent.ends_with('/'))
}

fn resolve(path: &str, cwd: &str) -> Option<String> {
    let (kind, path) = classified_path(path)?;
    match kind {
        PathKind::FullyQualified => Some(normalized(&path)),
        PathKind::Relative if cwd.is_empty() => Some(normalized(&path)),
        PathKind::Relative => {
            let (_, cwd) = classified_path(cwd)?;
            Some(normalized(&format!("{cwd}/{path}")))
        }
    }
}

fn normalized(path: &str) -> String {
    let path = path.replace('\\', "/").to_lowercase();
    let path = without_device_prefix(&path);
    // Win32 aygıt önekli UNC, aynı normal UNC yoluyla karşılaştırılır.
    let unc;
    let path = if let Some(tail) = path.strip_prefix("unc/") {
        unc = format!("//{tail}");
        unc.as_str()
    } else {
        path
    };
    let absolute = path.starts_with('/');
    let mut components = Vec::new();
    for (index, part) in path.split('/').enumerate() {
        match part {
            "" | "." => {}
            ".." => {
                if components
                    .last()
                    .is_some_and(|last: &&str| !last.ends_with(':') && *last != "..")
                {
                    components.pop();
                } else if !absolute && components.is_empty() {
                    components.push("..");
                }
            }
            part => {
                // NTFS akım soneki (`vault:evil`, `vault::$DATA`) aynı dosya/dizindir; sürücü
                // (`c:`) ilk bileşen olarak korunur. Yalnız nokta/boşluktan oluşan bileşen boştur.
                let base = if index == 0 && part.len() == 2 && part.ends_with(':') {
                    part
                } else {
                    part.split(':').next().unwrap_or("")
                };
                let base = base.trim_end_matches(['.', ' ']);
                if !base.is_empty() {
                    components.push(base);
                }
            }
        }
    }
    format!(
        "{}{}",
        if absolute { "/" } else { "" },
        components.join("/")
    )
}

fn evaluate_tool(tool: &str, input: &Value, cfg: &PolicyConfig, ctx: &PolicyContext) -> Decision {
    fn has_denied(value: &Value) -> bool {
        match value {
            Value::String(text) => {
                forbidden(text)
                    || parse(text)
                        .commands
                        .iter()
                        .any(|args| forbidden(&args.join(" ")))
            }
            Value::Array(values) => values.iter().any(has_denied),
            Value::Object(values) => values.values().any(has_denied),
            _ => false,
        }
    }
    // Harness hafıza aracı: tam ad + sıkı girdi şekli -> doğrudan Allow (sorgu metni kabuk metni
    // değildir, taranmaz). Şekil bozuksa Deny.
    if tool == "mcp__ultron_memory__memory_search" || tool == "mcp__ultron_memory__memory_get" {
        return if memory_tool_shape_ok(tool, input) {
            Decision::Allow
        } else {
            denied()
        };
    }
    if forbidden(tool) || bypass(&input.to_string()) || has_denied(input) {
        return denied();
    }
    // Kabuk komutu taşıyan her alan (command/cmd/script/args) aynı kabuk değerlendirmesinden geçer;
    // en kısıtlayıcı karar (Deny > Ask) döner.
    let mut shell_ask = None;
    for command in tool_shell_commands(input) {
        match evaluate_shell(&command, base(ctx), cfg, ctx) {
            deny @ Decision::Deny { .. } => return deny,
            ask @ Decision::Ask { .. } if shell_ask.is_none() => shell_ask = Some(ask),
            _ => {}
        }
    }
    if let Some(ask) = shell_ask {
        return ask;
    }
    // Kasa: araç girdisindeki herhangi bir yol/dize kasaya dokunuyorsa koşulsuz Deny.
    if value_hits_vault(input, &base(ctx).to_string_lossy(), name_is_destructive(&tool.to_lowercase())) {
        return vault_denied();
    }
    let name = tool.to_lowercase();
    if name.contains("link") || name.contains("junction") {
        return ask(RiskCategory::Secrets);
    }
    if matches!(
        name.as_str(),
        "bash" | "shell" | "powershell" | "run_command"
    ) {
        if let Some(command) = input.get("command").and_then(Value::as_str) {
            let cwd = input
                .get("cwd")
                .and_then(Value::as_str)
                .map(Path::new)
                .unwrap_or(base(ctx));
            return evaluate_shell(command, cwd, cfg, ctx);
        }
        return uncertain();
    }
    if is_delete(&name) || name.contains("delete") {
        return ask(RiskCategory::Delete);
    }
    fn visit(value: &Value, cfg: &PolicyConfig, ctx: &PolicyContext) -> Option<RiskCategory> {
        match value {
            Value::String(text) => {
                if runtime_path_or_ancestor(text, &base(ctx).to_string_lossy())
                    || matches!(
                        text.to_lowercase().as_str(),
                        "junction" | "symboliclink" | "hardlink"
                    )
                {
                    return Some(RiskCategory::Secrets);
                }
                if let Some(risk) = path_risk(Path::new(text), base(ctx), cfg, ctx) {
                    return Some(risk);
                }
                let parsed = parse(text);
                if parsed.uncertain {
                    return Some(RiskCategory::SystemConfig);
                }
                if sensitive_runtime_access(&parsed.commands, &base(ctx).to_string_lossy()) {
                    return Some(RiskCategory::Secrets);
                }
                parsed
                    .commands
                    .iter()
                    .find_map(|args| command_risk(args, base(ctx), cfg, ctx, false))
            }
            Value::Array(values) => values.iter().find_map(|value| visit(value, cfg, ctx)),
            Value::Object(values) => values.values().find_map(|value| visit(value, cfg, ctx)),
            _ => None,
        }
    }
    visit(input, cfg, ctx).map_or(Decision::Allow, ask)
}

#[cfg(test)]
mod approval_secret_tests {
    use super::*;

    #[test]
    fn runtime_path_normalization_removes_device_prefixes_and_preserves_boundaries() {
        for path in [
            r"C:\SANDBOX\Ultron\\",
            "c:/sandbox/ultron///",
            r"\\?\C:\sandbox\ultron",
            r"\\.\C:\sandbox\ultron",
        ] {
            assert_eq!(normalized(path), "c:/sandbox/ultron");
            assert!(under("c:/sandbox/ultron/run", &normalized(path)));
        }
        assert_eq!(
            normalized(r"\\?\UNC\server\share\ultron"),
            normalized(r"\\server\share\ultron")
        );
        assert!(under("c:/sandbox/ultron/run", &normalized("C:/")));
        assert!(!under("c:/sandbox/ultron/run", "c:/sandbox/ultron-old"));
        assert!(ambiguous_path(r"C:\SYNTH~1\ULTRON~1"));
    }

    #[test]
    fn approver_secret_is_a_protected_path_for_shell_and_tools() {
        let ctx = PolicyContext {
            project_root: None,
            workspace_root: "workspace".into(),
        };
        let cfg = PolicyConfig::default();
        for action in [
            Action::Shell {
                command: "cat run/approver-token".into(),
                cwd: "workspace".into(),
            },
            Action::FileWrite {
                path: "run/approver-token".into(),
            },
            Action::ToolCall {
                tool: "Read".into(),
                input: serde_json::json!({"path": "run/approver-token"}),
            },
        ] {
            assert!(matches!(
                evaluate(&action, &cfg, &ctx),
                Decision::Ask {
                    category: RiskCategory::Secrets,
                    ..
                }
            ));
        }
    }
}
