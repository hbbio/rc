//! Reads terminal input, keeping replies to color queries apart from what the user typed.

use crossterm::event::{self, Event};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::time::Duration;

thread_local! {
    /// Input that arrived while a color query was in progress.
    static DEFERRED: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
}

/// Returns the next input event, or `None` if nothing arrives in time.
pub(crate) fn next(timeout: Duration) -> io::Result<Option<Event>> {
    if let Some(event) = DEFERRED.with_borrow_mut(VecDeque::pop_front) {
        return Ok(Some(event));
    }
    if !event::poll(timeout)? {
        return Ok(None);
    }
    let event = event::read()?;
    #[cfg(unix)]
    if replies::is_late(&event) {
        replies::take(vec![event]);
        return Ok(DEFERRED.with_borrow_mut(VecDeque::pop_front));
    }
    Ok(Some(event))
}

#[cfg(unix)]
pub(crate) use replies::exchange;

#[cfg(unix)]
mod replies {
    use super::DEFERRED;
    use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode, is_raw_mode_enabled};
    use std::cell::Cell;
    use std::io::{self, Write};
    use std::time::Duration;

    thread_local! {
        /// Whether a query timed out, so that its replies may still arrive.
        static OUTSTANDING: Cell<bool> = const { Cell::new(false) };
    }

    /// Sends an OSC color query and returns the payloads of the replies, and whether the
    /// terminal finished answering. Other input is kept for [`super::next`].
    ///
    /// Call this only from the thread that reads terminal input.
    pub(crate) fn exchange(request: &str) -> io::Result<(Vec<String>, bool)> {
        let was_raw = is_raw_mode_enabled()?;
        if !was_raw {
            enable_raw_mode()?;
        }
        let result = exchange_raw(request);
        if !was_raw {
            disable_raw_mode()?;
        }
        result
    }

    fn exchange_raw(request: &str) -> io::Result<(Vec<String>, bool)> {
        let mut stdout = io::stdout();
        stdout.write_all(request.as_bytes())?;
        stdout.flush()?;
        // Terminals answer in order and all of them report the cursor position, which marks the
        // end of the color replies. Crossterm queues everything else that arrives meanwhile.
        let answered = crossterm::cursor::position().is_ok();
        OUTSTANDING.set(!answered);
        Ok((take(Vec::new()), answered))
    }

    pub(super) fn is_late(event: &Event) -> bool {
        OUTSTANDING.get() && is_key(event, ']', KeyModifiers::ALT)
    }

    /// Extracts color replies from `events` and the input that is already available, and defers
    /// the rest.
    pub(super) fn take(mut events: Vec<Event>) -> Vec<String> {
        // Bridges the gap between the parts of a reply that arrives late.
        const GAP: Duration = Duration::from_millis(20);
        const MAX_EVENTS: usize = 4096;

        let timeout = if events.is_empty() {
            Duration::ZERO
        } else {
            GAP
        };
        while events.len() < MAX_EVENTS && event::poll(timeout).unwrap_or(false) {
            match event::read() {
                Ok(event) => events.push(event),
                Err(_) => break,
            }
        }
        let (replies, input) = split(&events);
        DEFERRED.with_borrow_mut(|deferred| deferred.extend(input));
        replies
    }

    /// Separates the payloads of color replies from other input.
    fn split(mut events: &[Event]) -> (Vec<String>, Vec<Event>) {
        let (mut replies, mut input) = (Vec::new(), Vec::new());
        while let Some((first, rest)) = events.split_first() {
            if let Some(reply) = Reply::parse(events) {
                replies.push(reply.payload);
                input.extend(reply.interleaved);
                events = &events[reply.length..];
            } else {
                input.push(first.clone());
                events = rest;
            }
        }
        (replies, input)
    }

    /// An OSC reply. Crossterm has no event for it: `ESC ]` becomes Alt+], the payload typed
    /// characters, and the terminator Alt+\ or Ctrl+G.
    struct Reply {
        payload: String,
        /// Events other than keys, such as a resize between two reads.
        interleaved: Vec<Event>,
        length: usize,
    }

    impl Reply {
        fn parse(events: &[Event]) -> Option<Self> {
            let mut length = escaped(events, ']')?;
            let (mut payload, mut interleaved) = (String::new(), Vec::new());
            while let Some(event) = events.get(length) {
                if let Some(terminator) = escaped(&events[length..], '\\') {
                    length += terminator;
                    break;
                }
                if is_key(event, 'g', KeyModifiers::CONTROL) {
                    length += 1;
                    break;
                }
                match event {
                    Event::Key(KeyEvent {
                        code: KeyCode::Char(character),
                        modifiers: KeyModifiers::NONE | KeyModifiers::SHIFT,
                        kind: KeyEventKind::Press,
                        ..
                    }) if character.is_ascii_hexdigit() || ";:/rg".contains(*character) => {
                        payload.push(*character);
                    }
                    Event::Key(_) => break,
                    other => interleaved.push(other.clone()),
                }
                length += 1;
            }
            is_color(&payload).then_some(Self {
                payload,
                interleaved,
                length,
            })
        }
    }

    /// Whether the payload answers OSC 10, 11 or 4. Anything else was typed by the user.
    fn is_color(payload: &str) -> bool {
        let color = match payload.split_once(';') {
            Some(("10" | "11", color)) => Some(color),
            Some(("4", indexed)) => indexed.split_once(';').map(|(_, color)| color),
            _ => None,
        };
        color.is_some_and(|color| color.starts_with("rgb"))
    }

    /// Returns how many events encode `ESC` and `character`. Crossterm reports a separate Esc
    /// when a read ends between the two.
    fn escaped(events: &[Event], character: char) -> Option<usize> {
        match events {
            [event, ..] if is_key(event, character, KeyModifiers::ALT) => Some(1),
            [Event::Key(escape), event, ..]
                if escape.code == KeyCode::Esc && is_key(event, character, KeyModifiers::NONE) =>
            {
                Some(2)
            }
            _ => None,
        }
    }

    fn is_key(event: &Event, character: char, modifiers: KeyModifiers) -> bool {
        matches!(event, Event::Key(key) if key.code == KeyCode::Char(character)
            && key.modifiers == modifiers
            && key.kind == KeyEventKind::Press)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crossterm::event::{MouseEvent, MouseEventKind};

        fn key(character: char, modifiers: KeyModifiers) -> Event {
            Event::Key(KeyEvent::new(KeyCode::Char(character), modifiers))
        }

        fn typed(text: &str) -> Vec<Event> {
            text.chars()
                .map(|character| {
                    let modifiers = if character.is_uppercase() {
                        KeyModifiers::SHIFT
                    } else {
                        KeyModifiers::NONE
                    };
                    key(character, modifiers)
                })
                .collect()
        }

        fn reply(payload: &str, terminator: Event) -> Vec<Event> {
            let mut events = vec![key(']', KeyModifiers::ALT)];
            events.extend(typed(payload));
            events.push(terminator);
            events
        }

        fn st() -> Event {
            key('\\', KeyModifiers::ALT)
        }

        fn mouse() -> Event {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: 3,
                row: 4,
                modifiers: KeyModifiers::NONE,
            })
        }

        #[test]
        fn replies_are_separated_from_input_that_keeps_its_order() {
            let paste = Event::Paste("4;1;rgb:0/0/0".to_string());
            let bell = key('g', KeyModifiers::CONTROL);
            let events = [
                typed("j"),
                reply("10;rgb:cdcd/D6D6/f4f4", st()),
                vec![mouse()],
                reply("4;1;rgb:b2b2/1818/1818", bell),
                vec![paste.clone()],
                typed("k"),
            ]
            .concat();

            let (replies, input) = split(&events);

            assert_eq!(replies, ["10;rgb:cdcd/D6D6/f4f4", "4;1;rgb:b2b2/1818/1818"]);
            assert_eq!(
                input,
                [typed("j"), vec![mouse(), paste], typed("k")].concat()
            );
        }

        #[test]
        fn replies_split_between_reads_are_recognized() {
            let escape = Event::Key(KeyCode::Esc.into());
            let events = [
                vec![escape.clone()],
                typed("]11;rgb:1e"),
                vec![Event::Resize(80, 24)],
                typed("/1e/2e"),
                vec![escape],
                typed("\\q"),
            ]
            .concat();

            let (replies, input) = split(&events);

            assert_eq!(replies, ["11;rgb:1e/1e/2e"]);
            assert_eq!(input, [vec![Event::Resize(80, 24)], typed("q")].concat());
        }

        #[test]
        fn keys_that_resemble_a_reply_are_kept() {
            let events = [
                vec![key(']', KeyModifiers::ALT)],
                typed("10;"),
                vec![Event::Key(KeyCode::Esc.into())],
                typed("]x"),
                vec![key('g', KeyModifiers::CONTROL), st()],
            ]
            .concat();

            assert_eq!(split(&events), (Vec::new(), events.clone()));
        }

        #[test]
        fn an_unfinished_reply_does_not_swallow_the_next_key() {
            let events = [
                vec![key(']', KeyModifiers::ALT)],
                typed("10;rgb:cdcd/d6"),
                vec![Event::Key(KeyCode::Enter.into())],
            ]
            .concat();

            let (_, input) = split(&events);

            assert_eq!(input, [Event::Key(KeyCode::Enter.into())]);
        }
    }
}
