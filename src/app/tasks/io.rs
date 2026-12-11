//! Session export, configuration updates, and history catch-up I/O.

use minicore_host::SessionClient;
use minicore_host_protocol::{ConfigRevision, SessionUpdateChanges};

use super::{PAGE, operation_id, options, session_error};
use crate::app::{Msg, NoticeLevel};
use crate::history::HistoryWindow;

pub async fn export(client: SessionClient, path: Option<String>) -> Msg {
    let target = client.target().clone();
    let path = path.unwrap_or_else(|| {
        format!(
            "minicore-{}-{}.md",
            client.target().session_id,
            jiff::Timestamp::now().strftime("%F")
        )
    });
    let file = path.clone();
    let runtime = tokio::runtime::Handle::current();
    let result = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let output = std::fs::File::create(&file).map_err(|error| format!("{file}: {error}"))?;
        let mut output = std::io::BufWriter::new(output);
        runtime
            .block_on(crate::history::export_markdown(&client, &mut output, 100))
            .map_err(|e| crate::fault::history_error_details(&e))?;
        output.flush().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    match result {
        Ok(()) => Msg::Notice(NoticeLevel::Info, format!("Exported to {path}")),
        Err(error) => Msg::Notice(NoticeLevel::Error, session_error(&target, error)),
    }
}

pub async fn update(
    client: &SessionClient,
    revision: ConfigRevision,
    changes: SessionUpdateChanges,
) -> Result<(), String> {
    client
        .update(operation_id()?, revision, changes, options())
        .await
        .map(drop)
        .map_err(|e| crate::fault::call_error_details(&e))
}

pub(super) async fn catch_up_history(
    client: &SessionClient,
    previous_upper: u64,
) -> Result<HistoryWindow, String> {
    let mut tail = HistoryWindow::tail(client, PAGE)
        .await
        .map_err(|e| crate::fault::history_error_details(&e))?;
    if tail.upper_bound < previous_upper {
        return Ok(tail);
    }
    let floor = previous_upper.saturating_sub(1);
    let mut records = std::mem::take(&mut tail.items);
    let mut latest_tail = tail.clone();
    while tail.lower_bound > floor && tail.next_cursor.is_some() {
        records.extend(
            tail.older(client, PAGE)
                .await
                .map_err(|e| crate::fault::history_error_details(&e))?,
        );
    }
    let retain_floor = floor.min(latest_tail.lower_bound);
    records.retain(|record| record.position >= retain_floor);
    records.sort_by_key(|record| record.position);
    latest_tail.items = records;
    Ok(latest_tail)
}
