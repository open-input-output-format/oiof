use crate::Samples;

/// What the receiver of `samples` keeps to know which are missing.
#[derive(Debug, Default)]
pub struct Positions {
    next: u64,
    started: bool,
}

impl Positions {
    /// How many are missing just before these; none if they cannot be: they
    /// go back, or depend on others that are missing.
    pub fn missing_before(&mut self, samples: Samples) -> Option<u64> {
        let missing = samples.position.checked_sub(self.next)?;
        if (missing > 0 || !self.started) && !samples.independent {
            return None;
        }
        self.next = samples.position.checked_add(samples.count)?;
        self.started = true;
        Some(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(position: u64, independent: bool) -> Samples {
        Samples { position, count: 100, independent }
    }

    #[test]
    fn a_jump_says_how_many_are_missing() {
        let mut positions = Positions::default();
        assert_eq!(positions.missing_before(samples(0, true)), Some(0));
        assert_eq!(positions.missing_before(samples(100, false)), Some(0));
        assert_eq!(positions.missing_before(samples(250, true)), Some(50));
    }

    #[test]
    fn neither_back_nor_dependent_after_a_jump() {
        let mut positions = Positions::default();
        assert_eq!(positions.missing_before(samples(0, false)), None);
        assert_eq!(positions.missing_before(samples(0, true)), Some(0));
        assert_eq!(positions.missing_before(samples(50, true)), None);
        assert_eq!(positions.missing_before(samples(300, false)), None);
    }
}
