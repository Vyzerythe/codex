//! Reads complete effective paginated source ranges without stopping at compaction.

use super::LocalThreadStore;
use super::rollout_lineage::RolloutLineage;
use crate::LoadThreadHistoryParams;
use crate::StoredThreadHistory;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use codex_protocol::ThreadId;
use codex_protocol::protocol::SessionMetaLine;
use codex_rollout::RolloutItem;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;

pub(crate) async fn read(
    store: &LocalThreadStore,
    params: LoadThreadHistoryParams,
) -> ThreadStoreResult<StoredThreadHistory> {
    let _writer = store.live_writer_locks.lock(params.thread_id).await;
    let meta = super::read_thread::read_session_meta(store, params.clone()).await?;
    let owner = meta.source.parent_thread_id().map(|_| params.thread_id);
    let lineage = store
        .resolve_rollout_lineage(params.thread_id, None)
        .await?;
    let mut items = lineage
        .read_with_fallback(store, |lineage| scan(lineage, owner))
        .await?;
    items.insert(
        0,
        RolloutItem::SessionMeta(Box::new(SessionMetaLine { meta, git: None })),
    );
    Ok(StoredThreadHistory {
        thread_id: params.thread_id,
        items,
        // A complete frozen read is not proof of future currency.
        revision: None,
    })
}

async fn scan(
    lineage: RolloutLineage,
    owner: Option<ThreadId>,
) -> ThreadStoreResult<Vec<RolloutItem>> {
    let lineage = lineage.for_history_page().await?.into_owned();
    let (stop, keep_running) = tokio::sync::oneshot::channel::<()>();
    let result = tokio::task::spawn_blocking(move || {
        let mut items = Vec::new();
        for segment in lineage.segments() {
            let result = (|| {
                let mut source = lineage
                    .reads
                    .open(&segment.rollout_path, || stop.is_closed())?;
                // Freeze the leaf too: concurrent later appends cannot prolong this read.
                let physical_end = source.seek(SeekFrom::End(0))?;
                let end = segment.end.map_or(physical_end, |end| end.end_byte_offset);
                if end > physical_end {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "todo history prefix is incomplete",
                    ));
                }
                source.rewind()?;
                let reader = BufReader::new(source.take(end));
                read_owned_segment(
                    reader,
                    segment.start_ordinal(),
                    segment.end_ordinal(),
                    &mut items,
                    || stop.is_closed(),
                    owner,
                )
            })();
            if let Err(error) = result {
                lineage.reads.record_failure(&segment.rollout_path);
                return Err(error);
            }
        }
        Ok::<_, io::Error>(items)
    })
    .await
    .map_err(|error| ThreadStoreError::Internal {
        message: format!("failed to join todo history read: {error}"),
    })?;
    drop(keep_running);
    result.map_err(|error| ThreadStoreError::Internal {
        message: format!("failed to read complete todo history: {error}"),
    })
}

#[cfg(test)]
fn read_segment(
    reader: impl BufRead,
    start: u64,
    end: Option<u64>,
    items: &mut Vec<RolloutItem>,
    cancelled: impl Fn() -> bool,
) -> io::Result<()> {
    read_owned_segment(reader, start, end, items, cancelled, None)
}

fn read_owned_segment(
    mut reader: impl BufRead,
    mut start: u64,
    end: Option<u64>,
    items: &mut Vec<RolloutItem>,
    cancelled: impl Fn() -> bool,
    owner: Option<ThreadId>,
) -> io::Result<()> {
    let mut text = String::new();
    let mut first = true;
    let mut next_ordinal = None;
    let mut child_start = None;
    loop {
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "todo history read cancelled",
            ));
        }
        text.clear();
        if reader.read_line(&mut text)? == 0 {
            if first
                || end.is_some_and(|end| next_ordinal.is_none_or(|next| next < end))
                || (end.is_none()
                    && child_start
                        .is_some_and(|start| next_ordinal.is_none_or(|next| next < start)))
            {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "todo history is missing its header or child prefix",
                ));
            }
            return Ok(());
        }
        if !text.ends_with('\n') {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "todo history ends in a partial record",
            ));
        }
        let line = codex_rollout::parse_rollout_line(&text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if first {
            first = false;
            let RolloutItem::SessionMeta(meta) = &line.item else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "todo history has no source header",
                ));
            };
            if owner.is_some_and(|owner| owner != meta.meta.id) {
                // A referenced parent's immutable prefix is historical context,
                // not a source of the spawned child's active checklist.
                return Ok(());
            }
            next_ordinal = Some(
                meta.meta
                    .history_base
                    .map_or(0, |base| base.end_ordinal_exclusive),
            );
            child_start = meta.meta.subagent_history_start_ordinal;
            if let Some(boundary) = child_start {
                start = start.max(boundary);
            }
        }
        let ordinal = line.ordinal.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "paginated todo history has no ordinal",
            )
        })?;
        if next_ordinal != Some(ordinal) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "todo history has discontinuous ordinals",
            ));
        }
        next_ordinal = ordinal.checked_add(1);
        if ordinal >= start
            && end.is_none_or(|end| ordinal < end)
            && !matches!(line.item, RolloutItem::SessionMeta(_))
        {
            items.push(line.item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_protocol::items::FunctionCallOutputItem;
    use codex_protocol::items::TurnItem;
    use codex_protocol::models::FunctionCallOutputBody;
    use codex_protocol::protocol::EventMsg;
    use codex_protocol::protocol::ItemCompletedEvent;
    use codex_protocol::protocol::SessionMeta;
    use codex_protocol::protocol::ThreadHistoryMode;
    use codex_rollout::RolloutLine;

    fn source(child_start: Option<u64>) -> String {
        let header = RolloutItem::SessionMeta(Box::new(SessionMetaLine {
            meta: SessionMeta {
                history_mode: ThreadHistoryMode::Paginated,
                subagent_history_start_ordinal: child_start,
                ..Default::default()
            },
            git: None,
        }));
        let mut items = vec![header];
        for id in ["a", "b", "c"] {
            items.push(RolloutItem::EventMsg(EventMsg::ItemCompleted(
                ItemCompletedEvent {
                    content_token_count: None,
                    thread_id: Default::default(),
                    turn_id: "turn".to_owned(),
                    started_at_ms: None,
                    completed_at_ms: 1,
                    item: TurnItem::FunctionCallOutput(FunctionCallOutputItem {
                        id: id.to_owned(),
                        name: "update_plan".to_owned(),
                        namespace: None,
                        output: FunctionCallOutputBody::Text("{}".to_owned()),
                    }),
                },
            )));
        }
        items
            .into_iter()
            .enumerate()
            .map(|(ordinal, item)| {
                serde_json::to_string(&RolloutLine {
                    timestamp: "2026-12-04T00:00:00Z".to_owned(),
                    ordinal: Some(ordinal as u64),
                    item,
                })
                .unwrap()
                    + "\n"
            })
            .collect()
    }

    fn ids(items: &[RolloutItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item.event_msg() {
                Some(EventMsg::ItemCompleted(item)) => Some(item.item.id()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn restricts_records_to_the_native_fork_range() {
        let mut items = Vec::new();
        read_segment(
            io::Cursor::new(source(None)),
            2,
            Some(3),
            &mut items,
            || false,
        )
        .unwrap();
        assert_eq!(ids(&items), vec!["b"]);
    }

    #[test]
    fn excludes_copied_parent_records_from_child_current_state() {
        let mut items = Vec::new();
        read_segment(
            io::Cursor::new(source(Some(3))),
            1,
            None,
            &mut items,
            || false,
        )
        .unwrap();
        assert_eq!(ids(&items), vec!["c"]);
    }

    #[test]
    fn incomplete_or_corrupt_records_do_not_become_a_complete_read() {
        let mut partial = source(None);
        partial.pop();
        let error =
            read_segment(io::Cursor::new(partial), 1, None, &mut Vec::new(), || false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let corrupt = source(None).replace("\"ordinal\":2", "\"ordinal\":9");
        let error =
            read_segment(io::Cursor::new(corrupt), 1, None, &mut Vec::new(), || false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn interrupted_or_incomplete_child_reads_fail_explicitly() {
        let error = read_segment(
            io::Cursor::new(source(None)),
            1,
            Some(8),
            &mut Vec::new(),
            || false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let error = read_segment(
            io::Cursor::new(source(None)),
            1,
            None,
            &mut Vec::new(),
            || true,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        let error = read_segment(
            io::Cursor::new(source(Some(8))),
            1,
            None,
            &mut Vec::new(),
            || false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn referenced_parent_segment_cannot_supply_a_spawned_child_current_plan() {
        let child = ThreadId::from_string("00000000-0000-0000-0000-000000000002").unwrap();
        let text = source(None);
        let first = codex_rollout::parse_rollout_line(text.lines().next().unwrap()).unwrap();
        let RolloutItem::SessionMeta(meta) = first.item else {
            panic!("source header");
        };
        assert_ne!(meta.meta.id, child);
        let mut items = Vec::new();
        read_owned_segment(
            io::Cursor::new(text),
            1,
            None,
            &mut items,
            || false,
            Some(child),
        )
        .unwrap();
        assert!(items.is_empty());
    }
}
