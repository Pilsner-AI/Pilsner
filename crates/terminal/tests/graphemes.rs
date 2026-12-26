use pilsner_terminal::TerminalReplay;
use std::num::NonZeroU16;

fn parser(rows: u16, cols: u16) -> vt100::Parser {
    vt100::Parser::new(
        NonZeroU16::new(rows).unwrap(),
        NonZeroU16::new(cols).unwrap(),
        30,
    )
}

#[test]
fn fragmented_utf8_uses_the_renderers_grapheme_columns_across_replay() {
    for (cluster, width) in [
        ("e\u{301}", 1),
        ("क्ष", 1),
        ("한", 2),
        ("👋🏽", 2),
        ("❤️", 2),
        ("👩‍💻", 2),
        ("🇰🇷", 2),
        ("👨🏾‍👩🏽‍👧🏼‍👦🏻", 2),
    ] {
        let mut live = parser(3, 9);
        let input = format!("old\r\none\r\ntwo\r\nX{cluster}!");
        for byte in input.as_bytes() {
            live.process(std::slice::from_ref(byte));
        }
        let replay = TerminalReplay::from_screen(live.screen_mut(), 9, 30, 0);
        for snapshot in [&replay, &replay.with_history_limit(0).unwrap()] {
            let mut restored = parser(3, 9);
            restored.process(&snapshot.ansi);
            for actual in [live.screen(), restored.screen()] {
                assert_eq!(actual.cursor_position(), (2, width + 2), "{cluster}");
                assert_eq!(actual.cell(2, 1).unwrap().contents(), cluster);
                assert_eq!(actual.cell(2, width + 1).unwrap().contents(), "!");
            }
        }
    }
}

#[test]
fn widening_the_last_column_survives_a_scroll_and_respects_escape_boundaries() {
    let mut live = parser(2, 5);
    live.process("first\r\nabcd❤️!".as_bytes());
    assert_eq!(live.screen().cell(1, 0).unwrap().contents(), "❤️");
    assert!(live.screen().cell(1, 1).unwrap().is_wide_continuation());
    assert_eq!(live.screen().cursor_position(), (1, 3));
    live.process("\r\nक्\x1b[31mष".as_bytes());
    assert_eq!(live.screen().cell(1, 0).unwrap().contents(), "क्");
    let red = live.screen().cell(1, 1).unwrap();
    assert_eq!(red.contents(), "ष");
    assert_eq!(red.fgcolor(), vt100::Color::Idx(1));
}
