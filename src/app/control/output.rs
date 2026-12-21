//! Streaming model and tool output buffering, gap recovery, and transcript emission.

use std::sync::atomic::{AtomicU64, Ordering};

use minicore_host::OutputBuffer;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{output_turn, tool_known_finished, tool_ref};
use crate::app::{App, NoticeLevel, tasks::OutputRead};
use crate::transcript::{Block, RequestKey, Transcript};

static NEXT_READ_ID: AtomicU64 = AtomicU64::new(1);

const OUTPUT_PAGE_BYTES: u64 = 64 * 1024;

pub(in crate::app) struct OutputChannel {
    pub buffer: OutputBuffer,
    pub channel: String,
    pub rendered: u64,
    pub request_id: Option<u64>,
    pub failed: bool,
    pub error: Option<String>,
    pub fixed_final: bool,
}

impl OutputChannel {
    pub fn get_or_insert(outputs: &mut Vec<Self>, source: &OutputSource, channel: &str) -> usize {
        if let Some(at) = outputs
            .iter()
            .position(|output| output.matches(source, channel))
        {
            return at;
        }
        outputs.push(Self {
            buffer: OutputBuffer::new(source.clone(), channel.to_owned()),
            channel: channel.to_owned(),
            rendered: 0,
            request_id: None,
            failed: false,
            error: None,
            fixed_final: false,
        });
        outputs.len() - 1
    }

    pub fn matches(&self, source: &OutputSource, channel: &str) -> bool {
        self.buffer.source() == source && self.channel == channel
    }

    pub fn restart(
        outputs: &mut Vec<Self>,
        transcript: &mut Transcript,
        source: &OutputSource,
        channel: &str,
        key: &RequestKey,
    ) -> bool {
        // With only a pending gap, byte zero may simply fill the missing prefix.
        let Some(at) = outputs
            .iter()
            .position(|out| out.matches(source, channel) && out.buffer.end() > 0)
        else {
            return false;
        };
        outputs.remove(at);
        if let Block::Assistant {
            reasoning,
            text,
            streaming: true,
            ..
        } = transcript.assistant_mut(key)
            && let Some(body) = model_channel(channel, text, reasoning)
            && !body.is_empty()
        {
            body.clear();
            return true;
        }
        false
    }

    fn terminal(&self) -> bool {
        self.fixed_final || self.buffer.is_complete()
    }

    pub fn settled(&self, page_bytes: u64) -> bool {
        self.terminal()
            && self.request_id.is_none()
            && self.rendered == self.buffer.end()
            && self.buffer.next_read(page_bytes).is_none()
    }

    pub fn position(&self) -> OutputPosition {
        OutputPosition {
            source: self.buffer.source().clone(),
            channel: self.channel.clone(),
            end: self.buffer.end(),
        }
    }

    pub fn retry(outputs: &mut [Self], include_models: bool) -> bool {
        let mut retried = false;
        for out in outputs {
            if out.failed
                && (include_models || matches!(out.buffer.source(), OutputSource::Toolcall { .. }))
            {
                out.failed = false;
                retried = true;
            }
        }
        retried
    }

    pub fn apply_event(&mut self, event: &ObservationEvent) -> Result<(), String> {
        self.fixed_final |= matches!(
            event,
            ObservationEvent::Activity(ActivityEvent::ToolFinished { .. })
        );
        self.buffer
            .event(event)
            .map(drop)
            .map_err(|error| self.fail(error))
    }

    fn fail(&mut self, error: CallError) -> String {
        let message = crate::fault::call_error_details(&error);
        self.failed = true;
        self.error = Some(message.clone());
        message
    }

    pub fn finish_read(
        outputs: &mut [Self],
        source: &OutputSource,
        channel: &str,
        request_id: u64,
        result: Result<OutputRead, CallError>,
    ) -> Option<Result<(), String>> {
        let out = outputs
            .iter_mut()
            .find(|out| out.request_id == Some(request_id) && out.matches(source, channel))?;
        out.request_id = None;
        let outcome = result
            .and_then(|read| match read {
                OutputRead::Model(read) => out.buffer.model_read(&read),
                OutputRead::Tool(read) => out.buffer.tool_read(&read),
            })
            .map_err(|error| out.fail(error));
        if !out.failed {
            out.error = None;
        }
        Some(outcome)
    }

    pub fn next_read(&mut self, bytes: u64) -> Option<(u64, TextReadRequest)> {
        if self.request_id.is_some() || self.failed {
            return None;
        }
        let request = self.buffer.next_read(bytes)?;
        let id = NEXT_READ_ID.fetch_add(1, Ordering::Relaxed);
        self.request_id = Some(id);
        Some((id, request))
    }

    // Both the retained preview and the full transcript track absolute offsets.
    pub fn unread_delta(&self) -> &str {
        &self.buffer.text()[self.rendered.saturating_sub(self.buffer.start()) as usize..]
    }
}

impl App {
    pub(super) fn output_source_matches(&self, epoch: u64, source: &OutputSource) -> bool {
        self.resident
            .get(epoch)
            .is_some_and(|session| session.turn_matches(output_turn(source)))
    }

    pub(super) fn output_index(
        &mut self,
        epoch: u64,
        source: &OutputSource,
        channel: &str,
    ) -> usize {
        OutputChannel::get_or_insert(&mut self.session_mut(epoch).outputs, source, channel)
    }

    pub(super) fn observe_output(&mut self, epoch: u64, event: &ObservationEvent) -> bool {
        let ObservationEvent::Activity(activity) = event else {
            return false;
        };
        let (source, delta, positions): (_, Option<&OutputDelta>, &[ChannelPosition]) =
            match activity {
                ActivityEvent::ModelOutput { source, data } => (
                    OutputSource::Model {
                        source: source.clone(),
                    },
                    Some(data),
                    &[],
                ),
                ActivityEvent::ToolOutput { source, data } => (
                    OutputSource::Toolcall {
                        source: source.clone(),
                    },
                    Some(data),
                    &[],
                ),
                ActivityEvent::ModelFinished { source, data } => (
                    OutputSource::Model {
                        source: source.clone(),
                    },
                    None,
                    &data.output_positions,
                ),
                ActivityEvent::ToolFinished { source, data } => (
                    OutputSource::Toolcall {
                        source: source.clone(),
                    },
                    None,
                    &data.output_positions,
                ),
                _ => return false,
            };
        let mut reset = false;
        let channels = delta
            .map(|data| &data.channel)
            .into_iter()
            .chain(positions.iter().map(|pos| &pos.channel));
        for channel in channels {
            let session = self.session_mut(epoch);
            if session
                .closed_outputs
                .iter()
                .any(|closed| closed.source == source && &closed.channel == channel)
            {
                continue;
            }
            // ToolOutput and ToolFinished already checked the invocation in on_session_event.
            let restart = delta.is_some_and(|data| data.start == 0);
            if let OutputSource::Model { source: model } = &source
                && (restart
                    || !session
                        .outputs
                        .iter()
                        .any(|out| out.matches(&source, channel)))
            {
                let key = RequestKey::response(model.turn.turn_id.clone(), model.response_index);
                if session.completed.contains(&model.turn.turn_id)
                    || session.transcript.has_committed_response(&key)
                {
                    continue;
                }
                if restart {
                    reset = OutputChannel::restart(
                        &mut session.outputs,
                        &mut session.transcript,
                        &source,
                        channel,
                        &key,
                    );
                }
            }
            let index = OutputChannel::get_or_insert(&mut session.outputs, &source, channel);
            let output = &mut session.outputs[index];
            if let Err(error) = output.apply_event(event) {
                self.session_mut(epoch).observation_error = Some(error.clone());
                self.error(error);
            }
        }
        reset
    }

    pub(in crate::app) fn output_read_result(
        &mut self,
        epoch: u64,
        source: OutputSource,
        channel: String,
        request_id: u64,
        result: Result<OutputRead, CallError>,
    ) {
        if !self.output_source_matches(epoch, &source) {
            return;
        }
        let Some(outcome) = OutputChannel::finish_read(
            &mut self.session_mut(epoch).outputs,
            &source,
            &channel,
            request_id,
            result,
        ) else {
            return;
        };
        if let Err(error) = outcome {
            self.session_mut(epoch).observation_error = Some(error.clone());
            self.notice(NoticeLevel::Error, error);
        }
        self.advance_outputs(epoch);
    }

    pub(super) fn advance_outputs(&mut self, epoch: u64) {
        self.apply_outputs(epoch, None);
    }

    pub(super) fn apply_outputs(&mut self, epoch: u64, restarted: Option<&TurnId>) {
        let mut regroup = std::collections::HashSet::new();
        regroup.extend(restarted.cloned());
        let session = self.session_mut(epoch);
        for output in &mut session.outputs {
            let source = output.buffer.source();
            let delta = output.unread_delta();
            if !delta.is_empty() {
                match source {
                    OutputSource::Model { source } => {
                        let key = RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        );
                        if !session.completed.contains(&source.turn.turn_id)
                            && !session.transcript.has_canonical_response(&key)
                            && let Block::Assistant {
                                reasoning, text, ..
                            } = session.transcript.assistant_mut(&key)
                            && let Some(body) = model_channel(&output.channel, text, reasoning)
                        {
                            body.push_str(delta);
                            if !regroup.contains(&source.turn.turn_id)
                                && !session.transcript.refresh_stream_group(&key)
                            {
                                regroup.insert(source.turn.turn_id.clone());
                            }
                        }
                        output.rendered = output.buffer.end();
                    }
                    OutputSource::Toolcall { source } => {
                        if let Some(call) = session.transcript.find_tool_mut(&tool_ref(source)) {
                            call.push_output(delta);
                            output.rendered = output.buffer.end();
                        }
                    }
                }
            }
        }
        session.transcript.regroup_turns(regroup);
        let mut reads = Vec::new();
        session.outputs.retain_mut(|output| {
            let (model_done, hosted) = match output.buffer.source() {
                OutputSource::Model { source } => {
                    let done = session.completed.contains(&source.turn.turn_id)
                        || session
                            .transcript
                            .has_canonical_response(&RequestKey::response(
                                source.turn.turn_id.clone(),
                                source.response_index,
                            ));
                    (done, true)
                }
                OutputSource::Toolcall { source } => {
                    let key = tool_ref(source);
                    let hosted = session.transcript.find_tool(&key).is_some();
                    if !hosted
                        && tool_known_finished(&session.completed, &session.tool_revisions, &key)
                    {
                        return false;
                    }
                    (false, hosted)
                }
            };
            if output.failed {
                if model_done
                    || (output.terminal() && output.rendered == 0 && output.request_id.is_none())
                {
                    return false;
                }
                if output.rendered > 0 && hosted && output.rendered == output.buffer.end() {
                    output.buffer.retain_tail(0);
                }
                return true;
            }
            if model_done || output.settled(OUTPUT_PAGE_BYTES) {
                session.closed_outputs.push(output.position());
                return false;
            }
            if let Some((id, request)) = output.next_read(OUTPUT_PAGE_BYTES) {
                reads.push((output.buffer.source().clone(), id, request));
            }
            true
        });
        for (source, request_id, request) in reads {
            self.read_output(epoch, source, request_id, request);
        }
    }
}

pub(in crate::app) fn model_channel<'a>(
    channel: &str,
    text: &'a mut String,
    reasoning: &'a mut String,
) -> Option<&'a mut String> {
    match channel {
        "text" => Some(text),
        "reasoning" => Some(reasoning),
        _ => None,
    }
}
