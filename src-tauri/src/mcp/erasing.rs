//! Letters an agent deletes for good: every call asks the user first, and nothing brings them back.

use std::collections::BTreeMap;
use std::future::Future;

use depesha_core::store::MessageRow;
use depesha_mcp::{CancellationToken, Grant, NotDone, Right};
use serde::Serialize;
use tauri::AppHandle;

use super::PAUSED;
use super::changes::{INTERRUPTED, app_state, reason, running};
use super::questions::{self, Fresh, Question};
use crate::actions;
use crate::error::CmdError;
use crate::state::AppState;

const NO_RIGHT: &str = "Deleting letters for good needs its own right. Nothing was deleted.";
const NOT_ONE_FOLDER: &str = "Letters of one folder of one mailbox at a time. Nothing was deleted.";

/// A folder of a mailbox, with its UIDVALIDITY.
type Key = (String, String, u32);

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
    // The server checks both too; an erasing that cannot be undone does not rely on it.
    erasable(client, &rows).map_err(|why| NotDone::Refused(why.to_owned()))?;
    running_all(&state, &rows)?;
    let what = Question::delete_forever(&rows);
    let checked = questions::allowed(&state, client, what, &rows, cancelled, None).await?;
    running_all(&state, &rows)?;
    // Only the rows just checked: a sync may have given a number of theirs to another letter since.
    let erased = erase_groups(by_folder(checked), |key, rows| {
        let state = state.clone();
        async move { actions::erase_group(&state, &key, &rows).await }
    })
    .await?;
    state.emit_main("mcp-erased", told(client, erased));
    Ok(erased)
}

/// What `mcp-erased` carries.
#[derive(Serialize, Clone)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpErased {
    client: String,
    letters: usize,
}

fn told(client: &Grant, letters: usize) -> McpErased {
    McpErased {
        client: client.client_name.clone(),
        letters,
    }
}

/// The client may erase, and the letters are of one folder of one mailbox.
fn erasable(client: &Grant, rows: &[MessageRow]) -> Result<(), &'static str> {
    if !client.may(Right::DeleteForever) {
        return Err(NO_RIGHT);
    }
    let Some(first) = rows.first() else {
        return Err(NOT_ONE_FOLDER);
    };
    if rows
        .iter()
        .any(|r| r.account_id != first.account_id || r.folder != first.folder)
    {
        return Err(NOT_ONE_FOLDER);
    }
    Ok(())
}

fn running_all(state: &AppState, rows: &[MessageRow]) -> Result<(), String> {
    if rows.iter().all(|r| running(state, &r.account_id)) {
        Ok(())
    } else {
        Err(PAUSED.to_owned())
    }
}

fn by_folder(checked: Vec<Fresh>) -> Vec<(Key, Vec<MessageRow>)> {
    let mut groups: BTreeMap<Key, Vec<MessageRow>> = BTreeMap::new();
    for (row, validity) in checked {
        groups
            .entry((row.account_id.clone(), row.folder.clone(), validity))
            .or_default()
            .push(row);
    }
    groups.into_iter().collect()
}

/// Erases group after group and stops at the first that fails; answers how many letters went,
/// or why none did.
async fn erase_groups<F, Done>(groups: Vec<(Key, Vec<MessageRow>)>, mut erase: F) -> Result<usize, String>
where
    F: FnMut(Key, Vec<MessageRow>) -> Done,
    Done: Future<Output = Result<(), CmdError>>,
{
    let mut erased = 0;
    for (key, rows) in groups {
        let count = rows.len();
        match erase(key, rows).await {
            Ok(()) => erased += count,
            Err(e) if erased == 0 => return Err(reason(&e)),
            Err(e) => {
                tracing::debug!(why = %reason(&e), erased, "mcp: erasing stopped part way");
                break;
            }
        }
    }
    Ok(erased)
}

#[cfg(test)]
mod tests {
    use depesha_core::ErrorKind;

    use super::*;
    use crate::mcp::changes::sample_row;

    fn grant(rights: &[Right]) -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: rights.to_vec(),
            accounts: vec!["a".into(), "b".into()],
        }
    }

    #[test]
    fn the_window_is_told_of_an_erasing_in_its_shape() {
        let client = grant(&[Right::DeleteForever]);
        assert_eq!(
            serde_json::to_value(told(&client, 3)).unwrap(),
            serde_json::json!({ "client": client.client_name, "letters": 3 })
        );
    }

    #[test]
    fn the_host_erases_only_with_the_right_and_only_one_folder() {
        let erasing = grant(&[Right::Read, Right::DeleteForever]);
        let rows = [sample_row(1, 1, Some("m1")), sample_row(2, 2, Some("m2"))];
        assert_eq!(erasable(&erasing, &rows), Ok(()));
        let others = grant(&[Right::Read, Right::Order, Right::Drafts, Right::OthersDrafts]);
        assert_eq!(erasable(&others, &rows), Err(NO_RIGHT));
        assert_eq!(erasable(&erasing, &[]), Err(NOT_ONE_FOLDER));
        let mut archived = rows.clone();
        archived[1].folder = "Archive".into();
        assert_eq!(erasable(&erasing, &archived), Err(NOT_ONE_FOLDER));
        let mut elsewhere = rows.clone();
        elsewhere[1].account_id = "b".into();
        assert_eq!(erasable(&erasing, &elsewhere), Err(NOT_ONE_FOLDER));
    }

    fn checked(validities: &[u32]) -> Vec<Fresh> {
        validities
            .iter()
            .zip(1..)
            .map(|(validity, id)| (sample_row(id, u32::try_from(id).unwrap(), Some("m")), *validity))
            .collect()
    }

    /// Erases with `fails` refusing the groups of those UIDVALIDITYs; answers the count and the groups tried.
    async fn erased(validities: &[u32], fails: &[u32]) -> (Result<usize, String>, Vec<Vec<i64>>) {
        let mut tried = Vec::new();
        let count = erase_groups(by_folder(checked(validities)), |key, rows| {
            tried.push(rows.iter().map(|r| r.id).collect());
            let failed = fails.contains(&key.2);
            async move {
                if failed {
                    Err(CmdError::new(ErrorKind::Network, "secret server text"))
                } else {
                    Ok(())
                }
            }
        })
        .await;
        (count, tried)
    }

    #[tokio::test]
    async fn the_count_is_of_the_letters_that_went() {
        assert_eq!(erased(&[7, 7, 7], &[]).await, (Ok(3), vec![vec![1, 2, 3]]));
        assert_eq!(erased(&[7, 8, 7], &[8]).await, (Ok(2), vec![vec![1, 3], vec![2]]));
        assert_eq!(
            erased(&[7, 8, 7], &[7]).await,
            (
                Err("The mail server cannot be reached now.".to_owned()),
                vec![vec![1, 3]]
            )
        );
    }
}
