//! Reading an answer as it arrives: the server-sent events of each of the three ways the providers answer.

use serde_json::Value;

use crate::error::{AiError, ApiError, one_line, read_error_body};
use crate::provider::Wire;

/// The longest answer taken.
pub const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;
/// The longest a whole stream may be: events carry much besides the answer.
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
/// The longest line of a stream.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// How much is kept of what is not an event, to say what came instead.
const MAX_STRAY_BYTES: usize = 64 * 1024;

/// Why an answer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// It was finished.
    End,
    /// It reached the output limit, so it may be cut.
    Length,
}

/// A complete answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    /// The model that answered, where the provider says; empty otherwise.
    pub model: String,
    pub stop: Stop,
}

/// What a person can be shown while the answer arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress<'a> {
    /// The model reasons; no answer yet.
    Thinking,
    /// The next piece of the answer.
    Text(&'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Finished,
    Length,
    Refused,
}

/// Takes the bytes of a streamed answer in any pieces and puts the answer together.
pub struct Decoder {
    wire: Wire,
    line: Vec<u8>,
    total: usize,
    text: String,
    model: String,
    end: Option<End>,
    refusal: String,
    /// An error the stream itself reported.
    failed: Option<String>,
    events: bool,
    stray: Vec<u8>,
}

impl Decoder {
    pub fn new(wire: Wire) -> Self {
        Self {
            wire,
            line: Vec::new(),
            total: 0,
            text: String::new(),
            model: String::new(),
            end: None,
            refusal: String::new(),
            failed: None,
            events: false,
            stray: Vec::new(),
        }
    }

    /// The next bytes of the body.
    pub fn feed(&mut self, bytes: &[u8], progress: &mut dyn FnMut(Progress<'_>)) -> Result<(), AiError> {
        self.total = self.total.saturating_add(bytes.len());
        if self.total > MAX_STREAM_BYTES {
            return Err(too_long());
        }
        let mut rest = bytes;
        while let Some(at) = rest.iter().position(|&b| b == b'\n') {
            let (head, tail) = rest.split_at(at);
            self.line.extend_from_slice(head);
            rest = tail.get(1..).unwrap_or_default();
            let line = std::mem::take(&mut self.line);
            self.read_line(&line, progress)?;
        }
        self.line.extend_from_slice(rest);
        if self.line.len() > MAX_LINE_BYTES { Err(too_long()) } else { Ok(()) }
    }

    fn read_line(&mut self, line: &[u8], progress: &mut dyn FnMut(Progress<'_>)) -> Result<(), AiError> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(data) = line.strip_prefix(b"data:") {
            self.events = true;
            let data = data.trim_ascii();
            if data == b"[DONE]" {
                self.end.get_or_insert(End::Finished);
            } else if let Ok(event) = serde_json::from_slice::<Value>(data) {
                match self.wire {
                    Wire::Chat => self.chat(&event, progress)?,
                    Wire::Messages => self.messages(&event, progress)?,
                    Wire::Gemini => self.gemini(&event, progress)?,
                }
            }
        } else if !(line.is_empty()
            || line.starts_with(b":")
            || line.starts_with(b"event:")
            || line.starts_with(b"id:")
            || line.starts_with(b"retry:"))
        {
            let room = MAX_STRAY_BYTES.saturating_sub(self.stray.len());
            self.stray.extend_from_slice(line.get(..line.len().min(room)).unwrap_or_default());
            self.stray.push(b'\n');
        }
        Ok(())
    }

    fn add(&mut self, piece: &str, progress: &mut dyn FnMut(Progress<'_>)) -> Result<(), AiError> {
        if piece.is_empty() {
            return Ok(());
        }
        if self.text.len().saturating_add(piece.len()) > MAX_REPLY_BYTES {
            return Err(too_long());
        }
        self.text.push_str(piece);
        progress(Progress::Text(piece));
        Ok(())
    }

    fn fail(&mut self, error: &Value) {
        let said = error["message"].as_str().or_else(|| error.as_str()).or_else(|| error["type"].as_str()).unwrap_or("an error");
        self.failed = Some(one_line(said));
    }

    fn chat(&mut self, event: &Value, progress: &mut dyn FnMut(Progress<'_>)) -> Result<(), AiError> {
        if !event["error"].is_null() {
            self.fail(&event["error"]);
            return Ok(());
        }
        if let Some(model) = event["model"].as_str().filter(|m| !m.is_empty()) {
            model.clone_into(&mut self.model);
        }
        let choice = &event["choices"][0];
        let delta = &choice["delta"];
        if ["reasoning", "reasoning_content"].iter().any(|key| delta[*key].as_str().is_some_and(|s| !s.is_empty())) {
            progress(Progress::Thinking);
        }
        match &delta["content"] {
            Value::String(piece) => self.add(piece, progress)?,
            // Some send the answer as a list of typed pieces.
            Value::Array(pieces) => {
                for piece in pieces.iter().filter(|p| p["type"].as_str().is_none_or(|t| t == "text")) {
                    self.add(piece["text"].as_str().unwrap_or_default(), progress)?;
                }
            }
            _ => {}
        }
        if let Some(refusal) = delta["refusal"].as_str() {
            self.refusal.push_str(&one_line(refusal));
        }
        match choice["finish_reason"].as_str() {
            Some("length") => self.end = Some(End::Length),
            Some("content_filter") => self.end = Some(End::Refused),
            Some(_) => self.end = Some(End::Finished),
            None => {}
        }
        Ok(())
    }

    fn messages(&mut self, event: &Value, progress: &mut dyn FnMut(Progress<'_>)) -> Result<(), AiError> {
        match event["type"].as_str() {
            Some("message_start") => {
                if let Some(model) = event["message"]["model"].as_str() {
                    model.clone_into(&mut self.model);
                }
            }
            Some("content_block_start") => {
                let block = &event["content_block"];
                match block["type"].as_str() {
                    // Another model took over; what was said before stays said.
                    Some("fallback") => {
                        if let Some(model) = block["to"]["model"].as_str() {
                            model.clone_into(&mut self.model);
                        }
                    }
                    Some("text") => self.add(block["text"].as_str().unwrap_or_default(), progress)?,
                    Some("thinking") => progress(Progress::Thinking),
                    _ => {}
                }
            }
            Some("content_block_delta") => match event["delta"]["type"].as_str() {
                Some("text_delta") => self.add(event["delta"]["text"].as_str().unwrap_or_default(), progress)?,
                Some("thinking_delta") => progress(Progress::Thinking),
                _ => {}
            },
            Some("message_delta") => match event["delta"]["stop_reason"].as_str() {
                Some("max_tokens" | "model_context_window_exceeded") => self.end = Some(End::Length),
                Some("refusal") => {
                    self.end = Some(End::Refused);
                    let why = event["delta"]["stop_details"]["explanation"].as_str().or_else(|| event["stop_details"]["explanation"].as_str());
                    self.refusal = one_line(why.unwrap_or_default());
                }
                Some(_) => self.end = Some(End::Finished),
                None => {}
            },
            Some("message_stop") => {
                self.end.get_or_insert(End::Finished);
            }
            Some("error") => self.fail(&event["error"]),
            _ => {}
        }
        Ok(())
    }

    fn gemini(&mut self, event: &Value, progress: &mut dyn FnMut(Progress<'_>)) -> Result<(), AiError> {
        if !event["error"].is_null() {
            self.fail(&event["error"]);
            return Ok(());
        }
        if let Some(model) = event["modelVersion"].as_str() {
            model.clone_into(&mut self.model);
        }
        if let Some(reason) = event["promptFeedback"]["blockReason"].as_str() {
            self.end = Some(End::Refused);
            self.refusal = one_line(reason);
        }
        let candidate = &event["candidates"][0];
        for part in candidate["content"]["parts"].as_array().into_iter().flatten() {
            if part["thought"].as_bool() == Some(true) {
                progress(Progress::Thinking);
            } else {
                self.add(part["text"].as_str().unwrap_or_default(), progress)?;
            }
        }
        match candidate["finishReason"].as_str() {
            Some("STOP") => self.end = Some(End::Finished),
            Some("MAX_TOKENS") => self.end = Some(End::Length),
            Some(reason) => {
                self.end = Some(End::Refused);
                self.refusal = one_line(reason);
            }
            None => {}
        }
        Ok(())
    }

    /// The whole answer, once the body has ended. `error` makes the error for a message the stream itself carried.
    pub fn finish(mut self, progress: &mut dyn FnMut(Progress<'_>), error: &dyn Fn(String, String) -> ApiError) -> Result<Reply, AiError> {
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.read_line(&line, progress)?;
        }
        if !self.events {
            self.whole(progress, error)?;
        }
        if let Some(message) = self.failed {
            return Err(AiError::Api(error(String::new(), message)));
        }
        if self.end == Some(End::Refused) {
            return Err(AiError::Refused(self.refusal));
        }
        let text = without_thoughts(&self.text);
        if text.trim().is_empty() {
            return Err(match self.end {
                Some(End::Length) => AiError::Truncated,
                _ if !self.refusal.is_empty() => AiError::Refused(self.refusal),
                _ => AiError::Empty(if self.events { String::new() } else { "it did not answer with a stream".to_owned() }),
            });
        }
        let stop = match self.end {
            Some(End::Finished) => Stop::End,
            Some(End::Length) => Stop::Length,
            // Some servers of one's own end without saying so; a stream that stops in the middle is not an answer.
            _ => return Err(AiError::Network("the answer broke off before its end".to_owned())),
        };
        Ok(Reply { text: text.to_owned(), model: self.model, stop })
    }

    /// A server that was asked for a stream and answered with one whole body.
    fn whole(&mut self, progress: &mut dyn FnMut(Progress<'_>), error: &dyn Fn(String, String) -> ApiError) -> Result<(), AiError> {
        let stray = std::mem::take(&mut self.stray);
        let Ok(body) = serde_json::from_slice::<Value>(&stray) else { return Ok(()) };
        if !body["error"].is_null() {
            let (kind, message) = read_error_body(&stray);
            return Err(AiError::Api(error(kind, message)));
        }
        let text = match self.wire {
            Wire::Chat => body["choices"][0]["message"]["content"].as_str().map(str::to_owned),
            Wire::Messages => Some(body["content"].as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect()),
            Wire::Gemini => {
                Some(body["candidates"][0]["content"]["parts"].as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect())
            }
        };
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            self.add(&text, progress)?;
            self.end = Some(End::Finished);
        }
        Ok(())
    }
}

fn too_long() -> AiError {
    AiError::Unusable("the answer is far larger than any that was asked for".to_owned())
}

/// The answer without the reasoning some models write into it, between `<think>` tags at its start.
fn without_thoughts(text: &str) -> &str {
    let mut rest = text.trim_start();
    while let Some(inside) = rest.strip_prefix("<think>") {
        match inside.split_once("</think>") {
            Some((_, after)) => rest = after.trim_start(),
            None => return "",
        }
    }
    rest
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::provider::Provider;

    fn error(kind: String, message: String) -> ApiError {
        ApiError { provider: Provider::Kilo, with_key: false, status: 200, kind, message, retry_after: None }
    }

    /// Feeds `body` in pieces of `size` bytes.
    fn read(wire: Wire, body: &str, size: usize) -> (Result<Reply, AiError>, String, bool) {
        let mut decoder = Decoder::new(wire);
        let (mut shown, mut thought) = (String::new(), false);
        let mut progress = |p: Progress<'_>| match p {
            Progress::Text(t) => shown.push_str(t),
            Progress::Thinking => thought = true,
        };
        for piece in body.as_bytes().chunks(size.max(1)) {
            if let Err(e) = decoder.feed(piece, &mut progress) {
                return (Err(e), shown, thought);
            }
        }
        let reply = decoder.finish(&mut progress, &error);
        (reply, shown, thought)
    }

    const CHAT: &str = ": keep-alive\r\n\r\ndata: {\"model\":\"m-1\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"reasoning\":\"hm\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"Grü\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"text\",\"text\":\"ße\"}]},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";

    const MESSAGES: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-5-6\"}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"thinking\"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"one \"}}\n\ndata: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"fallback\",\"to\":{\"model\":\"claude-other\"}}}\n\ndata: {\"type\":\"ping\"}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"two\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n";

    const GEMINI: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"why\",\"thought\":true},{\"text\":\"ans\"}]}}]}\n\ndata: {\"modelVersion\":\"g-9\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"wer\"}]},\"finishReason\":\"STOP\"}]}\n\n";

    #[test]
    fn each_providers_stream_is_read_however_it_is_cut() {
        for size in [1, 2, 7, 13, 1000] {
            let (reply, shown, thought) = read(Wire::Chat, CHAT, size);
            assert_eq!(reply.unwrap(), Reply { text: "Grüße".into(), model: "m-1".into(), stop: Stop::End }, "{size}");
            assert_eq!((shown.as_str(), thought), ("Grüße", true));
            let (reply, _, thought) = read(Wire::Messages, MESSAGES, size);
            assert_eq!(reply.unwrap(), Reply { text: "one two".into(), model: "claude-other".into(), stop: Stop::End });
            assert!(thought);
            let (reply, _, thought) = read(Wire::Gemini, GEMINI, size);
            assert_eq!(reply.unwrap(), Reply { text: "answer".into(), model: "g-9".into(), stop: Stop::End });
            assert!(thought);
        }
    }

    #[test]
    fn an_answer_that_is_cut_refused_or_missing_is_told_apart() {
        let cut = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"},\"finish_reason\":\"length\"}]}\n";
        assert_eq!(read(Wire::Chat, cut, 100).0.unwrap().stop, Stop::Length);
        let nothing = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"long\"},\"finish_reason\":\"length\"}]}\n";
        assert_eq!(read(Wire::Chat, nothing, 100).0, Err(AiError::Truncated));
        let broke = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n";
        assert!(matches!(read(Wire::Chat, broke, 100).0, Err(AiError::Network(_))));
        let refused = "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"}}\n";
        assert!(matches!(read(Wire::Messages, refused, 100).0, Err(AiError::Refused(_))));
        let blocked = "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n";
        assert_eq!(read(Wire::Gemini, blocked, 100).0, Err(AiError::Refused("SAFETY".into())));
        assert!(matches!(read(Wire::Chat, "", 1).0, Err(AiError::Empty(_))));
        assert!(matches!(read(Wire::Chat, "<html>oops</html>", 1).0, Err(AiError::Empty(_))));
    }

    #[test]
    fn an_error_inside_the_stream_or_instead_of_it_is_reported() {
        let inside = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\ndata: {\"error\":{\"message\":\"upstream\\nfell over\"}}\n";
        let said = read(Wire::Chat, inside, 5).0.unwrap_err().to_string();
        assert!(said.contains("upstream fell over"), "{said}");
        let overloaded = "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n";
        assert!(read(Wire::Messages, overloaded, 5).0.unwrap_err().to_string().contains("Overloaded"));
        let instead = "{\"error\":{\"message\":\"no such model\",\"type\":\"not_found\"}}";
        assert!(read(Wire::Chat, instead, 5).0.unwrap_err().to_string().contains("no such model"));
    }

    #[test]
    fn a_whole_answer_instead_of_a_stream_is_taken() {
        let whole = "{\"choices\":[{\"message\":{\"content\":\"all at once\"}}]}";
        let (reply, shown, _) = read(Wire::Chat, whole, 3);
        assert_eq!((reply.unwrap().text.as_str(), shown.as_str()), ("all at once", "all at once"));
    }

    #[test]
    fn reasoning_written_into_the_answer_is_left_out() {
        assert_eq!(without_thoughts("  <think>a</think>\n<think>b</think> yes"), "yes");
        assert_eq!(without_thoughts("<think>never ends"), "");
        assert_eq!(without_thoughts("a <think>kept</think>"), "a <think>kept</think>");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]
        #[test]
        fn any_bytes_are_read_without_a_panic(bytes in prop::collection::vec(any::<u8>(), 0..400), size in 1usize..50, wire in 0usize..3) {
            let wire = [Wire::Chat, Wire::Messages, Wire::Gemini][wire];
            let mut decoder = Decoder::new(wire);
            for piece in bytes.chunks(size) {
                let _ = decoder.feed(piece, &mut |_| {});
            }
            let _ = decoder.finish(&mut |_| {}, &error);
        }

        #[test]
        fn events_of_any_shape_are_read_without_a_panic(
            words in prop::collection::vec(prop::sample::select(vec![
                "data: ", "{", "}", "[", "]", "\"choices\":", "\"delta\":", "\"content\":", "\"type\":", "\"content_block_delta\"",
                "\"candidates\":", "\"error\":", "null", "1", ",", "\n", "\"x\"", "[DONE]",
            ]), 0..60),
            wire in 0usize..3,
        ) {
            let wire = [Wire::Chat, Wire::Messages, Wire::Gemini][wire];
            let _ = read(wire, &words.concat(), 9);
        }
    }
}
