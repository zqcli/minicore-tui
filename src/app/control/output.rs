//! Streaming model and tool output buffering, gap recovery, and transcript emission.

use minicore_host::OutputBuffer;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{output_turn, tool_ref};
use crate::app::{App, NoticeLevel, session::Output, tasks::OutputRead};
use crate::transcript::{Block, RequestKey};

const OUTPUT_PAGE_BYTES: u64 = 64 * 1024;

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
        let session = self.session_mut(epoch);
        if let Some(at) = session
            .outputs
            .iter()
            .position(|output| output.buffer.source() == source && output.channel == channel)
        {
            return at;
        }
        session.outputs.push(Output {
            buffer: OutputBuffer::new(source.clone(), channel.to_owned()),
            channel: channel.to_owned(),
            rendered: 0,
            reading: false,
            failed: false,
            fixed_final: false,
        });
        session.outputs.len() - 1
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
        // A retry after partial streaming restarts the model output from byte 0;
        // drop the stale buffer and unfinished block text before feeding the new attempt.
        let mut reset = false;
        if let ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: model,
            data,
        }) = event
            && data.start == 0
        {
            let session = self.session_mut(epoch);
            let restarted = session.outputs.iter().any(|output| {
                output.buffer.source() == &source
                    && output.channel == data.channel
                    && (output.rendered > 0 || !output.buffer.text().is_empty())
            });
            if restarted {
                session.outputs.retain(|output| {
                    !(output.buffer.source() == &source && output.channel == data.channel)
                });
                session
                    .closed_outputs
                    .retain(|closed| !(closed.source == source && closed.channel == data.channel));
                let key = RequestKey::response(model.turn.turn_id.clone(), model.response_index);
                if !session.transcript.has_canonical_response(&key)
                    && let Block::Assistant {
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
            if self
                .session_mut(epoch)
                .closed_outputs
                .iter()
                .any(|closed| closed.source == source && closed.channel == channel)
            {
                continue;
            }
            let index = self.output_index(epoch, &source, &channel);
            let output = &mut self.session_mut(epoch).outputs[index];
            if let Err(error) = output.buffer.event(event) {
                output.failed = true;
                self.session_mut(epoch).observation_error = Some(error.to_string());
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
        result: Result<OutputRead, String>,
    ) {
        if !self.output_source_matches(epoch, &source) {
            return;
        }
        let Some(at) = self
            .session_mut(epoch)
            .outputs
            .iter()
            .position(|output| output.buffer.source() == &source && output.channel == channel)
        else {
            return;
        };
        let output = &mut self.session_mut(epoch).outputs[at];
        output.reading = false;
        let result = result.and_then(|read| {
            match read {
                OutputRead::Model(read) => output.buffer.model_read(&read),
                OutputRead::Tool(read) => output.buffer.tool_read(&read),
            }
            .map_err(|error| error.to_string())
        });
        if let Err(error) = result {
            output.failed = true;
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
        let mut reads = Vec::new();
        for output in &mut session.outputs {
            let source = output.buffer.source();
            let text = output.buffer.text();
            if output.rendered < text.len() {
                let delta = &text[output.rendered..];
                match source {
                    OutputSource::Model { source } => {
                        let key = RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        );
                        if !session.transcript.has_canonical_response(&key)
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
                        output.rendered = output.buffer.text().len();
                    }
                    OutputSource::Toolcall { source } => {
                        if let Some(call) = session.transcript.find_tool_mut(&tool_ref(source)) {
                            call.push_output(delta);
                            output.rendered = output.buffer.text().len();
                        }
                    }
                }
            }
            if !output.reading
                && !output.failed
                && let Some(request) = output.buffer.next_read(OUTPUT_PAGE_BYTES)
            {
                output.reading = true;
                reads.push((source.clone(), request));
            }
        }
        session.transcript.regroup_turns(regroup);
        let mut closed = Vec::new();
        session.outputs.retain(|output| {
            let canonical_model = matches!(output.buffer.source(), OutputSource::Model { source } if session.transcript.has_canonical_response(&RequestKey::response(source.turn.turn_id.clone(), source.response_index)));
            let complete = (output.fixed_final || output.buffer.is_complete() || canonical_model)
                && !output.reading && output.buffer.next_read(OUTPUT_PAGE_BYTES).is_none();
            if complete && output.rendered == output.buffer.text().len() {
                closed.push(OutputPosition { source: output.buffer.source().clone(), channel: output.channel.clone(), end: output.buffer.text().len() as u64 });
                false
            } else { true }
        });
        session.closed_outputs.extend(closed);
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
