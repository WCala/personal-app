//! La sincronizzazione dove non c'è ancora (build di sviluppo fuori da Linux): la pagina
//! «Dispositivi» chiede lo stato e dice «Non ancora disponibile».

use crate::state::AppState;
use personal_core::error::Result;
use serde_json::{json, Value};
use tauri::State;

#[tauri::command]
pub fn sync_status(state: State<'_, AppState>, token: String) -> Result<Value> {
    state.session.check(&token)?;
    Ok(json!({ "disponibile": false }))
}
