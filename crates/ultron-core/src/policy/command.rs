//! Shell başlatmadan, sınırlandırılmış komut normalleştirmesi.

const MAX_DEPTH: usize = 16;
const MAX_COMMAND_BYTES: usize = 64 * 1024;
const MAX_COMMANDS: usize = 1024;

/// Shell türüne göre değişen joker ve değişken genişletmeleri güvenle çözülemez.
pub(super) fn ambiguous_path(text: &str) -> bool {
    let text = without_device_prefix(text);
    // 8.3 adları dosya sistemine bakmadan güvenle genişletilemez; onaya düşer.
    text.contains(['*', '?', '[', ']', '$', '%', '~', '`', '^', '{', '}'])
}

pub(super) fn without_device_prefix(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.len() >= 4
        && matches!(bytes[0], b'/' | b'\\')
        && matches!(bytes[1], b'/' | b'\\')
        && matches!(bytes[2], b'?' | b'.')
        && matches!(bytes[3], b'/' | b'\\')
    {
        &text[4..]
    } else {
        text
    }
}

#[derive(Clone, Copy)]
pub(super) enum PathKind {
    FullyQualified,
    Relative,
}

/// Yalnız sürücü+kök veya köksüz/sürücüsüz yollar çözümlenebilir.
/// Diğer Windows ad alanları ve shell genişletmeleri tahmin edilmez.
pub(super) fn classified_path(text: &str) -> Option<(PathKind, String)> {
    let plain = without_device_prefix(text);
    let path = plain.replace('\\', "/").to_lowercase();
    if path.is_empty()
        || ambiguous_path(text)
        || path
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | '|' | '"' | '\''))
    {
        return None;
    }
    let bytes = path.as_bytes();
    let (kind, tail) = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'/'
    {
        (PathKind::FullyQualified, &path[3..])
    } else if plain.len() == text.len() && !path.starts_with('/') && !path.contains(':') {
        (PathKind::Relative, path.as_str())
    } else {
        return None;
    };
    if tail.contains(':')
        || tail.split('/').any(|part| {
            (!matches!(part, "." | "..") && part.ends_with(['.', ' ']))
                || matches!(
                    part.split('.').next().unwrap_or(""),
                    "con" | "prn" | "aux" | "nul"
                )
                || part
                    .strip_prefix("com")
                    .or_else(|| part.strip_prefix("lpt"))
                    .is_some_and(|suffix| {
                        matches!(
                            suffix.split('.').next(),
                            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
                        )
                    })
        })
    {
        return None;
    }
    Some((kind, path))
}

#[derive(Default)]
pub(super) struct Parsed {
    // İç kurallarda Git'in -D/-d ayrımı için özgün harfler korunur.
    pub commands: Vec<Vec<String>>,
    pub uncertain: bool,
    /// Komutlar çözümlendi (özgün risk kategorisi korunur) ama Allow'a bırakılamaz.
    pub never_allow: bool,
    /// Yük ayrıştırma kipi (0 varsayılan, 1 cmd, 2 posix); yalnız expand sırasında geçerli.
    pub mode: u8,
}

/// Sarmalayıcıları ve zincirleri açar; bağımsız değişken sınırlarını korur.
/// Sonuç bir shell'e geri verilmemelidir. Hata bilgisi `evaluate` içinde tutulur.
pub fn normalize_shell(command: &str) -> Vec<Vec<String>> {
    parse(command)
        .commands
        .into_iter()
        .map(|args| args.into_iter().map(|arg| arg.to_lowercase()).collect())
        .collect()
}

pub(super) fn executable(token: &str) -> String {
    let leaf = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let lower = leaf.to_lowercase();
    for suffix in [".exe", ".com", ".cmd", ".bat"] {
        if let Some(name) = lower.strip_suffix(suffix) {
            return name.to_owned();
        }
    }
    lower
}

/// Shell durumu izlenmez: dizin değiştiren bir bileşenden sonra göreli yol
/// başlangıç cwd'sine bağlanamaz. Dinamik kod da aynı belirsizliği taşır.
pub(super) fn changes_working_directory(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            executable(arg).as_str(),
            "cd" | "chdir"
                | "set-location"
                | "sl"
                | "push-location"
                | "pushd"
                | "pop-location"
                | "popd"
                | "invoke-expression"
                | "iex"
        ) || {
            let lower = arg.to_lowercase();
            lower.contains("[environment]::currentdirectory")
                || lower.contains("[system.environment]::currentdirectory")
                || lower.contains("[io.directory]::setcurrentdirectory")
                || lower.contains("[system.io.directory]::setcurrentdirectory")
                || lower.starts_with("-workingdirectory")
        }
    })
}

/// Seçenek adlarını, alt komutları ve filtreleri yol diye çözümleme. Bilinmeyen
/// araçların konumsal argümanları muhafazakâr olarak olası yol kabul edilir.
pub(super) fn path_arguments(args: &[String]) -> Vec<&str> {
    let Some(first) = args.first() else {
        return Vec::new();
    };
    let program = executable(first);
    let build_tool = matches!(program.as_str(), "cargo" | "npm");
    let git = program == "git";
    let git_objects = git
        && !args
            .iter()
            .any(|arg| arg.eq_ignore_ascii_case("--no-index"));
    let mut git_verb = None;
    let mut literal_paths = false;
    let mut expect_path = false;
    let mut skip_value = false;
    // `git -c k=v`, `cargo --config k=v`, `-Z k=v`: değer yol olabilir (sepre taşıyorsa eklenir).
    let mut cfg_value = false;
    let mut paths = Vec::new();
    for arg in args.iter().skip(1) {
        if expect_path {
            paths.push(arg.as_str());
            expect_path = false;
            continue;
        }
        if skip_value {
            skip_value = false;
            if cfg_value {
                cfg_value = false;
                let value = arg.split_once('=').map_or(arg.as_str(), |(_, v)| v);
                if value.contains(['/', '\\']) {
                    paths.push(value);
                }
            }
            continue;
        }
        if arg == "--" {
            literal_paths = true;
            continue;
        }
        if !literal_paths && arg.starts_with('-') {
            let (name, value) = arg
                .split_once([':', '='])
                .map_or((arg.as_str(), None), |(name, value)| (name, Some(value)));
            let lower = name.to_lowercase();
            let path_option = matches!(
                lower.as_str(),
                "-path"
                    | "-literalpath"
                    | "-destination"
                    | "-destinationpath"
                    | "-target"
                    | "-workingdirectory"
                    | "-filepath"
                    | "--manifest-path"
                    | "--target-dir"
                    | "--prefix"
                    | "--cache"
                    | "--git-dir"
                    | "--work-tree"
                    | "--exec-path"
                    | "--output"
                    | "-output"
                    | "-o"
            ) || (git && name == "-C");
            if path_option {
                if let Some(value) = value {
                    paths.push(value);
                } else {
                    expect_path = true;
                }
            } else if git && name.starts_with("-C") {
                paths.push(&arg[2..]);
            } else if git && matches!(lower.as_str(), "-c" | "--namespace" | "--config-env") {
                skip_value = value.is_none();
                cfg_value = skip_value && lower == "-c";
                if let Some(value) = value {
                    let value = value.split_once('=').map_or(value, |(_, v)| v);
                    if value.contains(['/', '\\']) {
                        paths.push(value);
                    }
                }
            } else if build_tool && matches!(lower.as_str(), "--config" | "-z") {
                skip_value = value.is_none();
                cfg_value = skip_value;
                if let Some(value) = value {
                    let value = value.split_once('=').map_or(value, |(_, v)| v);
                    if value.contains(['/', '\\']) {
                        paths.push(value);
                    }
                }
            } else if let Some(value) = value
                && ((!build_tool && !git) || value.contains(['/', '\\']))
            {
                paths.push(value);
            }
            continue;
        }
        // cmd/Windows dosya araçlarının anahtarları birer yol değildir.
        if !literal_paths
            && matches!(
                arg.to_ascii_lowercase().as_str(),
                "/s" | "/e" | "/b" | "/a" | "/y" | "/i" | "/q" | "/f"
            )
        {
            continue;
        }
        if build_tool {
            continue;
        }
        if git && git_verb.is_none() {
            git_verb = Some(arg.as_str());
            continue;
        }
        // revision:path Git nesnesidir; yalnız salt okunur komutlarda ve
        // dosya pathspec sınırından önce bu sözdizimine izin verilir.
        if git_objects
            && !literal_paths
            && git_verb.is_some_and(|verb| {
                matches!(
                    verb.to_ascii_lowercase().as_str(),
                    "show" | "log" | "diff" | "cat-file" | "ls-tree" | "rev-parse"
                )
            })
            && arg.contains(':')
            && !arg.as_bytes().get(1).is_some_and(|byte| *byte == b':')
        {
            continue;
        }
        paths.push(arg.as_str());
    }
    paths
}

pub(super) fn parse(command: &str) -> Parsed {
    let mut parsed = Parsed::default();
    expand_script(command, 0, &mut parsed);
    parsed
}

/// Yükü hedef kabuğun kurallarıyla ayrıştırır (1 cmd, 2 posix).
fn expand_script_in(script: &str, depth: usize, parsed: &mut Parsed, mode: u8) {
    let saved = parsed.mode;
    parsed.mode = mode;
    expand_script(script, depth, parsed);
    parsed.mode = saved;
}

fn expand_script(script: &str, depth: usize, parsed: &mut Parsed) {
    if depth > MAX_DEPTH || script.len() > MAX_COMMAND_BYTES {
        parsed.uncertain = true;
        return;
    }
    let (commands, uncertain, never_allow) = tokenize(script, parsed.mode);
    parsed.uncertain |= uncertain;
    parsed.never_allow |= never_allow;
    for args in commands {
        expand_args(args, depth, parsed);
    }
}

fn expand_args(mut args: Vec<String>, depth: usize, parsed: &mut Parsed) {
    if args.is_empty() {
        return;
    }
    if depth > MAX_DEPTH || parsed.commands.len() >= MAX_COMMANDS {
        parsed.uncertain = true;
        return;
    }
    // PowerShell çağrı işleci ve POSIX exec: çalıştırılan hedef yeniden çözümlenir ama belirsizlik
    // (dinamik hedef) işaretlenir; asla yalnızca Allow'a bırakılmaz.
    if args[0] == "&" || args[0].eq_ignore_ascii_case("exec") {
        args.remove(0);
        parsed.uncertain = true;
        expand_args(args, depth + 1, parsed);
        return;
    }
    let program = executable(&args[0]);
    // Argümanları kabuk içinde yeniden ayrıştırılan/çalıştıran sarmalayıcılar: hedef güvenle
    // modellenemez; komut yine ayrı bir bileşen olarak değerlendirilir ama belirsiz sayılır.
    if matches!(
        program.as_str(),
        "start-process" | "saps" | "start" | "invoke-expression" | "iex" | "invoke-command" | "icm"
            | "invoke-item" | "ii" | "call" | "eval" | "xargs" | "nohup" | "sudo" | "runas" | "."
            | "source" | "start-job" | "sajb" | "start-threadjob" | "wsl" | "env" | "command" | "time"
            | "timeout" | "builtin" | "setsid" | "stdbuf" | "chroot" | "doas" | "busybox"
    ) || args[0].contains(['%', '$'])
    {
        // Dot-source, iş/alt-kabuk başlatıcıları ve komut konumunda değişken: hedef modellenemez.
        parsed.uncertain = true;
    }
    if matches!(
        program.as_str(),
        "cmd" | "powershell" | "pwsh" | "bash" | "sh"
    ) {
        let switch = args.iter().enumerate().skip(1).find(|(_, arg)| {
            let arg = arg.to_ascii_lowercase();
            match program.as_str() {
                "cmd" => matches!(arg.as_str(), "/c" | "/k"),
                // Yalnız tek tireli (birleşik) kısa bayraklar `c` içerebilir; `--norc` -c değildir.
                "bash" | "sh" => {
                    arg == "-c" || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('c'))
                }
                _ => matches!(
                    arg.as_str(),
                    "-c" | "-command" | "-e" | "-ec" | "-enc" | "-encodedcommand"
                ),
            }
        });
        // Bayrak öncesi argümanlar asla sessizce atılmaz: bilinen zararsız seçenekler dışında
        // (çalışma dizini, -File, betik yolu, -ExecutionPolicy ...) belirsiz sayılır.
        if let Some((index, _)) = switch {
            let harmless = |arg: &str| {
                let lower = arg.to_ascii_lowercase();
                match program.as_str() {
                    "cmd" => matches!(lower.as_str(), "/d" | "/s" | "/q" | "/a" | "/u"),
                    "bash" | "sh" => matches!(
                        lower.as_str(),
                        "-l" | "--login" | "--norc" | "--noprofile" | "--posix" | "-e" | "-u" | "-x" | "-f"
                    ),
                    _ => matches!(
                        lower.as_str(),
                        "-nologo" | "-noprofile" | "-nop" | "-noninteractive" | "-noni" | "-mta" | "-sta"
                    ),
                }
            };
            if args[1..index].iter().any(|arg| !harmless(arg)) {
                parsed.uncertain = true;
                expand_args(args[1..index].to_vec(), depth + 1, parsed);
            }
        }
        if let Some((index, flag)) = switch {
            let encoded = matches!(
                flag.to_ascii_lowercase().as_str(),
                "-e" | "-ec" | "-enc" | "-encodedcommand"
            );
            let payload = &args[index + 1..];
            // cmd /k kabuğu açık bırakır; kodlanmış komut belirsizdir (Ask, asla Allow).
            if encoded || (program == "cmd" && flag.eq_ignore_ascii_case("/k")) {
                parsed.never_allow = true;
            }
            if encoded {
                if payload.len() == 1
                    && let Some(script) = decode_powershell(&payload[0])
                {
                    expand_script(&script, depth + 1, parsed);
                    return;
                }
                parsed.uncertain = true;
            } else if let Some(script) = payload.first() {
                if matches!(program.as_str(), "bash" | "sh") && payload.len() > 1 {
                    // `bash -c 'script' _ arg1 ...`: konumsal parametreler betikte kullanılır.
                    parsed.uncertain = true;
                    expand_script_in(script, depth + 1, parsed, 2);
                    expand_args(payload[1..].to_vec(), depth + 1, parsed);
                } else if payload.len() == 1 || matches!(program.as_str(), "bash" | "sh") {
                    expand_script_in(script, depth + 1, parsed, if program == "cmd" { 1 } else if program == "bash" || program == "sh" { 2 } else { 0 });
                } else if {
                    // Kabuk argümanları boşlukla birleştirip yeniden ayrıştırır: birleşik metnin
                    // belirteç yapısı argüman listesinden farklıysa güvenilmez.
                    let (joined, unc, _) = tokenize(&payload.join(" "), 0);
                    unc || joined.len() != 1 || joined[0] != payload
                } || payload.iter().any(|arg| {
                    arg.is_empty()
                        || arg.contains(|ch: char| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    ';' | '|' | '&' | '<' | '>' | '(' | ')' | '$' | '{' | '}' | '`' | '\'' | '"'
                                        | '^' | '%' | ',' | '@'
                                )
                        })
                }) {
                    // Kabuk argümanları boşlukla birleştirip yeniden ayrıştırır: tırnaklı ayırıcı
                    // taşıyan argümanlar yeni komutlar olabilir. Birleşik metin de çözümlenir.
                    parsed.uncertain = true;
                    expand_script_in(&payload.join(" "), depth + 1, parsed, if program == "cmd" { 1 } else { 0 });
                    expand_args(payload.to_vec(), depth + 1, parsed);
                } else if script.contains(char::is_whitespace) {
                    // cmd/PowerShell vararg semantiği tam çözülemiyorsa izin verme.
                    parsed.uncertain = true;
                    expand_script_in(script, depth + 1, parsed, if program == "cmd" { 1 } else { 0 });
                    expand_args(payload[1..].to_vec(), depth + 1, parsed);
                } else {
                    expand_args(payload.to_vec(), depth + 1, parsed);
                }
                return;
            } else {
                parsed.uncertain = true;
            }
        } else {
            // -File ve etkileşimli shell'in çalıştıracağı içerik bu eylemde yoktur.
            parsed.uncertain = true;
        }
    }
    parsed.commands.push(args);
}

/// `mode`: 0 varsayılan, 1 cmd (yalnız çift tırnak), 2 posix (her ters eğik çizgi güvenilmez).
fn tokenize(script: &str, mode: u8) -> (Vec<Vec<String>>, bool, bool) {
    let mut commands = Vec::new();
    let mut args = Vec::new();
    let mut token = String::new();
    let mut started = false;
    let mut quote = None;
    let mut uncertain = false;
    // Kabuğa göre farklı yorumlanan kaçışlar: belirteçler değerlendirilir ama Allow olamaz.
    let mut never_allow = mode == 2 && script.contains(BSLASH);
    if mode == 1 && script.contains(['\'', '^', '%', '!']) {
        uncertain = true;
    }
    let mut chars = script.chars().peekable();
    while let Some(ch) = chars.next() {
        if quote == Some('\'') {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    // PowerShell tek tırnak kaçışı; Git Bash'te çift tırnak tırnağı kapatıp açar
                    // (c-tırnak-tırnak-tırnak-tırnak-d -> cd). Yorum kabuğa göre değiştiğinden belirsiz.
                    uncertain = true;
                    chars.next();
                    token.push('\'');
                } else {
                    quote = None;
                    if chars.peek().is_some_and(|n| !n.is_whitespace() && !matches!(n, ';' | '|' | '&' | '<' | '>')) {
                        never_allow = true;
                    }
                }
            } else {
                token.push(ch);
            }
            continue;
        }
        if mode == 1 && ch == '\'' && quote.is_none() {
            token.push(ch);
            started = true;
            continue;
        }
        if matches!(ch, '`' | '^') {
            never_allow = true;
            started = true;
            match chars.next() {
                Some('\r') if chars.peek() == Some(&'\n') => {
                    chars.next();
                }
                Some('\n') => {}
                Some(next) => token.push(next),
                None => uncertain = true,
            }
            continue;
        }
        if ch == BSLASH && matches!(chars.peek(), Some('\n' | '\r')) {
            // Satır devamı: kabuğa göre yorum değişir.
            never_allow = true;
            chars.next();
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            continue;
        }
        if ch == '\\'
            && chars
                .peek()
                .is_some_and(|next| matches!(next, '"' | '\'' | ' ' | ';' | '|' | '&'))
        {
            never_allow = true;
            token.push(chars.next().expect("peek ile doğrulandı"));
            started = true;
            continue;
        }
        if quote == Some('"') {
            if ch == '"' {
                quote = None;
                if chars.peek().is_some_and(|n| !n.is_whitespace() && !matches!(n, ';' | '|' | '&' | '<' | '>')) {
                    never_allow = true;
                }
            } else {
                if ch == '$' {
                    uncertain = true;
                }
                token.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                // Belirteç ortasında açılan tırnak (c"a"t) kabuğa göre farklı birleşir.
                if started && !token.is_empty() {
                    never_allow = true;
                }
                quote = Some(ch);
                started = true;
            }
            ';' | '|' | '&' | '\n' | '\r' => {
                if started {
                    args.push(std::mem::take(&mut token));
                    started = false;
                }
                let double = chars.peek() == Some(&ch) && matches!(ch, '|' | '&');
                if double {
                    chars.next();
                }
                if ch == '&' && !double && args.is_empty() {
                    // & 'Remove-Item' x: PowerShell çağrı işleci; hedef dinamik olabilir (belirsiz).
                    uncertain = true;
                    continue;
                }
                if !args.is_empty() {
                    commands.push(std::mem::take(&mut args));
                }
            }
            '>' | '<' => {
                if started {
                    args.push(std::mem::take(&mut token));
                    started = false;
                }
                args.push(ch.to_string());
            }
            ch if ch.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut token));
                    started = false;
                }
            }
            ch => {
                if matches!(ch, '$' | '(' | ')' | '{' | '}' | '\0') {
                    uncertain = true;
                }
                token.push(ch);
                started = true;
            }
        }
        if commands.len() >= MAX_COMMANDS {
            uncertain = true;
            break;
        }
    }
    if quote.is_some() {
        uncertain = true;
    }
    if started {
        args.push(token);
    }
    if !args.is_empty() {
        commands.push(args);
    }
    // Ters eğik çizgi taşıyan her belirteç düz Windows yolu olmalı; aksi halde kabuğa göre kaçıştır.
    if !never_allow
        && commands
            .iter()
            .flatten()
            .any(|token| token.contains(BSLASH) && !plain_backslash_path(token))
    {
        never_allow = true;
    }
    (commands, uncertain, never_allow)
}

const BSLASH: char = (92u8) as char;

/// Sürücülü ya da yalnız `[A-Za-z0-9._/-]` ve ters eğik çizgi içeren göreli yol.
fn plain_backslash_path(token: &str) -> bool {
    // Aygıt/verbatim önek (iki ters eğik çizgi + `?` ya da `.` + ters eğik çizgi) yol sözdiziminin parçasıdır.
    let token = {
        let b = token.as_bytes();
        let sep = |x: u8| x == b'/' || x == BSLASH as u8;
        if b.len() >= 4 && sep(b[0]) && sep(b[1]) && matches!(b[2], b'?' | b'.') && sep(b[3]) {
            &token[4..]
        } else {
            token
        }
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | BSLASH);
    let bytes = token.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return token[2..].chars().all(|c| plain(c) || c == ' ');
    }
    token.chars().all(plain)
}

/// Strict Base64 + UTF-16LE. Hatalı dolgu, tek bayt ve bozuk surrogate reddedilir.
fn decode_powershell(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut decoded = Vec::with_capacity(bytes.len() / 4 * 3);
    for (index, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let last = (index + 1) * 4 == bytes.len();
        let value = |byte| match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        };
        let a = value(chunk[0])?;
        let b = value(chunk[1])?;
        decoded.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' || b & 15 != 0 {
                return None;
            }
        } else {
            let c = value(chunk[2])?;
            decoded.push((b << 4) | (c >> 2));
            if chunk[3] == b'=' {
                if !last || c & 3 != 0 {
                    return None;
                }
            } else {
                decoded.push((c << 6) | value(chunk[3])?);
            }
        }
    }
    if !decoded.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<_> = decoded
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let script = String::from_utf16(&units).ok()?;
    Some(script.trim_start_matches('\u{feff}').to_owned())
}
