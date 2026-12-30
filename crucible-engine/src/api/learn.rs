//! The arguments and description of the `crucible_learn` tool.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{access::Principal, tools::check_claim};
use crate::{
    gate::Claim,
    learn::{Event, LearnRequest, MAX_FACTS, Record, StatedFact},
    operator::{MAX_NAME, MAX_REASON},
};

pub(super) const NAME: &str = "crucible_learn";

/// What the caller hears when recording failed. The log has the reason.
pub(super) const UNAVAILABLE: &str = "Recording is temporarily unavailable. Send the event again shortly with the same event_id; it \
     will not be recorded twice.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    namespace: String,
    role_class: String,
    declared_task: Option<String>,
    kind: Kind,
    event_id: String,
    occurred_at: String,
    record: Value,
    #[serde(default)]
    facts: Vec<StatedFact>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    AgentObservation,
    Conversation,
}

/// Reads and checks the arguments. The error is meant for the caller.
pub(super) fn parse(
    principal: Principal,
    arguments: Option<JsonObject>,
) -> Result<LearnRequest, String> {
    let arguments: Arguments = serde_json::from_value(Value::Object(arguments.unwrap_or_default()))
        .map_err(|error| error.to_string())?;
    let claim = Claim {
        principal_type: principal.principal_type,
        principal_id: principal.principal_id,
        role_class: arguments.role_class,
        declared_task: arguments.declared_task,
        namespace: arguments.namespace,
    };
    check_claim(&claim).map_err(|error| error.to_string())?;
    let occurred_at = DateTime::parse_from_rfc3339(&arguments.occurred_at)
        .map_err(
            |_| "occurred_at needs a date, a time and an offset, such as 2026-11-03T09:20:00Z",
        )?
        .with_timezone(&Utc);
    let record = match arguments.kind {
        Kind::AgentObservation => Record::Observation(shape(arguments.record)?),
        Kind::Conversation => Record::Conversation(shape(arguments.record)?),
    };
    let event = Event::new(
        arguments.event_id,
        occurred_at,
        record,
        arguments.facts,
        Utc::now(),
    )
    .map_err(|error| error.to_string())?;
    Ok(LearnRequest { claim, event })
}

fn shape<T: DeserializeOwned>(record: Value) -> Result<T, String> {
    serde_json::from_value(record).map_err(|error| format!("record: {error}"))
}

pub(super) fn tool() -> Tool {
    let name = |description: &str| json!({ "type": "string", "maxLength": MAX_NAME, "description": description });
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["namespace", "role_class", "kind", "event_id", "occurred_at", "record"],
        "properties": {
            "namespace": name("Where to record"),
            "role_class": name("The role you are acting in, as the namespace's pack defines it"),
            "declared_task": {
                "type": "string",
                "maxLength": MAX_REASON,
                "description": "What you are trying to do. Required for agents and orchestrators."
            },
            "kind": {
                "type": "string",
                "enum": ["agent_observation", "conversation"],
                "description": "Decides the shape of record"
            },
            "event_id": name("Your own ID for this event. Send the same one if you have to try again."),
            "occurred_at": {
                "type": "string",
                "format": "date-time",
                "description": "When it happened, with an offset, such as 2026-11-03T09:20:00Z"
            },
            "record": {
                "description": "What happened. An observation needs tool, output and outcome. A conversation needs text.",
                "anyOf": [
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["tool", "output", "outcome"],
                        "properties": {
                            "tool": name("The tool that was called"),
                            "input": { "description": "What it was given" },
                            "output": { "description": "Exactly what it returned" },
                            "outcome": { "type": "string", "enum": ["succeeded", "failed"] }
                        }
                    },
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["text"],
                        "properties": {
                            "text": { "type": "string", "description": "What was said, word for word" }
                        }
                    }
                ]
            },
            "facts": {
                "type": "array",
                "maxItems": MAX_FACTS,
                "description": "Facts that the record shows",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["subject", "subject_type", "predicate"],
                    "properties": {
                        "subject": name("The entity the fact is about"),
                        "subject_type": name("What kind of thing it is, such as service or team"),
                        "predicate": name("One of the relationships the namespace's pack defines"),
                        "object": name("Another entity. Give this or value, not both."),
                        "object_type": name("What kind of thing the object is. Required with object."),
                        "value": name("A plain value")
                    }
                }
            }
        }
    });
    let Value::Object(schema) = schema else {
        unreachable!("the schema is an object")
    };
    Tool::new(
        NAME,
        "Records something that happened in one namespace: a real tool result, or a conversation \
         word for word. Never send a summary, a recollection or anything a model wrote about what \
         happened, and remove secrets first. The answer says only whether it was recorded, never \
         whether it was new or agreed with what is known. Others may not see it until a trusted \
         source confirms it. If reject_reason is not_authorized, you may not record there; asking \
         again will not help.",
        Arc::new(schema),
    )
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .idempotent(true)
            .open_world(false),
    )
}
