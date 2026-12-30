//! Applies declaration files. README.md, "Declaration Files", describes them.

use std::{collections::HashSet, fmt::Display};

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};

use super::{OperatorError, check_name, check_text};
use crate::gate::{Floors, Sensitivity, TrustTier};

/// One pack and what belongs to it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub pack: Pack,
    #[serde(default, rename = "role_class")]
    pub role_classes: Vec<RoleClass>,
    #[serde(default, rename = "predicate")]
    pub predicates: Vec<Predicate>,
    #[serde(default, rename = "namespace")]
    pub namespaces: Vec<Namespace>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleClass {
    pub name: String,
    pub minimum_trust_tier: TrustTier,
    pub authority: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    pub name: String,
    pub description: String,
    pub single_valued: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Namespace {
    pub name: String,
    pub sensitivity: Sensitivity,
    pub sensitivity_reason: String,
    pub floors: DeclaredFloors,
    /// Who may record. Only corroborated principals if left out.
    pub recording: Option<Recording>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    pub minimum_trust_tier: TrustTier,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredFloors {
    pub episodic: Floor,
    pub semantic: Floor,
    pub procedural: Floor,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Floor {
    pub minimum: f64,
    pub reason: String,
}

impl Namespace {
    fn floors(&self) -> Floors {
        Floors {
            episodic: self.floors.episodic.minimum,
            semantic: self.floors.semantic.minimum,
            procedural: self.floors.procedural.minimum,
        }
    }

    fn recording_tier(&self) -> TrustTier {
        self.recording
            .as_ref()
            .map_or(TrustTier::Corroborated, |recording| {
                recording.minimum_trust_tier
            })
    }

    fn artifact(&self) -> Value {
        let mut artifact = json!({
            "sensitivity_reason": self.sensitivity_reason,
            "confidence_reasons": {
                "episodic": self.floors.episodic.reason,
                "semantic": self.floors.semantic.reason,
                "procedural": self.floors.procedural.reason,
            },
        });
        if let Some(recording) = &self.recording {
            artifact["recording_reason"] = json!(recording.reason);
        }
        artifact
    }
}

impl Declaration {
    /// Checks everything that does not need the database.
    fn validate(&self) -> Result<(), OperatorError> {
        check_name("the pack name", &self.pack.name)?;
        check_text("the pack description", &self.pack.description)?;

        let mut seen = HashSet::new();
        let mut check = |kind: &'static str, name: &str| {
            check_name(&format!("a {kind} name"), name)?;
            if seen.insert((kind, name.to_owned())) {
                Ok(())
            } else {
                Err(OperatorError::Invalid(format!(
                    "{kind} \"{name}\" appears twice"
                )))
            }
        };
        for role in &self.role_classes {
            check("role class", &role.name)?;
            check_text(
                &format!("the authority of role class \"{}\"", role.name),
                &role.authority,
            )?;
        }
        for predicate in &self.predicates {
            check("predicate", &predicate.name)?;
            check_text(
                &format!("the description of predicate \"{}\"", predicate.name),
                &predicate.description,
            )?;
        }
        for namespace in &self.namespaces {
            let name = &namespace.name;
            check("namespace", name)?;
            for (what, reason) in [
                ("sensitivity", &namespace.sensitivity_reason),
                ("episodic floor", &namespace.floors.episodic.reason),
                ("semantic floor", &namespace.floors.semantic.reason),
                ("procedural floor", &namespace.floors.procedural.reason),
            ] {
                check_text(
                    &format!("the reason for the {what} of namespace \"{name}\""),
                    reason,
                )?;
            }
            if let Some(recording) = &namespace.recording {
                check_text(
                    &format!("the reason for who may record in namespace \"{name}\""),
                    &recording.reason,
                )?;
            }
            let floors = namespace.floors();
            // Written so that NaN fails too.
            let ordered = 0.0 <= floors.procedural
                && floors.procedural <= floors.semantic
                && floors.semantic <= floors.episodic
                && floors.episodic <= 1.0;
            if !ordered {
                return Err(OperatorError::Invalid(format!(
                    "the floors of namespace \"{name}\" must be between 0 and 1, \
                     and must not fall from procedural to semantic to episodic"
                )));
            }
        }
        Ok(())
    }
}

/// Collects how an existing declaration differs from the file.
struct Differences {
    subject: String,
    found: Vec<String>,
}

impl Differences {
    fn of(kind: &str, name: &str) -> Self {
        Self {
            subject: format!("{kind} \"{name}\""),
            found: Vec::new(),
        }
    }

    fn compare<T: PartialEq + Display>(mut self, field: &str, recorded: T, declared: T) -> Self {
        if recorded != declared {
            self.found.push(format!(
                "{field} is \"{recorded}\", but the file says \"{declared}\""
            ));
        }
        self
    }

    fn finish(self) -> Result<(), OperatorError> {
        if self.found.is_empty() {
            return Ok(());
        }
        Err(OperatorError::Conflict(format!(
            "{} is already declared and cannot be changed: {}",
            self.subject,
            self.found.join("; ")
        )))
    }
}

/// Applies a whole declaration or none of it, and returns what was added.
/// Anything already declared must match exactly.
pub async fn declare(
    connection: &mut PgConnection,
    declaration: &Declaration,
    operator: &str,
) -> Result<Vec<String>, OperatorError> {
    check_name("the operator name", operator)?;
    declaration.validate()?;

    let mut added = Vec::new();
    let mut transaction = connection.begin().await?;
    let pack = &declaration.pack;

    let inserted = sqlx::query!(
        "INSERT INTO crucible_predicate_packs (pack, description) VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
        pack.name,
        pack.description,
    )
    .execute(&mut *transaction)
    .await?
    .rows_affected();
    if inserted == 1 {
        added.push(format!("pack \"{}\"", pack.name));
    } else {
        let recorded = sqlx::query_scalar!(
            "SELECT description FROM crucible_predicate_packs WHERE pack = $1",
            pack.name
        )
        .fetch_one(&mut *transaction)
        .await?;
        Differences::of("pack", &pack.name)
            .compare("description", &recorded, &pack.description)
            .finish()?;
    }

    for role in &declaration.role_classes {
        let artifact = json!({ "authority": role.authority });
        let inserted = sqlx::query!(
            "INSERT INTO crucible_role_classes
                 (pack, role_class, default_min_trust_tier, declared_by, declaration_artifact)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT DO NOTHING",
            pack.name,
            role.name,
            role.minimum_trust_tier.as_str(),
            operator,
            artifact,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if inserted == 1 {
            added.push(format!("role class \"{}\"", role.name));
            continue;
        }
        let recorded = sqlx::query!(
            r#"SELECT default_min_trust_tier, declaration_artifact ->> 'authority' AS "authority!"
               FROM crucible_role_classes WHERE pack = $1 AND role_class = $2"#,
            pack.name,
            role.name,
        )
        .fetch_one(&mut *transaction)
        .await?;
        Differences::of("role class", &role.name)
            .compare(
                "minimum_trust_tier",
                recorded.default_min_trust_tier.as_str(),
                role.minimum_trust_tier.as_str(),
            )
            .compare("authority", &recorded.authority, &role.authority)
            .finish()?;
    }

    for predicate in &declaration.predicates {
        let inserted = sqlx::query!(
            "INSERT INTO crucible_predicates
                 (pack, predicate, description, single_valued, declared_by)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT DO NOTHING",
            pack.name,
            predicate.name,
            predicate.description,
            predicate.single_valued,
            operator,
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if inserted == 1 {
            added.push(format!("predicate \"{}\"", predicate.name));
            continue;
        }
        let recorded = sqlx::query!(
            "SELECT description, single_valued FROM crucible_predicates
             WHERE pack = $1 AND predicate = $2",
            pack.name,
            predicate.name,
        )
        .fetch_one(&mut *transaction)
        .await?;
        Differences::of("predicate", &predicate.name)
            .compare("description", &recorded.description, &predicate.description)
            .compare(
                "single_valued",
                recorded.single_valued,
                predicate.single_valued,
            )
            .finish()?;
    }

    for namespace in &declaration.namespaces {
        let floors = namespace.floors();
        let artifact = namespace.artifact();
        let inserted = sqlx::query!(
            "INSERT INTO crucible_namespaces
                 (namespace, sensitivity_class, min_confidence_episodic, min_confidence_semantic,
                  min_confidence_procedural, governing_pack, declared_by, declaration_artifact,
                  min_recording_tier)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT DO NOTHING",
            namespace.name,
            namespace.sensitivity.as_str(),
            floors.episodic,
            floors.semantic,
            floors.procedural,
            pack.name,
            operator,
            artifact,
            namespace.recording_tier().as_str(),
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if inserted == 1 {
            added.push(format!("namespace \"{}\"", namespace.name));
            continue;
        }
        let recorded = sqlx::query!(
            "SELECT sensitivity_class, min_confidence_episodic, min_confidence_semantic,
                    min_confidence_procedural, min_recording_tier, governing_pack,
                    declaration_artifact
             FROM crucible_namespaces WHERE namespace = $1",
            namespace.name,
        )
        .fetch_one(&mut *transaction)
        .await?;
        Differences::of("namespace", &namespace.name)
            .compare("pack", &recorded.governing_pack, &pack.name)
            .compare(
                "sensitivity",
                recorded.sensitivity_class.as_str(),
                namespace.sensitivity.as_str(),
            )
            .compare(
                "episodic floor",
                recorded.min_confidence_episodic,
                floors.episodic,
            )
            .compare(
                "semantic floor",
                recorded.min_confidence_semantic,
                floors.semantic,
            )
            .compare(
                "procedural floor",
                recorded.min_confidence_procedural,
                floors.procedural,
            )
            .compare(
                "recording tier",
                recorded.min_recording_tier.as_str(),
                namespace.recording_tier().as_str(),
            )
            .compare("reasons", recorded.declaration_artifact, artifact)
            .finish()?;
    }

    transaction.commit().await?;
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../config/examples/incident-response.toml");

    fn check(text: &str) -> Result<(), String> {
        toml::from_str::<Declaration>(text)
            .map_err(|error| error.to_string())?
            .validate()
            .map_err(|error| error.to_string())
    }

    #[test]
    fn the_example_is_valid() {
        check(EXAMPLE).expect("valid example");
    }

    #[test]
    fn mistakes_are_refused_and_named() {
        for (from, to, message) in [
            (
                "sensitivity = \"high\"",
                "sensitivity = \"secret\"",
                "unknown variant `secret`",
            ),
            (
                "single_valued = true\n",
                "",
                "missing field `single_valued`",
            ),
            (
                "[pack]\n",
                "[pack]\nowner = \"me\"\n",
                "unknown field `owner`",
            ),
            (
                "name = \"incidents\"",
                "name = \" incidents\"",
                "starts or ends with a space",
            ),
            (
                "name = \"service-catalog\"",
                "name = \"incidents\"",
                "namespace \"incidents\" appears twice",
            ),
            (
                "minimum = 0.85",
                "minimum = 0.5",
                "the floors of namespace \"incidents\"",
            ),
            (
                "minimum = 0.85",
                "minimum = 1.5",
                "the floors of namespace \"incidents\"",
            ),
            (
                "minimum = 0.40",
                "minimum = nan",
                "the floors of namespace \"incidents\"",
            ),
            (
                "Runbooks describe internal systems",
                " ",
                "the reason for the procedural floor of namespace \"incidents\" is empty",
            ),
            (
                "minimum_trust_tier = \"unverified\"\nreason",
                "minimum_trust_tier = \"anyone\"\nreason",
                "unknown variant `anyone`",
            ),
            (
                "Anyone may report what they saw. Nobody sees it until a trusted source agrees",
                " ",
                "the reason for who may record in namespace \"service-catalog\" is empty",
            ),
        ] {
            assert!(EXAMPLE.contains(from), "{from}");
            let error = check(&EXAMPLE.replacen(from, to, 1)).expect_err(message);
            assert!(error.contains(message), "expected {message:?} in: {error}");
        }
    }
}
