//! Streaming model and tool output buffering, gap recovery, and transcript emission.

use minicore_host::OutputBuffer;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{output_turn, tool_known_finished, tool_ref};
use crate::app::{App, NoticeLevel, tasks::OutputRead};
use crate::transcript::{Block, RequestKey};

const OUTPUT_PAGE_BYTES: u64 = 64 * 1024;

pub(in crate::app) struct OutputChannel {
    pub buffer: OutputBuffer,
    pub channel: String,
    pub rendered: u64,
    pub reading: bool,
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
            reading: false,
            failed: false,
            error: None,
            fixed_final: false,
        });
        outputs.len() - 1
    }

    pub fn matches(&self, source: &OutputSource, channel: &str) -> bool {
        self.buffer.source() == source && self.channel == channel
    }

    pub fn restart(outputs: &mut Vec<Self>, source: &OutputSource, channel: &str) -> bool {
        let Some(at) = outputs.iter().position(|output| {
            output.matches(source, channel)
                && (output.rendered > 0 || !output.buffer.text().is_empty())
        }) else {
            return false;
        };
        outputs.remove(at);
        true
    }

    pub fn apply_event(&mut self, event: &ObservationEvent) -> Result<(), String> {
        self.buffer.event(event).map(drop).map_err(|error| {
            let message = error.to_string();
            self.failed = true;
            self.error = Some(message.clone());
            message
        })
    }

    pub fn finish_read(&mut self, result: Result<OutputRead, CallError>) -> Result<(), String> {
        self.reading = false;
        let outcome = result
            .map_err(|error| crate::fault::call_error_details(&error))
            .and_then(|read| {
                match read {
                    OutputRead::Model(read) => self.buffer.model_read(&read),
                    OutputRead::Tool(read) => self.buffer.tool_read(&read),
                }
                .map_err(|error| error.to_string())
            });
        match &outcome {
            Ok(()) => self.error = None,
            Err(message) => {
                self.failed = true;
                self.error = Some(message.clone());
            }
        }
        outcome
    }

    pub fn next_read(&mut self, bytes: u64) -> Option<TextReadRequest> {
        if self.reading || self.failed {
            return None;
        }
        let request = self.buffer.next_read(bytes)?;
        self.reading = true;
        Some(request)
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
        let (source, channels) = match event {
            ObservationEvent::Activity(ActivityEvent::ModelOutput { source, data }) => (
                OutputSource::Model {
                    source: source.clone(),
                },
                vec![data.channel.clone()],
            ),
            ObservationEvent::Activity(ActivityEvent::ToolOutput { source, data }) => (
                OutputSource::Toolcall {
                    source: source.clone(),
                },
                vec![data.channel.clone()],
            ),
            ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) => (
                OutputSource::Model {
                    source: source.clone(),
                },
                data.output_positions
                    .iter()
                    .map(|position| position.channel.clone())
                    .collect(),
            ),
            ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) => (
                OutputSource::Toolcall {
                    source: source.clone(),
                },
                data.output_positions
                    .iter()
                    .map(|position| position.channel.clone())
                    .collect(),
            ),
            _ => return false,
        };
        let is_tool_finished = matches!(
            event,
            ObservationEvent::Activity(ActivityEvent::ToolFinished { .. })
        );
        // A retry after partial streaming restarts the model output from byte 0;
        // drop the stale buffer and unfinished block text before feeding the new attempt.
        let mut reset = false;
        if let ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: model,
            data,
        }) = event
            && data.start == 0
        {
            let key = RequestKey::response(model.turn.turn_id.clone(), model.response_index);
            let session = self.session_mut(epoch);
            if session.completed.contains(&model.turn.turn_id)
                || session.transcript.has_committed_response(&key)
            {
                return false;
            }
            if OutputChannel::restart(&mut session.outputs, &source, &data.channel) {
                session
                    .closed_outputs
                    .retain(|closed| !(closed.source == source && closed.channel == data.channel));
                if let Block::Assistant {
                    reasoning,
                    text,
                    streaming: true,
                    ..
                } = session.transcript.assistant_mut(&key)
                    && let Some(body) = model_channel(&data.channel, text, reasoning)
                {
                    reset = !body.is_empty();
                    body.clear();
                }
            }
        }
        for channel in channels {
            let session = self.session_mut(epoch);
            if session
                .closed_outputs
                .iter()
                .any(|closed| closed.source == source && closed.channel == channel)
            {
                continue;
            }
            let has_buffer = session
                .outputs
                .iter()
                .any(|output| output.matches(&source, &channel));
            if !has_buffer {
                let admit = match &source {
                    OutputSource::Model { source: model } => {
                        let key =
                            RequestKey::response(model.turn.turn_id.clone(), model.response_index);
                        !session.completed.contains(&model.turn.turn_id)
                            && !session.transcript.has_committed_response(&key)
                    }
                    OutputSource::Toolcall { source: tool } => {
                        let key = tool_ref(tool);
                        session.transcript.find_tool(&key).is_some()
                            || !tool_known_finished(
                                &session.completed,
                                &session.tool_revisions,
                                &key,
                            )
                    }
                };
                if !admit {
                    continue;
                }
            }
            let index = self.output_index(epoch, &source, &channel);
            let output = &mut self.session_mut(epoch).outputs[index];
            if is_tool_finished {
                output.fixed_final = true;
            }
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
        result: Result<OutputRead, CallError>,
    ) {
        if !self.output_source_matches(epoch, &source) {
            return;
        }
        let Some(at) = self
            .session_mut(epoch)
            .outputs
            .iter()
            .position(|output| output.matches(&source, &channel))
        else {
            return;
        };
        let output = &mut self.session_mut(epoch).outputs[at];
        if let Err(error) = output.finish_read(result) {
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
        let mut closed = Vec::new();
        session.outputs.retain_mut(|output| {
            let (completed_or_canonical_model, orphan_tool, has_tool_host, is_model) = match output
                .buffer
                .source()
            {
                OutputSource::Model { source } => {
                    let done = session.completed.contains(&source.turn.turn_id)
                        || session
                            .transcript
                            .has_canonical_response(&RequestKey::response(
                                source.turn.turn_id.clone(),
                                source.response_index,
                            ));
                    (done, false, false, true)
                }
                OutputSource::Toolcall { source } => {
                    let key = tool_ref(source);
                    let hosted = session.transcript.find_tool(&key).is_some();
                    let orphan = !hosted
                        && tool_known_finished(&session.completed, &session.tool_revisions, &key);
                    (false, orphan, hosted, false)
                }
            };
            let is_terminal = output.fixed_final || output.buffer.is_complete();
            if output.failed {
                if orphan_tool || completed_or_canonical_model {
                    return false;
                }
                if is_terminal && output.rendered == 0 && !output.reading {
                    return false;
                }
                if output.rendered > 0
                    && (has_tool_host || is_model)
                    && output.rendered == output.buffer.end()
                {
                    output.buffer.retain_tail(0);
                }
                return true;
            }
            if orphan_tool {
                return false;
            }
            let complete = completed_or_canonical_model
                || (is_terminal
                    && !output.reading
                    && output.buffer.next_read(OUTPUT_PAGE_BYTES).is_none()
                    && output.rendered == output.buffer.end());
            if complete {
                closed.push(OutputPosition {
                    source: output.buffer.source().clone(),
                    channel: output.channel.clone(),
                    end: output.buffer.end(),
                });
                false
            } else {
                true
            }
        });
        session.closed_outputs.extend(closed);
        let mut reads = Vec::new();
        for output in &mut session.outputs {
            if let Some(request) = output.next_read(OUTPUT_PAGE_BYTES) {
                reads.push((output.buffer.source().clone(), request));
            }
        }
        for (source, request) in reads {
            self.read_output(epoch, source, request);
        }
    }
}

fn model_channel<'a>(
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
