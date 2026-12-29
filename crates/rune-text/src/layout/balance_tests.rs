use std::collections::HashMap;
use std::rc::Rc;

use crate::layout::rich::TextInput;
use crate::{Alignment, BreakReason, BrokenParagraph, TextStyle, TextSystem};

const LATIN: &str = "A long line of a short message breaks near its middle";
const HEBREW: &str = "אבגד הוזח טיכל מנסע פצקר שתאב גדהו זחטי כלמנ";
const HYPHENS: &str = "The con\u{ad}nec\u{ad}tion to the serv\u{ad}er was in\u{ad}ter\u{ad}rupt\u{ad}ed";
const PARAGRAPHS: &str = "The first of two has more to say\nThe second is also rather long";

fn lay(ts: &mut TextSystem, text: &str, width: f32, balanced: bool, align: Alignment) -> Rc<BrokenParagraph> {
    let input = TextInput {
        balanced,
        wrap_anywhere: true,
        ..TextInput::plain(text, &[], TextStyle::new(14.0, 400.0).lh(20.0))
    };
    ts.layout_for_spec(&input, 1.0, Some(width), align)
}

fn starts(laid: &BrokenParagraph) -> Vec<usize> {
    laid.lines().map(|l| l.text_range().start).collect()
}

fn widest(laid: &BrokenParagraph) -> f32 {
    laid.lines().map(|l| l.metrics()).map(|m| m.advance - m.hanging_advance).fold(0.0, f32::max)
}

#[test]
fn balanced_lines_are_as_many_and_stand_still_while_the_box_is_resized() {
    for text in [LATIN, HEBREW, HYPHENS, PARAGRAPHS] {
        let mut ts = TextSystem::default();
        // The lines each paragraph has, and where they start.
        let mut seen: HashMap<Vec<usize>, Vec<usize>> = HashMap::new();
        for width in (40..500).step_by(3).map(|w| w as f32) {
            let greedy = lay(&mut ts, text, width, false, Alignment::Start);
            let balanced = lay(&mut ts, text, width, true, Alignment::Start);
            assert_eq!(balanced.len(), greedy.len(), "{text} at {width}: as many lines as before");
            if greedy.len() > 6 || greedy.lines().any(|l| l.break_reason() == BreakReason::Emergency) {
                assert_eq!(starts(&balanced), starts(&greedy), "{text} at {width}: left as it was");
                continue;
            }
            assert!(widest(&balanced) <= widest(&greedy), "{text} at {width}: no wider than before");
            let mut counts = vec![0];
            for line in greedy.lines() {
                *counts.last_mut().unwrap() += 1;
                if line.break_reason() == BreakReason::Explicit {
                    counts.push(0);
                }
            }
            let first = seen.entry(counts).or_insert_with(|| starts(&balanced));
            assert_eq!(*first, starts(&balanced), "{text} at {width}: the lines moved, but not their number");
        }
        assert!(seen.len() > 2, "{text}: seen at too few numbers of lines");
    }
}

#[test]
fn balanced_lines_take_the_least_room_for_their_number() {
    let mut ts = TextSystem::default();
    let balanced = lay(&mut ts, LATIN, 300.0, true, Alignment::Start);
    let room = widest(&balanced);
    assert_eq!(balanced.len(), 2);
    assert_eq!(lay(&mut ts, LATIN, room + 0.05, false, Alignment::Start).len(), 2);
    assert_eq!(lay(&mut ts, LATIN, room - 0.05, false, Alignment::Start).len(), 3);
}

#[test]
fn balanced_lines_are_aligned_in_the_whole_box_and_cached_apart() {
    let mut ts = TextSystem::default();
    let greedy = starts(&lay(&mut ts, LATIN, 300.0, false, Alignment::Center));
    let balanced = lay(&mut ts, LATIN, 300.0, true, Alignment::Center);
    assert_ne!(starts(&balanced), greedy);
    assert_eq!(starts(&lay(&mut ts, LATIN, 300.0, false, Alignment::Center)), greedy);
    for line in balanced.lines() {
        let m = line.metrics();
        let middle = m.min_coord + (m.advance - m.hanging_advance) / 2.0;
        assert!((middle - 150.0).abs() < 1.0, "a line's middle is at {middle}");
    }
}
