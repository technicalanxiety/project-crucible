//! Helpers for the tests that ask questions.

use crucible_engine::{
    gate::{Depth, GateRequest, PrincipalType, Sensitivity},
    operator::{declare::Declaration, seed::seed},
    think::{Answer, RankingConfig, ThinkRequest, Thinker},
};

use super::{
    declare_example, example_seed,
    gate::{app_pool, patient_gate},
    operator,
};

pub const RANKING: &str = include_str!("../../../config/ranking.toml");
pub const QUESTION: &str = "Who owns payments-api and what does it depend on?";

/// A high-sensitivity namespace with the example's memory.
pub struct Example {
    pub declaration: Declaration,
    pub namespace: String,
}

impl Example {
    pub async fn load() -> Self {
        let declaration = declare_example(Sensitivity::High).await;
        let namespace = declaration.namespaces[0].name.clone();
        seed(&mut operator().await, &example_seed(&namespace), "test")
            .await
            .expect("seed");
        Self {
            declaration,
            namespace,
        }
    }

    pub fn ask(&self, principal: &str, depth: Depth, query: &str) -> ThinkRequest {
        ThinkRequest {
            gate: GateRequest {
                principal_type: PrincipalType::Agent,
                principal_id: principal.to_owned(),
                role_class: "reader".to_owned(),
                declared_task: Some("test".to_owned()),
                namespace: self.namespace.clone(),
                requested_depth: depth,
            },
            query: query.to_owned(),
        }
    }
}

pub fn thinker_with(ranking: &str) -> Thinker {
    Thinker::new(
        patient_gate(),
        RankingConfig::parse(ranking).expect("valid configuration"),
        app_pool(),
    )
}

pub async fn think(request: ThinkRequest) -> Answer {
    thinker_with(RANKING).think(request).await.expect("answer")
}
