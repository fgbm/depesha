//! Letters an agent deletes for good: every call asks the user first, and nothing brings them back.

use depesha_core::store::MessageRow;
use depesha_mcp::{CancellationToken, Grant, NotDone};
use serde_json::json;
use tauri::AppHandle;

use super::PAUSED;
use super::changes::{INTERRUPTED, app_state, reason, running};
use super::questions::{self, Question};
use crate::commands;
use crate::state::AppState;

const OPEN_TO_ERASE: &str =
    "The user has one of these letters open. Ask the user to close it, or leave it out. Nothing was deleted.";

/// Runs to its end even when the call that asked for it is dropped: the erasing and its event are one.
/// `cancelled` withdraws only the question.
pub(super) async fn erase(
    app: AppHandle,
    client: Grant,
    rows: Vec<MessageRow>,
    cancelled: CancellationToken,
) -> Result<usize, NotDone> {
    tauri::async_runtime::spawn(async move { erase_now(&app, &client, rows, &cancelled).await })
        .await
        .map_err(|_| NotDone::Refused(INTERRUPTED.to_owned()))?
}

async fn erase_now(
    app: &AppHandle,
    client: &Grant,
    rows: Vec<MessageRow>,
    cancelled: &CancellationToken,
) -> Result<usize, NotDone> {
    let state = app_state(app)?;
    ready(&state, &rows)?;
    let what = Question::delete_forever(&rows);
    questions::allowed(&state, client, what, &rows, cancelled, OPEN_TO_ERASE).await?;
    ready(&state, &rows)?;
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    commands::erase(&state, &ids).await.map_err(|e| reason(&e))?;
    state.emit_main(
        "mcp-erased",
        json!({ "client": client.client_name, "letters": rows.len() }),
    );
    Ok(rows.len())
}

/// The mailbox runs and no window has one of the letters open.
fn ready(state: &AppState, rows: &[MessageRow]) -> Result<(), String> {
    if !rows.iter().all(|r| running(state, &r.account_id)) {
        return Err(PAUSED.to_owned());
    }
    let open = state.clearing.open_ids();
    if rows.iter().any(|r| open.contains(&r.id)) {
        return Err(OPEN_TO_ERASE.to_owned());
    }
    Ok(())
}
