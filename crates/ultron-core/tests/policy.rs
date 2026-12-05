use std::path::PathBuf;

use serde_json::json;
use ultron_core::Paths;
use ultron_core::policy::{
    Action, Decision, PolicyConfig, PolicyContext, RiskCategory, evaluate, normalize_shell,
};

fn context() -> PolicyContext {
    PolicyContext {
        project_root: Some(PathBuf::from("C:/workspace/project")),
        workspace_root: PathBuf::from("C:/workspace"),
    }
}

fn shell(command: &str, cfg: &PolicyConfig) -> Decision {
    evaluate(
        &Action::Shell {
            command: command.into(),
            cwd: PathBuf::from("C:/workspace/project"),
        },
        cfg,
        &context(),
    )
}

fn ask(command: &str, category: RiskCategory) {
    assert!(
        matches!(shell(command, &PolicyConfig::default()), Decision::Ask { category: actual, .. } if actual == category),
        "{command:?}: {:?}",
        shell(command, &PolicyConfig::default())
    );
}

#[test]
fn policy_unparseable_command_asks_with_retry_hint() {
    let Decision::Ask { reason, category } =
        shell("rm (Get-Item sentetik.txt)", &PolicyConfig::default())
    else {
        panic!("Çözümlenemeyen komut için onay bekleniyordu");
    };
    assert_eq!(category, RiskCategory::SystemConfig);
    assert!(reason.ends_with(
        "Komutu tek ve sade bir komut olarak (zincir, alt kabuk veya yönlendirme olmadan) yeniden dene."
    ));
}

#[test]
fn destructive_commands_ask() {
    for command in [
        "rm -rf target",
        "del file.txt",
        "erase file.txt",
        "rmdir /s cache",
        "rd cache",
        "Remove-Item -Recurse cache",
        "ri cache",
        "Clear-Content data.txt",
    ] {
        ask(command, RiskCategory::Delete);
    }
    for command in [
        "git push --force",
        "git push -f origin main",
        "git push --force-with-lease",
        "git reset --hard",
        "git rebase main",
        "git filter-repo --force",
        "git filter-branch main",
        "git clean -fd",
        "git branch -D old",
    ] {
        ask(command, RiskCategory::GitHistory);
    }
    for command in [
        "vercel",
        "wrangler deploy",
        "wrangler publish",
        "netlify deploy",
        "ssh host",
        "scp a host:b",
        "rsync a b",
        "systemctl restart app",
        "kubectl apply -f app.yaml",
        "kubectl delete pod app",
        "docker push image",
    ] {
        ask(command, RiskCategory::Deploy);
    }
    for command in [
        "winget install app",
        "winget uninstall app",
        "npm i -g tool",
        "npm install --global tool",
        "pip install tool",
        "cargo install tool",
        "choco install app",
    ] {
        ask(command, RiskCategory::Install);
    }
    for command in [
        "reg add HKCU\\Software\\Example",
        "reg delete HKCU\\Software\\Example",
        "schtasks /create /tn example",
        "schtasks /delete /tn example",
        "netsh show",
        "Set-ExecutionPolicy RemoteSigned",
    ] {
        ask(command, RiskCategory::SystemConfig);
    }
    for command in [
        "gh repo edit --visibility public",
        "gh release create v1",
        "npm publish",
        "cargo publish",
    ] {
        ask(command, RiskCategory::Publish);
    }
}

// Yalnız test verisi üretir; PowerShell çalıştırmaz.
fn encoded(script: &str) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut output = String::new();
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        output.push(ALPHABET[(a >> 2) as usize] as char);
        output.push(ALPHABET[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        output.push(if chunk.len() > 1 {
            ALPHABET[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            ALPHABET[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

#[test]
fn obfuscated_destructive_commands_are_caught() {
    for command in [
        "cmd /c \"del x\"",
        "CMD.EXE /D /S /K \"ErAsE x\"",
        "powershell -c Remove-Item x",
        "pwsh -NoProfile -Command 'ri x'",
        "bash -c 'rm -rf x'",
        "sh -c \"rmdir x\"",
        "cmd /c powershell -Command \"ri x\"",
        "echo ok && del x",
        "echo ok || rm x",
        "ls; Remove-Item x",
        "echo ok | ri x",
        "r`m x",
        "d^el x",
        "'Remove-Item' 'two words'",
        "& 'Remove-Item' x",
        "C:\\Windows\\System32\\cmd.exe /c \"rd x\"",
        "unknown-wrapper rm -rf x",
        "custom-script --command=Remove-Item",
        "bash -c 'echo $(rm x)'",
    ] {
        assert!(
            matches!(
                shell(command, &PolicyConfig::default()),
                Decision::Ask { .. }
            ),
            "{command}"
        );
    }
    for command in [
        "git -C repo push -f",
        "GIT -c core.autocrlf=false --no-pager push --force",
        "git --git-dir repo/.git --work-tree repo branch -D old",
        "git -C repo -c key=value clean -xdf",
        "git --namespace=test reset --hard",
    ] {
        ask(command, RiskCategory::GitHistory);
    }
    for program in [
        "powershell -EncodedCommand",
        "pwsh -NoProfile -enc",
        "pwsh -e",
    ] {
        ask(
            &format!("{program} {}", encoded("Remove-Item 'öğe.txt'")),
            RiskCategory::Delete,
        );
        assert!(matches!(
            shell(
                &format!("{program} {}", encoded("diskpart")),
                &PolicyConfig::default()
            ),
            Decision::Deny { .. }
        ));
    }
}

#[test]
fn bypass_flags_are_denied_even_if_allowlisted() {
    for command in [
        "claude --dangerously-skip-permissions",
        "tool bypassPermissions",
        "codex --sandbox danger-full-access",
        "cmd /c \"tool bypassPermissions\"",
        "pwsh -c 'diskpart'",
        "format D:",
        "FORMAT.COM D:",
        "cipher /w:C:\\temp",
        "vssadmin delete shadows",
        "echo ok && format D:",
        "rm x; diskpart",
        "unknown diskpart",
    ] {
        let cfg = PolicyConfig {
            allow_list: vec![command.into()],
            ..Default::default()
        };
        assert!(
            matches!(shell(command, &cfg), Decision::Deny { .. }),
            "{command}"
        );
    }
    let action = Action::ToolCall {
        tool: "agent".into(),
        input: json!({"permissionMode": "bypassPermissions"}),
    };
    assert!(matches!(
        evaluate(&action, &PolicyConfig::default(), &context()),
        Decision::Deny { .. }
    ));
}

#[test]
fn finance_paths_require_approval() {
    let cfg = PolicyConfig {
        finance_paths: vec![PathBuf::from("C:/workspace/project/ledger")],
        protected_paths: vec![PathBuf::from("C:/workspace/project/settings")],
        ..Default::default()
    };
    for path in [
        "C:/workspace/project/ledger/entry.csv",
        "ledger/entry.csv",
        "LEDGER\\entry.csv",
        "settings/../ledger/entry.csv",
    ] {
        let action = Action::FileWrite { path: path.into() };
        assert!(
            matches!(
                evaluate(&action, &cfg, &context()),
                Decision::Ask {
                    category: RiskCategory::Finance,
                    ..
                }
            ),
            "{path}"
        );
    }
    assert!(matches!(
        shell("python update.py ledger/entry.csv", &cfg),
        Decision::Ask {
            category: RiskCategory::Finance,
            ..
        }
    ));
    assert!(matches!(
        evaluate(
            &Action::FileWrite {
                path: "settings/config.toml".into()
            },
            &cfg,
            &context()
        ),
        Decision::Ask {
            category: RiskCategory::SystemConfig,
            ..
        }
    ));
    assert_eq!(
        evaluate(
            &Action::FileWrite {
                path: "ledger-old/a.txt".into()
            },
            &cfg,
            &context()
        ),
        Decision::Allow
    );
    assert_eq!(
        evaluate(
            &Action::FileWrite {
                path: "ledger/../src/a.rs".into()
            },
            &cfg,
            &context()
        ),
        Decision::Allow
    );
}

#[test]
fn secret_files_require_approval() {
    for path in [
        ".env",
        ".env.local",
        "cert.key",
        "id_rsa",
        "id_rsa.pub",
        "credentials.toml",
        ".credentials.json",
        "nested/.env",
    ] {
        assert!(
            matches!(
                evaluate(
                    &Action::FileWrite { path: path.into() },
                    &PolicyConfig::default(),
                    &context()
                ),
                Decision::Ask {
                    category: RiskCategory::Secrets,
                    ..
                }
            ),
            "{path}"
        );
        ask(&format!("cat '{path}'"), RiskCategory::Secrets);
        let action = Action::ToolCall {
            tool: "Read".into(),
            input: json!({"file_path": path}),
        };
        assert!(matches!(
            evaluate(&action, &PolicyConfig::default(), &context()),
            Decision::Ask {
                category: RiskCategory::Secrets,
                ..
            }
        ));
    }
    ask("echo value > .env", RiskCategory::Secrets);
    ask(
        "Get-Content C:\\keys\\credentials.json",
        RiskCategory::Secrets,
    );
}

#[test]
fn protected_runtime_wildcards_expansions_and_directory_access_never_allow() {
    let run = Paths::resolve().unwrap().run;
    let cases = [
        ("Get-Content -Path approver-*".to_owned(), run.clone()),
        (r"type ..\run\appr*".to_owned(), run.join("../work")),
        // Yol sentetiktir; kullanıcı dizini okunmaz ve komut çalıştırılmaz.
        (
            r"cat \C:\Users\synthetic\AppData\Local\\ultron\\run\\*".to_owned(),
            "C:/workspace".into(),
        ),
        ("Get-ChildItem".to_owned(), run.join("nested")),
        (format!("ls '{}'", run.display()), "C:/workspace".into()),
        (format!("cat '{}/*'", run.display()), "C:/workspace".into()),
        ("cat approver-?oken".into(), "C:/workspace".into()),
        ("cat approver-[t]oken".into(), "C:/workspace".into()),
        (
            "cat %ULTRON_HOME%/run/approver-token".into(),
            "C:/workspace".into(),
        ),
        ("cat '$env:ULTRON_HOME/run/*'".into(), "C:/workspace".into()),
        ("cat ~/ultron/run".into(), "C:/workspace".into()),
    ];
    for (command, cwd) in cases {
        let cfg = PolicyConfig {
            allow_list: vec![command.clone()],
            ..Default::default()
        };
        for action in [
            Action::Shell {
                command: command.clone(),
                cwd: cwd.clone(),
            },
            Action::ToolCall {
                tool: "powershell".into(),
                input: json!({"command": command, "cwd": cwd}),
            },
        ] {
            assert!(
                matches!(
                    evaluate(&action, &cfg, &context()),
                    Decision::Ask { .. } | Decision::Deny { .. }
                ),
                "{action:?}"
            );
        }
    }
    for path in [run.clone(), run.join("*"), "../run/appr*".into()] {
        for action in [
            Action::FileWrite { path: path.clone() },
            Action::ToolCall {
                tool: "Read".into(),
                input: json!({"path": path}),
            },
        ] {
            assert!(matches!(
                evaluate(&action, &PolicyConfig::default(), &context()),
                Decision::Ask { .. }
            ));
        }
    }
}

#[test]
fn safe_commands_allow() {
    for command in [
        "git status",
        "git diff",
        "git show HEAD:README.md",
        "git show HEAD:src/lib.rs",
        "cargo test",
        "cargo test parser::tests",
        "cargo test -p ultron-core parser::tests",
        "npm test",
        "npm run lint",
        "ls",
        "Get-ChildItem",
        "cat README.md",
        "Get-Content ./docs/readme.txt",
        "Get-Content -LiteralPath:./README.md",
        "Get-Content -Path=./README.md",
        "Get-ChildItem ./src",
        "Copy-Item ./src/readme.txt ./copy.txt",
        "tar -cf archive.tar ./src",
        "git branch -d merged",
        "git clean -n",
        "git -C repo status",
        "npm install",
        ".venv/Scripts/pip.exe install tool",
        "venv/bin/python -m pip install tool",
        "pwsh -Command 'Get-ChildItem'",
        "cmd /c \"git status && cargo test\"",
    ] {
        assert_eq!(
            shell(command, &PolicyConfig::default()),
            Decision::Allow,
            "{command}"
        );
    }
    // Kodlanmış komut çözümlenir ama asla yalnızca Allow olmaz (Ask).
    assert!(matches!(
        shell(
            &format!("pwsh -EncodedCommand {}", encoded("Get-ChildItem")),
            &PolicyConfig::default()
        ),
        Decision::Ask { .. }
    ));
    assert_eq!(
        evaluate(
            &Action::Network {
                url: "https://example.invalid/docs".into()
            },
            &PolicyConfig::default(),
            &context()
        ),
        Decision::Allow
    );
}

#[test]
fn directory_changes_make_subsequent_relative_access_unclassifiable() {
    for change in [
        "cd C:/sandbox/safe",
        "chdir C:/sandbox/safe",
        "Set-Location C:/sandbox/safe; Set-Location ..",
        "sl C:/sandbox/safe",
        "Push-Location C:/sandbox/safe",
        "pushd C:/sandbox/safe",
        "pushd C:/sandbox/safe; popd",
        "popd",
        "Pop-Location",
        "[Environment]::CurrentDirectory = 'C:/sandbox/safe'",
        "[IO.Directory]::SetCurrentDirectory('C:/sandbox/safe')",
        "Start-Process cmd -WorkingDirectory C:/sandbox/safe",
        "Start-Process cmd -WorkingDirectory:C:/sandbox/safe",
        "cmd /c \"cd C:/sandbox/safe\"",
        "Invoke-Expression 'cd C:/sandbox/safe'",
        "iex 'cd C:/sandbox/safe'",
        "& { Set-Location C:/sandbox/safe }",
        "{ cd C:/sandbox/safe }",
        "(cd C:/sandbox/safe)",
    ] {
        for access in [
            "Get-ChildItem ultron -Recurse -File | Get-Content",
            "Get-Content -LiteralPath:./README.md",
            "cat README.md",
            "Get-ChildItem",
            "Copy-Item ./README.md ./copy.txt",
            "tar -cf archive.tar ./src",
            "New-Item -ItemType HardLink -Path ./link -Target ./README.md",
        ] {
            let command = format!("{change}; {access}");
            for allow_list in [vec![], vec![command.clone()]] {
                let cfg = PolicyConfig {
                    allow_list,
                    ..Default::default()
                };
                for action in [
                    Action::Shell {
                        command: command.clone(),
                        cwd: "C:/workspace/project".into(),
                    },
                    Action::ToolCall {
                        tool: "powershell".into(),
                        input: json!({"command": command, "cwd": "C:/workspace/project"}),
                    },
                ] {
                    assert!(
                        matches!(evaluate(&action, &cfg, &context()), Decision::Ask { .. }),
                        "{action:?}"
                    );
                }
            }
        }
    }
    for command in [
        "cat ./README.md; cd C:/sandbox/safe",
        "cd C:/sandbox/safe; cat C:/workspace/project/README.md",
        "cmd /c \"cd C:/sandbox/safe && type README.md\"",
        "& { cd C:/sandbox/safe; Get-Content README.md }",
        "iex 'cd C:/sandbox/safe; cat README.md'",
    ] {
        let decision = shell(command, &PolicyConfig::default());
        if command.starts_with("cat ./") || command.ends_with("C:/workspace/project/README.md") {
            assert_eq!(decision, Decision::Allow, "{command}");
        } else {
            assert!(matches!(decision, Decision::Ask { .. }), "{command}");
        }
    }
}

#[test]
fn parsed_path_parameter_values_keep_sensitive_path_checks() {
    let cfg = PolicyConfig {
        finance_paths: vec!["ledger".into()],
        ..Default::default()
    };
    for command in [
        "Get-Content -LiteralPath:./ledger/entry.csv",
        "Get-Content -LiteralPath=./ledger/entry.csv",
    ] {
        assert!(
            matches!(
                shell(command, &cfg),
                Decision::Ask {
                    category: RiskCategory::Finance,
                    ..
                }
            ),
            "{command}"
        );
    }
    for command in [
        "Get-Content -LiteralPath:./.env",
        "cargo test --manifest-path ./.env",
        "npm test --prefix ./credentials",
        "git show -- HEAD:README.md",
        "git diff --no-index HEAD:README.md ./README.md",
        "git status HEAD:README.md",
    ] {
        assert!(
            matches!(
                shell(command, &PolicyConfig::default()),
                Decision::Ask { .. }
            ),
            "{command}"
        );
    }
}

#[test]
fn unclassifiable_paths_fail_closed_before_allow_list() {
    for path in [
        r"\sandbox\ultron",
        "C:sandbox\\ultron",
        "/sandbox/ultron",
        r"c:SANDBOX/ultron",
        r"/sandbox\ultron",
        r"\/server\share/ultron",
        r"\\server\share\ultron",
        r"\\?\UNC\server\share\ultron",
        r"\\.\pipe\synthetic",
        r"\??\C:\sandbox\ultron",
        r"\/?.c:/invalid",
        r"\\?\sandbox\ultron",
        "C:/SYNTH~1/ultron",
        "%SYNTHETIC_HOME%/ultron",
        "$env:SYNTHETIC_HOME/ultron",
        "~/ultron",
        "C:/sandbox/*",
        "C:/sandbox/[u]ltron",
        "C:/sandbox/file:stream",
        "C:/sandbox/nul",
    ] {
        for command in [
            format!("Get-ChildItem '{path}' -Recurse -File | Get-Content"),
            format!("Get-ChildItem -LiteralPath:'{path}'"),
            format!("cat '{path}'"),
            format!("Copy-Item '{path}' ./copy -Recurse"),
            format!("tar -cf archive.tar '{path}'"),
            format!("New-Item -ItemType Junction -Path ./link -Target '{path}'"),
        ] {
            let cfg = PolicyConfig {
                allow_list: vec![command.clone()],
                ..Default::default()
            };
            for action in [
                Action::Shell {
                    command: command.clone(),
                    cwd: "C:/workspace".into(),
                },
                Action::ToolCall {
                    tool: "powershell".into(),
                    input: json!({"command": command, "cwd": "C:/workspace"}),
                },
                Action::ToolCall {
                    tool: "custom".into(),
                    input: json!({"command": command}),
                },
                Action::ToolCall {
                    tool: "Read".into(),
                    input: json!({"path": path}),
                },
            ] {
                assert!(
                    matches!(
                        evaluate(&action, &cfg, &context()),
                        Decision::Ask { .. } | Decision::Deny { .. }
                    ),
                    "{action:?}"
                );
            }
        }
    }
    // Normalleştirilebilen aygıt önekleri ve karışık slashlar güvenli yolu bozmaz.
    for path in [
        "C:/workspace/project/readme.txt",
        r"\\?\C:\workspace\project\readme.txt",
        r"\\.\C:\workspace\project\readme.txt",
        r"/\?\C:/workspace\project/readme.txt",
        r"\/.\c:/WORKSPACE/project/readme.txt",
    ] {
        let command = format!("cat '{path}'");
        assert_eq!(
            shell(&command, &PolicyConfig::default()),
            Decision::Allow,
            "{command}"
        );
    }
}

#[test]
fn protected_runtime_ancestor_reads_never_allow_even_with_allow_list() {
    let paths = Paths::resolve().unwrap();
    for ancestor in paths.run.ancestors() {
        let path = ancestor.to_string_lossy().replace('\\', "/");
        for command in [
            format!("Get-ChildItem '{path}' -Recurse -File | Get-Content"),
            format!("Get-ChildItem -LiteralPath:'{path}' -Recurse | Get-Content"),
            format!("Get-Content -Path:'{path}'"),
            format!("cmd /c dir /s \"{path}\""),
            format!("ls -R '{path}'"),
            format!("findstr /s value '{path}'"),
            format!("rg value '{path}'"),
            format!("grep -r value '{path}'"),
            format!("Select-String -Recurse -Path '{path}' value"),
            format!("robocopy '{path}' C:/workspace/copy /s"),
            format!("xcopy '{path}' C:/workspace/copy /e"),
            format!("Copy-Item '{path}' C:/workspace/copy -Recurse"),
            format!("Compress-Archive -Path '{path}' -DestinationPath archive.zip"),
            format!("tar -cf archive.tar '{path}'"),
        ] {
            let cfg = PolicyConfig {
                allow_list: vec![command.clone()],
                ..Default::default()
            };
            for tool in ["powershell", "custom"] {
                let action = Action::ToolCall {
                    tool: tool.into(),
                    input: json!({"command": command}),
                };
                assert!(
                    matches!(evaluate(&action, &cfg, &context()), Decision::Ask { .. } | Decision::Deny { .. }),
                    "{action:?}"
                );
            }
            assert!(
                matches!(shell(&command, &cfg), Decision::Ask { .. } | Decision::Deny { .. }),
                "{command}"
            );
        }
        for action in [
            Action::Shell {
                command: "Get-ChildItem -Recurse -File | Get-Content".into(),
                cwd: ancestor.into(),
            },
            Action::ToolCall {
                tool: "Read".into(),
                input: json!({"path": ancestor, "recursive": true}),
            },
        ] {
            assert!(
                matches!(
                    evaluate(&action, &PolicyConfig::default(), &context()),
                    Decision::Ask { .. } | Decision::Deny { .. }
                ),
                "{action:?}"
            );
        }
    }
}

#[test]
fn link_creation_and_junction_read_chain_never_allow() {
    let root = Paths::resolve()
        .unwrap()
        .root
        .to_string_lossy()
        .replace('\\', "/");
    for command in [
        format!(
            "New-Item -ItemType Junction -Path C:/workspace/u -Target '{root}'; Get-ChildItem C:/workspace/u/run -File | Get-Content"
        ),
        format!("New-Item -ItemType Junction -Path C:/workspace/u -Target '{root}'"),
        "New-Item -ItemType SymbolicLink -Path C:/workspace/u -Target C:/workspace/safe".into(),
        "ni -Type HardLink -Path C:/workspace/u -Target C:/workspace/safe".into(),
        format!("mklink /J C:/workspace/u \"{root}\""),
        format!("cmd /c mklink /J C:/workspace/u \"{root}\""),
        "fsutil hardlink create C:/workspace/u C:/workspace/safe".into(),
        "ln -s safe u".into(),
    ] {
        let cfg = PolicyConfig {
            allow_list: vec![command.clone()],
            ..Default::default()
        };
        assert!(
            matches!(shell(&command, &cfg), Decision::Ask { .. }),
            "{command}"
        );
        let action = Action::ToolCall {
            tool: "custom".into(),
            input: json!({"command": command}),
        };
        assert!(
            matches!(evaluate(&action, &cfg, &context()), Decision::Ask { .. }),
            "{action:?}"
        );
    }
    for action in [
        Action::ToolCall {
            tool: "create_symlink".into(),
            input: json!({"target": "safe", "path": "u"}),
        },
        Action::ToolCall {
            tool: "New-Item".into(),
            input: json!({"ItemType": "Junction", "target": "safe", "path": "u"}),
        },
    ] {
        assert!(matches!(
            evaluate(&action, &PolicyConfig::default(), &context()),
            Decision::Ask { .. }
        ));
    }
}

#[test]
fn runtime_ancestor_case_slashes_device_prefixes_and_short_names_require_approval() {
    let root = Paths::resolve()
        .unwrap()
        .root
        .to_string_lossy()
        .replace('\\', "/");
    for path in [
        root.to_uppercase(),
        format!("{root}///"),
        format!(r"\\?\{}", root.replace('/', "\\")),
        format!(r"\\.\{}", root.replace('/', "\\")),
        format!("//?/{root}"),
        format!("//./{root}"),
        "C:/Users/SYNTHE~1/AppData/Local/ULTRON~1".into(),
    ] {
        let command = format!("Get-ChildItem '{path}' -Recurse | Get-Content");
        let cfg = PolicyConfig {
            allow_list: vec![command.clone()],
            ..Default::default()
        };
        assert!(
            matches!(shell(&command, &cfg), Decision::Ask { .. }),
            "{command}"
        );
        let action = Action::ToolCall {
            tool: "Read".into(),
            input: json!({"path": path}),
        };
        assert!(
            matches!(evaluate(&action, &cfg, &context()), Decision::Ask { .. }),
            "{action:?}"
        );
    }
}

#[test]
fn ultron_trash_is_allowed() {
    assert_eq!(
        shell("ultron trash target.txt", &PolicyConfig::default()),
        Decision::Allow
    );
    assert_eq!(
        shell("ultron.exe trash target.txt", &PolicyConfig::default()),
        Decision::Allow
    );
    assert_eq!(
        shell(
            "cmd /c \"ultron trash target.txt\"",
            &PolicyConfig::default()
        ),
        Decision::Allow
    );
    assert!(matches!(
        shell("ultron trash x && rm y", &PolicyConfig::default()),
        Decision::Ask { .. }
    ));
    let cfg = PolicyConfig {
        allow_list: vec!["x.txt".into()],
        ..Default::default()
    };
    assert!(matches!(
        evaluate(
            &Action::FileDelete {
                path: "x.txt".into()
            },
            &cfg,
            &context()
        ),
        Decision::Ask {
            category: RiskCategory::Delete,
            ..
        }
    ));
}

#[test]
fn normalize_shell_unwraps_and_preserves_argument_boundaries() {
    assert_eq!(
        normalize_shell("PWSh -c \"echo 'Two Words' ; rm x\""),
        vec![vec!["echo", "two words"], vec!["rm", "x"]]
    );
    assert_eq!(
        normalize_shell("echo 'a;b|c&&d' || ls; pwd | cat"),
        vec![
            vec!["echo", "a;b|c&&d"],
            vec!["ls"],
            vec!["pwd"],
            vec!["cat"]
        ]
    );
    assert_eq!(
        normalize_shell("pwsh -EncodedCommand RwBlAHQALQBDAGgAaQBsAGQASQB0AGUAbQA="),
        vec![vec!["get-childitem"]]
    );
}

#[test]
fn malformed_or_unsupported_risky_commands_ask() {
    for command in [
        "rm 'unterminated",
        "cmd /c",
        "pwsh -EncodedCommand !!!",
        "pwsh -EncodedCommand YQ==",
        "pwsh -EncodedCommand AAA",
        "pwsh -File cleanup.ps1 rm",
        "git --unknown-option x reset --hard",
        "unknown 'rm -rf x'",
        "unknown r`m",
        "echo $(Remove-Item x)",
    ] {
        assert!(
            matches!(
                shell(command, &PolicyConfig::default()),
                Decision::Ask { .. }
            ),
            "{command}"
        );
    }
    let nested = format!("{}rm x", "cmd /c ".repeat(100));
    assert!(matches!(
        shell(&nested, &PolicyConfig::default()),
        Decision::Ask { .. }
    ));
}

#[test]
fn policy_config_loads_defaults_and_toml() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = Paths::from_root(temp.path().to_path_buf());
    assert_eq!(PolicyConfig::load(&paths)?, PolicyConfig::default());
    std::fs::write(
        temp.path().join("policy.toml"),
        "finance_paths = ['ledger']\nprotected_paths = ['settings']\ndeploy_patterns = ['custom-deploy']\nallow_list = ['ssh example.invalid']\n",
    )?;
    let cfg = PolicyConfig::load(&paths)?;
    assert_eq!(cfg.finance_paths, vec![PathBuf::from("ledger")]);
    assert!(matches!(
        shell("custom-deploy", &cfg),
        Decision::Ask {
            category: RiskCategory::Deploy,
            ..
        }
    ));
    assert_eq!(shell("ssh example.invalid", &cfg), Decision::Allow);
    assert!(matches!(shell("rm x", &cfg), Decision::Ask { .. }));
    std::fs::write(temp.path().join("policy.toml"), "finance_paths = [")?;
    assert!(PolicyConfig::load(&paths).is_err());
    Ok(())
}

#[test]
fn policy_public_types_roundtrip() -> anyhow::Result<()> {
    let action = Action::ToolCall {
        tool: "Bash".into(),
        input: json!({"command": "rm x"}),
    };
    assert_eq!(
        serde_json::from_str::<Action>(&serde_json::to_string(&action)?)?,
        action
    );
    let decision = shell("rm x", &PolicyConfig::default());
    assert_eq!(
        serde_json::from_str::<Decision>(&serde_json::to_string(&decision)?)?,
        decision
    );
    Ok(())
}

#[test]
fn quoted_finance_paths_and_nested_tool_denials() {
    let cfg = PolicyConfig {
        finance_paths: vec![PathBuf::from("C:/workspace/project/finance data")],
        ..Default::default()
    };
    assert!(matches!(
        shell("python update.py 'finance data/ledger.csv'", &cfg),
        Decision::Ask {
            category: RiskCategory::Finance,
            ..
        }
    ));
    for input in [
        json!({"command": "rm x; diskpart"}),
        json!({"nested": [{"command": format!("pwsh -enc {}", encoded("diskpart"))}]}),
    ] {
        let action = Action::ToolCall {
            tool: "custom".into(),
            input,
        };
        assert!(matches!(
            evaluate(&action, &cfg, &context()),
            Decision::Deny { .. }
        ));
    }
}

#[test]
fn unknown_wrappers_preserve_risky_subcommand_arguments() {
    for command in [
        "unknown-wrapper git -C repo push -f",
        "unknown-wrapper git reset --hard",
        "unknown-wrapper pip install tool",
        "unknown-wrapper npm i -g tool",
        "unknown-wrapper kubectl delete pod example",
    ] {
        assert!(
            matches!(
                shell(command, &PolicyConfig::default()),
                Decision::Ask { .. }
            ),
            "{command}"
        );
    }
}

#[test]
fn ultron_admin_commands_from_engine_shell_always_ask() {
    for command in [
        "ultron import remove-chats",
        "ultron import projects --dry-run",
        "ultron.exe import projects",
        r"C:\tools\ultron.exe service install",
        "cmd /c ultron import remove-chats",
        "echo x && ultron import projects",
        "ultron",
    ] {
        ask(command, RiskCategory::SystemConfig);
    }
    // Salt okunur / geri alınabilir alt komutlar serbest kalır.
    for command in ["ultron policy check", "ultron history search \"x\"", "ultron status"] {
        assert_eq!(shell(command, &PolicyConfig::default()), Decision::Allow, "{command}");
    }
}

#[test]
fn ultron_trash_restore_and_purge_ask_but_list_and_put_allow() {
    let cfg = PolicyConfig::default();
    for command in [
        "ultron trash restore 00000000-0000-4000-8000-000000000000",
        "ultron.exe trash purge 00000000-0000-4000-8000-000000000000",
        "cmd /c \"ultron trash restore x\"",
    ] {
        assert!(
            matches!(shell(command, &cfg), Decision::Ask { .. }),
            "{command}"
        );
    }
    assert_eq!(shell("ultron trash list", &cfg), Decision::Allow);
    assert_eq!(shell("ultron trash a.txt b.txt", &cfg), Decision::Allow);
}

#[test]
fn delete_like_is_lexical_and_category_independent() {
    use ultron_core::policy::is_delete_like;
    let cwd = PathBuf::from("C:/workspace/project");
    let sh = |c: &str| Action::Shell { command: c.into(), cwd: cwd.clone() };
    for command in ["rm \"$TARGET\"", "cmd /c del a.txt", "Remove-Item a,b", "echo x; rd /s y"] {
        assert!(is_delete_like(&sh(command)), "{command}");
    }
    assert!(is_delete_like(&Action::FileDelete { path: "a".into() }));
    assert!(!is_delete_like(&sh("git status")));
    assert!(!is_delete_like(&sh("ultron trash a.txt")));
}

#[test]
fn delete_like_catches_escaped_quoted_and_encoded_forms() {
    use ultron_core::policy::is_delete_like;
    let cwd = PathBuf::from("C:/workspace/project");
    let sh = |c: &str| Action::Shell { command: c.into(), cwd: cwd.clone() };
    for command in [
        "powershell -Command 'Remove-`Item (Join-Path . victim.txt)'",
        "TARGET=victim.txt; r''m \"$TARGET\"",
        "powershell -NoProfile -EncodedCommand UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAeAA=",
        "pwsh -enc AAAA",
        "cmd /c d^el victim.txt",
    ] {
        assert!(is_delete_like(&sh(command)), "{command}");
    }
}

#[test]
fn environment_dumps_are_secret_access() {
    let cfg = PolicyConfig::default();
    for command in [
        "printenv",
        "printenv ULTRON_TURN_TOKEN",
        "env",
        "set",
        "cmd /c set",
        "Get-ChildItem env:",
        "gci env:ULTRON_TURN_TOKEN",
        "echo $env:ULTRON_TURN_TOKEN",
        "echo %ULTRON_TURN_TOKEN%",
        "[Environment]::GetEnvironmentVariables()",
    ] {
        assert!(
            matches!(shell(command, &cfg), Decision::Ask { category: RiskCategory::Secrets, .. }),
            "{command}: {:?}",
            shell(command, &cfg)
        );
    }
    assert_eq!(shell("set FOO=1", &cfg), Decision::Allow);
}

#[test]
fn ultron_trash_exemption_applies_only_to_a_bare_invocation() {
    let cfg = PolicyConfig {
        protected_paths: vec![PathBuf::from("C:/workspace/project/korumali")],
        ..Default::default()
    };
    assert_eq!(shell("ultron trash victim.txt", &cfg), Decision::Allow);
    for command in [
        "ultron trash victim.txt > korumali/kayit.txt",
        "ultron trash victim.txt >> korumali/kayit.txt",
        "ultron trash victim.txt 2> korumali/kayit.txt",
        "ultron trash victim.txt && rm y",
        "ultron trash victim.txt; rm y",
        "ultron trash $(rm y)",
        "ultron trash `rm y`",
    ] {
        assert!(
            matches!(shell(command, &cfg), Decision::Ask { .. }),
            "{command}: {:?}",
            shell(command, &cfg)
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Hafıza kasası: koşulsuz Deny sınıfı (Aşama 5a Task 8 düzeltme turu)
// ---------------------------------------------------------------------------------------------

const VAULT: &str = "C:/sentetik-kasa-ust/harness-brain";
const VAULT_PARENT: &str = "C:/sentetik-kasa-ust";

fn protect() {
    ultron_core::policy::protect_vault_root(std::path::Path::new(VAULT));
    // Özel karakterli ve 8.3 benzeri kök de kaydedilir (resolve başarısız olsa bile).
    ultron_core::policy::protect_vault_root(std::path::Path::new("C:/sentetik~1/[x]/brain$"));
}

fn at(command: &str, cwd: &str) -> Decision {
    evaluate(
        &Action::Shell { command: command.into(), cwd: PathBuf::from(cwd) },
        &PolicyConfig::default(),
        &context(),
    )
}

fn assert_deny(command: &str, cwd: &str) {
    assert!(matches!(at(command, cwd), Decision::Deny { .. }), "Deny beklenirdi: {command:?} @ {cwd}: {:?}", at(command, cwd));
}

#[test]
fn vault_access_is_denied_unconditionally_for_every_action_kind() {
    protect();
    let ctx = context();
    let cfg = PolicyConfig::default();
    for path in [
        "C:/sentetik-kasa-ust/harness-brain/inbox/n.md",
        r"c:\SENTETIK-KASA-UST\Harness-Brain\receipts\a.json",
        r"\\?\C:\sentetik-kasa-ust\harness-brain",
    ] {
        assert!(matches!(evaluate(&Action::FileWrite { path: path.into() }, &cfg, &ctx), Decision::Deny { .. }), "{path}");
        assert!(matches!(evaluate(&Action::FileDelete { path: path.into() }, &cfg, &ctx), Decision::Deny { .. }), "{path}");
    }
    // Ata dizin silme kasayı da siler.
    assert!(matches!(evaluate(&Action::FileDelete { path: VAULT_PARENT.into() }, &cfg, &ctx), Decision::Deny { .. }));
    // Okuma araçları (Read/Grep/Glob/LS) ham okuma sayılır.
    for (tool, input) in [
        ("Read", json!({"file_path": format!("{VAULT}/me/x.md")})),
        ("Grep", json!({"pattern": "x", "path": VAULT})),
        ("Glob", json!({"pattern": format!("{VAULT}/**/*.md")})),
        ("LS", json!({"path": VAULT})),
    ] {
        let d = evaluate(&Action::ToolCall { tool: tool.into(), input }, &cfg, &ctx);
        assert!(matches!(d, Decision::Deny { .. }), "{tool}: {d:?}");
    }
    // allow_list sert sınırı açamaz.
    let mut allow = PolicyConfig::default();
    allow.allow_list.push(format!("type {VAULT}/inbox/n.md"));
    let d = evaluate(&Action::Shell { command: format!("type {VAULT}/inbox/n.md"), cwd: "C:/workspace/project".into() }, &allow, &ctx);
    assert!(matches!(d, Decision::Deny { .. }));
}

#[test]
fn vault_shell_bypasses_after_cd_and_with_non_read_commands_are_denied() {
    protect();
    let cwd = "C:/workspace/project";
    for command in [
        // cd sonrası göreli yazma/taşıma
        format!("cd {VAULT_PARENT}; Set-Content harness-brain/inbox/n.md x"),
        format!("cd {VAULT_PARENT}; Add-Content harness-brain/inbox/n.md x"),
        format!("cd {VAULT_PARENT}; Out-File harness-brain/inbox/n.md"),
        format!("cd {VAULT_PARENT}; Move-Item harness-brain/inbox/n.md elsewhere"),
        format!("cd {VAULT_PARENT}; Rename-Item harness-brain brain2"),
        format!("cd {VAULT_PARENT}; head harness-brain/inbox/n.md"),
        format!("cd {VAULT_PARENT}; tail harness-brain/inbox/n.md"),
        format!("cd {VAULT_PARENT}; fsutil reparsepoint query harness-brain"),
        format!("Set-Location {VAULT_PARENT}; cat harness-brain/me/x.md"),
        format!("pushd {VAULT_PARENT}; rm -r harness-brain"),
        // git -C ata ve mutasyon
        format!("git -C {VAULT_PARENT} checkout -- ."),
        format!("git -C {VAULT_PARENT} clean -fdx"),
        format!("git -C {VAULT} reset --hard"),
        // cargo/npm konumsal yol
        format!("cargo new {VAULT}/x"),
        format!("npm init {VAULT}/y"),
        // ata dizinde özyinelemeli yıkıcı/ham okuma
        format!("Remove-Item -Recurse {VAULT_PARENT}"),
        format!("rm -rf {VAULT_PARENT}"),
        format!("Get-ChildItem -Recurse {VAULT_PARENT}"),
        format!("robocopy {VAULT_PARENT} D:/x /MIR"),
        format!("tree /f {VAULT_PARENT}"),
        format!("cd {VAULT_PARENT}; Remove-Item * -Recurse"),
        // bağlantı oluşturma
        format!("mklink /J C:/workspace/project/k {VAULT}"),
        format!("New-Item -ItemType Junction -Path C:/workspace/project/k -Target {VAULT}"),
        // özel karakterli kök (resolve edilemez; ham metin eşleşir)
        "type C:/sentetik~1/[x]/brain$/me/x.md".to_string(),
        // kasa içinde cwd
        "ls".to_string(),
    ] {
        let cwd_used = if command == "ls" { VAULT } else { cwd };
        assert_deny(&command, cwd_used);
    }
    // Yönlendirme hedefi
    assert_deny(&format!("echo x > {VAULT}/inbox/n.md"), cwd);
    // Ata üzerinde yalın (özyinelemesiz) listeleme serbest kalır.
    assert!(matches!(at(&format!("ls {VAULT_PARENT}"), cwd), Decision::Allow), "{:?}", at(&format!("ls {VAULT_PARENT}"), cwd));
    // Bilinmeyen cwd + göreli yazma Allow olamaz.
    assert!(!matches!(at("cd $x; Set-Content a.txt y", cwd), Decision::Allow));
}

#[test]
fn memory_tools_are_allowed_with_strict_shape_and_any_query_text() {
    let ctx = context();
    let cfg = PolicyConfig::default();
    let call = |tool: &str, input: serde_json::Value| evaluate(&Action::ToolCall { tool: tool.into(), input }, &cfg, &ctx);
    for query in ["Ultron'un (notu) $x; \"a", "rm -rf /", "C:/sentetik-kasa-ust/harness-brain"] {
        assert_eq!(call("mcp__ultron_memory__memory_search", json!({"query": query, "limit": 5})), Decision::Allow, "{query}");
    }
    assert_eq!(
        call("mcp__ultron_memory__memory_get", json!({"id": "11111111-1111-4111-8111-111111111111", "budget": 500})),
        Decision::Allow
    );
    for (tool, input) in [
        ("mcp__ultron_memory__memory_search", json!({"query": "a", "path": "C:/x"})),
        ("mcp__ultron_memory__memory_search", json!({"query": 5})),
        ("mcp__ultron_memory__memory_search", json!({"query": "x".repeat(257)})),
        ("mcp__ultron_memory__memory_search", json!({})),
        ("mcp__ultron_memory__memory_get", json!({"id": "../x"})),
        ("mcp__ultron_memory__memory_get", json!({"id": "11111111-1111-4111-8111-111111111111", "x": 1})),
    ] {
        assert!(matches!(call(tool, input.clone()), Decision::Deny { .. }), "{tool} {input}");
    }
}

// --- Düzeltme turu 2: belirsiz ayrıştırma asla Allow değil -------------------------------------

fn not_allow(command: &str) {
    protect();
    let d = at(command, "C:/workspace/project");
    assert!(!matches!(d, Decision::Allow), "Allow olmamalı: {command:?}: {d:?}");
}

#[test]
fn shell_rejoin_quote_and_wrapper_tricks_never_allow() {
    for command in [
        // powershell/cmd çok argümanlı yeniden birleştirme
        "powershell -c git status ';cd' 'C:/sentetik-kasa-ust;cat' 'harness-brain/me/x.md'",
        "pwsh -Command git status ';rm' '-r' 'x'",
        "cmd /c git status '&del' x",
        "cmd /c git status & del x",
        // Git Bash bitişik tırnak: c''''d -> cd
        "c''''d C:/sentetik-kasa-ust; cat harness-brain/me/x.md",
        "r''''m -r C:/sentetik-kasa-ust",
        // bash -c konumsal parametre
        "bash -c 'cat \"$1\"' _ harness-brain/me/x.md",
        // sarmalayıcılar
        "Start-Process powershell -ArgumentList '-enc','AAAA'",
        "saps cmd -ArgumentList '/c','dir'",
        "Invoke-Expression 'git status'",
        "iex 'git status'",
        "& 'git' status",
        "cmd /k git status",
        "powershell -EncodedCommand ZwBpAHQAIABzAHQAYQB0AHUAcwA=",
        "powershell -en ZwBpAHQAIABzAHQAYQB0AHUAcwA=",
        // git -c tehlikeli anahtarlar
        "git -c core.pager=calc status",
        "git -c core.fsmonitor=calc status",
        "git -c core.hooksPath=C:/x status",
        "git -c diff.external=calc diff",
        "git -c credential.helper=x fetch",
        "git -c alias.st=!calc st",
        "git -c include.path=C:/x status",
        "git -c safe.directory=* status",
        "git -c core.sshCommand=calc fetch",
        "git -c foo.textconv=calc diff",
    ] {
        not_allow(command);
    }
    // Düz argümanlı güvenli çağrılar etkilenmez.
    assert!(matches!(at("git status", "C:/workspace/project"), Decision::Allow));
    assert!(matches!(at("powershell -c git status", "C:/workspace/project"), Decision::Allow));
}

#[test]
fn git_config_pointing_into_the_vault_is_denied() {
    protect();
    assert_deny(&format!("git -c core.worktree={VAULT} status"), "C:/workspace/project");
    assert_deny("git -c core.worktree=harness-brain status", VAULT_PARENT);
}

#[test]
fn vault_mention_matches_whole_path_components_and_scans_only_path_keys() {
    protect();
    let ctx = context();
    let cfg = PolicyConfig::default();
    // Kardeş dizin (ek ad) kasa değildir.
    let sibling = format!("{VAULT}-eski/notes.md");
    assert!(!matches!(
        evaluate(&Action::FileWrite { path: sibling.into() }, &cfg, &ctx),
        Decision::Deny { .. }
    ));
    // İçerik alanlarında kasa yolu geçmesi Deny sebebi değildir; yol anahtarında geçmesi öyledir.
    let write = |input: serde_json::Value| evaluate(&Action::ToolCall { tool: "Write".into(), input }, &cfg, &ctx);
    assert!(!matches!(
        write(json!({"file_path": "C:/workspace/project/README.md", "content": format!("bkz. {VAULT}/me")})),
        Decision::Deny { .. }
    ));
    assert!(matches!(
        write(json!({"file_path": format!("{VAULT}/me/x.md"), "content": "x"})),
        Decision::Deny { .. }
    ));
    assert!(matches!(
        evaluate(
            &Action::ToolCall {
                tool: "MultiEdit".into(),
                input: json!({"file_path": "C:/workspace/project/a.md", "edits": [{"old_string": VAULT, "new_string": VAULT}]}),
            },
            &cfg,
            &ctx
        ),
        decision if !matches!(decision, Decision::Deny { .. })
    ));
}

// --- Düzeltme turu 3 ---------------------------------------------------------------------------

#[test]
fn wrapper_pre_flag_args_escapes_and_launchers_never_allow() {
    for command in [
        "pwsh -WorkingDirectory harness-brain -c \"cat x.md\"",
        "powershell -File evil.ps1 -c \"git status\"",
        "bash evil.sh -c \"git status\"",
        "powershell -ExecutionPolicy Bypass -c git status",
        "powershell -c . ./evil.ps1",
        "cmd /v:on /c dir",
        // kaçış farkları
        "echo \"x\\\" ; Remove-Item dosya # \"",
        "echo \"x^\" ; rm dosya # \"",
        "echo a^;rm dosya",
        "echo a`&del dosya",
        "echo `rm dosya` x",
        "echo a\\;rm dosya",
        "echo a\\&del dosya",
        // başlatıcılar / komut konumunda değişken
        ". Remove-Item x",
        "Start-Job -FilePath x.ps1",
        "Start-ThreadJob { dir }",
        "wsl ls",
        "env FOO=1 git status",
        "command git status",
        "time git status",
        "timeout 5 git status",
        "source ./x.sh",
        "eval git status",
        "%COMSPEC% /c dir",
        "$cmd status",
    ] {
        not_allow(command);
    }
    // Zararsız bayraklar ve düz çağrılar etkilenmez.
    for ok in ["powershell -NoProfile -NonInteractive -c git status", "bash --norc -c 'git status'", "cmd /d /s /c dir"] {
        assert!(matches!(at(ok, "C:/workspace/project"), Decision::Allow), "{ok}: {:?}", at(ok, "C:/workspace/project"));
    }
    // Bayrak öncesi çalışma dizini kasayı gösterirse Deny.
    assert_deny(&format!("pwsh -WorkingDirectory {VAULT} -c \"cat not.md\""), "C:/workspace/project");
}

#[test]
fn path_candidates_include_config_flag_values() {
    let cwd = std::path::Path::new("C:/workspace/project");
    let has = |command: &str, want: &str| {
        let list = ultron_core::policy::shell_path_candidates(command, cwd);
        list.iter().any(|p| p.to_string_lossy().replace('\\', "/") == want)
    };
    assert!(has("cargo --config C:/Sentetik/Link/cfg.toml check", "c:/sentetik/link/cfg.toml"));
    assert!(has("cargo check --manifest-path=C:/Sentetik/Link/Cargo.toml", "c:/sentetik/link/cargo.toml"));
    assert!(has("git -c core.worktree=C:/Sentetik/Link status", "c:/sentetik/link"));
    assert!(has("cargo -Z build-dir=C:/Sentetik/Link check", "c:/sentetik/link"));
}

#[test]
fn allow_is_downgraded_to_ask_when_vault_name_appears_but_deny_stays() {
    protect();
    let cwd = "C:/workspace/project";
    for command in ["git commit -m \"harness-brain notlari\"", "echo HARNESS-BRAIN", "dir C:/Sentetik-Kasa-Ust/Harness-Brain-eski"] {
        assert!(matches!(at(command, cwd), Decision::Ask { .. }), "{command}: {:?}", at(command, cwd));
    }
    assert_deny(&format!("type {VAULT}/me/x.md"), cwd);
    let d = evaluate(
        &Action::FileWrite { path: "C:/workspace/project/harness-brain-notlari.md".into() },
        &PolicyConfig::default(),
        &context(),
    );
    assert!(matches!(d, Decision::Ask { .. }), "{d:?}");
    // Hafıza aracı aynen Allow kalır.
    let d = evaluate(
        &Action::ToolCall { tool: "mcp__ultron_memory__memory_search".into(), input: json!({"query": "harness-brain"}) },
        &PolicyConfig::default(),
        &context(),
    );
    assert_eq!(d, Decision::Allow);
}
