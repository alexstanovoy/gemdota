//! What a spell does after its cast that no fact tells. The values of the ability say when it comes
//! and how far it goes.

/// Written as the edge of a row. Every part names a value of the ability, as its script does, or is
/// a whole number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sequel<'a> {
    /// `after:WAIT` happens once, so many seconds after the cast. `after:WAIT:EVERY:COUNT` happens
    /// so many times, that many seconds apart.
    After {
        wait: &'a str,
        again: Option<[&'a str; 2]>,
    },
    /// `rolls:WAIT:DISTANCE:SPEED` goes on from the cast. For so many seconds it is where that was
    /// aimed, and then it moves on the same way, so far and so fast.
    Rolls {
        wait: &'a str,
        distance: &'a str,
        speed: &'a str,
    },
}

impl<'a> Sequel<'a> {
    /// What a label stands for. None for one of another kind.
    #[must_use]
    pub fn parse(label: &'a str) -> Option<Self> {
        let parts: Vec<&str> = label.split(':').collect();
        if parts.iter().any(|part| part.is_empty()) {
            return None;
        }
        match parts[..] {
            ["after", wait] => Some(Self::After { wait, again: None }),
            ["after", wait, every, count] => Some(Self::After {
                wait,
                again: Some([every, count]),
            }),
            ["rolls", wait, distance, speed] => Some(Self::Rolls {
                wait,
                distance,
                speed,
            }),
            _ => None,
        }
    }

    /// The parts that must be values of the ability.
    pub fn values(self) -> impl Iterator<Item = &'a str> {
        let parts = match self {
            Self::After { wait, again } => {
                let [every, count] = again.map_or([None; 2], |again| again.map(Some));
                [Some(wait), every, count]
            }
            Self::Rolls {
                wait,
                distance,
                speed,
            } => [wait, distance, speed].map(Some),
        };
        let parts = parts.into_iter().flatten();
        parts.filter(|part| part.parse::<u16>().is_err())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_names_every_value_it_needs_or_stands_for_nothing() {
        let once = Sequel::After {
            wait: "delay",
            again: None,
        };
        assert_eq!(Sequel::parse("after:delay"), Some(once));
        let often = Sequel::After {
            wait: "0",
            again: Some(["strike_delay", "total_strikes"]),
        };
        let label = "after:0:strike_delay:total_strikes";
        assert_eq!(Sequel::parse(label), Some(often));
        let rolls = Sequel::Rolls {
            wait: "land_time",
            distance: "travel_distance",
            speed: "travel_speed",
        };
        let label = "rolls:land_time:travel_distance:travel_speed";
        assert_eq!(Sequel::parse(label), Some(rolls));
        for wrong in [
            "after",
            "after:",
            "after:a:b",
            "rolls:a:b",
            "rolls:a::c",
            "allies",
        ] {
            assert_eq!(Sequel::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_whole_number_is_no_value_of_the_ability() {
        let edge = Sequel::parse("after:0:strike_delay:total_strikes").expect("a sequel");
        let values: Vec<&str> = edge.values().collect();
        assert_eq!(values, ["strike_delay", "total_strikes"]);
        let edge = Sequel::parse("rolls:vortex_duration:0:0").expect("a sequel");
        let values: Vec<&str> = edge.values().collect();
        assert_eq!(values, ["vortex_duration"]);
    }
}
