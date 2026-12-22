//! I comandi che l'interfaccia può chiamare. Tutti, tranne `session_claim`,
//! chiedono la chiave di sessione (vedi `session.rs`).

use crate::files;
use crate::state::{AppState, CatalogView, Repo};
use personal_core::backup::{self, Backup, MAX_BACKUP_BYTES};
use personal_core::catalog;
use personal_core::country::effective_country;
use personal_core::manifest::{is_valid_id, Manifest};
use personal_core::registry::{IndexEntry, Registry, Signing};
use personal_core::net::NetRequest;
use personal_core::settings;
use personal_core::update::{self, UpdatePlan};
use personal_core::app_update;
use personal_core::store::{is_reserved_collection, skill_ns, wall_ms, Doc, ImportMode, ImportOutcome, Store, NS_APP, NS_LOCAL, DEVICE_SETTINGS, SETTINGS_COLLECTION, SETTINGS_DOC, SETTINGS_OPTIONS_DOC};
use personal_core::{error::NetCode, Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

pub fn platform() -> &'static str {
    std::env::consts::OS
}

/// Avvisa l'interfaccia che un documento è cambiato. La sincronizzazione tra
/// dispositivi userà lo stesso evento per i cambiamenti in arrivo. Gli avvisi partono
/// raggruppati per raccolta (`notices.rs`): una skill che scrive in un ciclo non ne manda
/// uno per scrittura.
fn notify(app: &AppHandle, ns: &str, collection: &str, id: &str) {
    app.state::<crate::notices::Notices>().changed(ns, collection, Some(id));
}

/// Avvisa l'interfaccia che in una raccolta sono cambiati più documenti insieme (dopo
/// un'importazione, e in futuro dopo una pagina della sincronizzazione): un solo evento,
/// senza id. Uno per documento, con decine di migliaia di documenti, rallenta l'app e su
/// Android la fa chiudere dal sistema (il webview non regge tanti messaggi in coda).
/// Un evento dice solo *dove* qualcosa è cambiato, mai che cosa: sui webview Android vecchi
/// una skill potrebbe ascoltarli.
fn notify_collection(app: &AppHandle, ns: &str, collection: &str) {
    app.state::<crate::notices::Notices>().changed(ns, collection, None);
}

/// Le raccolte toccate da un'importazione, ognuna una volta sola.
fn changed_collections(written: &[(String, String)]) -> std::collections::BTreeSet<&str> {
    written.iter().map(|(collection, _)| collection.as_str()).collect()
}

fn now_iso() -> String {
    // Secondi dall'epoca: l'interfaccia li formatta nella lingua dell'utente.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    secs.to_string()
}

#[tauri::command]
pub fn session_claim(state: State<'_, AppState>) -> Result<String> {
    state.session.claim()
}

#[tauri::command]
pub async fn app_info(app: AppHandle, state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    let skill_base = if cfg!(any(windows, target_os = "android")) {
        "http://skill.localhost/"
    } else {
        "skill://localhost/"
    };
    Ok(json!({
        "platform": platform(),
        "version": env!("CARGO_PKG_VERSION"),
        "deviceId": state.store.device_id(),
        "deviceCountry": state.device_country,
        "skillBase": skill_base,
        // Whether skill:// serves only the open skill (`skill_open`): Linux and Android.
        "openSkillOnly": OPEN_SKILL_ONLY,
        // Whether the files of the installed skills can be checked here (`skill_verify`).
        "fileCheck": FILE_CHECK,
        // Whether a setting with "scope": "device" stays on this device (Linux and Android).
        "deviceSettings": DEVICE_SETTINGS_HOLD,
        // Whether the settings page of a skill shows its `settingsPages` and «Novità», for
        // every skill (Linux and Android); elsewhere everything on one page, as before 0.1.6.
        "settingsPages": SETTINGS_PAGES_HOLD,
        // Whether a skill can open a site inside the app here (`site.rs`).
        "site": crate::site::available(&app).await,
        // Whether the app looks for its own updates here, and whether this version is a trial
        // one (`0.y.z`), which may be told about pre-releases too (`app_update.rs`).
        "appUpdates": APP_UPDATES,
        "trial": app_update::is_trial(env!("CARGO_PKG_VERSION")),
        "registryLocked": AppState::env_registries().is_some(),
        // Finché la sincronizzazione non è provata su un telefono vero: pagine solo nella build
        // di sviluppo, e funzionanti solo su Linux (altrove dicono «Non ancora disponibile»).
        "syncPages": cfg!(debug_assertions),
        "sync": cfg!(all(target_os = "linux", debug_assertions)),
    }))
}

/// Raccolte dell'app che l'interfaccia può leggere e scrivere liberamente.
/// `installed` (in `local`) no: cambia solo installando o disinstallando.
fn app_scope(scope: &str, collection: &str) -> Result<&'static str> {
    match (scope, collection) {
        ("app", "settings" | "profile") => Ok(NS_APP),
        ("local", "ui") => Ok(NS_LOCAL),
        _ => Err(Error::Permission("raccolta non accessibile".into())),
    }
}

#[tauri::command]
pub fn doc_get(state: State<'_, AppState>, token: String, scope: String, collection: String, id: String) -> Result<Option<Value>> {
    state.session.check(&token)?;
    let ns = app_scope(&scope, &collection)?;
    Ok(state.store.get(ns, &collection, &id)?.map(|d| d.data))
}

#[tauri::command]
pub fn doc_put(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    scope: String,
    collection: String,
    id: String,
    data: Value,
) -> Result<()> {
    state.session.check(&token)?;
    let ns = app_scope(&scope, &collection)?;
    state.store.put(ns, &collection, &id, &data)?;
    notify(&app, ns, &collection, &id);
    Ok(())
}

/// Chi ha creato la skill: lo dichiara lei, altrimenti vale chi cura il catalogo.
fn creator(entry: &IndexEntry, index_maintainer: Option<&str>, registry: &Registry) -> Option<String> {
    entry
        .manifest
        .author
        .clone()
        .or_else(|| index_maintainer.map(String::from))
        .or_else(|| registry.source().owner().map(String::from))
}

fn source_json(registry: &Registry) -> Value {
    json!({ "label": registry.source().label(), "home": registry.source().home_url() })
}

/// Legge tutti i repository scelti e li unisce in un solo catalogo.
/// Restituisce anche lo stato di ciascun repository: uno irraggiungibile non nasconde gli altri.
async fn load_catalog(state: &AppState) -> Result<(Arc<CatalogView>, Vec<Value>, bool)> {
    let repos = state.repos()?;
    if repos.is_empty() {
        return Err(Error::invalid("Nessun repository di skill configurato: aggiungine uno nelle Impostazioni"));
    }
    let mut pending = Vec::new();
    for repo in repos {
        match repo {
            Repo::Ready(r) => {
                let (task, store) = (r.clone(), state.store.clone());
                pending.push((Some(r), None, Some(tauri::async_runtime::spawn(async move { task.index(&store).await }))));
            }
            Repo::Invalid { setting, error } => pending.push((None, Some((setting, error)), None)),
        }
    }

    let mut ready: Vec<Arc<Registry>> = Vec::new();
    let mut signings = Vec::new();
    let mut indices = Vec::new();
    let mut sources = Vec::new();
    let mut maintainers = Vec::new();
    let mut changed = false;
    for (registry, invalid, handle) in pending {
        if let Some((setting, error)) = invalid {
            sources.push(json!({ "label": setting, "home": null, "ok": false, "error": error, "count": 0 }));
            continue;
        }
        let (registry, handle) = (registry.unwrap(), handle.unwrap());
        let fetched = handle.await.map_err(|e| Error::Network(e.to_string())).and_then(|r| r);
        let mut status = source_json(&registry);
        if personal_core::signing::SIGNED_CATALOGS {
            let identity = registry.identity();
            status["pinned"] = json!(personal_core::signing::is_pinned(&state.store, &identity).unwrap_or(false));
            // The default catalog, in any spelling: its notices name it so and never offer trust.
            status["isDefault"] = json!(personal_core::signing::is_default(&identity));
        }
        match fetched {
            Ok(f) => {
                changed |= f.changed;
                status["ok"] = json!(true);
                signing_status(&mut status, &f.signing);
                signings.push(f.signing);
                status["name"] = json!(f.index.name);
                status["count"] = json!(f.index.skills.len());
                maintainers.push(f.index.maintainer.clone());
                indices.push((registry.source().label(), f.index));
                ready.push(registry);
            }
            Err(e) => {
                status["ok"] = json!(false);
                status["error"] = json!(e.to_string());
                status["count"] = json!(0);
                if let Error::CatalogBlocked { refusal, .. } = &e {
                    status["signing"] = json!("blocked");
                    status["blocked"] = blocked_json(refusal);
                }
            }
        }
        sources.push(status);
    }

    // Solo le provenienze scritte qui legano una skill al suo repository; quelle arrivate da
    // un altro dispositivo non scelgono il repository né chiedono conferme: si mostrano.
    let (origins, suggested) = state.store.origins()?;
    let merged = catalog::merge(&indices, &origins);
    let labels: Vec<String> = indices.iter().map(|(l, _)| l.clone()).collect();

    let mut slot = state.view.lock().unwrap();
    changed |= slot.as_ref().is_none_or(|v| v.labels != labels);
    let view = Arc::new(CatalogView { repos: ready, signing: signings, merged, labels, maintainers, suggested });
    *slot = Some(view.clone());
    Ok((view, sources, changed))
}

/// The signature state of a catalog that was read, for `catalog_list` (`sources[i]`). Nothing
/// where signed catalogs are not checked (Windows): the interface shows no mark.
fn signing_status(status: &mut Value, signing: &Signing) {
    match signing {
        Signing::Signed { .. } => status["signing"] = json!("signed"),
        Signing::Unsigned => status["signing"] = json!("unsigned"),
        Signing::Pending { key } => {
            status["signing"] = json!("pending");
            status["offered"] = json!(key);
        }
        Signing::Unchecked => {}
    }
}

/// Why a catalog is blocked, as `catalog_list` sends it: `{ reason, known?, offered?, canTrust }`.
fn blocked_json(refusal: &personal_core::signing::Refusal) -> Value {
    let mut out = serde_json::to_value(refusal).unwrap_or_else(|_| json!({}));
    if let Some(map) = out.as_object_mut() {
        // Already in `sources[i].pinned`.
        map.remove("pinned");
        map.entry("canTrust").or_insert(json!(false));
    }
    out
}

/// The fingerprint of a catalog entry as the card shows it (`signing::entry_fingerprint`).
fn fingerprint(view: &CatalogView, skill: &personal_core::catalog::CatalogEntry) -> String {
    let registry = &view.repos[skill.source];
    personal_core::signing::entry_fingerprint(&registry.identity(), view.signing[skill.source].key(), &skill.entry.text_sha256)
}

/// Installs only the entry the card showed: if the catalog changed in the meantime, the user
/// agreed to something else. `given` is the card's fingerprint;
/// required except for «Reinstalla», which checks the files against the installed list.
fn check_fingerprint(view: &CatalogView, skill: &personal_core::catalog::CatalogEntry, given: Option<&str>, reinstall: bool) -> Result<()> {
    if !personal_core::signing::SIGNED_CATALOGS {
        return Ok(());
    }
    match given {
        Some(given) if given == fingerprint(view, skill) => Ok(()),
        None if reinstall => Ok(()),
        _ => Err(Error::CatalogChanged(
            "Il catalogo è cambiato mentre guardavi questa scheda: controlla di nuovo che cosa chiede la skill, poi tocca «Scarica».".into(),
        )),
    }
}

/// The catalog already read, or read now (`fresh`, or nothing read yet).
async fn catalog_view(state: &AppState, fresh: bool) -> Result<Arc<CatalogView>> {
    let cached = if fresh { None } else { state.view.lock().unwrap().clone() };
    match cached {
        Some(v) => Ok(v),
        None => Ok(load_catalog(state).await?.0),
    }
}

/// La skill nel catalogo già caricato (o caricandolo ora).
async fn find_in_catalog(state: &AppState, id: &str, fresh: bool) -> Result<(Arc<CatalogView>, usize)> {
    let view = catalog_view(state, fresh).await?;
    let pos = view
        .merged
        .skills
        .iter()
        .position(|s| s.entry.manifest.id == id)
        .ok_or_else(|| Error::NotFound(format!("la skill «{id}» non è più nel catalogo")))?;
    Ok((view, pos))
}

#[tauri::command]
pub async fn catalog_list(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    let (view, sources, changed) = load_catalog(&state).await?;
    let skills: Vec<Value> = view
        .merged
        .skills
        .iter()
        .map(|s| {
            let registry = &view.repos[s.source];
            let mut v = serde_json::to_value(&s.entry.manifest).unwrap_or(Value::Null);
            v["supported"] = json!(s.entry.manifest.supports(platform()));
            v["size"] = json!(s.entry.files.iter().map(|f| f.size).sum::<u64>());
            v["source"] = source_json(registry);
            v["creator"] = json!(creator(&s.entry, view.maintainers[s.source].as_deref(), registry));
            v["originChanged"] = json!(s.origin_changed);
            v["updatePlan"] = json!(update_plan(&state, s, registry, &view.signing[s.source]));
            if personal_core::signing::SIGNED_CATALOGS {
                v["signed"] = json!(matches!(view.signing[s.source], Signing::Signed { .. }));
            }
            v["fingerprint"] = json!(fingerprint(&view, s));
            // The app version this skill asks for, when this app is older (`minAppVersion`):
            // then it is neither installed nor updated here, and the card says so.
            v["needsApp"] = json!(update::needs_newer_app(&s.entry.manifest, env!("CARGO_PKG_VERSION")));
            // Whether installing this version wipes the skill's data here (`resetDataBelow`):
            // the card asks first. `skill_install` checks again on what it installs.
            v["resetsData"] = json!(resets_data(&state, &s.entry.manifest));
            // Whether «Reinstalla» would be accepted for it (`may_reinstall`): the interface
            // offers the button only then. `skill_install` checks again on what it installs.
            v["reinstall"] = json!(FILE_CHECK && may_reinstall(&state, s, registry));
            v["originElsewhere"] = json!(view.suggested.get(&s.entry.manifest.id).filter(|o| **o != registry.source().label()));
            v
        })
        .collect();
    Ok(json!({ "skills": skills, "notes": view.merged.notes, "sources": sources, "changed": changed }))
}

#[tauri::command]
pub async fn catalog_detail(state: State<'_, AppState>, token: String, id: String) -> Result<Value> {
    state.session.check(&token)?;
    let (view, pos) = find_in_catalog(&state, &id, false).await?;
    let skill = &view.merged.skills[pos];
    let registry = &view.repos[skill.source];
    // Not the README of the verified index: not shown, and the card says so.
    let readme = registry.readme(&skill.entry).await?;
    let unverified = readme.is_none();
    Ok(json!({ "readme": readme.unwrap_or_default(), "readmeUnverified": unverified, "baseUrl": registry.base_url(&id) }))
}

#[tauri::command]
pub async fn catalog_icon(state: State<'_, AppState>, token: String, id: String) -> Result<Option<String>> {
    state.session.check(&token)?;
    let Ok((view, pos)) = find_in_catalog(&state, &id, false).await else { return Ok(None) };
    let skill = &view.merged.skills[pos];
    // Un'icona mancante o rotta non deve bloccare il catalogo.
    Ok(view.repos[skill.source].icon_data_uri(&skill.entry).await.unwrap_or(None))
}

/// Trusts the new key of a catalog, by the user's choice in the Settings: only the key the last
/// read of that catalog offered (a key to confirm, or another key the Settings may offer), never
/// for the default catalog (`Registry::trust_offered`, `signing::trust`).
#[tauri::command]
pub fn catalog_trust_key(state: State<'_, AppState>, token: String, label: String, public_key: String) -> Result<()> {
    state.session.check(&token)?;
    trust_key(&state, &label, &public_key)
}

fn trust_key(state: &AppState, label: &str, public_key: &str) -> Result<()> {
    if !personal_core::signing::SIGNED_CATALOGS {
        return Err(Error::invalid("Su questo sistema i cataloghi firmati non si controllano ancora"));
    }
    let registry = state
        .repos()?
        .into_iter()
        .find_map(|r| match r {
            Repo::Ready(r) if r.source().label() == label => Some(r),
            _ => None,
        })
        .ok_or_else(|| Error::NotFound(format!("il catalogo «{label}» non è più tra quelli scelti")))?;
    registry.trust_offered(&state.store, public_key)
}

fn installed_record(state: &AppState, mut data: Value) -> Value {
    let id = data["id"].as_str().unwrap_or_default().to_string();
    let version = data["version"].as_str().unwrap_or_default().to_string();
    data["present"] = json!(state.installer.is_present(&id, &version));
    // The page reads the approved manifest from here: without what an older version accepted
    // and this one refuses (ADR 0014), and with what was taken away, for the notice when the
    // skill opens: `droppedHosts` the `*.` patterns, `droppedLocal` the local names.
    let dropped = Manifest::drop_refused_json(&mut data["manifest"]);
    if !dropped.wildcards.is_empty() {
        data["droppedHosts"] = json!(dropped.wildcards);
    }
    if !dropped.local.is_empty() {
        data["droppedLocal"] = json!(dropped.local);
    }
    data
}

#[tauri::command]
pub fn installed_list(state: State<'_, AppState>, token: String) -> Result<Vec<Value>> {
    state.session.check(&token)?;
    let docs = state.store.list(NS_LOCAL, "installed", None, None)?;
    Ok(docs.into_iter().map(|d| installed_record(&state, d.data)).collect())
}

#[tauri::command]
pub async fn skill_install(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    id: String,
    allow_origin_change: bool,
    without_asking: bool,
    reinstall: Option<bool>,
    allow_reset: Option<String>,
    fingerprint: Option<String>,
) -> Result<Value> {
    state.session.check(&token)?;
    // Sempre dal catalogo aggiornato: si installa la versione che l'utente sta vedendo.
    let (view, pos) = find_in_catalog(&state, &id, true).await?;
    let skill = &view.merged.skills[pos];
    check_fingerprint(&view, skill, fingerprint.as_deref(), reinstall.unwrap_or(false))?;
    let registry = view.repos[skill.source].clone();
    let entry = skill.entry.clone();
    if !entry.manifest.supports(platform()) {
        return Err(Error::invalid("Questa skill non è disponibile su questo dispositivo"));
    }
    if let Some(needed) = update::needs_newer_app(&entry.manifest, env!("CARGO_PKG_VERSION")) {
        return Err(Error::Invalid(format!("Serve Personal {needed}: aggiorna l'app")));
    }
    // The card skipped the permission question because it judged this update automatic:
    // only if the version installed now, read again, is still one the backend judges so.
    if without_asking && update_plan(&state, skill, &registry, &view.signing[skill.source]) != UpdatePlan::Auto {
        return Err(Error::Permission("La versione nel catalogo è cambiata: riapri la scheda per vedere che cosa chiede".into()));
    }
    // I dati di una skill sono legati al suo id: se arriva da un altro repository
    // rispetto a quello che li ha creati, serve il consenso esplicito dell'utente.
    if let Some(previous) = &skill.origin_changed {
        if !allow_origin_change {
            return Err(Error::Permission(format!(
                "«{id}» era arrivata da {previous}: serve una conferma per installarla da {}",
                registry.source().label()
            )));
        }
    }

    let progress_app = app.clone();
    let progress_id = id.clone();
    let progress = move |done, total| {
        let _ = progress_app.emit("install-progress", json!({ "id": progress_id, "done": done, "total": total }));
    };
    let _one_at_a_time = state.install_lock.lock().await;
    // «Reinstalla» showed no permissions: only the installed version again, from the same
    // repository, with nothing more it may do and the same files (`may_reinstall`), and never
    // while it is open.
    let reinstall = reinstall.unwrap_or(false);
    let open = || Error::Permission("Chiudi la skill prima di reinstallarla".into());
    if reinstall {
        if !may_reinstall(&state, skill, &registry) {
            return Err(Error::Permission(
                "Nel catalogo questa skill non è più quella installata: aprila nel catalogo; se lì non si aggiorna, disinstallala tenendo i dati e installala di nuovo".into(),
            ));
        }
        // Open now: nothing to download; `while_closed` below holds for the swap itself.
        if state.open_skill.is_open(&id) {
            return Err(open());
        }
    }
    // An install that wipes the skill's data (`resetDataBelow`): only with the user's yes to
    // this very version (`allow_reset`), judged here again on the version being installed,
    // and never while the skill is open.
    let from = data_version(&state, &id);
    let resets = from.as_deref().is_some_and(|v| update::resets_data(v, &entry.manifest));
    let closed = || Error::Permission("Chiudi la skill prima di aggiornarla".into());
    if resets {
        if !OPEN_SKILL_ONLY {
            return Err(Error::invalid("Questa versione azzera i dati della skill: su questo sistema non si può ancora installare"));
        }
        // The yes is for the version the user read in the confirmation, not for whichever
        // one the catalog has now.
        if allow_reset.as_deref() != Some(entry.manifest.version.as_str()) {
            return Err(Error::Permission(format!("{} {} azzera i suoi dati: serve una conferma", entry.manifest.name, entry.manifest.version)));
        }
        if state.open_skill.is_open(&id) {
            return Err(closed());
        }
    }
    let icon = icon_alongside(&registry, &entry);
    let prepared = state.installer.prepare(&registry, &entry, progress).await?;
    if resets {
        swap_and_reset(&state, &id, &entry.manifest.version, prepared)?;
        // For the synchronization this is «Elimina anche i dati» followed by an install
        // (`record_install`): its state for the skill starts again, as after those two.
        #[cfg(all(target_os = "linux", debug_assertions))]
        {
            crate::sync::uninstalled(&id);
            if let Err(e) = crate::sync::data_deleted(&id) {
                eprintln!("[sync] {id}: after the reset: {e}");
            }
        }
    } else if reinstall {
        state.open_skill.while_closed(&id, || state.installer.commit(prepared)).ok_or_else(open)??;
    } else {
        state.installer.commit(prepared)?;
    }
    let record = record_install(&app, &state, &view, skill, icon.await.unwrap_or(None), false)?;
    if resets {
        log_installed(&state, &registry, &entry, from.unwrap_or_default(), true);
    }
    Ok(record)
}

/// Puts in place the files of a version that wipes the skill's data, and wipes them, as one
/// step while the skill is closed: it cannot open in between. The mark first, so a reset cut
/// short after the swap is finished before the skill opens again (`update::finish_reset`,
/// `finish_pending_reset`). If the files are not swapped the mark goes and the data stay; if
/// they are and the wipe fails, the mark stays for the next opening.
fn swap_and_reset(state: &AppState, id: &str, version: &str, prepared: personal_core::installer::Prepared) -> Result<()> {
    update::mark_reset(&state.store, id, version)?;
    let mut swapped = false;
    let done = state.open_skill.while_closed(id, || {
        state.installer.commit(prepared)?;
        swapped = true;
        // The lock of an import and of an uninstall: neither must cross the wipe. The data go
        // whatever became of the mark: the skill cannot have opened since the swap.
        let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        state.store.drop_skill_data(id)?;
        state.store.delete(NS_LOCAL, update::PENDING_RESET, id).map(|_| ())
    });
    match done {
        Some(Ok(())) => Ok(()),
        Some(Err(e)) if swapped => Err(e),
        failed => {
            update::finish_reset(&state.store, id, None)?;
            Err(failed.and_then(|r| r.err()).unwrap_or_else(|| Error::Permission("Chiudi la skill prima di aggiornarla".into())))
        }
    }
}

/// The version that wrote the data this device holds for the skill `id`: the installed one,
/// or, for a skill uninstalled keeping its data, the one saved then (`update::KEPT_DATA`).
fn data_version(state: &AppState, id: &str) -> Option<String> {
    match state.store.get(NS_LOCAL, "installed", id) {
        Ok(Some(record)) => state.installer.manifest(id).ok().map(|m| m.version).or_else(|| record.data["version"].as_str().map(String::from)),
        _ => update::kept_data_version(&state.store, id).ok().flatten(),
    }
}

/// Whether installing `candidate` wipes the data this device holds for it (`resetDataBelow`).
fn resets_data(state: &AppState, candidate: &Manifest) -> bool {
    data_version(state, &candidate.id).is_some_and(|v| update::resets_data(&v, candidate))
}

/// Finishes a reset of `id` cut short (`update::finish_reset`), before the skill shows. While
/// an install is under way, a mark for a version not installed yet is left where it is: it
/// may be the one of that install, about to swap the files.
fn finish_pending_reset(state: &AppState, id: &str) -> Result<()> {
    let Some(mark) = state.store.get(NS_LOCAL, update::PENDING_RESET, id)? else { return Ok(()) };
    let installed = state.installer.manifest(id).ok().map(|m| m.version);
    // Held until the mark is dealt with, so no install starts and writes its own meanwhile.
    let no_install = state.install_lock.try_lock();
    if no_install.is_err() && mark.data["version"].as_str() != installed.as_deref() {
        return Ok(());
    }
    let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
    update::finish_reset(&state.store, id, installed.as_deref()).map(|_| ())
}

/// An update in the skill's log (`update.rs`, `local/aggiornamenti`): what changed, and from
/// where. The update is already in place: a log that cannot be written does not make it fail.
fn log_installed(state: &AppState, registry: &Registry, entry: &IndexEntry, from: String, reset: bool) {
    use personal_core::update::{changes_between, log_update, LoggedUpdate, CHANGES_FILE};
    let id = &entry.manifest.id;
    let to = entry.manifest.version.clone();
    let fingerprint = entry.files.iter().find(|f| f.path == "manifest.json").map(|f| f.sha256.clone()).unwrap_or_default();
    // The skill's own words on what changed, kept with the entry (the file may change later).
    let changes = state.installer.text_file(id, CHANGES_FILE, 256 * 1024).ok().flatten().map(|t| changes_between(&t, &from, &to)).unwrap_or_default();
    let logged = LoggedUpdate { skill: id.clone(), da: from, a: to, data: wall_ms(), repository: personal_core::registry::portable_origin_with(&registry.source().label(), true).unwrap_or_else(|| registry.source().label()), impronta: fingerprint, novita: changes, azzerati: reset };
    if let Err(e) = log_update(&state.store, &logged) {
        eprintln!("[update] {id}: log not written: {e}");
    }
}

/// Whether the catalog's version of an installed skill is the installed one again, file for
/// file (`file_check::may_reinstall`), and not one bound to another repository.
fn may_reinstall(state: &AppState, skill: &personal_core::catalog::CatalogEntry, registry: &Registry) -> bool {
    skill.origin_changed.is_none()
        && personal_core::file_check::may_reinstall(&state.store, &skill.entry, &registry.source().label()).unwrap_or(false)
}

/// The skill's icon, read while its files download.
fn icon_alongside(registry: &Arc<Registry>, entry: &IndexEntry) -> tauri::async_runtime::JoinHandle<Option<String>> {
    let (registry, entry) = (registry.clone(), entry.clone());
    tauri::async_runtime::spawn(async move { registry.icon_data_uri(&entry).await.unwrap_or(None) })
}

/// After the files are in place: the approved manifest and where it came from, in the store.
/// No network here, so the record follows the files at once. `by_itself`: an automatic
/// update, which the next opening of the skill mentions once (`skill_update_notice`); a new
/// record without it (installed by hand) forgets an earlier one.
fn record_install(
    app: &AppHandle,
    state: &AppState,
    view: &CatalogView,
    skill: &personal_core::catalog::CatalogEntry,
    icon: Option<String>,
    by_itself: bool,
) -> Result<Value> {
    let registry = &view.repos[skill.source];
    let entry = &skill.entry;
    let m = &entry.manifest;
    let mut record = json!({
        "id": m.id, "name": m.name, "version": m.version, "description": m.description,
        "kind": m.kind, "icon": icon, "manifest": m, "installedAt": now_iso(),
        "source": source_json(registry),
        "creator": creator(entry, view.maintainers[skill.source].as_deref(), registry),
    });
    if by_itself {
        record["updatedByItself"] = json!(true);
    }
    state.store.put(NS_LOCAL, "installed", &m.id, &record)?;
    // Installed again: the data are this version's from now on.
    state.store.delete(NS_LOCAL, update::KEPT_DATA, &m.id)?;
    state.store.put(NS_APP, "origins", &m.id, &json!({ "source": registry.source().label() }))?;
    notify(app, NS_LOCAL, "installed", &m.id);
    // The skill is already in place: a key left in `local` is ignored when reading, so a
    // cleaning that fails does not make the install fail.
    let moved = {
        let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        settings_moved_out(&state.store, m).unwrap_or_else(|_e| {
            #[cfg(debug_assertions)]
            eprintln!("[settings] {}: device settings not cleaned: {_e}", m.id);
            false
        })
    };
    if moved {
        // An open settings page reads the values again; nothing to send to other devices.
        app.state::<crate::notices::Notices>().changed_on_device(&skill_ns(&m.id), SETTINGS_COLLECTION, Some(SETTINGS_DOC));
    }
    #[cfg(all(target_os = "linux", debug_assertions))]
    crate::sync::installed(&m.id);
    // The files as they are on disk now, for `skill_verify`. The skill is already in place:
    // a list that cannot be written does not make the install fail.
    if FILE_CHECK {
        if let Err(_e) = personal_core::file_check::save(&state.store, &state.installer, &m.id, &m.version) {
            #[cfg(debug_assertions)]
            eprintln!("[files] {}: list not written: {_e}", m.id);
        }
    }
    Ok(installed_record(state, record))
}

/// Checking the files of the installed skills only where it can be tried: Linux and Android.
/// Elsewhere (Windows, untested) no list is written and the check finds nothing to do.
const FILE_CHECK: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// Checks the files of every installed skill against the list made when it was installed
/// (`file_check.rs`): what is changed, extra or missing. It only reads, and never while an
/// install, an update or an uninstall is under way. Nothing comes from the interface but the
/// session key: no id, no path.
#[tauri::command]
pub async fn skill_verify(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    if !FILE_CHECK {
        return Ok(json!([]));
    }
    let _one_at_a_time = state.install_lock.lock().await;
    Ok(json!(personal_core::file_check::verify(&state.store, &state.installer)?))
}

/// Automatic updates only where the backend knows which skill is open (`open_skill.rs`):
/// Linux and Android. Elsewhere (Windows, untested) updates stay by hand.
const OPEN_SKILL_ONLY: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// What to do with the catalog's version of an installed skill (`update.rs`): by itself only
/// from the same repository it was installed from, with nothing more it may do, and, where
/// signed catalogs are checked, only from a catalog with a valid signature.
fn update_plan(state: &AppState, skill: &personal_core::catalog::CatalogEntry, registry: &Registry, signing: &Signing) -> UpdatePlan {
    let id = &skill.entry.manifest.id;
    let Ok(Some(doc)) = state.store.get(NS_LOCAL, "installed", id) else { return UpdatePlan::None };
    let Ok(installed) = state.installer.manifest(id) else { return UpdatePlan::None };
    let origin = doc.data["source"]["label"].as_str();
    match personal_core::update::plan(&installed, origin, &skill.entry.manifest, &registry.source().label()) {
        // Never by itself to a skill bound to another repository.
        UpdatePlan::Auto if skill.origin_changed.is_some() => UpdatePlan::Ask,
        // Unsigned, or a key still to confirm: the user decides every time.
        UpdatePlan::Auto if personal_core::signing::SIGNED_CATALOGS && !matches!(signing, Signing::Signed { .. }) => UpdatePlan::Ask,
        plan => plan,
    }
}

/// Updates the installed skills that may update by themselves (`update.rs`), when the user
/// has not turned it off; reports the others, `[{id, version}]`. `refresh`: read the catalog
/// again (at start), otherwise the one already read (when a skill closes). A skill that is
/// open is not touched: it waits. Every file is checked before the swap; if anything fails,
/// the previous version stays. The skill's data are not touched.
#[tauri::command]
pub async fn skills_update(app: AppHandle, state: State<'_, AppState>, token: String, refresh: bool) -> Result<Value> {
    state.session.check(&token)?;
    let view = catalog_view(&state, refresh).await?;
    let auto = OPEN_SKILL_ONLY && crate::settings::read(&state.store)?.auto_update.unwrap_or(true);
    let _one_at_a_time = state.install_lock.lock().await;
    let mut available = Vec::new();
    for skill in &view.merged.skills {
        let m = &skill.entry.manifest;
        let plan = update_plan(&state, skill, &view.repos[skill.source], &view.signing[skill.source]);
        // A version for a newer app is neither tried nor offered: the catalog card says why.
        if plan == UpdatePlan::None || !m.supports(platform()) || update::needs_newer_app(m, env!("CARGO_PKG_VERSION")).is_some() {
            continue;
        }
        let attempt = (m.id.clone(), m.version.clone());
        if plan == UpdatePlan::Auto && auto && !state.failed_updates.lock().unwrap().contains(&attempt) {
            match update_by_itself(&app, &state, &view, skill).await {
                Ok(true) => continue,
                // Open: it waits for the next check.
                Ok(false) => {}
                // Failed: the previous version stays, and this version is not tried again
                // by itself until the app restarts.
                Err(e) => {
                    eprintln!("[update] {}: {e}", m.id);
                    state.failed_updates.lock().unwrap().insert(attempt);
                }
            }
        }
        available.push(json!({ "id": m.id, "version": m.version }));
    }
    Ok(json!(available))
}

/// One automatic update: files downloaded and checked aside, swapped only if the skill is
/// not open (holding that lock), then recorded. `false` if it was open.
async fn update_by_itself(app: &AppHandle, state: &AppState, view: &CatalogView, skill: &personal_core::catalog::CatalogEntry) -> Result<bool> {
    let id = &skill.entry.manifest.id;
    // Open now: nothing to download; the check below holds for the swap itself.
    if state.open_skill.is_open(id) {
        return Ok(false);
    }
    let registry = &view.repos[skill.source];
    let from = state.installer.manifest(id)?.version;
    let icon = icon_alongside(registry, &skill.entry);
    let prepared = state.installer.prepare(registry, &skill.entry, |_, _| {}).await?;
    let icon = icon.await.unwrap_or(None);
    match state.open_skill.while_closed(id, || state.installer.commit(prepared)) {
        None => return Ok(false),
        Some(result) => result?,
    }
    record_install(app, state, view, skill, icon, true)?;
    log_installed(state, registry, &skill.entry, from, false);
    Ok(true)
}

/// The updates of a skill recorded on this device, newest first (`update.rs`): for its
/// settings page.
#[tauri::command]
pub fn skill_update_log(state: State<'_, AppState>, token: String, id: String) -> Result<Value> {
    state.session.check(&token)?;
    Ok(json!(personal_core::update::update_log(&state.store, &id)?))
}

/// The version a skill was updated to by itself, once: the first opening after the update
/// shows it, then it is gone. Until then Home marks the skill's icon (`updatedByItself` in
/// the record): the change is announced, so the mark goes without a restart.
#[tauri::command]
pub fn skill_update_notice(app: AppHandle, state: State<'_, AppState>, token: String, id: String) -> Result<Option<String>> {
    state.session.check(&token)?;
    let Some(version) = take_update_notice(&state.store, &id)? else { return Ok(None) };
    notify(&app, NS_LOCAL, "installed", &id);
    Ok(Some(version))
}

/// Takes the mark of an automatic update away from the record of `id`, and gives the version.
fn take_update_notice(store: &Store, id: &str) -> Result<Option<String>> {
    let Some(mut doc) = store.get(NS_LOCAL, "installed", id)? else { return Ok(None) };
    let Some(record) = doc.data.as_object_mut() else { return Ok(None) };
    if record.remove("updatedByItself").is_none() {
        return Ok(None);
    }
    store.put(NS_LOCAL, "installed", id, &doc.data)?;
    Ok(doc.data["version"].as_str().map(String::from))
}

/// Notices of the app's own updates only where they can be tried: Linux and Android.
/// Elsewhere (Windows, untested) nothing is asked and nothing is shown.
const APP_UPDATES: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// The release to tell the user about: from the last saved check and the settings, worked out
/// at every reading, so a switch turned off or a newer app leave no old notice behind.
fn update_notice(store: &Store, current: &str) -> Result<Option<app_update::Release>> {
    let settings = crate::settings::read(store)?;
    if !settings.app_updates.unwrap_or(true) {
        return Ok(None);
    }
    let Some((_, found)) = app_update::saved(store)? else { return Ok(None) };
    Ok(app_update::pick(&found, app_update::is_trial(current), settings.app_prereleases.unwrap_or(true), current).cloned())
}

/// Whether to ask now: only when a check is due, and once per run of the app, whether the
/// request then goes well or not (a page that reloads does not ask again).
fn update_turn(asked: &std::sync::atomic::AtomicBool, last: Option<u64>, now: u64) -> bool {
    app_update::is_due(last, now) && !asked.swap(true, std::sync::atomic::Ordering::SeqCst)
}

/// The address to ask now, if any: the check is on, there is an address, a check is due and
/// this run has not asked yet.
fn ask_now(state: &AppState) -> Result<Option<&str>> {
    if !crate::settings::read(&state.store)?.app_updates.unwrap_or(true) {
        return Ok(None);
    }
    let Some(url) = state.updates_url.as_deref() else { return Ok(None) };
    let last = app_update::saved(&state.store)?.map(|(at, _)| at);
    Ok(update_turn(&state.update_asked, last, wall_ms()).then_some(url))
}

/// Looks for a newer version of the app when it is due (at most once a day and once per run:
/// one request to GitHub for the releases of the app's repository), and returns the notice to
/// show, if any: `{ version, notes, download }`. Errors are silent: no notice, and the next
/// start tries again. Nothing comes from the interface but the session key.
#[tauri::command]
pub async fn app_update_check(state: State<'_, AppState>, token: String) -> Result<Option<Value>> {
    state.session.check(&token)?;
    if !APP_UPDATES {
        return Ok(None);
    }
    if let Some(url) = ask_now(&state)? {
        match async { app_update::check(&app_update::client()?, url).await }.await {
            // The time is saved only now: a check that failed is tried again at the next start.
            Ok(found) => app_update::save(&state.store, wall_ms(), &found)?,
            // Why, never what was answered: the status or the kind of error.
            Err(_e) => {
                #[cfg(debug_assertions)]
                eprintln!("[update] app: {_e}");
            }
        }
    }
    Ok(update_notice(&state.store, env!("CARGO_PKG_VERSION"))?.map(|r| {
        let download = if app_update::gives_apk(&r, cfg!(target_os = "android")) { "apk" } else { "page" };
        json!({ "version": r.version, "notes": r.notes, "download": download })
    }))
}

/// «Scarica»: opens in the system browser the download of the version in the notice. The
/// address is built here from constants and the version already checked (`download_url`);
/// none comes from the interface, and it does not go through `open_external`.
#[tauri::command]
pub fn app_update_open(app: AppHandle, state: State<'_, AppState>, token: String) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    state.session.check(&token)?;
    let release = if APP_UPDATES { update_notice(&state.store, env!("CARGO_PKG_VERSION"))? } else { None };
    let Some(url) = release.and_then(|r| app_update::download_url(&r, cfg!(target_os = "android"))) else {
        return Err(Error::invalid("Nessun aggiornamento da scaricare"));
    };
    app.opener().open_url(url, None::<&str>).map_err(|e| Error::Invalid(format!("Impossibile aprire il link: {e}")))
}

/// Toglie la skill dall'elenco di questo dispositivo. Con `delete_data` cancella anche i
/// suoi dati, senza lapidi: spariscono da qui, e a un altro dispositivo non arriva nulla.
fn forget_skill(store: &Store, id: &str, delete_data: bool) -> Result<()> {
    let version = store.get(NS_LOCAL, "installed", id)?.and_then(|d| d.data["version"].as_str().map(String::from));
    if let (false, Some(version)) = (delete_data, &version) {
        // The data stay: with them, the version that wrote them, written before the record
        // goes. Installing the skill again compares it with `resetDataBelow`, as an update
        // would (`data_version`).
        update::keep_data_version(store, id, version)?;
    }
    store.delete(NS_LOCAL, "installed", id)?;
    if delete_data {
        store.drop_skill_data(id)?;
        // Senza più dati, la skill non è più legata a un repository.
        store.delete(NS_APP, "origins", id)?;
        store.delete(NS_LOCAL, update::KEPT_DATA, id)?;
    }
    // Last, and never the reason the rest is not done: without the skill the list is only
    // a leftover, and the next install writes a new one.
    if FILE_CHECK {
        let _ = personal_core::file_check::forget(store, id);
    }
    Ok(())
}

#[tauri::command]
pub async fn skill_uninstall(app: AppHandle, state: State<'_, AppState>, token: String, id: String, delete_data: bool) -> Result<()> {
    state.session.check(&token)?;
    // An install or automatic update in progress finishes first: it would put the skill back.
    let _one_at_a_time = state.install_lock.lock().await;
    state.installer.uninstall(&id)?;
    {
        // Un'importazione in corso finisce prima: altrimenti scriverebbe dati appena eliminati.
        let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        forget_skill(&state.store, &id, delete_data)?;
    }
    finish_uninstall(
        || {
            // Con i dati se ne vanno anche i backup automatici della sincronizzazione.
            #[cfg(all(target_os = "linux", debug_assertions))]
            {
                crate::sync::uninstalled(&id);
                if delete_data {
                    crate::sync::data_deleted(&id)?;
                }
            }
            Ok(())
        },
        || notify(&app, NS_LOCAL, "installed", &id),
    )
}

/// Dopo aver tolto la skill: l'avviso parte sempre, anche se ciò che resta da pulire non
/// riesce (la skill è già tolta, e l'interfaccia non deve mostrarla ancora installata).
fn finish_uninstall(cleanup: impl FnOnce() -> Result<()>, notify: impl FnOnce()) -> Result<()> {
    let r = cleanup();
    notify();
    r
}

/// Come si chiama questo dispositivo in un file di backup, finché l'utente non gli dà un nome.
pub(crate) fn device_label(platform: &str) -> &str {
    match platform {
        "linux" => "PC Linux",
        "windows" => "PC Windows",
        "android" => "Telefono Android",
        other => other,
    }
}

/// Il backup dei dati di una skill installata qui: il nome proposto per il file, il suo
/// contenuto e quanti documenti contiene. Solo `skill:<id>`: mai `app` né `local`.
fn export_backup(store: &Store, skill_id: &str, device: &str, epoch_secs: u64, utc_offset_minutes: i32) -> Result<(String, Vec<u8>, usize)> {
    let record = installed_doc(store, skill_id)?;
    let version = record.data["version"].as_str().unwrap_or_default();
    let origin = record.data["source"]["label"].as_str().and_then(portable_origin);
    let (exported, date) = backup::local_time(epoch_secs, utc_offset_minutes)?;
    let ns = skill_ns(skill_id);
    // Prima di caricarli: una skill può aver scritto molto più di quanto sta in un file.
    backup::check_export_size(store.ns_bytes(&ns)?, MAX_BACKUP_BYTES)?;
    let docs = store.export_ns(&ns)?;
    let count = docs.len();
    let bytes = Backup::new(skill_id, version, origin.as_deref(), &exported, device, docs).to_bytes(MAX_BACKUP_BYTES)?;
    Ok((backup::file_name(skill_id, &date), bytes, count))
}

/// Il documento con cui questo dispositivo ricorda di avere installato una skill.
fn installed_doc(store: &Store, skill_id: &str) -> Result<Doc> {
    store
        .get(NS_LOCAL, "installed", skill_id)?
        .ok_or_else(|| Error::NotFound(format!("la skill «{skill_id}» non è installata")))
}

use personal_core::registry::portable_origin;

/// Esporta i dati di una skill in un file scelto dall'utente nella finestra del sistema.
/// Lo fa solo l'app, dalla sua pagina: non è un metodo di `skill_call`, e il ponte non lo
/// inoltra. `None` se l'utente annulla. `async` perché la finestra blocca finché è aperta.
#[tauri::command]
pub async fn skill_export(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    id: String,
    utc_offset_minutes: i32,
) -> Result<Option<Value>> {
    state.session.check(&token)?;
    approved_manifest(&state, &id)?;
    let epoch_secs = wall_ms() / 1000;
    // Prima il contenuto, poi la finestra: se i dati sono troppi lo si dice subito.
    let (file_name, _, _) = export_backup(&state.store, &id, device_label(platform()), epoch_secs, utc_offset_minutes)?;
    let Some(file) = files::ask_save(&app, &state, "Esporta i dati", &file_name)? else {
        return Ok(None);
    };
    // Mentre la finestra era aperta la skill può aver scritto ancora (su Linux la finestra
    // non blocca l'app): nel file vanno i dati di adesso.
    let (_, bytes, documents) = export_backup(&state.store, &id, device_label(platform()), epoch_secs, utc_offset_minutes)?;
    files::write(&app, &file, &bytes)?;
    // All'interfaccia torna solo il nome del file, per il messaggio; su Android il sistema
    // non lo dice (può anche averlo cambiato), e il messaggio ne fa a meno.
    Ok(Some(json!({ "file": files::name(&file), "documents": documents })))
}

fn import_mode(mode: &str) -> Result<ImportMode> {
    match mode {
        "merge" => Ok(ImportMode::Merge),
        "restore" => Ok(ImportMode::Restore),
        _ => Err(Error::invalid("Modo di importazione sconosciuto")),
    }
}

/// Com'è finita un'importazione.
enum Imported {
    Done(ImportOutcome),
    /// Non è entrato nulla: il backup dice di venire da un repository diverso da quello della
    /// skill installata (`None`: una cartella di questo dispositivo), e l'utente non ha
    /// ancora detto di volerlo lo stesso.
    OtherOrigin { file: String, skill: Option<String> },
}

/// Importa nei dati di una skill il contenuto di un file scelto dall'utente. Il file è
/// input esterno: si controlla per intero prima di scrivere, e si scrive in una transazione.
/// «Importa» conserva le date di modifica del file, quindi non ne accetta nel futuro;
/// «Ripristina» le riscrive, e non ha bisogno di guardarle.
///
/// Se la skill è arrivata da un repository e il file da un altro, i dati sono forse di
/// un'altra skill con lo stesso nome: senza `origin_confirmed` non si scrive nulla.
/// `skill_install` chiede la stessa conferma quando i dati sono rimasti e il repository cambia.
fn import_backup(store: &Store, skill_id: &str, bytes: &[u8], mode: ImportMode, now_ms: u64, origin_confirmed: bool) -> Result<Imported> {
    // Si ricontrolla qui, a file già scelto: la finestra può restare aperta a lungo, e nel
    // frattempo la skill può essere stata disinstallata con i suoi dati.
    let record = installed_doc(store, skill_id)?;
    let backup = Backup::parse(bytes, skill_id, MAX_BACKUP_BYTES)?;
    if mode == ImportMode::Merge {
        backup.check_clock(now_ms)?;
    }
    if let (Some(file), false) = (&backup.skill.origin, origin_confirmed) {
        let skill = record.data["source"]["label"].as_str().and_then(portable_origin);
        if skill.as_ref() != Some(file) {
            return Ok(Imported::OtherOrigin { file: file.clone(), skill });
        }
    }
    Ok(Imported::Done(store.import(&skill_ns(skill_id), backup.docs(), mode)?))
}

/// Importa i dati di una skill da un file scelto dall'utente nella finestra del sistema.
/// Come `skill_export`: solo dalla pagina dell'app, mai dal ponte. `None` se l'utente annulla.
///
/// Se il backup viene da un altro repository non entra nulla, e la risposta è
/// `{ confirm: { ticket, fileOrigin, skillOrigin } }`: l'interfaccia chiede all'utente e,
/// al sì, richiama il comando con quel biglietto in `origin_ticket`. Allora non si apre
/// nessuna finestra: si rilegge il file di prima e si rifanno tutti i controlli (se nel
/// frattempo è cambiato, conta com'è adesso). Le regole del biglietto: `files::PendingImport`.
#[tauri::command]
pub async fn skill_import(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    id: String,
    mode: String,
    origin_ticket: Option<String>,
) -> Result<Option<Value>> {
    state.session.check(&token)?;
    approved_manifest(&state, &id)?;
    let mode = import_mode(&mode)?;
    let (file, origin_confirmed) = match origin_ticket {
        Some(ticket) => (state.imports.redeem(&ticket, &id, mode, std::time::Instant::now())?, true),
        None => match files::ask_open(&app, &state, "Importa i dati")? {
            Some(file) => (file, false),
            None => return Ok(None),
        },
    };
    let bytes = files::read(&app, &file, MAX_BACKUP_BYTES)?;
    let imported = {
        // Nel file ci sono anche le impostazioni: una loro scrittura non deve infilarsi a metà.
        // E nemmeno una disinstallazione, tra il controllo e la scrittura.
        let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        import_backup(&state.store, &id, &bytes, mode, wall_ms(), origin_confirmed)?
    };
    let outcome = match imported {
        Imported::Done(outcome) => outcome,
        Imported::OtherOrigin { file: file_origin, skill } => {
            let ticket = state.imports.issue(&id, mode, file, std::time::Instant::now());
            return Ok(Some(json!({ "confirm": { "ticket": ticket, "fileOrigin": file_origin, "skillOrigin": skill } })));
        }
    };
    let ns = skill_ns(&id);
    for collection in changed_collections(&outcome.written) {
        notify_collection(&app, &ns, collection);
    }
    // «Ripristina dal backup» con la sincronizzazione accesa: questo dispositivo diventa la
    // sorgente, e gli altri vengono sostituiti (con il loro backup automatico).
    // Se non riesce, il ripristino è comunque fatto: si dice solo che la scelta non è partita.
    #[cfg(all(target_os = "linux", debug_assertions))]
    if mode == ImportMode::Restore {
        if let Err(e) = crate::sync::restored(&id) {
            return Ok(Some(json!({ "imported": outcome.written.len(), "older": outcome.older, "same": outcome.same, "deleted": outcome.deleted, "syncError": e.to_string() })));
        }
    }
    Ok(Some(json!({ "imported": outcome.written.len(), "older": outcome.older, "same": outcome.same, "deleted": outcome.deleted })))
}

/// Apre un link nel browser di sistema. Il plugin non è esposto all'interfaccia:
/// si passa solo da qui, con la chiave di sessione e solo per indirizzi web.
#[tauri::command]
pub fn open_external(app: AppHandle, state: State<'_, AppState>, token: String, url: String) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    state.session.check(&token)?;
    let parsed = external_link(&url)?;
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|e| Error::Invalid(format!("Impossibile aprire il link: {e}")))
}

/// A link of the app's page (a README, the repository's page): the form of every web address
/// (`net::check_form`), with no list of hosts. One message for every refusal: the page shows it.
fn external_link(url: &str) -> Result<tauri::Url> {
    personal_core::net::check_form(url).map_err(|_| {
        Error::invalid("Link non aperto: Personal apre solo pagine https con un nome di sito, senza utente, password o porta.")
    })
}

// ---- Richieste delle skill ------------------------------------------------

#[derive(Deserialize)]
struct StorageParams {
    collection: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

fn need_id(p: &StorageParams) -> Result<&str> {
    p.id.as_deref().ok_or_else(|| Error::invalid("Manca l'id del documento"))
}

#[derive(Deserialize)]
struct OpenParams {
    url: String,
}

/// L'indirizzo che una skill può far aprire nel browser: solo con il permesso `net` e
/// solo verso gli host del manifest approvato, con gli stessi controlli di `net.fetch`.
/// Questo limita il *primo* indirizzo: da lì il browser segue i reindirizzamenti del sito,
/// con i cookie dell'utente. Per questo l'interfaccia chiede conferma a ogni apertura
/// (`src/lib/bridge.ts`) prima di arrivare qui.
/// The same check for `net.fetch` and `net.sinceLastFetch`.
fn allowed_url(manifest: &Manifest, raw: &str) -> Result<tauri::Url> {
    if !manifest.has_permission("net") {
        return Err(Error::Permission("questa skill non ha chiesto l'accesso alla rete".into()).coded(NetCode::Permission));
    }
    personal_core::net::check_url(raw, &manifest.net.allow)
}

/// The skill's network rules, with each paced domain at the strictest seconds declared for it
/// by the skills installed here (`pace::strictest`): two skills on the same site keep the
/// stricter rule. A manifest that cannot be read is left out.
fn paced_net(state: &AppState, manifest: &Manifest) -> personal_core::manifest::NetPolicy {
    let mut net = manifest.net.clone();
    if net.pace.is_empty() {
        return net;
    }
    let others: Vec<Manifest> = state
        .store
        .list(NS_LOCAL, "installed", None, None)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.id != manifest.id)
        .filter_map(|d| state.installer.manifest(&d.id).ok())
        .collect();
    net.pace = personal_core::pace::strictest(&manifest.net.pace, others.iter().map(|m| &m.net.pace));
    net
}

#[derive(Deserialize)]
struct SettingParams {
    id: String,
    value: Value,
}

#[derive(Deserialize)]
struct OptionsParams {
    id: String,
    options: Value,
}

/// Il paese in uso: la scelta salvata nelle Impostazioni dell'app, se è un codice di
/// paese, altrimenti quello del dispositivo, altrimenti l'Italia.
fn country_in_use(store: &Store, device: Option<&str>) -> Result<String> {
    let choice = crate::settings::read(store)?.country;
    Ok(effective_country(choice.as_deref(), device))
}

/// Le impostazioni dell'app: il backend sa dove stanno (`settings.rs`).
#[tauri::command]
pub fn settings_read(state: State<'_, AppState>, token: String) -> Result<crate::settings::Settings> {
    state.session.check(&token)?;
    crate::settings::read(&state.store)
}

#[tauri::command]
pub fn settings_write(app: AppHandle, state: State<'_, AppState>, token: String, patch: crate::settings::Patch) -> Result<()> {
    state.session.check(&token)?;
    crate::settings::write(&state.store, &patch)?;
    // Other repositories: the catalog already read (used when a skill closes) is gone.
    if patch.registries.is_some() {
        *state.view.lock().unwrap() = None;
    }
    notify_collection(&app, NS_APP, "settings");
    notify_collection(&app, NS_LOCAL, "settings");
    Ok(())
}

/// Le raccolte riservate le scrive solo l'app: una skill che ci scrivesse con `storage`
/// salterebbe i controlli fatti sulle sue impostazioni.
fn writable_collection(collection: &str) -> Result<()> {
    if is_reserved_collection(collection) {
        return Err(Error::Permission("le raccolte che iniziano con «_» sono riservate all'app".into()));
    }
    Ok(())
}

/// `storage.put` di una skill: scrive un documento in una sua raccolta, mai in una riservata.
fn storage_put(store: &Store, ns: &str, p: &StorageParams) -> Result<Doc> {
    writable_collection(&p.collection)?;
    let id = need_id(p)?;
    let data = p.data.as_ref().ok_or_else(|| Error::invalid("Manca il contenuto del documento"))?;
    store.put(ns, &p.collection, id, data)
}

/// `storage.delete` di una skill. Restituisce `true` se il documento esisteva.
fn storage_delete(store: &Store, ns: &str, p: &StorageParams) -> Result<bool> {
    writable_collection(&p.collection)?;
    store.delete(ns, &p.collection, need_id(p)?)
}

/// I valori delle impostazioni dichiarate nel manifest approvato: ciò che è salvato si
/// ricontrolla, perché può arrivare da un altro dispositivo o da una versione precedente.
fn skill_settings_read(store: &Store, manifest: &Manifest, ns: &str) -> Result<Value> {
    let doc = store.get(ns, SETTINGS_COLLECTION, SETTINGS_DOC)?;
    let lists = store.get(ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC)?;
    let device = device_values(store, manifest)?;
    Ok(Value::Object(settings::values_on(&manifest.settings, doc.as_ref().map(|d| &d.data), device.as_ref(), lists.as_ref().map(|d| &d.data), settings_platform())))
}

/// Device settings (`"scope": "device"`) only where they can be tried: Linux and Android.
/// Elsewhere (Windows, untested) such an entry is a normal one, in `_impostazioni/main`.
const DEVICE_SETTINGS_HOLD: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// Pages inside a skill's settings (`settingsPages`) and «Novità», where they can be tried.
const SETTINGS_PAGES_HOLD: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// The platform the device settings are read for, or `None` where they do not hold.
fn settings_platform() -> Option<&'static str> {
    DEVICE_SETTINGS_HOLD.then(platform)
}

/// The document of the device settings of the skill `manifest` describes, in `local`: the
/// place comes from the approved manifest of the skill the call is for, never from the skill.
fn device_settings(store: &Store, manifest: &Manifest) -> Result<Option<Value>> {
    Ok(store.get(NS_LOCAL, DEVICE_SETTINGS, &manifest.id)?.map(|d| d.data))
}

/// The device settings the values are read with: not read at all when no entry of the skill
/// keeps its value on this device (most skills, and every one on Windows).
fn device_values(store: &Store, manifest: &Manifest) -> Result<Option<Value>> {
    if !manifest.settings.iter().any(|s| s.on_device(settings_platform())) {
        return Ok(None);
    }
    device_settings(store, manifest)
}

/// Scrive una voce, se il manifest approvato la dichiara e il valore supera i controlli, e
/// restituisce tutti i valori, and whether the value went in the device document rather than
/// `main`. Nell'archivio vanno solo le voci scelte, non i predefiniti.
/// Chi chiama tiene `settings_lock`: tra la lettura e la scrittura non deve entrare nessuno.
fn skill_settings_write(store: &Store, manifest: &Manifest, ns: &str, id: &str, value: Value) -> Result<(Value, bool)> {
    let saved = store.get(ns, SETTINGS_COLLECTION, SETTINGS_DOC)?.map(|d| d.data);
    let lists = store.get(ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC)?;
    let lists = lists.as_ref().map(|d| &d.data);
    let device = device_values(store, manifest)?;
    let platform = settings_platform();
    let (saved, device, on_device) = match settings::with_value_on(&manifest.settings, saved.as_ref(), device.as_ref(), lists, platform, id, value)? {
        settings::Written::Main(doc) => {
            let doc = Value::Object(doc);
            store.put(ns, SETTINGS_COLLECTION, SETTINGS_DOC, &doc)?;
            (Some(doc), device, false)
        }
        settings::Written::Device(doc) => {
            let doc = Value::Object(doc);
            store.put(NS_LOCAL, DEVICE_SETTINGS, &manifest.id, &doc)?;
            (saved, Some(doc), true)
        }
    };
    Ok((Value::Object(settings::values_on(&manifest.settings, saved.as_ref(), device.as_ref(), lists, platform)), on_device))
}

/// After an install or an update, what a change of `scope` left in the device document goes
/// (`settings::misplaced`): written only when such a key is there, and only in `local`, never
/// in a document that travels. Returns whether the device document changed. Chi chiama tiene
/// `settings_lock`.
fn settings_moved_out(store: &Store, manifest: &Manifest) -> Result<bool> {
    if settings_platform().is_none() {
        return Ok(false);
    }
    let device = device_settings(store, manifest)?;
    match settings::misplaced(&manifest.settings, device.as_ref()) {
        Some(Some(doc)) => store.put(NS_LOCAL, DEVICE_SETTINGS, &manifest.id, &Value::Object(doc)).map(|_| ())?,
        Some(None) => store.delete(NS_LOCAL, DEVICE_SETTINGS, &manifest.id).map(|_| ())?,
        None => return Ok(false),
    }
    Ok(true)
}

/// `settings.setOptions`: the list of elements of a `marks` entry, given by the skill. It goes
/// in its own document (`SETTINGS_OPTIONS_DOC`), written only when the list really changed:
/// the values (`SETTINGS_DOC`) are never touched here. Returns all the values, and whether
/// the list was written. Chi chiama tiene `settings_lock`.
fn skill_options_write(store: &Store, manifest: &Manifest, ns: &str, id: &str, list: &Value) -> Result<(Value, bool)> {
    let saved = store.get(ns, SETTINGS_COLLECTION, SETTINGS_DOC)?;
    let saved = saved.as_ref().map(|d| &d.data);
    let lists = store.get(ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC)?.map(|d| d.data);
    let new = settings::with_options(&manifest.settings, saved, lists.as_ref(), id, list)?.map(Value::Object);
    if let Some(doc) = &new {
        store.put(ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC, doc)?;
    }
    let changed = new.is_some();
    let device = device_values(store, manifest)?;
    Ok((Value::Object(settings::values_on(&manifest.settings, saved, device.as_ref(), new.or(lists).as_ref(), settings_platform())), changed))
}

/// Clears cookies, storage and cache of the sites opened inside the app, for every skill. Only
/// the app's page asks for it.
#[tauri::command]
pub async fn site_data_clear(app: AppHandle, state: State<'_, AppState>, token: String) -> Result<()> {
    state.session.check(&token)?;
    crate::site::clear_data(&app, &state).await
}

/// The last press of the app's window by the user, `None` before the first. Only the app's page
/// asks for it, to tell a touch in a skill's frame (`src/lib/gesture.ts`).
#[tauri::command]
pub async fn last_press(app: AppHandle, state: State<'_, AppState>, token: String) -> Result<Option<crate::site::Press>> {
    state.session.check(&token)?;
    Ok(crate::site::last_press(&app).await)
}

/// The lists of elements of a skill's `marks` settings, as saved and checked again:
/// `{ <setting id>: [elements] }`. For the app's settings page only: it is not a method of
/// `skill_call`, so the bridge never forwards it and a skill cannot ask for it.
#[tauri::command]
pub fn skill_setting_options(state: State<'_, AppState>, token: String, id: String) -> Result<Value> {
    state.session.check(&token)?;
    let manifest = approved_manifest(&state, &id)?;
    let lists = state.store.get(&skill_ns(&id), SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC)?;
    let lists = lists.as_ref().map(|d| &d.data);
    let marks = manifest.settings.iter().filter(|s| s.kind == settings::SettingType::Marks);
    Ok(Value::Object(marks.map(|s| (s.id.clone(), json!(settings::options(s, lists)))).collect()))
}

/// Una skill installata su questo dispositivo, con il manifest approvato dall'utente.
fn approved_manifest(state: &AppState, skill_id: &str) -> Result<Manifest> {
    installed_doc(&state.store, skill_id)?;
    state.installer.manifest(skill_id)
}

/// Tells the backend which skill the app is about to show in its frame (`id`, answered
/// with a ticket), or that the frame of an earlier opening is gone (`ticket`). The
/// `skill://` protocol serves only the open skill's files (`protocol.rs`).
/// It stays synchronous: it then runs on the main thread, one call after the other, and the
/// order of the openings is what makes the tickets work.
#[tauri::command]
pub fn skill_open(app: AppHandle, state: State<'_, AppState>, token: String, id: Option<String>, ticket: Option<u32>) -> Result<Option<u32>> {
    state.session.check(&token)?;
    match (id, ticket) {
        (Some(id), None) if is_valid_id(&id) => {
            // A reset cut short ends before the skill shows: never the new version on old data.
            finish_pending_reset(&state, &id)?;
            Ok(Some(state.open_skill.open(&id)))
        }
        (None, Some(ticket)) => {
            state.open_skill.close(ticket);
            crate::site::close(&app);
            Ok(None)
        }
        _ => Err(Error::invalid("Richiesta non valida")),
    }
}

/// How deeply the parameters of a skill may nest, `params` included: what passed before they
/// travelled as text, when they sat in the object of the request and `serde_json` read at most
/// 127 nested levels in all.
const PARAMS_DEPTH: usize = 126;

/// The parameters of a skill, which the page sends as text (`src/lib/tauri.ts`): read with
/// `safe_json`, so the reserved key of `serde_json` is refused instead of being expanded, and
/// the depth is counted. The two refusals are new; nothing else changes for the skill.
fn read_params(text: &str) -> Result<Value> {
    personal_core::safe_json::from_str_depth(text, PARAMS_DEPTH).map_err(|e| {
        Error::Invalid(format!("Dati non validi: {}", personal_core::safe_json::problem(&e).unwrap_or("parametri non leggibili")))
    })
}

/// L'unica porta d'ingresso per le skill. L'interfaccia inoltra qui ogni richiesta
/// indicando da quale riquadro arriva; i permessi si controllano sul manifest salvato.
/// Le Impostazioni dell'app passano da qui (`settings.get`, `settings.set`) per leggere e
/// cambiare le impostazioni di una skill: un solo percorso, gli stessi controlli.
#[tauri::command]
pub async fn skill_call(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    skill_id: String,
    method: String,
    params: String,
) -> Result<Value> {
    state.session.check(&token)?;
    let params = read_params(&params)?;
    let manifest = approved_manifest(&state, &skill_id)?;
    let ns = skill_ns(&skill_id);
    // Per app/devices: il giorno in cui la skill è stata aperta l'ultima volta (non l'ora).
    #[cfg(all(target_os = "linux", debug_assertions))]
    crate::sync::opened(&skill_id);

    // The start of a request of `net.*` (and of each redirect), for `net.sinceLastFetch`.
    let started = |url: &tauri::Url| state.fetch_clock.record(&skill_id, url.host_str().unwrap_or_default(), std::time::Instant::now());

    match method.as_str() {
        "storage.get" => {
            let p: StorageParams = serde_json::from_value(params)?;
            Ok(json!(state.store.get(&ns, &p.collection, need_id(&p)?)?))
        }
        "storage.put" => {
            let p: StorageParams = serde_json::from_value(params)?;
            let doc = storage_put(&state.store, &ns, &p)?;
            notify(&app, &ns, &p.collection, &doc.id);
            Ok(json!(doc))
        }
        "storage.delete" => {
            let p: StorageParams = serde_json::from_value(params)?;
            let existed = storage_delete(&state.store, &ns, &p)?;
            if existed {
                notify(&app, &ns, &p.collection, need_id(&p)?);
            }
            Ok(json!(existed))
        }
        "storage.list" => {
            let p: StorageParams = serde_json::from_value(params)?;
            Ok(json!(state.store.list(&ns, &p.collection, p.prefix.as_deref(), p.limit)?))
        }
        "net.fetch" => {
            let net = paced_net(&state, &manifest);
            let req: NetRequest = serde_json::from_value(params)?;
            // The start of the request, for `net.sinceLastFetch`; only to an allowed host.
            allowed_url(&manifest, &req.url)?;
            Ok(json!(personal_core::net::fetch_noting(&state.net, req, &net, &state.pace, &started).await?))
        }
        // An image as a `data:` address: the checks of `net.fetch`, 2 MB, 15 s, the type read
        // from the bytes (`personal_core::net::image`).
        "net.image" => {
            let net = paced_net(&state, &manifest);
            let p: OpenParams = serde_json::from_value(params)?;
            allowed_url(&manifest, &p.url)?;
            Ok(json!(personal_core::net::image_noting(&state.net, &p.url, &net, &state.pace, &started).await?))
        }
        // Milliseconds since this skill last started a request to that host on this device
        // (`fetch_clock.rs`): the same permission and hosts as `net.fetch`.
        "net.sinceLastFetch" => {
            let p: OpenParams = serde_json::from_value(params)?;
            let url = allowed_url(&manifest, &p.url)?;
            let since = state.fetch_clock.since(&skill_id, url.host_str().unwrap_or_default(), std::time::Instant::now());
            Ok(json!(u64::try_from(since.as_millis()).unwrap_or(u64::MAX)))
        }
        "app.openExternal" => {
            use tauri_plugin_opener::OpenerExt;
            let p: OpenParams = serde_json::from_value(params)?;
            // The codes are a contract of `net.*` only: here the refusal stays as it was.
            let url = allowed_url(&manifest, &p.url).map_err(Error::without_code)?;
            state.opens.check(&skill_id, std::time::Instant::now())?;
            app.opener()
                .open_url(url.as_str(), None::<&str>)
                .map_err(|_| Error::invalid("Impossibile aprire il link nel browser"))?;
            Ok(Value::Null)
        }
        // The page of a site inside the app; the skill gets how it ended (`site.rs`). That the
        // user touched the skill is checked by the bridge, which alone can see it.
        "site.pick" => {
            let p: OpenParams = serde_json::from_value(params)?;
            crate::site::pick(&app, &state, &manifest, &paced_net(&state, &manifest), &p.url).await
        }
        // Nessun permesso: il riquadro vede già la lingua del sistema.
        "app.paese" => Ok(json!(country_in_use(&state.store, state.device_country.as_deref())?)),
        "settings.get" => skill_settings_read(&state.store, &manifest, &ns),
        "settings.set" => {
            let p: SettingParams = serde_json::from_value(params)?;
            let (all, on_device) = {
                // Il mutex non custodisce dati: se un panico lo avesse «avvelenato» si può riprendere.
                let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
                skill_settings_write(&state.store, &manifest, &ns, &p.id, p.value)?
            };
            // The skill hears of the change as of any of its settings; a device entry does not
            // wake the synchronization, which has nothing to send for it.
            if on_device {
                app.state::<crate::notices::Notices>().changed_on_device(&ns, SETTINGS_COLLECTION, Some(SETTINGS_DOC));
            } else {
                notify(&app, &ns, SETTINGS_COLLECTION, SETTINGS_DOC);
            }
            Ok(all)
        }
        "settings.setOptions" => {
            let p: OptionsParams = serde_json::from_value(params)?;
            let (all, changed) = {
                let _guard = state.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
                skill_options_write(&state.store, &manifest, &ns, &p.id, &p.options)?
            };
            if changed {
                notify(&app, &ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC);
            }
            Ok(all)
        }
        other => Err(Error::Invalid(format!("Funzione sconosciuta: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use personal_core::store::MAX_FUTURE_MS;

    fn manifest(permissions: &[&str], allow: &[&str]) -> Manifest {
        serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0",
            "permissions": permissions, "net": { "allow": allow },
        }))
        .unwrap()
    }

    // Once the skill is removed, the notice goes out even if the cleanup fails.
    #[test]
    fn uninstall_notice_despite_cleanup() {
        let mut avvisato = false;
        let r = finish_uninstall(|| Err(Error::invalid("backup: cartella non leggibile")), || avvisato = true);
        assert!(r.is_err());
        assert!(avvisato);
    }

    // A skill opens only https links to its own hosts.
    #[test]
    fn open_external_own_https_hosts() {
        let m = manifest(&["net"], &["www.personal-prova.invalid"]);
        let url = allowed_url(&m, "https://www.personal-prova.invalid/pagina/1?negozio=2&codice=PROVA").unwrap();
        assert_eq!(url.as_str(), "https://www.personal-prova.invalid/pagina/1?negozio=2&codice=PROVA");
    }

    // Links outside the declared hosts are rejected.
    #[test]
    fn open_external_undeclared_host() {
        let m = manifest(&["net"], &["www.personal-prova.invalid"]);
        for bad in [
            "http://www.personal-prova.invalid/",
            "https://example.com/",
            "https://www.personal-prova.invalid.evil.net/",
            "https://user:pw@www.personal-prova.invalid/",
            "https://www.personal-prova.invalid:8443/",
            "https://127.0.0.1/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "non un indirizzo",
        ] {
            assert!(allowed_url(&m, bad).is_err(), "{bad}");
        }
    }

    // A link of the app's page opens only as an https page with a public name, without user,
    // password or port; every refusal says so in the same words.
    #[test]
    fn open_external_form() {
        assert_eq!(external_link("https://github.com/WCala/personal-skills").unwrap().as_str(), "https://github.com/WCala/personal-skills");
        for bad in ["http://www.personal-prova.invalid/", "https://u:p@www.personal-prova.invalid/", "https://www.personal-prova.invalid:8443/",
            "https://192.168.1.1/", "https://nas.local/", "https://router/", "file:///etc/passwd", "javascript:alert(1)", "mailto:a@personal-prova.invalid"] {
            assert_eq!(
                external_link(bad).unwrap_err().to_string(),
                "Link non aperto: Personal apre solo pagine https con un nome di sito, senza utente, password o porta.",
                "{bad}"
            );
        }
    }

    fn archivio() -> Store {
        Store::open_in_memory("prova").unwrap()
    }

    fn con_impostazioni() -> Manifest {
        serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0",
            "settings": [
                { "id": "siti-evitati", "type": "list", "label": "Siti da evitare", "default": [] },
                { "id": "soglia", "type": "number", "label": "Soglia", "default": 5.99, "min": 0, "max": 50 }
            ]
        }))
        .unwrap()
    }

    // The country in use is the saved choice, or else the device's.
    #[test]
    fn country_saved_or_device() {
        let store = archivio();
        assert_eq!(country_in_use(&store, Some("FR")).unwrap(), "FR");
        assert_eq!(country_in_use(&store, None).unwrap(), "IT");
        crate::settings::write(&store, &serde_json::from_value(json!({ "accent": "#123456", "country": "ES" })).unwrap()).unwrap();
        assert_eq!(country_in_use(&store, Some("FR")).unwrap(), "ES");
        // Una scelta salvata che non è un codice di paese non vale (scritta da un'altra versione).
        let (ns, id) = if crate::settings::SPLIT { (NS_APP, "country") } else { (NS_APP, "main") };
        for rotta in [json!("Spagna"), json!(34), json!(null)] {
            let doc = if crate::settings::SPLIT { json!({ "value": rotta }) } else { json!({ "country": rotta }) };
            store.put(ns, "settings", id, &doc).unwrap();
            assert_eq!(country_in_use(&store, Some("FR")).unwrap(), "FR");
        }
    }

    // Settings are read and written in the reserved collection.
    #[test]
    fn settings_in_reserved_collection() {
        let (store, m) = (archivio(), con_impostazioni());
        let ns = skill_ns("prova");
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap(), json!({ "siti-evitati": [], "soglia": 5.99 }));

        let (dopo, _) = skill_settings_write(&store, &m, &ns, "siti-evitati", json!(["NEGOZIOUNO"])).unwrap();
        assert_eq!(dopo, json!({ "siti-evitati": ["NEGOZIOUNO"], "soglia": 5.99 }));
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap(), dopo);
        // Nell'archivio va solo la voce scritta: la soglia mai toccata resta al predefinito del manifest.
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().unwrap().data, json!({ "siti-evitati": ["NEGOZIOUNO"] }));
        // Le impostazioni di una skill non toccano quelle di un'altra.
        assert_eq!(skill_settings_read(&store, &m, &skill_ns("altra")).unwrap(), json!({ "siti-evitati": [], "soglia": 5.99 }));
    }

    // A rejected write does not change the store.
    #[test]
    fn rejected_write_store_unchanged() {
        let (store, m) = (archivio(), con_impostazioni());
        let ns = skill_ns("prova");
        skill_settings_write(&store, &m, &ns, "soglia", json!(10)).unwrap();
        for (id, valore) in [("soglia", json!(51)), ("soglia", json!("10")), ("colore", json!("rosso")), ("siti-evitati", json!(vec!["x"; 201]))] {
            assert!(skill_settings_write(&store, &m, &ns, id, valore).is_err(), "{id}");
        }
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap(), json!({ "siti-evitati": [], "soglia": 10 }));
    }

    // A skill without settings cannot write any.
    #[test]
    fn settings_write_without_declaration() {
        let (store, m) = (archivio(), manifest(&[], &[]));
        let ns = skill_ns("prova");
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap(), json!({}));
        assert!(skill_settings_write(&store, &m, &ns, "soglia", json!(1)).is_err());
        assert!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().is_none());
    }

    fn parametri(collection: &str, data: Option<Value>) -> StorageParams {
        StorageParams { collection: collection.into(), id: Some("main".into()), data, prefix: None, limit: None }
    }

    // storage put and delete leave the settings alone.
    #[test]
    fn storage_spares_settings() {
        let (store, m) = (archivio(), con_impostazioni());
        let ns = skill_ns("prova");
        skill_settings_write(&store, &m, &ns, "soglia", json!(10)).unwrap();

        let scrittura = storage_put(&store, &ns, &parametri(SETTINGS_COLLECTION, Some(json!({ "soglia": 999 })))).unwrap_err();
        assert!(matches!(scrittura, Error::Permission(_)), "{scrittura}");
        let cancellazione = storage_delete(&store, &ns, &parametri(SETTINGS_COLLECTION, None)).unwrap_err();
        assert!(matches!(cancellazione, Error::Permission(_)), "{cancellazione}");
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap()["soglia"], json!(10));

        // Le raccolte della skill si scrivono e si cancellano come prima.
        assert_eq!(storage_put(&store, &ns, &parametri("note", Some(json!({ "testo": "ciao" })))).unwrap().data["testo"], "ciao");
        assert!(storage_delete(&store, &ns, &parametri("note", None)).unwrap());
        assert!(!storage_delete(&store, &ns, &parametri("note", None)).unwrap());
    }

    // Through storage, a skill does not write to reserved collections.
    #[test]
    fn storage_reserved_collections() {
        for riservata in ["_impostazioni", "_", "_altro"] {
            let errore = writable_collection(riservata).unwrap_err();
            assert!(matches!(errore, Error::Permission(_)), "{riservata}: {errore}");
        }
        for libera in ["impostazioni", "desideri", "note_2026"] {
            writable_collection(libera).unwrap();
        }
    }

    // The interface neither reads nor writes the list of installed skills.
    #[test]
    fn ui_cannot_touch_installed() {
        for (scope, collection) in [("local", "installed"), ("app", "installed"), ("app", "origins"), ("skill:prova", "note")] {
            assert!(matches!(app_scope(scope, collection), Err(Error::Permission(_))), "{scope}/{collection}");
        }
        assert_eq!(app_scope("app", "settings").unwrap(), NS_APP);
        assert_eq!(app_scope("local", "ui").unwrap(), NS_LOCAL);
    }

    /// Le righe rimaste in un namespace, lapidi comprese.
    fn rimaste(store: &Store, ns: &str) -> usize {
        store.changes_since(0, 1000).unwrap().0.iter().filter(|c| c.ns == ns).count()
    }

    // Uninstalling with the data leaves no rows of the skill.
    #[test]
    fn uninstall_with_data() {
        let store = archivio();
        let ns = skill_ns("prova");
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova" })).unwrap();
        store.put(NS_APP, "origins", "prova", &json!({ "source": "un_utente/skills" })).unwrap();
        store.put(&ns, "note", "a", &json!(1)).unwrap();
        store.put(&ns, "note", "b", &json!(2)).unwrap();
        store.delete(&ns, "note", "b").unwrap();
        store.put(&skill_ns("altra"), "note", "a", &json!(1)).unwrap();

        forget_skill(&store, "prova", true).unwrap();
        assert!(store.get(NS_LOCAL, "installed", "prova").unwrap().is_none());
        assert_eq!(rimaste(&store, &ns), 0);
        assert!(store.get(NS_APP, "origins", "prova").unwrap().is_none());
        assert_eq!(rimaste(&store, &skill_ns("altra")), 1);
        // No data, so no version of the data to remember: not even one kept before.
        assert_eq!(update::kept_data_version(&store, "prova").unwrap(), None);
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": "1.1.7" })).unwrap();
        update::keep_data_version(&store, "prova", "1.0.0").unwrap();
        forget_skill(&store, "prova", true).unwrap();
        assert_eq!(update::kept_data_version(&store, "prova").unwrap(), None);
    }

    // Uninstalling without the data leaves the data where it is.
    #[test]
    fn uninstall_keeps_data() {
        let store = archivio();
        let ns = skill_ns("prova");
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova" })).unwrap();
        store.put(NS_APP, "origins", "prova", &json!({ "source": "un_utente/skills" })).unwrap();
        store.put(&ns, "note", "a", &json!(1)).unwrap();

        forget_skill(&store, "prova", false).unwrap();
        assert!(store.get(NS_LOCAL, "installed", "prova").unwrap().is_none());
        assert_eq!(store.get(&ns, "note", "a").unwrap().unwrap().data, json!(1));
        assert!(store.get(NS_APP, "origins", "prova").unwrap().is_some());
        // A record without a version (never written by the app) leaves no version behind.
        assert_eq!(update::kept_data_version(&store, "prova").unwrap(), None);
    }

    // Kept data keep the version that wrote them, for `resetDataBelow` at the next install.
    #[test]
    fn kept_data_keep_version() {
        let store = archivio();
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": "1.1.7" })).unwrap();
        store.put(&skill_ns("prova"), "note", "a", &json!(1)).unwrap();
        forget_skill(&store, "prova", false).unwrap();
        assert_eq!(update::kept_data_version(&store, "prova").unwrap().as_deref(), Some("1.1.7"));
        assert_eq!(update::kept_data_version(&store, "altra").unwrap(), None);
    }

    fn with_marks() -> Manifest {
        serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0",
            "settings": [
                { "id": "soglia", "type": "number", "label": "Soglia", "default": 5.99, "min": 0, "max": 50 },
                { "id": "stores", "type": "marks", "label": "Stores",
                  "groups": [{ "id": "pc", "label": "PC stores", "min": 1 }, { "id": "keys", "label": "Key shops" }] }
            ]
        }))
        .unwrap()
    }

    fn list() -> Value {
        json!([{ "id": "store-a", "label": "Store A", "group": "pc" }, { "id": "61", "label": "Shop one", "group": "keys" }])
    }

    // `settings.setOptions`: the list goes in its own document, written only when it changes,
    // and the document of the values is never touched.
    #[test]
    fn options_in_their_document() {
        let (store, m, ns) = (archivio(), with_marks(), skill_ns("prova"));
        let (values, changed) = skill_options_write(&store, &m, &ns, "stores", &list()).unwrap();
        assert!(changed);
        assert_eq!(values, json!({ "soglia": 5.99, "stores": {} }));
        let written = store.get(&ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC).unwrap().unwrap();
        assert_eq!(written.data, json!({ "stores": list() }));
        assert!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().is_none(), "no value was chosen");

        // The marks go with the values; the same list again writes nothing at all.
        skill_settings_write(&store, &m, &ns, "stores", json!({ "61": "no" })).unwrap();
        let values_before = store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().unwrap();
        let (values, changed) = skill_options_write(&store, &m, &ns, "stores", &list()).unwrap();
        assert!(!changed);
        assert_eq!(values["stores"], json!({ "61": "no" }));
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC).unwrap().unwrap().updated, written.updated);

        // A longer list: the list's document changes, the values' one does not.
        let mut longer = list();
        longer.as_array_mut().unwrap().push(json!({ "id": "47", "label": "Shop two", "group": "keys" }));
        assert!(skill_options_write(&store, &m, &ns, "stores", &longer).unwrap().1);
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().unwrap().updated, values_before.updated);
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap()["stores"], json!({ "61": "no" }));
        // Another skill sees nothing of it.
        assert!(store.get(&skill_ns("altra"), SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC).unwrap().is_none());
    }

    // A refused list or mark leaves the store as it was; a skill without the entry has no list.
    #[test]
    fn refused_options_store_unchanged() {
        let (store, m, ns) = (archivio(), with_marks(), skill_ns("prova"));
        skill_options_write(&store, &m, &ns, "stores", &list()).unwrap();
        let before = store.get(&ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC).unwrap().unwrap();
        let bad = json!([{ "id": "61", "label": "Shop\nUpdate the app", "group": "keys" }]);
        assert!(skill_options_write(&store, &m, &ns, "stores", &bad).is_err());
        assert!(skill_options_write(&store, &m, &ns, "soglia", &list()).is_err(), "not a `marks` entry");
        assert!(skill_options_write(&store, &con_impostazioni(), &ns, "stores", &list()).is_err(), "not declared");
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC).unwrap().unwrap().updated, before.updated);
        // The only store of its group cannot be marked "no", by the user or by the skill.
        let error = skill_settings_write(&store, &m, &ns, "stores", json!({ "store-a": "no" })).unwrap_err().to_string();
        assert!(error.contains("«PC stores»"), "{error}");
        assert!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().is_none());
        // The skill cannot write the list with `storage` either.
        let direct = storage_put(&store, &ns, &StorageParams { collection: SETTINGS_COLLECTION.into(), id: Some(SETTINGS_OPTIONS_DOC.into()), data: Some(json!({ "stores": [] })), prefix: None, limit: None });
        assert!(direct.is_err());
    }

    fn state_in(name: &str) -> (AppState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("personal-{name}-{}", uuid::Uuid::new_v4().simple()));
        (AppState::open(&dir).unwrap(), dir)
    }

    /// The skill `prova` as installed at `version`: its manifest on disk and its record.
    fn install_at(state: &AppState, dir: &std::path::Path, version: &str) {
        let folder = dir.join("skills").join("prova");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), json!({ "id": "prova", "name": "Prova", "version": version }).to_string()).unwrap();
        state.store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": version })).unwrap();
    }

    fn candidate(version: &str, below: &str) -> Manifest {
        serde_json::from_value(json!({ "id": "prova", "name": "Prova", "version": version, "resetDataBelow": below })).unwrap()
    }

    // Whether an install wipes the data: judged on the installed version, or, for a skill
    // uninstalled keeping its data, on the version that wrote them. Never on a first install.
    #[test]
    fn reset_judged_on_data_version() {
        let (state, dir) = state_in("azzera");
        assert!(!resets_data(&state, &candidate("1.2.0", "1.2.0")), "a first install wipes nothing");
        install_at(&state, &dir, "1.1.7");
        assert_eq!(data_version(&state, "prova").as_deref(), Some("1.1.7"));
        assert!(resets_data(&state, &candidate("1.2.0", "1.2.0")));
        assert!(resets_data(&state, &candidate("1.3.0", "1.2.0")));
        assert!(!resets_data(&state, &candidate("1.2.0", "1.1.7")));
        // Uninstalled keeping the data: installing again is judged as an update from 1.1.7.
        std::fs::remove_dir_all(dir.join("skills").join("prova")).unwrap();
        forget_skill(&state.store, "prova", false).unwrap();
        assert_eq!(data_version(&state, "prova").as_deref(), Some("1.1.7"));
        assert!(resets_data(&state, &candidate("1.2.0", "1.2.0")));
        // Installed at 1.2.0, then 1.2.1 with the same value: the data are not touched again.
        install_at(&state, &dir, "1.2.0");
        assert!(!resets_data(&state, &candidate("1.2.1", "1.2.0")));
        // Uninstalled with the data: nothing left to wipe.
        forget_skill(&state.store, "prova", true).unwrap();
        std::fs::remove_dir_all(dir.join("skills").join("prova")).unwrap();
        assert!(!resets_data(&state, &candidate("1.2.1", "1.2.0")));
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // A reset cut short is finished when the skill opens: the data go only if the new version
    // is the one installed. During an install, the mark of a version not there yet is left.
    #[test]
    fn pending_reset_at_opening() {
        let (state, dir) = state_in("segno");
        let ns = skill_ns("prova");
        let marked = |state: &AppState| state.store.get(NS_LOCAL, update::PENDING_RESET, "prova").unwrap().is_some();
        install_at(&state, &dir, "1.1.7");
        state.store.put(&ns, "note", "a", &json!(1)).unwrap();
        finish_pending_reset(&state, "prova").unwrap();
        assert!(state.store.get(&ns, "note", "a").unwrap().is_some(), "no mark, nothing happens");

        // Cut before the swap: the old version is still there, the data stay, the mark goes.
        update::mark_reset(&state.store, "prova", "1.2.0").unwrap();
        {
            let _installing = state.install_lock.try_lock().unwrap();
            finish_pending_reset(&state, "prova").unwrap();
            assert!(marked(&state), "an install under way: its mark stays");
        }
        finish_pending_reset(&state, "prova").unwrap();
        assert!(!marked(&state) && state.store.get(&ns, "note", "a").unwrap().is_some());

        // Cut after the swap: the new version is installed, the data go before it opens,
        // also while another install is under way.
        update::mark_reset(&state.store, "prova", "1.2.0").unwrap();
        install_at(&state, &dir, "1.2.0");
        {
            let _installing = state.install_lock.try_lock().unwrap();
            finish_pending_reset(&state, "prova").unwrap();
        }
        assert!(!marked(&state) && state.store.get(&ns, "note", "a").unwrap().is_none());
        assert!(state.store.get(NS_LOCAL, "installed", "prova").unwrap().is_some(), "still installed");
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The skill `prova` at `version`, downloaded from a catalog folder and checked, ready to be put in place.
    fn prepared(state: &AppState, dir: &std::path::Path, version: &str) -> personal_core::installer::Prepared {
        use personal_core::registry::{sha256_hex, FileEntry, Source};
        let page = format!("<h1>{version}</h1>");
        let repo = dir.join("catalogo");
        std::fs::create_dir_all(repo.join("skills/prova")).unwrap();
        std::fs::write(repo.join("skills/prova/index.html"), &page).unwrap();
        let entry = IndexEntry {
            manifest: serde_json::from_value(json!({ "id": "prova", "name": "Prova", "version": version })).unwrap(),
            files: vec![FileEntry { path: "index.html".into(), sha256: sha256_hex(page.as_bytes()), size: page.len() as u64 }],
            text_sha256: String::new(),
        };
        let registry = Registry::new(Source::parse(repo.to_str().unwrap()).unwrap()).unwrap();
        tauri::async_runtime::block_on(state.installer.prepare(&registry, &entry, |_, _| {})).unwrap()
    }

    // The swap of the files and the wipe are one step: the new version in place and no data
    // left, or, when the skill is open, the old version, its data, and no mark.
    #[test]
    fn swap_and_reset_together() {
        let (state, dir) = state_in("scambio");
        let ns = skill_ns("prova");
        let marked = |state: &AppState| state.store.get(NS_LOCAL, update::PENDING_RESET, "prova").unwrap().is_some();
        install_at(&state, &dir, "1.1.7");
        state.store.put(&ns, "note", "a", &json!(1)).unwrap();
        state.store.put(&ns, SETTINGS_COLLECTION, SETTINGS_DOC, &json!({ "soglia": 3 })).unwrap();
        state.store.put(&skill_ns("altra"), "note", "a", &json!(1)).unwrap();

        // A mark left by something else does not decide: the wipe follows the swap.
        update::mark_reset(&state.store, "prova", "0.9.0").unwrap();
        // Open: nothing is swapped, nothing is wiped.
        state.open_skill.open("prova");
        let error = swap_and_reset(&state, "prova", "1.2.0", prepared(&state, &dir, "1.2.0")).unwrap_err().to_string();
        assert!(error.contains("Chiudi la skill"), "{error}");
        assert_eq!(state.installer.manifest("prova").unwrap().version, "1.1.7");
        assert!(state.store.get(&ns, "note", "a").unwrap().is_some() && !marked(&state));

        // Closed: the new files are in place, every collection of the skill is gone, the
        // reserved one too, and nothing of another skill.
        state.open_skill.clear();
        swap_and_reset(&state, "prova", "1.2.0", prepared(&state, &dir, "1.2.0")).unwrap();
        assert_eq!(state.installer.manifest("prova").unwrap().version, "1.2.0");
        assert_eq!(rimaste(&state.store, &ns), 0);
        assert!(state.store.get(&skill_ns("altra"), "note", "a").unwrap().is_some() && !marked(&state));
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // `minAppVersion` is compared with the compiled version: it must be made of numbers, or
    // every skill would pass for an app new enough.
    #[test]
    fn app_version_is_numbers() {
        assert!(update::version_numbers(env!("CARGO_PKG_VERSION")).is_some());
    }

    // The same at the start of the app, for a reset cut short by a crash.
    #[test]
    fn pending_reset_at_start() {
        let (state, dir) = state_in("avvio");
        let ns = skill_ns("prova");
        install_at(&state, &dir, "1.2.0");
        state.store.put(&ns, "note", "a", &json!(1)).unwrap();
        state.store.put(&skill_ns("altra"), "note", "a", &json!(1)).unwrap();
        update::mark_reset(&state.store, "prova", "1.2.0").unwrap();
        drop(state);
        let state = AppState::open(&dir).unwrap();
        assert!(state.store.get(&ns, "note", "a").unwrap().is_none());
        assert!(state.store.get(&skill_ns("altra"), "note", "a").unwrap().is_some());
        assert!(state.store.get(NS_LOCAL, update::PENDING_RESET, "prova").unwrap().is_none());
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Uninstalling takes the skill's file list away too, with or without its data (where the
    // lists exist).
    #[test]
    fn uninstall_forgets_file_list() {
        use personal_core::file_check::FILE_LISTS;
        if !FILE_CHECK {
            return;
        }
        for delete_data in [false, true] {
            let store = archivio();
            store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova" })).unwrap();
            store.put(NS_LOCAL, FILE_LISTS, "prova", &json!({ "version": "1.0.0", "files": [] })).unwrap();
            store.put(NS_LOCAL, FILE_LISTS, "altra", &json!({ "version": "1.0.0", "files": [] })).unwrap();
            forget_skill(&store, "prova", delete_data).unwrap();
            assert!(store.get(NS_LOCAL, FILE_LISTS, "prova").unwrap().is_none());
            assert!(store.get(NS_LOCAL, FILE_LISTS, "altra").unwrap().is_some());
        }
    }

    /// This file without its tests.
    fn source() -> &'static str {
        include_str!("commands.rs").split("\n#[cfg(test)]").next().unwrap()
    }

    /// The commands of this file, in order, each with the first statement of its body.
    fn commands() -> Vec<(&'static str, &'static str)> {
        source()
            .split("#[tauri::command]")
            .skip(1)
            .map(|command| {
                let name = command.split("fn ").nth(1).unwrap().split('(').next().unwrap();
                let body = command.split_once(" {\n").unwrap().1;
                let first = body.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("use ")).unwrap();
                (name, first)
            })
            .collect()
    }

    // Every command asks for the session key before anything else (`session_claim` hands it
    // out): a frame of a skill, which does not have it, gets nothing from any of them.
    #[test]
    fn commands_check_session_first() {
        let commands = commands();
        for (name, first) in &commands {
            if *name != "session_claim" {
                assert_eq!(*first, "state.session.check(&token)?;", "{name}");
            }
        }
        let names: Vec<&str> = commands.iter().map(|(name, _)| *name).collect();
        for new in ["skill_verify", "app_update_check", "app_update_open"] {
            assert!(names.contains(&new), "{new}");
        }
    }

    // What a skill can ask through the bridge is a closed list: checking the skills' files
    // and the app's updates are commands of the app's page only.
    #[test]
    fn skill_methods_closed() {
        let body = source().split("pub async fn skill_call(").nth(1).unwrap();
        let methods: Vec<&str> = body.lines().filter_map(|l| l.trim().strip_prefix('"')?.split_once("\" =>").map(|(method, _)| method)).collect();
        assert_eq!(methods, [
            "storage.get", "storage.put", "storage.delete", "storage.list", "net.fetch", "net.image", "net.sinceLastFetch",
            "app.openExternal", "site.pick", "app.paese", "settings.get", "settings.set", "settings.setOptions",
        ]);
    }

    // No method of the bridge reaches the mark of an automatic update: only the app's page
    // takes it (`skill_update_notice`), and only an automatic update writes it.
    #[test]
    fn update_mark_not_in_bridge() {
        let body = source().split("pub async fn skill_call(").nth(1).unwrap().split("\n}\n").next().unwrap();
        for word in ["updatedByItself", "\"installed\"", "take_update_notice", "record_install"] {
            assert!(!body.contains(word), "{word}");
        }
        let bridge = include_str!("../../src/lib/bridge.ts");
        assert!(!bridge.contains("skillUpdateNotice") && !bridge.contains("updatedByItself"));
    }

    // The parameters a skill sends today read the same as text: Tauri read them from the body
    // of the request, now `read_params` reads the text that the page writes with
    // `JSON.stringify` (here `serde_json::to_string`, the same text for these values).
    #[test]
    fn params_same_as_before() {
        let nested = |n: usize| (0..n).fold(json!(1), |v, _| json!([v]));
        for params in [
            json!({ "collection": "note", "id": "a", "data": { "testo": "ciao «€» \u{1F600}", "n": -1.5e-7, "big": 9007199254740993u64, "neg": i64::MIN, "vuoto": {}, "nulla": null, "elenco": [true, false, "", []] } }),
            json!({ "url": "https://www.example.com/a?b=c#d", "headers": { "accept": "text/html" }, "body": "x=1&y=2" }),
            json!({ "id": "chiave", "value": ["a", "b"] }),
            json!({ "$serde_json": 1, "$serde_json::private": "non è la chiave" }),
            json!({ "data": nested(125) }),
            json!(null),
            json!([]),
        ] {
            let body = serde_json::to_string(&json!({ "token": "t", "params": params })).unwrap();
            let before = serde_json::from_str::<Value>(&body).unwrap()["params"].clone();
            assert_eq!(read_params(&serde_json::to_string(&params).unwrap()).unwrap(), before, "{params}");
        }
    }

    // The depth that passes is the one that passed before: 126 levels from `params`, which in
    // the body of the request made the 127 that `serde_json` reads; one more fails as it failed.
    #[test]
    fn params_depth() {
        let nested = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        let body = |n: usize| format!(r#"{{"token":"t","params":{}}}"#, nested(n));
        assert!(serde_json::from_str::<Value>(&body(PARAMS_DEPTH)).is_ok());
        assert!(serde_json::from_str::<Value>(&body(PARAMS_DEPTH + 1)).is_err());
        assert!(read_params(&nested(PARAMS_DEPTH)).is_ok());
        assert_eq!(read_params(&nested(PARAMS_DEPTH + 1)).unwrap_err().to_string(), "Dati non validi: valore troppo annidato");
        assert_eq!(read_params(&nested(5000)).unwrap_err().to_string(), "Dati non validi: valore troppo annidato");
    }

    // The reserved key of `serde_json` is refused wherever it is, never expanded: first or not
    // first, in an array, deep, written with escapes, nested in its own value.
    #[test]
    fn params_reserved_key() {
        let key = personal_core::safe_json::RAW_VALUE_KEY;
        let twice = format!(r#"{{"{key}":{}}}"#, serde_json::to_string(&format!(r#"{{"{key}":"[1]"}}"#)).unwrap());
        for text in [
            format!(r#"{{"{key}":"{{\"collection\":\"x\"}}"}}"#),
            format!(r#"{{"collection":"x","data":{{"a":1,"{key}":"[1]"}}}}"#),
            format!(r#"{{"collection":"x","data":[1,{{"{key}":"2"}}]}}"#),
            format!(r#"{{"collection":"x","data":{}{{"{key}":"3"}}{}}}"#, "[".repeat(90), "]".repeat(90)),
            r#"{"collection":"x","data":{"\u0024serde_json::private::RawValue":"[1]"}}"#.to_string(),
            r#"{"collection":"x","data":{"$serde_json::private::RawValu\u0065":"[1]"}}"#.to_string(),
            format!(r#"{{"collection":"x","data":{twice}}}"#),
        ] {
            assert_eq!(read_params(&text).unwrap_err().to_string(), "Dati non validi: chiave riservata", "{text}");
        }
        // As a value, or as a different key, it is only text.
        assert!(read_params(&format!(r#"{{"collection":"x","data":{{"k":"{key}","{key}x":1}}}}"#)).is_ok());
        // What is not JSON at all (the page never sends it) is refused without echoing it.
        assert_eq!(read_params("{\"collection\":").unwrap_err().to_string(), "Dati non validi: parametri non leggibili");
    }

    fn found_releases() -> app_update::Found {
        let release = |version: &str| app_update::Release { version: version.into(), notes: "## Novità".into(), apk: true };
        app_update::Found { stable: Some(release("1.0.0")), any: Some(release("1.1.0")) }
    }

    // The notice comes from the last saved check and the settings, worked out at every
    // reading: a switch turned off or a newer app leave no old notice behind.
    #[test]
    fn update_notice_from_saved() {
        let store = archivio();
        let version = |store: &Store, current: &str| update_notice(store, current).unwrap().map(|r| r.version);
        assert_eq!(version(&store, "0.1.3"), None, "nothing saved, nothing to say");
        app_update::save(&store, 1, &found_releases()).unwrap();
        assert_eq!(version(&store, "0.1.3"), Some("1.1.0".into()));
        assert_eq!(version(&store, "1.0.0"), None, "a stable version ignores pre-releases");
        assert_eq!(version(&store, "1.1.0"), None);
        let set = |patch: Value| crate::settings::write(&store, &serde_json::from_value(patch).unwrap()).unwrap();
        set(json!({ "appPrereleases": false }));
        assert_eq!(version(&store, "0.1.3"), Some("1.0.0".into()));
        set(json!({ "appUpdates": false }));
        assert_eq!(version(&store, "0.1.3"), None, "off: not even the saved notice");
    }

    // One request per run of the app, whether it went well or not, and none when no check is due.
    #[test]
    fn once_per_run() {
        let asked = std::sync::atomic::AtomicBool::new(false);
        let day = app_update::CHECK_EVERY_MS;
        assert!(!update_turn(&asked, Some(10 * day), 10 * day + 5), "not due: nothing asked, and the turn is still there");
        assert!(update_turn(&asked, Some(10 * day), 11 * day));
        assert!(!update_turn(&asked, Some(10 * day), 11 * day), "the page reloaded: not again in this run");
        assert!(!update_turn(&asked, None, 12 * day));
    }

    fn installata(store: &Store) {
        let record = json!({ "id": "prova", "version": "1.2.0", "source": { "label": "un_utente/skills", "home": null } });
        store.put(NS_LOCAL, "installed", "prova", &record).unwrap();
    }

    // The export contains only that skill's data.
    #[test]
    fn export_only_that_skill() {
        let store = archivio();
        installata(&store);
        store.put(&skill_ns("prova"), "note", "a", &json!({ "testo": "uno" })).unwrap();
        store.put(&skill_ns("prova"), SETTINGS_COLLECTION, SETTINGS_DOC, &json!({ "soglia": 10 })).unwrap();
        store.put(&skill_ns("altra"), "note", "a", &json!({ "testo": "di un'altra" })).unwrap();
        store.put(NS_APP, "settings", "main", &json!({ "accent": "#123456" })).unwrap();

        let (name, bytes, count) = export_backup(&store, "prova", "PC Linux", 1_795_801_330, 60).unwrap();
        assert_eq!(name, "prova-2026-11-27.personal.json");
        assert_eq!(count, 2);
        let file: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(file["skill"], json!({ "id": "prova", "versione": "1.2.0", "provenienza": "un_utente/skills" }));
        assert_eq!(file["esportato"], "2026-11-27T18:42:10+01:00");
        assert_eq!(file["dispositivo"], "PC Linux");
        let text = String::from_utf8(bytes).unwrap();
        for absent in ["di un'altra", "#123456", "installed"] {
            assert!(!text.contains(absent), "{absent}");
        }
    }

    // The lists of the `marks` settings leave with the backup and come back with it.
    #[test]
    fn backup_with_lists() {
        let store = archivio();
        installata(&store);
        let ns = skill_ns("prova");
        skill_options_write(&store, &with_marks(), &ns, "stores", &list()).unwrap();
        skill_settings_write(&store, &with_marks(), &ns, "stores", json!({ "61": "yes" })).unwrap();
        let (_, bytes, count) = export_backup(&store, "prova", "PC Linux", 1_795_801_330, 60).unwrap();
        assert_eq!(count, 2);
        store.drop_namespace(&ns).unwrap();
        import_backup(&store, "prova", &bytes, ImportMode::Merge, wall_ms(), false).unwrap();
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_OPTIONS_DOC).unwrap().unwrap().data, json!({ "stores": list() }));
        assert_eq!(skill_settings_read(&store, &with_marks(), &ns).unwrap()["stores"], json!({ "61": "yes" }));
    }

    // A skill that is not installed is not exported, nor with an impossible time zone offset.
    #[test]
    fn export_not_installed_or_bad_offset() {
        let store = archivio();
        store.put(&skill_ns("prova"), "note", "a", &json!(1)).unwrap();
        assert!(matches!(export_backup(&store, "prova", "PC Linux", 0, 0), Err(Error::NotFound(_))));
        installata(&store);
        assert!(export_backup(&store, "prova", "PC Linux", 0, 100_000).is_err());
        export_backup(&store, "prova", "PC Linux", 0, 0).unwrap();
    }

    /// Un file di backup della skill `prova` con una nota, modificata all'ora indicata.
    fn file_di_backup(skill: &str, ms: u64) -> Vec<u8> {
        file_con_provenienza(skill, ms, Value::Null)
    }

    fn file_con_provenienza(skill: &str, ms: u64, provenienza: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "formato": "personal-backup", "versione": 1,
            "skill": { "id": skill, "versione": "1.2.0", "provenienza": provenienza },
            "esportato": "2026-11-27T18:42:10+01:00", "dispositivo": "PC Linux",
            "documenti": [{ "collection": "note", "id": "a", "data": { "testo": "dal file" }, "hlc": format!("{ms:012x}-0000-altro") }]
        }))
        .unwrap()
    }

    /// L'esito di un'importazione che non doveva chiedere conferme.
    fn done(result: Result<Imported>) -> ImportOutcome {
        match result.unwrap() {
            Imported::Done(outcome) => outcome,
            Imported::OtherOrigin { file, skill } => panic!("chiesta una conferma: file {file}, skill {skill:?}"),
        }
    }

    // A backup from another origin does not get in without confirmation.
    #[test]
    fn other_origin_needs_confirmation() {
        let store = archivio();
        installata(&store); // da `un_utente/skills`
        let ns = skill_ns("prova");
        store.put(&ns, "note", "b", &json!({ "testo": "la mia" })).unwrap();
        let before = store.changes_since(0, 100).unwrap();
        let now = wall_ms();
        let bytes = file_con_provenienza("prova", now, json!("qualcun_altro/skills"));

        for mode in [ImportMode::Merge, ImportMode::Restore] {
            match import_backup(&store, "prova", &bytes, mode, now, false).unwrap() {
                Imported::OtherOrigin { file, skill } => {
                    assert_eq!((file.as_str(), skill.as_deref()), ("qualcun_altro/skills", Some("un_utente/skills")));
                }
                Imported::Done(_) => panic!("importato senza conferma"),
            }
            // Senza conferma non è cambiato nulla.
            assert_eq!(store.changes_since(0, 100).unwrap(), before);
        }
        // Con la conferma entra.
        let out = done(import_backup(&store, "prova", &bytes, ImportMode::Merge, now, true));
        assert_eq!(out.written, [("note".to_string(), "a".to_string())]);
    }

    // The same origin, or none, asks for no confirmation.
    #[test]
    fn same_or_no_origin_no_confirmation() {
        let now = wall_ms();
        for provenienza in [json!("un_utente/skills"), Value::Null] {
            let store = archivio();
            installata(&store);
            let out = done(import_backup(&store, "prova", &file_con_provenienza("prova", now, provenienza), ImportMode::Merge, now, false));
            assert_eq!(out.written.len(), 1);
        }
    }

    // A skill that came from a folder asks for confirmation for a backup with an origin.
    #[test]
    fn folder_skill_confirms_origin() {
        // Di una cartella nel file non resta nulla (`portable_origin`): se il file una
        // provenienza ce l'ha, non è la stessa.
        let store = archivio();
        let record = json!({ "id": "prova", "version": "1.2.0", "source": { "label": "/home/qualcuno/catalogo", "home": null } });
        store.put(NS_LOCAL, "installed", "prova", &record).unwrap();
        let now = wall_ms();
        let result = import_backup(&store, "prova", &file_con_provenienza("prova", now, json!("un_utente/skills")), ImportMode::Merge, now, false).unwrap();
        assert!(matches!(result, Imported::OtherOrigin { skill: None, .. }));
        assert!(store.export_ns(&skill_ns("prova")).unwrap().is_empty());
    }

    // An invalid file is rejected before the confirmation is asked.
    #[test]
    fn invalid_file_before_confirmation() {
        let store = archivio();
        installata(&store);
        let now = wall_ms();
        let future = file_con_provenienza("prova", now + MAX_FUTURE_MS + 1, json!("qualcun_altro/skills"));
        let error = import_backup(&store, "prova", &future, ImportMode::Merge, now, false).err().unwrap().to_string();
        assert!(error.contains("oltre 24 ore nel futuro"), "{error}");
    }

    // Exported data comes back after it has been deleted.
    #[test]
    fn export_delete_import() {
        let store = archivio();
        installata(&store);
        let ns = skill_ns("prova");
        store.put(&ns, "note", "a", &json!({ "testo": "uno" })).unwrap();
        store.put(&ns, SETTINGS_COLLECTION, SETTINGS_DOC, &json!({ "soglia": 10 })).unwrap();
        let before = store.export_ns(&ns).unwrap();
        let (_, bytes, _) = export_backup(&store, "prova", "PC Linux", 1_795_801_330, 60).unwrap();

        forget_skill(&store, "prova", true).unwrap();
        assert!(store.export_ns(&ns).unwrap().is_empty());
        installata(&store);
        // La provenienza scritta nel file è quella della skill installata: nessuna conferma.
        let out = done(import_backup(&store, "prova", &bytes, ImportMode::Merge, wall_ms(), false));
        assert_eq!((out.written.len(), out.older, out.deleted, out.same), (2, 0, 0, 0));
        assert_eq!(store.export_ns(&ns).unwrap(), before);
    }

    #[test]
    fn un_file_rifiutato_non_cambia_l_archivio() {
        let store = archivio();
        installata(&store);
        let ns = skill_ns("prova");
        store.put(&ns, "note", "a", &json!({ "testo": "la mia" })).unwrap();
        let before = store.changes_since(0, 100).unwrap();
        let now = wall_ms();
        let rejected = [
            (file_di_backup("altra", now), ImportMode::Merge, "non di questa skill"),
            (file_di_backup("altra", now), ImportMode::Restore, "non di questa skill"),
            (file_di_backup("prova", now + MAX_FUTURE_MS + 1), ImportMode::Merge, "oltre 24 ore nel futuro"),
            (b"non un backup".to_vec(), ImportMode::Merge, "non è un backup di Personal"),
            (vec![b' '; MAX_BACKUP_BYTES as usize + 1], ImportMode::Merge, "troppo grande"),
            // Un file rimasto a metà (una scrittura interrotta): mai importato in parte.
            (file_di_backup("prova", now)[..200].to_vec(), ImportMode::Merge, "non è un backup di Personal"),
            (file_di_backup("prova", now)[..200].to_vec(), ImportMode::Restore, "non è un backup di Personal"),
        ];
        for (bytes, mode, why) in &rejected {
            let error = import_backup(&store, "prova", bytes, *mode, now, true).err().unwrap().to_string();
            assert!(error.contains(why), "{error}");
            assert_eq!(store.changes_since(0, 100).unwrap(), before, "{why}");
        }
        // Un file rifiutato per la data non sposta nemmeno l'orologio: la prossima modifica ha l'ora vera.
        let next = store.put(&ns, "note", "b", &json!(1)).unwrap().updated;
        assert!(next < format!("{:012x}", now + MAX_FUTURE_MS), "{next}");
    }

    // Nothing is imported into a skill that is not installed.
    #[test]
    fn import_not_installed() {
        // Succede se la si disinstalla mentre la finestra dei file è ancora aperta.
        let store = archivio();
        let bytes = file_di_backup("prova", wall_ms());
        for mode in [ImportMode::Merge, ImportMode::Restore] {
            assert!(matches!(import_backup(&store, "prova", &bytes, mode, wall_ms(), true), Err(Error::NotFound(_))));
        }
        assert!(store.export_ns(&skill_ns("prova")).unwrap().is_empty());
    }

    // Restore also accepts a file with a date in the future.
    #[test]
    fn restore_accepts_future_date() {
        let store = archivio();
        installata(&store);
        let now = wall_ms();
        let bytes = file_di_backup("prova", now + 10 * MAX_FUTURE_MS);
        let out = done(import_backup(&store, "prova", &bytes, ImportMode::Restore, now, false));
        assert_eq!(out.written, [("note".to_string(), "a".to_string())]);
        // La data scritta è di adesso e di questo dispositivo, non quella del file.
        let doc = store.get(&skill_ns("prova"), "note", "a").unwrap().unwrap();
        assert!(doc.updated.ends_with("-prova") && doc.updated < format!("{:012x}", now + MAX_FUTURE_MS), "{}", doc.updated);
    }

    // In the backup, the origin carries neither paths nor credentials.
    #[test]
    fn backup_origin_no_paths_or_credentials() {
        assert_eq!(portable_origin("un_utente/skills").as_deref(), Some("un_utente/skills"));
        assert_eq!(portable_origin("un_utente/skills@prova").as_deref(), Some("un_utente/skills@prova"));
        assert_eq!(portable_origin("https://nome:segreto@esempio.it/catalogo/").as_deref(), Some("https://esempio.it/catalogo/"));
        assert_eq!(portable_origin("https://esempio.it/catalogo/").as_deref(), Some("https://esempio.it/catalogo/"));
        for local in ["/home/qualcuno/catalogo", "C:\\Users\\qualcuno\\catalogo", "", "non un repository"] {
            assert_eq!(portable_origin(local), None, "{local}");
        }
        // Nel file, quindi, di una skill arrivata da una cartella non resta il percorso.
        let store = archivio();
        let record = json!({ "id": "prova", "version": "1.2.0", "source": { "label": "/home/qualcuno/catalogo", "home": null } });
        store.put(NS_LOCAL, "installed", "prova", &record).unwrap();
        let (_, bytes, _) = export_backup(&store, "prova", "PC Linux", 0, 0).unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("qualcuno"));
    }

    // Data that is too large is rejected before it is loaded.
    #[test]
    fn oversized_data_before_loading() {
        let store = archivio();
        installata(&store);
        let big = json!("x".repeat(250 * 1024));
        for i in 0..=(MAX_BACKUP_BYTES / (250 * 1024)) {
            store.put(&skill_ns("prova"), "note", &format!("n{i}"), &big).unwrap();
        }
        let error = export_backup(&store, "prova", "PC Linux", 0, 0).unwrap_err().to_string();
        assert!(error.contains("non si possono esportare"), "{error}");
    }

    // After an import, one event per collection, not per document.
    #[test]
    fn import_event_per_collection() {
        let written: Vec<(String, String)> =
            (0..50_000).map(|i| (if i % 2 == 0 { "note" } else { SETTINGS_COLLECTION }.to_string(), format!("n{i}"))).collect();
        assert_eq!(changed_collections(&written).into_iter().collect::<Vec<_>>(), [SETTINGS_COLLECTION, "note"]);
        assert!(changed_collections(&[]).is_empty());
    }

    #[test]
    fn i_modi_dell_importazione_sono_due() {
        assert_eq!(import_mode("merge").unwrap(), ImportMode::Merge);
        assert_eq!(import_mode("restore").unwrap(), ImportMode::Restore);
        for bad in ["", "MERGE", "replace", "merge "] {
            assert!(import_mode(bad).is_err(), "{bad}");
        }
    }

    // The device name comes from the platform.
    #[test]
    fn device_name_from_platform() {
        assert_eq!(device_label("linux"), "PC Linux");
        assert_eq!(device_label("windows"), "PC Windows");
        assert_eq!(device_label("android"), "Telefono Android");
        assert_eq!(device_label("freebsd"), "freebsd");
    }

    #[test]
    fn senza_il_permesso_net_non_si_apre_niente() {
        // L'host è in elenco: a fermare la richiesta deve essere proprio il permesso mancante.
        let m = manifest(&[], &["www.personal-prova.invalid"]);
        let errore = allowed_url(&m, "https://www.personal-prova.invalid/").unwrap_err();
        assert!(errore.to_string().contains("non ha chiesto l'accesso alla rete"), "{errore}");
    }

    /// A catalog view with the one skill `prova` at `version`, read as `signing`, from a catalog
    /// folder that does not need to exist.
    /// A catalog of one skill: `text` stands for the sha256 of its entry's text.
    fn view_with(label: &str, version: &str, text: char, signing: Signing) -> CatalogView {
        let registry = Arc::new(Registry::new(personal_core::registry::Source::parse(label).unwrap()).unwrap());
        let entry = IndexEntry {
            manifest: serde_json::from_value(json!({ "id": "prova", "name": "Prova", "version": version })).unwrap(),
            files: Vec::new(),
            text_sha256: text.to_string().repeat(64),
        };
        let skill = personal_core::catalog::CatalogEntry { source: 0, entry, origin_changed: None };
        CatalogView {
            repos: vec![registry],
            signing: vec![signing],
            merged: personal_core::catalog::Merged { skills: vec![skill], notes: Vec::new() },
            labels: vec![label.into()],
            maintainers: vec![None],
            suggested: std::collections::HashMap::new(),
        }
    }

    // Updates come by themselves only from a catalog with a valid signature.
    #[test]
    fn update_plan_needs_signature() {
        let (state, dir) = state_in("piano-firma");
        let label = dir.join("catalogo").to_str().unwrap().to_string();
        install_at(&state, &dir, "1.0.0");
        state.store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": "1.0.0", "source": { "label": label } })).unwrap();
        let plan = |signing: Signing| {
            let view = view_with(&label, "1.1.0", 'e', signing);
            update_plan(&state, &view.merged.skills[0], &view.repos[0], &view.signing[0])
        };
        assert_eq!(plan(Signing::Signed { key: "K".into() }), UpdatePlan::Auto);
        assert_eq!(plan(Signing::Unsigned), UpdatePlan::Ask);
        assert_eq!(plan(Signing::Pending { key: "K".into() }), UpdatePlan::Ask);
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Only the entry the card showed is installed.
    #[test]
    fn install_needs_same_fingerprint() {
        let view = view_with("/catalogo", "1.0.0", 'e', Signing::Signed { key: "K".into() });
        let skill = &view.merged.skills[0];
        let shown = fingerprint(&view, skill);
        assert!(check_fingerprint(&view, skill, Some(&shown), false).is_ok());
        // Another entry text, another key, or the same text from an unsigned read: changed.
        for other in [
            view_with("/catalogo", "1.0.0", 'f', Signing::Signed { key: "K".into() }),
            view_with("/catalogo", "1.0.0", 'e', Signing::Signed { key: "L".into() }),
            view_with("/catalogo", "1.0.0", 'e', Signing::Unsigned),
            view_with("/altro", "1.0.0", 'e', Signing::Signed { key: "K".into() }),
        ] {
            let error = check_fingerprint(&other, &other.merged.skills[0], Some(&shown), false).unwrap_err();
            assert!(matches!(error, Error::CatalogChanged(_)));
            assert_eq!(serde_json::to_value(&error).unwrap()["code"], "catalog_changed");
        }
        // Without a fingerprint: only «Reinstalla».
        assert!(check_fingerprint(&view, skill, None, false).is_err());
        assert!(check_fingerprint(&view, skill, None, true).is_ok());
        assert!(check_fingerprint(&view, skill, Some("x"), true).is_err());
    }

    // The Settings trust only the key the last read offered, never for the default catalog.
    #[test]
    fn trust_key_refusals() {
        let (state, dir) = state_in("fidati");
        // The default catalog (in the list when nothing was chosen) never, whatever is offered:
        // refused before looking at the offer.
        for key in [personal_core::signing::DEFAULT_CATALOG_KEY, "x"] {
            let refused = trust_key(&state, crate::state::DEFAULT_REGISTRY, key).unwrap_err().to_string();
            assert!(refused.contains("catalogo predefinito non si cambia"), "{key}: {refused}");
        }
        // A catalog that is not among the chosen ones.
        assert!(matches!(trust_key(&state, "altro/skills", "x"), Err(Error::NotFound(_))));
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // The blocked state as the Settings read it: the reason, the keys, and whether to offer trust.
    #[test]
    fn blocked_shape() {
        use personal_core::signing::Refusal;
        assert_eq!(blocked_json(&Refusal::Missing { pinned: true }), json!({ "reason": "missing", "canTrust": false }));
        assert_eq!(blocked_json(&Refusal::Older), json!({ "reason": "older", "canTrust": false }));
        assert_eq!(
            blocked_json(&Refusal::OtherKey { known: "A".into(), offered: "B".into(), can_trust: true }),
            json!({ "reason": "otherKey", "known": "A", "offered": "B", "canTrust": true })
        );
    }

    /// A skill with a device entry and a normal one, on an app that knows `scope`.
    fn with_device(swipe_scope: Option<&str>) -> Manifest {
        let mut swipe = json!({ "id": "swipe", "type": "boolean", "label": "Swipe", "default": false });
        if let Some(scope) = swipe_scope {
            swipe["scope"] = json!(scope);
            swipe["platformDefault"] = json!({ "android": true });
        }
        let m: Manifest = serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "minAppVersion": "0.1.6",
            "settings": [swipe, { "id": "soglia", "type": "number", "label": "Soglia", "default": 5, "min": 0, "max": 50 }]
        }))
        .unwrap();
        m.validate().unwrap();
        m
    }

    // A write of a device entry goes only to `local/deviceSettings/<id>`; `main` stays as it was.
    #[test]
    fn device_written_in_local() {
        let store = archivio();
        let ns = skill_ns("prova");
        let m = with_device(Some("device"));
        assert!(!skill_settings_write(&store, &m, &ns, "soglia", json!(8)).unwrap().1);
        let main_before = store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().unwrap();
        let (all, on_device) = skill_settings_write(&store, &m, &ns, "swipe", json!(true)).unwrap();
        assert!(on_device);
        assert_eq!(all, json!({ "swipe": true, "soglia": 8 }));
        assert_eq!(store.get(NS_LOCAL, DEVICE_SETTINGS, "prova").unwrap().unwrap().data, json!({ "swipe": true }));
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().unwrap(), main_before);
        // Read again, as after a restart.
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap()["swipe"], json!(true));
        // A key with the same id in `main` (from another device, from a file) does not count.
        store.put(&ns, SETTINGS_COLLECTION, SETTINGS_DOC, &json!({ "swipe": false, "soglia": 8 })).unwrap();
        assert_eq!(skill_settings_read(&store, &m, &ns).unwrap()["swipe"], json!(true));
    }

    // Installing or updating a skill whose entries keep their `scope` writes no settings at all.
    #[test]
    fn no_scope_change_no_write() {
        let store = archivio();
        let ns = skill_ns("prova");
        let m = with_device(Some("device"));
        skill_settings_write(&store, &m, &ns, "soglia", json!(8)).unwrap();
        skill_settings_write(&store, &m, &ns, "swipe", json!(true)).unwrap();
        let before = store.changes_since(0, 1000).unwrap().1;
        assert!(!settings_moved_out(&store, &m).unwrap());
        assert_eq!(store.changes_since(0, 1000).unwrap().1, before, "nothing written");
        // A skill without device entries, with its values saved.
        let plain = archivio();
        skill_settings_write(&plain, &con_impostazioni(), &ns, "soglia", json!(8)).unwrap();
        let before = plain.changes_since(0, 1000).unwrap().1;
        assert!(!settings_moved_out(&plain, &con_impostazioni()).unwrap());
        assert_eq!(plain.changes_since(0, 1000).unwrap().1, before, "nothing written");
        // Nothing saved yet: nothing written either.
        let empty = archivio();
        assert!(!settings_moved_out(&empty, &m).unwrap());
        assert_eq!(empty.changes_since(0, 1000).unwrap().0.len(), 0);
    }

    // A change of `scope` writes no document that travels, in either direction: moving an
    // entry to the device leaves its old key in `main`, ignored; moving it back takes the
    // device value away, and the key left in `main` counts again.
    #[test]
    fn scope_change_local_only() {
        let store = archivio();
        let ns = skill_ns("prova");
        let normal = with_device(None);
        skill_settings_write(&store, &normal, &ns, "swipe", json!(true)).unwrap();
        skill_settings_write(&store, &normal, &ns, "soglia", json!(8)).unwrap();
        let travelling = || store.changes_since(0, 1000).unwrap().1;
        let before = travelling();
        let device = with_device(Some("device"));
        assert!(!settings_moved_out(&store, &device).unwrap());
        assert_eq!(travelling(), before, "nothing that travels was written");
        assert_eq!(store.get(&ns, SETTINGS_COLLECTION, SETTINGS_DOC).unwrap().unwrap().data, json!({ "swipe": true, "soglia": 8 }));
        assert_eq!(skill_settings_read(&store, &device, &ns).unwrap()["swipe"], json!(false), "the key in main is ignored");
        skill_settings_write(&store, &device, &ns, "swipe", json!(false)).unwrap();
        assert!(settings_moved_out(&store, &normal).unwrap());
        assert_eq!(travelling(), before, "nothing that travels was written");
        assert!(store.get(NS_LOCAL, DEVICE_SETTINGS, "prova").unwrap().is_none());
        assert_eq!(skill_settings_read(&store, &normal, &ns).unwrap()["swipe"], json!(true), "the old key counts again");
    }

    // The mark of an automatic update is taken once; the record stays, without it.
    #[test]
    fn update_notice_once() {
        let store = archivio();
        store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": "1.2.0", "updatedByItself": true })).unwrap();
        assert_eq!(take_update_notice(&store, "prova").unwrap().as_deref(), Some("1.2.0"));
        assert_eq!(take_update_notice(&store, "prova").unwrap(), None);
        assert_eq!(store.get(NS_LOCAL, "installed", "prova").unwrap().unwrap().data, json!({ "id": "prova", "version": "1.2.0" }));
        assert_eq!(take_update_notice(&store, "altra").unwrap(), None);
    }

    // Device settings hold on Linux and Android, read for the platform the app runs on.
    #[test]
    fn device_settings_platforms() {
        assert_eq!(DEVICE_SETTINGS_HOLD, cfg!(any(target_os = "linux", target_os = "android")));
        assert_eq!(SETTINGS_PAGES_HOLD, cfg!(any(target_os = "linux", target_os = "android")));
        if cfg!(target_os = "linux") {
            assert_eq!(settings_platform(), Some("linux"));
        }
    }

    // «Elimina anche i dati» takes the device settings away; uninstalling without it leaves them.
    #[test]
    fn device_settings_uninstall() {
        for delete_data in [true, false] {
            let store = archivio();
            store.put(NS_LOCAL, "installed", "prova", &json!({ "id": "prova", "version": "1.0.0" })).unwrap();
            store.put(NS_LOCAL, DEVICE_SETTINGS, "prova", &json!({ "swipe": true })).unwrap();
            store.put(NS_LOCAL, DEVICE_SETTINGS, "altra", &json!({ "swipe": true })).unwrap();
            forget_skill(&store, "prova", delete_data).unwrap();
            assert_eq!(store.get(NS_LOCAL, DEVICE_SETTINGS, "prova").unwrap().is_some(), !delete_data);
            assert!(store.get(NS_LOCAL, DEVICE_SETTINGS, "altra").unwrap().is_some());
        }
    }

    // The exported file has no byte of a device value; importing or restoring a file that
    // has a key with its id in `main` does not change it.
    #[test]
    fn device_settings_backup() {
        const MARK: &str = "valore-del-dispositivo-7f3a";
        let store = archivio();
        installata(&store);
        let ns = skill_ns("prova");
        let m: Manifest = serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "minAppVersion": "0.1.6",
            "settings": [{ "id": "nome", "type": "text", "label": "Nome", "default": "", "scope": "device" }]
        }))
        .unwrap();
        store.put(&ns, "note", "a", &json!({ "testo": "uno" })).unwrap();
        skill_settings_write(&store, &m, &ns, "nome", json!(MARK)).unwrap();
        let (_, bytes, _) = export_backup(&store, "prova", "PC Linux", 1_795_801_330, 60).unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains(MARK));
        // A file from elsewhere with the same key in `main`.
        let other = archivio();
        installata(&other);
        other.put(&ns, SETTINGS_COLLECTION, SETTINGS_DOC, &json!({ "nome": "da fuori" })).unwrap();
        let (_, foreign, _) = export_backup(&other, "prova", "Altro", 1_795_801_330, 60).unwrap();
        for mode in [ImportMode::Merge, ImportMode::Restore] {
            import_backup(&store, "prova", &foreign, mode, wall_ms(), false).unwrap();
            assert_eq!(skill_settings_read(&store, &m, &ns).unwrap()["nome"], json!(MARK), "{mode:?}");
        }
    }
}
