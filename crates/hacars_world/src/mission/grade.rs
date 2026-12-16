//! Grading answers, with feedback that teaches instead of just saying no.

use std::collections::BTreeSet;

use can_core::{ByteOrder, CanFrame, CanId, SignalDef, ValueType};
use vehicle_sim::{MessageSpec, Semantic, VehicleLayout};

use super::progress::PlayerSignal;

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Correct,
    /// Wrong, with a reason the player can act on.
    Wrong(String),
    /// Not an answer yet, such as a number that can't be read. It isn't held against the player.
    Unclear(String),
}

/// Parses a typed ID. IDs are always hex, with or without `0x`.
pub fn parse_id(text: &str) -> Option<u32> {
    let t = text.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u32::from_str_radix(t, 16).ok().filter(|&id| id <= 0x1FFF_FFFF)
}

/// Parses a typed number: decimal, `0x` hex, or bare hex if it has a letter A–F.
pub fn parse_number(text: &str) -> Option<f64> {
    let t = text.trim().replace([',', '_', ' '], "");
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|v| v as f64);
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite()).or_else(|| u64::from_str_radix(&t, 16).ok().map(|v| v as f64))
}

pub fn grade_id(answers: &[u32], text: &str) -> Verdict {
    match parse_id(text) {
        None => Verdict::Unclear("Type the ID in hex, like 3D1.".into()),
        Some(id) if answers.contains(&id) => Verdict::Correct,
        Some(id) => Verdict::Wrong(format!("Not {id:03X}. Watch which ID changes when you do the action.")),
    }
}

pub fn grade_number(answer: f64, tolerance: f64, text: &str) -> Verdict {
    match parse_number(text) {
        None => Verdict::Unclear("Type a number (decimal, or hex starting with 0x).".into()),
        Some(v) if (v - answer).abs() <= tolerance + 1e-9 => Verdict::Correct,
        Some(v) => Verdict::Wrong(format!("{v} isn't it. Have another look.")),
    }
}

/// Grades a list of IDs, in any order, separated by spaces or commas.
pub fn grade_id_set(answer: &[u32], text: &str) -> Verdict {
    let words = text.split([',', ' ', ';']).filter(|w| !w.is_empty());
    let Some(given) = words.map(parse_id).collect::<Option<BTreeSet<u32>>>().filter(|g| !g.is_empty()) else {
        return Verdict::Unclear("Type the IDs in hex, separated by spaces, like 0C4 12E.".into());
    };
    let answer: BTreeSet<u32> = answer.iter().copied().collect();
    if given == answer {
        return Verdict::Correct;
    }
    if let Some(extra) = given.difference(&answer).next() {
        return Verdict::Wrong(format!("{extra:03X} isn't one of them."));
    }
    match answer.len() - given.len() {
        1 => Verdict::Wrong("All right so far, but one is missing.".into()),
        n => Verdict::Wrong(format!("All right so far, but {n} are missing.")),
    }
}

pub fn grade_text<S: AsRef<str>>(answers: &[S], text: &str) -> Verdict {
    let plain = |s: &str| {
        let s: String = s.chars().filter(|c| !c.is_whitespace() && *c != '"').collect::<String>().to_uppercase();
        s.strip_prefix("0X").map(str::to_string).unwrap_or(s)
    };
    let given = plain(text);
    if given.is_empty() {
        Verdict::Unclear("Type your answer first.".into())
    } else if answers.iter().any(|a| plain(a.as_ref()) == given) {
        Verdict::Correct
    } else {
        Verdict::Wrong("That's not it. Check it against what you captured.".into())
    }
}

/// Grades the car's 16-byte network key, typed as hex. Spaces, colons and a
/// single `0x` are ignored, so a value pasted from the diagnostics readout fits.
pub fn grade_key(key: &[u8; 16], text: &str) -> Verdict {
    let t = text.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    let hex: String = t.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 32 {
        return Verdict::Unclear(
            "A key is 16 bytes: 32 hex digits. Read the whole thing out of the diagnostics.".into(),
        );
    }
    let given: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
    if given == key {
        Verdict::Correct
    } else {
        Verdict::Wrong("Those aren't the car's key bytes. Read them again from the cluster.".into())
    }
}

/// Checks a reading against the value in the most recent frame of the right
/// message, which is what the player can see too.
pub fn grade_reading(
    layout: &VehicleLayout,
    semantic: Semantic,
    latest: impl Fn(CanId) -> Option<CanFrame>,
    tolerance: f64,
    text: &str,
) -> Verdict {
    let Some(v) = parse_number(text) else {
        return Verdict::Unclear("Type the value as a number, like 1234.5.".into());
    };
    let Some((msg, def)) = layout.find(semantic) else {
        return Verdict::Unclear("This car doesn't have that signal.".into());
    };
    let Some(truth) = latest(msg.def.id).and_then(|f| def.decode(f.data())) else {
        return Verdict::Unclear("Your tap hasn't seen the message yet. Give it a few seconds.".into());
    };
    if (v - truth).abs() <= tolerance {
        Verdict::Correct
    } else if (v / truth - 1.0).abs() < 0.02 || (v - truth).abs() <= tolerance * 5.0 {
        Verdict::Wrong("Very close. Check your scale, or read it again: it may have just changed.".into())
    } else {
        Verdict::Wrong(format!("{v} doesn't match what the car is sending. Check your decoding."))
    }
}

/// Grades a player-defined signal against the real ones that would answer
/// the objective. The feedback says which part is wrong, never the answer.
pub fn grade_signal(layout: &VehicleLayout, accepted: &[Semantic], answer: &PlayerSignal) -> Verdict {
    let candidates: Vec<_> = accepted.iter().filter_map(|&s| layout.find(s)).collect();
    grade_against(&candidates, answer)
}

/// The same for the one signal with this name.
pub fn grade_placement(layout: &VehicleLayout, name: &str, answer: &PlayerSignal) -> Verdict {
    let candidates: Vec<_> = layout.find_named(name).into_iter().collect();
    grade_against(&candidates, answer)
}

fn grade_against(candidates: &[(&MessageSpec, &SignalDef)], answer: &PlayerSignal) -> Verdict {
    let Some(id) = answer.can_id() else {
        return Verdict::Unclear("Set the signal's message ID first.".into());
    };
    let Some(&(_, truth)) = candidates.iter().find(|(m, _)| m.def.id == id) else {
        return Verdict::Wrong(format!("The signal you're after isn't in ID {id}. Find the right message first."));
    };
    let Some(def) = answer.to_def() else {
        return Verdict::Unclear("That signal doesn't fit in the frame. Check the start bit and length.".into());
    };

    let mine: Vec<u16> = def.bit_positions().collect();
    let real: Vec<u16> = truth.bit_positions().collect();
    if mine != real {
        let mut a = mine.clone();
        let mut b = real.clone();
        a.sort_unstable();
        b.sort_unstable();
        let same_order = def.byte_order == truth.byte_order;
        let same_byte = def.start_bit / 8 == truth.start_bit / 8;
        let ends = [def.start_bit % 8, truth.start_bit % 8];
        let overlap = mine.iter().filter(|p| real.contains(p)).count();
        let msg = if a == b {
            "You've got the right bits, but in the wrong order. Try the other byte order."
        } else if !same_order && (def.start_bit, def.length) == (truth.start_bit, truth.length) {
            "The start bit and the length fit, but not with this byte order. Try the other one."
        } else if same_order && same_byte && def.length == truth.length && ends == [0, 7] {
            "Right byte, wrong end of it. A big-endian signal starts at its most significant bit, on the left."
        } else if same_order && same_byte && def.length == truth.length && ends == [7, 0] {
            "Right byte, wrong end of it. A little-endian signal starts at its least significant bit, on the right."
        } else if overlap == real.len() {
            "Your field is too long: it includes bits that belong to something else."
        } else if overlap == mine.len() {
            "Your field is too short: the signal uses more bits than that."
        } else if overlap > 0 {
            "Close: your field overlaps the signal, but it doesn't start in the right place."
        } else {
            "Right message, wrong bits. Watch which bits move when the value changes."
        };
        return Verdict::Wrong(msg.into());
    }
    if truth.length > 1 && def.value_type != truth.value_type {
        return Verdict::Wrong(if truth.value_type == ValueType::Signed {
            "The bits are right, but values in one direction come out huge. Should this be signed?".into()
        } else {
            "The bits are right, but this value is never negative. Should it be signed?".into()
        });
    }
    if truth.length > 1 {
        let ratio = def.scale / truth.scale;
        // Written this way round so a NaN ratio (scale 0) counts as wrong.
        if (ratio - 1.0).abs() >= 0.01 || ratio.is_nan() {
            return Verdict::Wrong(format!(
                "The bits are right, but your values come out {ratio:.3}× the real ones. Adjust the scale."
            ));
        }
        if (def.offset - truth.offset).abs() > (truth.scale.abs() * 0.5).max(0.01) {
            return Verdict::Wrong("Scale is right, but everything is shifted by a constant. Check the offset.".into());
        }
    }
    Verdict::Correct
}

/// The true definition, for debriefs: "ID 1A4 · bits 7–… big-endian · ×0.01".
pub fn describe(msg: &MessageSpec, def: &SignalDef) -> String {
    let order = match def.byte_order {
        ByteOrder::LittleEndian => "little-endian (Intel)",
        ByteOrder::BigEndian => "big-endian (Motorola)",
    };
    let sign = if def.value_type == ValueType::Signed { "signed" } else { "unsigned" };
    let mut s = format!(
        "{} in ID {} ({}): start bit {}, {} bit{}, {order}, {sign}",
        def.name,
        msg.def.id,
        msg.def.name,
        def.start_bit,
        def.length,
        if def.length == 1 { "" } else { "s" }
    );
    if def.length > 1 {
        s += &format!(", value = raw × {} + {}", def.scale, def.offset);
        if !def.unit.is_empty() {
            s += &format!(" {}", def.unit);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn id_sets_and_text() {
        let set = |t| super::grade_id_set(&[0x1A4, 0x3D1], t);
        assert_eq!(set("3d1, 0x1A4"), super::Verdict::Correct);
        assert_eq!(set("1A4"), super::Verdict::Wrong("All right so far, but one is missing.".into()));
        assert_eq!(set("1A4 3D1 0C4"), super::Verdict::Wrong("0C4 isn't one of them.".into()));
        assert!(matches!(set("1A4 zz"), super::Verdict::Unclear(_)) && matches!(set(" "), super::Verdict::Unclear(_)));
        let text = |t| super::grade_text(&["ABS 2.07"], t) == super::Verdict::Correct;
        assert!(text("abs2.07") && text("\"ABS 2.07\"") && !text("ABS 2.08") && !text(""));
        assert_eq!(super::grade_text(&["4B4D"], "0x4b4d"), super::Verdict::Correct);
    }

    #[test]
    fn keys() {
        let key: [u8; 16] = std::array::from_fn(|i| (i as u8) * 17);
        // The same bytes, however they're spaced or cased.
        assert_eq!(grade_key(&key, "00112233445566778899AABBCCDDEEFF"), Verdict::Correct);
        assert_eq!(grade_key(&key, "00 11 22 33 44 55 66 77 88 99 aa bb cc dd ee ff"), Verdict::Correct);
        assert_eq!(grade_key(&key, "0x00112233445566778899aabbccddeeff"), Verdict::Correct);
        wrong(grade_key(&key, "00112233445566778899AABBCCDDEE"), "32 hex digits");
        wrong(grade_key(&key, "ffffffffffffffffffffffffffffffff"), "key bytes");
    }

    use super::*;
    use vehicle_sim::reference::kestrel_sparrow;

    fn sig(id: u32, start: u16, len: u8, big: bool, signed: bool, scale: f64, offset: f64) -> PlayerSignal {
        PlayerSignal {
            make: "Kestrel Motors".into(),
            id: format!("{id:X}"),
            name: "Mine".into(),
            start_bit: start,
            length: len,
            big_endian: big,
            signed,
            scale,
            offset,
            unit: String::new(),
        }
    }

    fn wrong(v: Verdict, needle: &str) {
        match v {
            Verdict::Wrong(m) | Verdict::Unclear(m) => assert!(m.contains(needle), "{m:?} should mention {needle:?}"),
            Verdict::Correct => panic!("should be wrong ({needle})"),
        }
    }

    #[test]
    fn parsing() {
        assert_eq!(parse_id("1a4"), Some(0x1A4));
        assert_eq!(parse_id(" 0x0C4 "), Some(0xC4));
        assert_eq!(parse_id("xyz"), None);
        assert_eq!(parse_number("200"), Some(200.0));
        assert_eq!(parse_number("0xC8"), Some(200.0));
        assert_eq!(parse_number("A5"), Some(165.0));
        assert_eq!(parse_number("-12.5"), Some(-12.5));
        assert_eq!(parse_number("62,465"), Some(62465.0));
        assert_eq!(parse_number(""), None);
    }

    #[test]
    fn speed_signal_feedback() {
        let l = kestrel_sparrow();
        let speed = [Semantic::VehicleSpeed];
        assert_eq!(grade_signal(&l, &speed, &sig(0x1A4, 7, 16, true, false, 0.01, 0.0)), Verdict::Correct);
        // Same bytes read little-endian: start bit 0, 16 bits.
        wrong(grade_signal(&l, &speed, &sig(0x1A4, 0, 16, false, false, 0.01, 0.0)), "wrong order");
        wrong(grade_signal(&l, &speed, &sig(0x1A4, 7, 8, true, false, 0.01, 0.0)), "too short");
        wrong(grade_signal(&l, &speed, &sig(0x1A4, 7, 24, true, false, 0.01, 0.0)), "too long");
        wrong(grade_signal(&l, &speed, &sig(0x1A4, 7, 16, true, false, 1.0, 0.0)), "100.000×");
        wrong(grade_signal(&l, &speed, &sig(0x1A4, 7, 16, true, false, 0.01, 5.0)), "offset");
        wrong(grade_signal(&l, &speed, &sig(0x0C4, 7, 16, true, false, 0.01, 0.0)), "isn't in ID 0C4");
        wrong(grade_signal(&l, &speed, &sig(0x1A4, 40, 8, false, false, 0.01, 0.0)), "wrong bits");
    }

    /// The two mistakes everybody makes with start bits.
    #[test]
    fn start_bit_feedback() {
        let l = kestrel_sparrow();
        let big = |start, big| grade_placement(&l, "INF_Build", &sig(0x6B0, start, 16, big, false, 1.0, 0.0));
        assert_eq!(big(23, true), Verdict::Correct);
        wrong(big(16, true), "on the left");
        wrong(big(23, false), "not with this byte order");
        wrong(big(16, false), "wrong order");
        let little = |start, big| grade_placement(&l, "ENG_AuxStatus", &sig(0x12E, start, 16, big, false, 1.0, 0.0));
        assert_eq!(little(16, false), Verdict::Correct);
        wrong(little(23, false), "on the right");
        wrong(little(16, true), "not with this byte order");
        wrong(little(23, true), "wrong order");
        // The other message has a constant in the same place.
        wrong(grade_placement(&l, "INF_Build", &sig(0x12E, 23, 16, true, false, 1.0, 0.0)), "isn't in ID 12E");
    }

    #[test]
    fn signedness_and_flags() {
        let l = kestrel_sparrow();
        let steer = [Semantic::SteeringAngle];
        assert_eq!(grade_signal(&l, &steer, &sig(0x25F, 0, 16, false, true, 0.1, 0.0)), Verdict::Correct);
        wrong(grade_signal(&l, &steer, &sig(0x25F, 0, 16, false, false, 0.1, 0.0)), "signed");
        // Either headlight bit answers "Lights on"; a flag's scale doesn't matter.
        let lights = [Semantic::HeadlightSwitch, Semantic::HeadlightsOn];
        assert_eq!(grade_signal(&l, &lights, &sig(0x25F, 19, 1, false, false, 1.0, 0.0)), Verdict::Correct);
        assert_eq!(grade_signal(&l, &lights, &sig(0x3D1, 2, 1, true, false, 7.0, 0.0)), Verdict::Correct);
        // Gear: a 3-bit field described big-endian still has the same bits.
        assert_eq!(
            grade_signal(&l, &[Semantic::GearPosition], &sig(0x0C4, 38, 3, true, false, 1.0, 0.0)),
            Verdict::Correct
        );
    }

    #[test]
    fn readings() {
        let l = kestrel_sparrow();
        let (msg, def) = l.find(Semantic::Odometer).unwrap();
        let mut data = [0u8; 4];
        def.encode(&mut data, 73_418.2).unwrap();
        let frame = CanFrame::classic(msg.def.id, &data).unwrap();
        let latest = |id: CanId| (id == msg.def.id).then_some(frame);
        assert_eq!(grade_reading(&l, Semantic::Odometer, latest, 0.3, "73418.2"), Verdict::Correct);
        wrong(grade_reading(&l, Semantic::Odometer, latest, 0.3, "734182"), "doesn't match");
        wrong(grade_reading(&l, Semantic::Odometer, |_| None, 0.3, "1"), "hasn't seen");
    }

    #[test]
    fn describe_reads_well() {
        let l = kestrel_sparrow();
        let (m, d) = l.find(Semantic::VehicleSpeed).unwrap();
        assert_eq!(
            describe(m, d),
            "VehicleSpeed in ID 1A4 (ABS_Status): start bit 7, 16 bits, big-endian (Motorola), unsigned, value = raw × 0.01 + 0 km/h"
        );
    }
}
