use crate::{
    services::{ServiceManagerMessage, compilation::CompilationMessage},
    state::textual_state::LexData,
};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures::{SinkExt, StreamExt};
use lexer::lexer::Lexer;
use structs::rope::{Attribute, RLEData};
use structs::{
    rope::{Rope, TextAggregate},
    text::{Count8, Span8},
};

pub enum LexingMessage {
    UpdateRope {
        old: Span8,
        new: Count8,
        new_rope: Rope<TextAggregate>,
        version: usize,
    },
}

// cheap conservative check: a long string can only exist if its opener is present
fn may_contain_long_string(rope: &Rope<TextAggregate>) -> bool {
    rope.iterator_range(0..rope.codeunits())
        .collect::<String>()
        .contains("[=")
}

// It may be assumed that the initial text rope is empty
pub struct LexingService {
    rx: UnboundedReceiver<LexingMessage>,
    compilation_tx: UnboundedSender<CompilationMessage>,

    sm_tx: UnboundedSender<ServiceManagerMessage>,
}

impl LexingService {
    pub fn new(
        rx: UnboundedReceiver<LexingMessage>,
        compilation_tx: UnboundedSender<CompilationMessage>,
        sm_tx: UnboundedSender<ServiceManagerMessage>,
    ) -> Self {
        Self {
            rx,
            compilation_tx,

            sm_tx,
        }
    }

    fn process_message(
        &mut self,
        lex: Rope<Attribute<LexData>>,
        old: Span8,
        new: usize,
        old_rope: Rope<TextAggregate>,
        new_rope: Rope<TextAggregate>,
    ) -> Rope<Attribute<LexData>> {
        let (utf8_start, old_utf8_end, new_utf8_end) =
            if may_contain_long_string(&old_rope) || may_contain_long_string(&new_rope) {
                // long strings span lines, so line-local relexing is unsound
                (0, old_rope.codeunits(), new_rope.codeunits())
            } else {
                // since newline is a universal separator, we only need to relex the associated lines
                let line_start = new_rope.utf8_prefix_summary(old.start).newlines;
                let old_line_end = old_rope.utf8_prefix_summary(old.end).newlines + 1;
                let new_line_end = new_rope.utf8_prefix_summary(old.start + new).newlines + 1;
                (
                    new_rope.utf8_line_pos_prefix(line_start, 0).bytes_utf8,
                    old_rope.utf8_line_pos_prefix(old_line_end, 0).bytes_utf8,
                    new_rope.utf8_line_pos_prefix(new_line_end, 0).bytes_utf8,
                )
            };

        let relex = Lexer::new(new_rope.iterator_range(utf8_start..new_utf8_end)).map(
            |(attribute, bytes_utf8)| RLEData {
                codeunits: bytes_utf8,
                attribute,
            },
        );

        lex.replace_range(utf8_start..old_utf8_end, relex)
    }

    pub async fn run(mut self) {
        let mut lex_rope = Rope::default();
        let mut text_rope = Rope::default();
        while let Some(message) = self.rx.next().await {
            let mut current_version;
            match message {
                LexingMessage::UpdateRope {
                    old,
                    new,
                    new_rope,
                    version,
                } => {
                    lex_rope =
                        self.process_message(lex_rope, old, new, text_rope, new_rope.clone());
                    text_rope = new_rope;
                    current_version = version;
                }
            }

            while let Ok(message) = self.rx.try_recv() {
                match message {
                    LexingMessage::UpdateRope {
                        old,
                        new,
                        new_rope,
                        version,
                    } => {
                        lex_rope =
                            self.process_message(lex_rope, old, new, text_rope, new_rope.clone());
                        text_rope = new_rope;
                        current_version = version;
                    }
                }
            }

            // dispatch updates
            self.compilation_tx
                .send(CompilationMessage::UpdateLexRope {
                    lex_rope: lex_rope.clone(),
                    for_text_rope: text_rope.clone(),
                    version: current_version,
                })
                .await
                .unwrap();

            self.sm_tx
                .send(ServiceManagerMessage::UpdateLexRope {
                    lex_rope: lex_rope.clone(),
                    version: current_version,
                })
                .await
                .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::mpsc::unbounded;
    use lexer::lexer::Lexer;
    use structs::rope::RLEData;

    fn full_lex(text: &str) -> Rope<Attribute<LexData>> {
        Rope::default().replace_range(
            0..0,
            Lexer::new(text.chars()).map(|(attribute, codeunits)| RLEData {
                codeunits,
                attribute,
            }),
        )
    }

    // applies one edit incrementally and checks it against a fresh full lex
    fn assert_incremental_matches_full(before: &str, edit: Span8, inserted: &str) {
        let (compilation_tx, _) = unbounded();
        let (sm_tx, _) = unbounded();
        let (_, rx) = unbounded();
        let mut service = LexingService::new(rx, compilation_tx, sm_tx);

        let after = format!(
            "{}{}{}",
            &before[..edit.start],
            inserted,
            &before[edit.end..]
        );
        let incremental = service.process_message(
            full_lex(before),
            edit,
            inserted.len(),
            Rope::from_text(before),
            Rope::from_text(&after),
        );
        let expected = full_lex(&after);

        assert_eq!(incremental.codeunits(), after.len(), "{after:?}");
        assert!(
            (0..after.len()).all(|i| incremental.attribute_at(i) == expected.attribute_at(i)),
            "incremental lex diverged from full lex for {after:?}"
        );
    }

    const LONG: &str = "[=[\nabc\n]=]\nx = 1";

    #[test]
    fn edit_inside_long_string_body_relexes_whole_token() {
        let at = LONG.find('b').unwrap();
        assert_incremental_matches_full(LONG, at..at, "\"");
    }

    #[test]
    fn removing_long_string_closer_relexes_following_lines() {
        let at = LONG.find("]=]").unwrap();
        assert_incremental_matches_full(LONG, at..at + 3, "");
    }

    #[test]
    fn inserting_long_string_opener_relexes_following_lines() {
        assert_incremental_matches_full("x = 1\ny = 2", 0..0, "[=[");
    }

    #[test]
    fn plain_edit_without_long_strings_matches_full_lex() {
        assert_incremental_matches_full("x = 1\ny = 2", 0..0, "z");
    }
}
