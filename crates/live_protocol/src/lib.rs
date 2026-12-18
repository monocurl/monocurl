//! the live bridge: a local json-rpc channel through which editors, language servers, agents
//! and scripts follow and drive a running Monocurl app. the app is the server (see
//! `crates/monocurl/src/live`); this crate holds the wire types, instance discovery and a
//! blocking client. spec: `docs/live-protocol.md`

pub mod client;
pub mod discovery;
pub mod rpc;
pub mod types;

/// bumped on incompatible changes; additive changes keep it
pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{rpc::Message, types::*};

    /// field names are the public contract with every client; changing them is a breaking
    /// protocol change
    #[test]
    fn wire_names_are_stable() {
        let diagnostic = Diagnostic {
            severity: Severity::Warning,
            source: DiagnosticSource::Runtime,
            range: Range {
                start: Position {
                    line: 1,
                    character: 2,
                    offset: 3,
                },
                end: Position::default(),
            },
            title: "t".into(),
            message: "m".into(),
            hint: None,
        };
        assert_eq!(
            serde_json::to_value(&diagnostic).unwrap(),
            json!({
                "severity": "warning",
                "source": "runtime",
                "range": {
                    "start": {"line": 1, "character": 2, "offset": 3},
                    "end": {"line": 0, "character": 0, "offset": 0}
                },
                "title": "t",
                "message": "m"
            })
        );

        let playback = Playback {
            status: PlaybackStatus::RuntimeError,
            slide: 2,
            time: None,
            slide_count: 3,
            slides: vec![SlideSummary {
                index: 1,
                name: Some("a".into()),
                duration: Some(1.5),
            }],
            loading: false,
        };
        assert_eq!(
            serde_json::to_value(&playback).unwrap(),
            json!({
                "status": "runtimeError",
                "slide": 2,
                "time": null,
                "slideCount": 3,
                "slides": [{"index": 1, "name": "a", "duration": 1.5}],
                "loading": false
            })
        );
    }

    #[test]
    fn messages_are_single_lines() {
        let line = Message::notification(methods::SUBSCRIBE, json!({"text": "a\nb"})).to_line();
        assert_eq!(line.matches('\n').count(), 1);
        assert!(line.ends_with('\n'));
        let parsed: Message = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed.method.as_deref(), Some(methods::SUBSCRIBE));
        assert!(!parsed.is_response());
    }
}
