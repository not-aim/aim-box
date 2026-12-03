//! Combine contiguous 64 KiB compare work while retaining all declared byte ranges.
use super::CardRange;
use crate::shadow::CardSpan;
use std::sync::{Arc, OnceLock};

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_COMPARE_RUNS").is_some_and(|v| v == "1"))
}

/// The byte spans in a shadow are sorted before allocation of the output words.
/// Comparing adjacent pieces in one dispatch preserves their independent groups.
/// For an overlapping piece both byte spans must read its original changed flag.
fn extend(run: &mut CardSpan, next: CardSpan) -> Option<u32> {
    let offset = next.first.checked_sub(run.first)?;
    if run.skew != next.skew || offset > run.pieces {
        return None;
    }
    run.pieces = run.pieces.max(offset.checked_add(next.pieces)?);
    run.to = run.to.max(next.to);
    Some(offset)
}

pub(super) fn gather(head: &CardRange, following: &mut [CardRange]) -> (CardSpan, usize) {
    let mut span = head.span;
    let mut count = 1;
    if !head.picked && enabled() {
        for next in following {
            if !next.compared || next.picked || !Arc::ptr_eq(&head.shadow, &next.shadow) {
                break;
            }
            let Some(offset) = extend(&mut span, next.span) else { break };
            // The new run needs at most the sum of the original word reservations.
            // Neither word reservations used by other plans nor the source byte
            // offsets used for copyback are changed.
            next.at = head.at + offset;
            count += 1;
        }
    }
    (span, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(first: u32, pieces: u32) -> CardSpan {
        CardSpan { from: first * 65536, to: (first + pieces) * 65536, first, pieces, skew: 0 }
    }

    #[test]
    fn shared_words_keep_all_declared_parts_in_both_compare_modes() {
        // Exhaust short sorted plans, including nested, touching and disjoint pieces.
        for first_len in 1..=4 {
            for second_start in 0..=5 {
                for second_len in 1..=4 {
                    let a = span(0, first_len);
                    let b = span(second_start, second_len);
                    let mut run = a;
                    let Some(offset) = extend(&mut run, b) else {
                        assert!(second_start > first_len);
                        continue;
                    };
                    assert_eq!(run.pieces, first_len.max(second_start + second_len));
                    assert_eq!(offset, second_start);
                    for stamp in 0u32..(1 << run.pieces) {
                        // In compare-and-store mode the second compare of a page can
                        // return clean. The relay originally unions all its flags.
                        for store in [false, true] {
                            let mut baseline = 0u32;
                            let mut remaining = stamp;
                            for original in [a, b] {
                                for page in original.first..original.first + original.pieces {
                                    baseline |= remaining & (1 << page);
                                    if store { remaining &= !(1 << page); }
                                }
                            }
                            let words: Vec<_> = (0..run.pieces).map(|page| (stamp >> page) & 1).collect();
                            for (original, word) in [(a, 0), (b, offset)] {
                                for i in 0..original.pieces {
                                    assert_eq!(words[(word+i) as usize], (baseline >> (original.first+i)) & 1);
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut run = span(1, 2);
        let original = run;
        assert!(extend(&mut run, span(0, 1)).is_none());
        assert!(extend(&mut run, CardSpan { skew: 16, ..span(1, 1) }).is_none());
        assert_eq!(run, original);
    }
}
