/// I comandi dell'app. Elencarli qui li mette sotto il controllo delle "capability":
/// solo la finestra principale, con il permesso giusto, può chiamarli.
const COMMANDS: &[&str] = &[
    "session_claim",
    "app_info",
    "doc_get",
    "doc_put",
    "catalog_list",
    "catalog_detail",
    "catalog_icon",
    "installed_list",
    "skill_install",
    "skill_uninstall",
    "skill_export",
    "skill_import",
    "skill_call",
    "open_external",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("build di Tauri fallita");
}
