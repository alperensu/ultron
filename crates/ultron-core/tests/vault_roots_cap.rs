//! Kasa kök kaydının üst sınırı (ayrı süreç: küresel kayıt diğer testlerle paylaşılmaz).

use std::path::{Path, PathBuf};

use ultron_core::policy::{
    Action, Decision, PolicyConfig, PolicyContext, evaluate, protect_vault_root, reset_vault_roots_for_tests,
};

fn write(path: &str) -> Decision {
    let ctx = PolicyContext { project_root: None, workspace_root: PathBuf::from("C:/workspace") };
    evaluate(&Action::FileWrite { path: path.into() }, &PolicyConfig::default(), &ctx)
}

#[test]
fn registry_is_bounded_and_resettable() {
    reset_vault_roots_for_tests();
    for n in 0..70 {
        protect_vault_root(Path::new(&format!("C:/sentetik-kok-{n}/brain")));
    }
    // En eski kökler düşer, en yeniler korunur; sınır 64.
    assert!(!matches!(write("C:/sentetik-kok-0/brain/a.md"), Decision::Deny { .. }));
    assert!(matches!(write("C:/sentetik-kok-69/brain/a.md"), Decision::Deny { .. }));
    assert!(matches!(write("C:/sentetik-kok-6/brain/a.md"), Decision::Deny { .. }));
    reset_vault_roots_for_tests();
    assert!(!matches!(write("C:/sentetik-kok-69/brain/a.md"), Decision::Deny { .. }));
}
