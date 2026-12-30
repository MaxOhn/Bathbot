use std::fmt::{Display, Formatter, Result as FmtResult};

pub(crate) enum TitleSuffix {
    AllRounder,
    Sniper,
    Ninja,
    RhythmEnjoyer,
    Gunslinger,
    WhackAMole,
    Masher,
    ThirdEye,
    Clairvoyant,
    Hawkeye,
    Reflex,
    Oracle,
    Visionary,
    Virtuoso,
    Omniscient,
    Gamer,
    DropletDodger,
}

impl TitleSuffix {
    const THRESHOLD: f64 = 0.91;

    pub(super) fn osu(acc: f64, aim: f64, speed: f64, reading: f64, max: f64) -> Self {
        let acc = Self::is_within_threshold(acc, max);
        let aim = Self::is_within_threshold(aim, max);
        let speed = Self::is_within_threshold(speed, max);
        let reading = Self::is_within_threshold(reading, max);

        match (acc, aim, speed, reading) {
            (true, true, true, false) => Self::AllRounder,
            (true, true, false, false) => Self::Sniper,
            (true, false, true, false) => Self::Ninja,
            (true, false, false, false) => Self::RhythmEnjoyer,
            (false, true, true, false) => Self::Gunslinger,
            (false, true, false, false) => Self::WhackAMole,
            (false, false, true, false) => Self::Masher,
            (false, false, false, true) => Self::ThirdEye,
            (true, false, false, true) => Self::Clairvoyant,
            (false, true, false, true) => Self::Hawkeye,
            (false, false, true, true) => Self::Reflex,
            (true, true, false, true) => Self::Oracle,
            (true, false, true, true) => Self::Visionary,
            (false, true, true, true) => Self::Virtuoso,
            (true, true, true, true) => Self::Omniscient,
            // The skill that achieves `max` is always within the threshold
            (false, false, false, false) => unreachable!(),
        }
    }

    pub(super) fn taiko(acc: f64, strain: f64, max: f64) -> Self {
        let acc = Self::is_within_threshold(acc, max);
        let strain = Self::is_within_threshold(strain, max);

        match (acc, strain) {
            (true, true) => Self::Gamer,
            (true, false) => Self::RhythmEnjoyer,
            (false, true) => Self::Masher,
            (false, false) => unreachable!(),
        }
    }

    pub(super) fn catch(acc: f64, movement: f64, max: f64) -> Self {
        let acc = Self::is_within_threshold(acc, max);
        let movement = Self::is_within_threshold(movement, max);

        match (acc, movement) {
            (true, true) => Self::Gamer,
            (true, false) => Self::RhythmEnjoyer,
            (false, true) => Self::DropletDodger,
            (false, false) => unreachable!(),
        }
    }

    pub(super) fn mania(acc: f64, strain: f64, max: f64) -> Self {
        let acc = Self::is_within_threshold(acc, max);
        let strain = Self::is_within_threshold(strain, max);

        match (acc, strain) {
            (true, true) => Self::Gamer,
            (true, false) => Self::RhythmEnjoyer,
            (false, true) => Self::Masher,
            (false, false) => unreachable!(),
        }
    }

    fn is_within_threshold(val: f64, max: f64) -> bool {
        val / max > Self::THRESHOLD
    }
}

impl Display for TitleSuffix {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        let suffix = match self {
            Self::AllRounder => "All-Rounder",
            Self::Sniper => "Sniper",
            Self::Ninja => "Ninja",
            Self::RhythmEnjoyer => "Rhythm Enjoyer",
            Self::Gunslinger => "Gunslinger",
            Self::WhackAMole => "Whack-A-Mole",
            Self::Masher => "Masher",
            Self::ThirdEye => "Third Eye",
            Self::Clairvoyant => "Clairvoyant",
            Self::Hawkeye => "Hawkeye",
            Self::Reflex => "Reflex",
            Self::Oracle => "Oracle",
            Self::Visionary => "Visionary",
            Self::Virtuoso => "Virtuoso",
            Self::Omniscient => "Omniscient",
            Self::Gamer => "Gamer",
            Self::DropletDodger => "Droplet Dodger",
        };

        f.write_str(suffix)
    }
}
