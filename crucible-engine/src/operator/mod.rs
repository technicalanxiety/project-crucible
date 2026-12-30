//! What operators can do: declare namespaces, grant trust, seed memory and
//! read the audit log.
//!
//! These functions need a connection as `crucible_operator`. The engine never
//! has one; `crucible-cli` does.

pub mod audit;
pub mod declare;
pub mod disputes;
pub mod grants;
pub mod seed;
pub mod trust;

use std::{fs, io::Read, path::Path};

use serde::de::DeserializeOwned;
use thiserror::Error;

/// Longest accepted name, such as a namespace or principal ID.
pub const MAX_NAME: usize = 256;

/// Longest accepted reason or description.
pub const MAX_REASON: usize = 4_000;

/// Largest accepted input file.
pub const MAX_FILE: u64 = 16 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum OperatorError {
    #[error("could not read {file}: {source}")]
    Read {
        file: String,
        source: std::io::Error,
    },
    #[error("{file} is larger than {MAX_FILE} bytes")]
    TooLarge { file: String },
    #[error("the file is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    /// The input breaks a rule. The message says which one.
    #[error("{0}")]
    Invalid(String),
    /// The input disagrees with what is already recorded.
    #[error("{0}")]
    Conflict(String),
    #[error("the database refused the change: {0}")]
    Database(#[from] sqlx::Error),
}

/// Reads and parses a TOML file, or standard input if the path is `-`.
pub fn read_file<T: DeserializeOwned>(path: &Path) -> Result<T, OperatorError> {
    let file = path.display().to_string();
    let mut text = String::new();
    let read = if file == "-" {
        std::io::stdin()
            .lock()
            .take(MAX_FILE + 1)
            .read_to_string(&mut text)
    } else {
        fs::File::open(path).and_then(|open| open.take(MAX_FILE + 1).read_to_string(&mut text))
    };
    read.map_err(|source| OperatorError::Read {
        file: file.clone(),
        source,
    })?;
    if text.len() as u64 > MAX_FILE {
        return Err(OperatorError::TooLarge { file });
    }
    Ok(toml::from_str(&text)?)
}

/// Checks a name: present, short, and without control characters or
/// surrounding spaces, which would make two different names look the same.
pub(crate) fn check_name(what: &str, name: &str) -> Result<(), OperatorError> {
    let problem = if name.trim().is_empty() {
        "is empty"
    } else if name.trim() != name {
        "starts or ends with a space"
    } else if name.len() > MAX_NAME {
        "is too long"
    } else if name.chars().any(char::is_control) {
        "contains a control character"
    } else {
        return Ok(());
    };
    Err(OperatorError::Invalid(format!("{what} {problem}")))
}

/// Checks a reason or description.
pub(crate) fn check_text(what: &str, text: &str) -> Result<(), OperatorError> {
    check_length(what, text, MAX_REASON)
}

/// Checks text written for people.
pub(crate) fn check_length(what: &str, text: &str, limit: usize) -> Result<(), OperatorError> {
    let problem = if text.trim().is_empty() {
        "is empty"
    } else if text.len() > limit {
        "is too long"
    } else if text.contains('\0') {
        "contains a null character"
    } else {
        return Ok(());
    };
    Err(OperatorError::Invalid(format!("{what} {problem}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_could_mislead_are_refused() {
        assert!(check_name("name", "payments-api").is_ok());
        for (name, problem) in [
            ("", "is empty"),
            ("  ", "is empty"),
            (" incidents", "starts or ends"),
            ("inci\ndents", "control character"),
            (&"n".repeat(MAX_NAME + 1), "too long"),
        ] {
            let error = check_name("name", name).expect_err(problem).to_string();
            assert!(error.contains(problem), "{error}");
        }
    }
}
