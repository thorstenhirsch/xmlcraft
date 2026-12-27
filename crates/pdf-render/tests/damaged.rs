//! A PDF comes from somebody else. Damaged in any way it is read or refused: its text and its pages never bring the program down.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use proptest::prelude::*;
use proptest::sample::Index;
use xmlcraft_pdf_render::{Request, STACK_BYTES, Scale, render, text::text};

const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

fn sound() -> &'static [u8] {
    static SOUND: OnceLock<Vec<u8>> = OnceLock::new();
    SOUND.get_or_init(|| {
        let options = xmlcraft_invoice_pdf::Options {
            template: xmlcraft_invoice_pdf::TemplateSource::De,
            time: 1_794_441_600,
            icc_profile: None,
            branding: Default::default(),
        };
        xmlcraft_invoice_pdf::render(CII, CII.as_bytes(), &options).expect("renders").bytes
    })
}

#[derive(Clone, Debug)]
enum Damage {
    Byte(Index, u8),
    Cut(Index, u16),
    Repeat(Index, u16),
    /// Numbers where the structure has its lengths, offsets and counts.
    Write(Index, String),
}

fn damage() -> impl Strategy<Value = Damage> {
    prop_oneof![
        (any::<Index>(), any::<u8>()).prop_map(|(at, b)| Damage::Byte(at, b)),
        (any::<Index>(), 1u16..400).prop_map(|(at, n)| Damage::Cut(at, n)),
        (any::<Index>(), 1u16..400).prop_map(|(at, n)| Damage::Repeat(at, n)),
        (any::<Index>(), "(-1|0|1|999999999999| 0 R|<<|>>|\\[|\\]|\\(|/Kids|/Parent|/Length|stream)").prop_map(|(at, s)| Damage::Write(at, s)),
    ]
}

/// Where to damage: mostly where the file says what it is made of (names, dictionaries, arrays, numbers), since most of its bytes are
/// font and colour data that nothing depends on.
fn place(bytes: &[u8], at: &Index) -> usize {
    let structural: Vec<usize> = bytes
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| matches!(pair, [b'/' | b'<' | b'[', _]) || matches!(pair, [b' ' | b'\n', d] if d.is_ascii_digit()))
        .map(|(i, _)| i + 1)
        .collect();
    let anywhere = at.index(10) == 0;
    if anywhere || structural.is_empty() { at.index(bytes.len().max(1)) } else { structural[at.index(structural.len())] }
}

fn damaged(all: &[Damage]) -> Vec<u8> {
    let mut bytes = sound().to_vec();
    for one in all {
        match one {
            Damage::Byte(at, b) => {
                let from = place(&bytes, at);
                if let Some(slot) = bytes.get_mut(from) {
                    *slot = *b;
                }
            }
            Damage::Cut(at, n) => {
                let from = place(&bytes, at).min(bytes.len());
                let to = from.saturating_add(usize::from(*n)).min(bytes.len());
                bytes.drain(from..to);
            }
            Damage::Repeat(at, n) => {
                let from = place(&bytes, at).min(bytes.len());
                let to = from.saturating_add(usize::from(*n)).min(bytes.len());
                let piece = bytes.get(from..to).unwrap_or_default().to_vec();
                bytes.splice(from..from, piece);
            }
            Damage::Write(at, s) => {
                let from = place(&bytes, at).min(bytes.len());
                let to = from.saturating_add(s.len()).min(bytes.len());
                bytes.splice(from..to, s.bytes());
            }
        }
    }
    bytes
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn a_damaged_file_is_read_or_refused(all in prop::collection::vec(damage(), 1..12)) {
        let bytes = Arc::new(damaged(&all));
        // (With the stack the program gives these threads.)
        let ran = std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(move || {
                let _ = text(bytes.clone(), Arc::new(AtomicBool::new(false)));
                let _ = render(bytes, &Request::new(0, Scale::Width(200)), Arc::new(AtomicBool::new(false)));
            })
            .expect("a thread")
            .join();
        prop_assert!(ran.is_ok());
    }
}
