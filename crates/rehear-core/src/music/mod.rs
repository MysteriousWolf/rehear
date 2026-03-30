use std::fmt;

use tracing::instrument;

/// All chromatic pitch classes in ascending order, for use in UI pick lists.
pub const ALL_KEYS: &[Key] = &[
    Key::C,
    Key::Cs,
    Key::D,
    Key::Ds,
    Key::E,
    Key::F,
    Key::Fs,
    Key::G,
    Key::Gs,
    Key::A,
    Key::As,
    Key::B,
];

/// Both scale qualities, for use in UI pick lists.
pub const ALL_SCALES: &[Scale] = &[Scale::Major, Scale::Minor];

/// Chromatic pitch class, enharmonics collapsed to sharps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    C,
    Cs, // C# / Db
    D,
    Ds, // D# / Eb
    E,
    F,
    Fs, // F# / Gb
    G,
    Gs, // G# / Ab
    A,
    As, // A# / Bb
    B,
}

impl Key {
    /// Semitone index in [0, 11], C = 0.
    #[instrument(level = "trace")]
    pub fn semitone(self) -> i8 {
        match self {
            Key::C => 0,
            Key::Cs => 1,
            Key::D => 2,
            Key::Ds => 3,
            Key::E => 4,
            Key::F => 5,
            Key::Fs => 6,
            Key::G => 7,
            Key::Gs => 8,
            Key::A => 9,
            Key::As => 10,
            Key::B => 11,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scale {
    Major,
    Minor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MusicalKey {
    pub root: Key,
    pub scale: Scale,
}

impl MusicalKey {
    #[instrument(level = "trace")]
    pub fn new(root: Key, scale: Scale) -> Self {
        Self { root, scale }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Key::C => "C",
            Key::Cs => "C#",
            Key::D => "D",
            Key::Ds => "D#",
            Key::E => "E",
            Key::F => "F",
            Key::Fs => "F#",
            Key::G => "G",
            Key::Gs => "G#",
            Key::A => "A",
            Key::As => "A#",
            Key::B => "B",
        };
        f.write_str(s)
    }
}

impl fmt::Display for Scale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Scale::Major => f.write_str("Major"),
            Scale::Minor => f.write_str("Minor"),
        }
    }
}

impl fmt::Display for MusicalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.root, self.scale)
    }
}

/// Returns the shortest semitone transposition from `from` to `to`.
/// Result is in [-6, 6]; ties (tritone) resolve to +6.
#[instrument(level = "debug")]
pub fn semitone_distance(from: &MusicalKey, to: &MusicalKey) -> i8 {
    let diff = (to.root.semitone() - from.root.semitone()).rem_euclid(12);
    // Map [0, 11] -> [-5, 6]: prefer up for the tritone (+6)
    if diff <= 6 { diff } else { diff - 12 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(root: Key) -> MusicalKey {
        MusicalKey::new(root, Scale::Major)
    }

    #[test]
    fn same_key_is_zero() {
        assert_eq!(semitone_distance(&mk(Key::C), &mk(Key::C)), 0);
    }

    #[test]
    fn a_to_c_is_plus_3() {
        assert_eq!(semitone_distance(&mk(Key::A), &mk(Key::C)), 3);
    }

    #[test]
    fn c_to_a_is_minus_3() {
        assert_eq!(semitone_distance(&mk(Key::C), &mk(Key::A)), -3);
    }

    #[test]
    fn tritone_resolves_up() {
        // C to Fs = +6, not -6
        assert_eq!(semitone_distance(&mk(Key::C), &mk(Key::Fs)), 6);
    }

    #[test]
    fn c_to_b_is_minus_1() {
        assert_eq!(semitone_distance(&mk(Key::C), &mk(Key::B)), -1);
    }

    #[test]
    fn c_to_cs_is_plus_1() {
        assert_eq!(semitone_distance(&mk(Key::C), &mk(Key::Cs)), 1);
    }

    #[test]
    fn g_to_d_is_minus_5() {
        // D is 5 semitones below G, so shortest path is -5 (not +7)
        assert_eq!(semitone_distance(&mk(Key::G), &mk(Key::D)), -5);
    }
}
