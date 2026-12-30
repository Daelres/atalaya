//! Bounds the one escape sequence the terminal parser buffers without limit.

/// An OSC string longer than this is cut; titles and links are far shorter.
const MAX_OSC: usize = 4096;

#[derive(Debug, Default, Clone, Copy)]
enum State {
    #[default]
    Ground,
    Escape,
    Osc(usize),
}

/// Keeps its state between chunks, since a sequence may be split anywhere.
#[derive(Debug, Default)]
pub struct OscLimiter(State);

impl OscLimiter {
    pub fn filter(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            let mut keep = true;
            self.0 = match (self.0, byte) {
                (_, 0x1b) => State::Escape,
                (_, 0x18 | 0x1a) => State::Ground,
                // Neither control nor non-ASCII bytes end an escape introducer.
                (State::Escape, b']') => State::Osc(0),
                (State::Escape, 0x00..=0x1f | 0x7f..) => State::Escape,
                (State::Osc(_), 0x07) => State::Ground,
                (State::Osc(length), _) => {
                    keep = length < MAX_OSC;
                    State::Osc(length.saturating_add(1))
                }
                _ => State::Ground,
            };
            if keep {
                out.push(byte);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endless_strings_are_cut_and_the_rest_passes() {
        let mut limiter = OscLimiter::default();
        let normal = b"a\x1b]0;title\x07b\x1b[31mc\x1b]8;;u\x1b\\d";
        assert_eq!(limiter.filter(normal), normal);

        let mut total = limiter.filter(b"\x1b\x00\x80]").len();
        for _ in 0..100 {
            total += limiter.filter(&[b'x'; 8192]).len();
        }
        assert!(total <= MAX_OSC + 4, "{total}");
        assert_eq!(limiter.filter(b"\x07after"), b"\x07after");
    }
}
