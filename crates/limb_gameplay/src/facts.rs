use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de};

use crate::GameplayError;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Fact {
    Bool(bool),
    Number(f64),
    String(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Facts(BTreeMap<String, Fact>);

impl Facts {
    pub fn get(&self, key: &str) -> Result<Option<&Fact>, GameplayError> {
        validate_key(key)?;
        Ok(self.0.get(key))
    }

    pub fn set(&mut self, key: &str, value: Fact) -> Result<(), GameplayError> {
        validate_key(key)?;
        validate_value(key, &value)?;
        if let Some(stored) = self.0.get_mut(key) {
            *stored = value;
        } else {
            self.0.insert(key.to_owned(), value);
        }
        Ok(())
    }

    /// An unset number starts at zero. Type errors and overflow leave the
    /// previous value untouched.
    pub fn add(&mut self, key: &str, delta: f64) -> Result<f64, GameplayError> {
        validate_key(key)?;
        match self.0.get_mut(key) {
            Some(Fact::Number(number)) => {
                let value = *number + delta;
                validate_value(key, &Fact::Number(value))?;
                *number = value;
                Ok(value)
            }
            Some(_) => Err(GameplayError::NotNumeric(key.to_owned())),
            None => {
                let value = Fact::Number(delta);
                validate_value(key, &value)?;
                self.0.insert(key.to_owned(), value);
                Ok(delta)
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Fact)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }
}

impl<'de> Deserialize<'de> for Facts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = BTreeMap::<String, Fact>::deserialize(deserializer)?;
        for (key, value) in &entries {
            validate_key(key).map_err(de::Error::custom)?;
            validate_value(key, value).map_err(de::Error::custom)?;
        }
        Ok(Self(entries))
    }
}

fn validate_key(key: &str) -> Result<(), GameplayError> {
    if key.is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
        return Err(GameplayError::InvalidFactKey(key.to_owned()));
    }
    Ok(())
}

fn validate_value(key: &str, value: &Fact) -> Result<(), GameplayError> {
    if matches!(value, Fact::Number(n) if !n.is_finite()) {
        return Err(GameplayError::NonFiniteFact(key.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_facts_round_trip_and_iterate_in_key_order() -> anyhow::Result<()> {
        let mut facts = Facts::default();
        let longest = "я".repeat(64);
        facts.set("flag", Fact::Bool(true))?;
        facts.set(&longest, Fact::String("лес".into()))?;
        assert!(facts.get("reputation")?.is_none());
        assert_eq!(facts.add("reputation", 3.5)?, 3.5);
        assert_eq!(facts.add("reputation", -0.25)?, 3.25);
        assert_eq!(
            facts.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            ["flag", "reputation", &longest]
        );
        assert_eq!(facts, ron::from_str(&ron::to_string(&facts)?)?);
        Ok(())
    }

    #[test]
    fn rejects_invalid_fact_keys_values_and_overflow_without_mutation() -> anyhow::Result<()> {
        let mut facts = Facts::default();
        for key in ["", "a\nb", "a\u{7f}b", &"я".repeat(65)] {
            assert!(matches!(
                facts.get(key),
                Err(GameplayError::InvalidFactKey(_))
            ));
            assert!(matches!(
                facts.set(key, Fact::Bool(true)),
                Err(GameplayError::InvalidFactKey(_))
            ));
        }
        facts.set("bool", Fact::Bool(false))?;
        facts.set("num", Fact::Number(f64::MAX))?;
        assert!(matches!(
            facts.add("bool", 1.0),
            Err(GameplayError::NotNumeric(_))
        ));
        for value in [f64::NAN, f64::INFINITY, f64::MAX] {
            assert!(matches!(
                facts.add("num", value),
                Err(GameplayError::NonFiniteFact(_))
            ));
        }
        assert_eq!(facts.get("bool")?, Some(&Fact::Bool(false)));
        assert_eq!(facts.get("num")?, Some(&Fact::Number(f64::MAX)));
        assert_eq!(facts.iter().count(), 2);
        Ok(())
    }

    #[test]
    fn invalid_facts_on_disk_are_rejected() {
        for encoded in [r#"{"":Bool(true)}"#, r#"{"x":Number(inf)}"#] {
            assert!(ron::from_str::<Facts>(encoded).is_err());
        }
    }
}
