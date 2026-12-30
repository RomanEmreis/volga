//! Q-factor tools and helpers

use super::Error;
use std::{num::ParseFloatError, str::FromStr};

/// Marks a struct as supporting q-factor
pub trait Ranked {
    /// Returns a struct default q-factor
    fn rank(&self) -> u8;
}

/// Represents a quality used in q-factor values.
///
/// See [more](https://datatracker.ietf.org/doc/html/rfc7231#section-5.3.1).
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Quality<T: FromStr + Ranked> {
    /// Quality source
    pub item: T,

    /// Quality value
    pub value: f32,
}

impl<T: FromStr + Ranked> Quality<T> {
    const PREFIX: [&'static str; 2] = ["q=", "Q="];
    const DELIMITER: &'static str = ";";

    /// Creates a new [`Quality`]
    #[inline]
    pub fn new(item: T, value: f32) -> Self {
        Quality { item, value }
    }

    /// Creates a new [`Quality`] with rank based on source q-factor
    #[inline]
    pub fn ranked(item: T) -> Self {
        let rank = item.rank() as f32;
        Quality::new(item, rank)
    }
}

impl<T: FromStr + Ranked> FromStr for Quality<T>
where
    Error: From<<T as FromStr>::Err>,
{
    type Err = Error;
    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts = s
            .rsplit_once(Self::DELIMITER)
            .map(|(item, q_val)| (item.trim(), q_val.trim()));

        if let Some((item, q_val)) = parts {
            let item = T::from_str(item)?;
            // What follows the delimiter comes from the client, and can be shorter than `q=`
            let Some(q_val) = Self::PREFIX
                .iter()
                .find_map(|prefix| q_val.strip_prefix(prefix))
            else {
                return Ok(Quality::ranked(item));
            };

            let value = q_val.parse::<f32>().map_err(QualityError::parsing_error)?;
            // `f32` parses `nan` and `inf` as well, and the first has no place in an order
            if (0.0..=1.0).contains(&value) {
                Ok(Quality::new(item, value))
            } else {
                Err(QualityError::out_of_range())
            }
        } else if let Ok(item) = T::from_str(s) {
            Ok(Quality::ranked(item))
        } else {
            Err(QualityError::missing_value())
        }
    }
}

struct QualityError;
impl QualityError {
    #[inline]
    fn parsing_error(err: ParseFloatError) -> Error {
        Error::client_error(format!("Q-value error: {err}"))
    }

    #[inline]
    fn out_of_range() -> Error {
        Error::client_error("Q-value error: not a number from 0 to 1")
    }

    #[inline]
    fn missing_value() -> Error {
        Error::client_error("Q-value error: missing value")
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Encoding, Quality};
    use crate::headers::quality::Ranked;
    use std::str::FromStr;

    #[test]
    fn it_parses_from_str_with_value() {
        let str = "identity;q=0.8";

        let quality = Quality::<Encoding>::from_str(str);

        assert!(quality.is_ok());

        let quality = quality.unwrap();

        assert_eq!(quality.value, 0.8);
        assert_eq!(quality.item, Encoding::Identity);
    }

    #[test]
    fn it_parses_from_str_with_rank_value() {
        let str = "identity";

        let quality = Quality::<Encoding>::from_str(str);

        assert!(quality.is_ok());

        let quality = quality.unwrap();

        assert_eq!(quality.value, Encoding::Identity.rank() as f32);
        assert_eq!(quality.item, Encoding::Identity);
    }

    #[test]
    fn it_returns_parse_error() {
        let str = "identity;Q=";

        let quality = Quality::<Encoding>::from_str(str);

        assert!(quality.is_err());
    }

    #[test]
    fn it_parses_a_parameter_shorter_than_a_q_value() {
        for str in ["identity;", "identity; ", "identity;q", "identity;="] {
            let quality = Quality::<Encoding>::from_str(str).unwrap();

            assert_eq!(quality.item, Encoding::Identity, "{str:?}");
            assert_eq!(quality.value, Encoding::Identity.rank() as f32, "{str:?}");
        }
    }

    #[test]
    fn it_parses_a_parameter_with_no_character_boundary_inside_a_q_prefix() {
        // Two bytes into it is the middle of a character
        let quality = Quality::<Encoding>::from_str("identity;q\u{20ac}").unwrap();

        assert_eq!(quality.item, Encoding::Identity);
    }

    #[test]
    fn it_takes_a_q_value_from_0_to_1_only() {
        for str in [
            "identity;q=0",
            "identity;q=0.001",
            "identity;q=1",
            "identity;q=1.000",
        ] {
            assert!(Quality::<Encoding>::from_str(str).is_ok(), "{str:?}");
        }
        for str in [
            "identity;q=nan",
            "identity;q=NaN",
            "identity;q=-nan",
            "identity;q=inf",
            "identity;q=-1",
            "identity;q=1.1",
        ] {
            assert!(Quality::<Encoding>::from_str(str).is_err(), "{str:?}");
        }
    }

    #[test]
    fn it_returns_missing_value_error() {
        let str = "abc";

        let quality = Quality::<Encoding>::from_str(str);

        assert!(quality.is_err());
    }
}
