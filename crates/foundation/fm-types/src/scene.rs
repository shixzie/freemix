//! Scene-level composition properties shared by the model and wire.

/// How a scene behaves when another scene or layer references it
/// (SW-018). [`Self::Auto`] lets the compositor flatten it wherever that is
/// provably pixel-exact; [`Self::Precompose`] marks a deliberate graph
/// boundary that always renders once into an intermediate before use.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum SceneFlattenMode {
    #[default]
    Auto,
    Precompose,
}

impl SceneFlattenMode {
    /// Every mode, in token order.
    pub const ALL: [Self; 2] = [Self::Auto, Self::Precompose];

    /// The canonical wire and persistence token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Precompose => "precompose",
        }
    }

    /// Parses the canonical token.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.token() == token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip() {
        for mode in SceneFlattenMode::ALL {
            assert_eq!(SceneFlattenMode::from_token(mode.token()), Some(mode));
        }
        assert_eq!(SceneFlattenMode::from_token("pre-compose"), None);
        assert_eq!(SceneFlattenMode::default(), SceneFlattenMode::Auto);
    }
}
